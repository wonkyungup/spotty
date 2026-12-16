//! Fast scan of an NTFS volume by reading its Master File Table directly,
//! the way Everything does. Needs administrator rights (the volume is opened
//! as `\\.\C:`); callers fall back to walking folders when this fails.
//!
//! The MFT is one record (usually 1 KiB) per file. Each record has a
//! `$STANDARD_INFORMATION` attribute (times), one or more `$FILE_NAME`
//! attributes (name + parent record number) and a `$DATA` attribute (size).
//! The MFT itself is record 0 and may be fragmented, so its data runs are
//! decoded first and then read in large sequential chunks.

use std::fs::File;
use std::io;
use std::os::windows::fs::FileExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    FSCTL_GET_NTFS_VOLUME_DATA, FSCTL_QUERY_USN_JOURNAL, FSCTL_READ_USN_JOURNAL, NTFS_VOLUME_DATA_BUFFER,
    READ_USN_JOURNAL_DATA_V0, USN_JOURNAL_DATA_V0, USN_REASON_FILE_DELETE,
};

use crate::cache::{self, save_cache};
use crate::{EntryId, Index, NO_PARENT, ScanProgress, Volume};

const ROOT_RECORD: u64 = 5;
/// Records below this are NTFS metadata ($MFT, $LogFile, ...), except the root.
const FIRST_USER_RECORD: u64 = 24;
const CHUNK_BYTES: u64 = 8 << 20;

const ATTR_STANDARD_INFORMATION: u32 = 0x10;
const ATTR_FILE_NAME: u32 = 0x30;
const ATTR_DATA: u32 = 0x80;
const ATTR_END: u32 = 0xFFFF_FFFF;

const NAMESPACE_DOS: u8 = 2;

#[derive(Default, Clone)]
struct Record {
    in_use: bool,
    is_dir: bool,
    /// A `$FILE_NAME` was seen: the best one so far is
    /// `names[name..name + name_len]`, with `parent`.
    named: bool,
    name_is_dos: bool,
    name_len: u16,
    /// Where the name starts in the scan's buffer of names (one string for
    /// the whole drive instead of a million small ones).
    name: u32,
    parent: u64,
    size: u64,
    modified: i64,
}

fn le_u16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
fn le_u32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}
fn le_u64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

/// FILETIME (100 ns since 1601) to seconds since 1970.
fn filetime_to_unix(ft: u64) -> i64 {
    if ft == 0 { 0 } else { (ft / 10_000_000) as i64 - 11_644_473_600 }
}

/// Applies the update sequence array: the last two bytes of every sector
/// were swapped out on disk and must be put back. False if the record is torn.
fn apply_fixup(rec: &mut [u8], bytes_per_sector: usize) -> bool {
    if rec.len() < 48 || &rec[0..4] != b"FILE" {
        return false;
    }
    let usa_offset = le_u16(rec, 4) as usize;
    let usa_count = le_u16(rec, 6) as usize;
    if usa_count == 0 || usa_offset + usa_count * 2 > rec.len() {
        return false;
    }
    let usn = [rec[usa_offset], rec[usa_offset + 1]];
    for i in 1..usa_count {
        let end = i * bytes_per_sector;
        if end > rec.len() {
            break;
        }
        if rec[end - 2..end] != usn {
            return false;
        }
        rec[end - 2] = rec[usa_offset + i * 2];
        rec[end - 1] = rec[usa_offset + i * 2 + 1];
    }
    true
}

/// Decodes a non-resident attribute's run list into (byte offset, byte length) extents.
fn decode_runs(runs: &[u8], cluster: u64) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    let mut i = 0;
    let mut lcn: i64 = 0;
    while i < runs.len() && runs[i] != 0 {
        let header = runs[i];
        let len_size = (header & 0x0F) as usize;
        let off_size = (header >> 4) as usize;
        i += 1;
        if i + len_size + off_size > runs.len() {
            break;
        }
        let mut length: u64 = 0;
        for k in 0..len_size {
            length |= (runs[i + k] as u64) << (8 * k);
        }
        i += len_size;
        if off_size == 0 {
            // Sparse run: no clusters on disk (does not happen for $MFT).
            continue;
        }
        let mut delta: i64 = 0;
        for k in 0..off_size {
            delta |= (runs[i + k] as i64) << (8 * k);
        }
        // Sign-extend.
        let shift = 64 - 8 * off_size as u32;
        delta = (delta << shift) >> shift;
        i += off_size;
        lcn += delta;
        out.push((lcn as u64 * cluster, length * cluster));
    }
    out
}

/// Parses one fixed-up record into `records` (which may be its base record).
fn parse_record(rec: &[u8], number: u64, records: &mut [Record], names: &mut String) {
    let flags = le_u16(rec, 0x16);
    let base = le_u64(rec, 0x20) & 0x0000_FFFF_FFFF_FFFF;
    let target = if base != 0 { base } else { number } as usize;
    if target >= records.len() {
        return;
    }
    if base == 0 {
        records[target].in_use = flags & 0x01 != 0;
        records[target].is_dir = flags & 0x02 != 0;
    }

    let mut at = le_u16(rec, 0x14) as usize;
    while at + 16 <= rec.len() {
        let kind = le_u32(rec, at);
        if kind == ATTR_END {
            break;
        }
        let len = le_u32(rec, at + 4) as usize;
        if len < 16 || at + len > rec.len() {
            break;
        }
        let a = &rec[at..at + len];
        let non_resident = a[8] != 0;
        let attr_name_len = a[9];
        // A resident value's length and offset sit at 0x10..0x16: a damaged
        // attribute may be too short to hold them.
        let value = || -> Option<&[u8]> {
            let vlen = u32::from_le_bytes(a.get(0x10..0x14)?.try_into().ok()?) as usize;
            let voff = u16::from_le_bytes(a.get(0x14..0x16)?.try_into().ok()?) as usize;
            a.get(voff..voff.checked_add(vlen)?)
        };
        let r = &mut records[target];
        match kind {
            ATTR_STANDARD_INFORMATION if !non_resident => {
                if let Some(v) = value().filter(|v| v.len() >= 16) {
                    r.modified = filetime_to_unix(le_u64(v, 8));
                }
            }
            ATTR_FILE_NAME if !non_resident => {
                if let Some(v) = value().filter(|v| v.len() >= 0x42) {
                    let name_len = v[0x40] as usize;
                    let namespace = v[0x41];
                    let is_dos = namespace == NAMESPACE_DOS;
                    // Prefer a long name over the 8.3 DOS alias.
                    if (!r.named || (r.name_is_dos && !is_dos)) && v.len() >= 0x42 + name_len * 2 {
                        let units = (0..name_len).map(|k| le_u16(v, 0x42 + k * 2));
                        let start = names.len();
                        names.extend(char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)));
                        // At most 255 UTF-16 units: at most 765 bytes.
                        r.name = start as u32;
                        r.name_len = (names.len() - start) as u16;
                        r.named = true;
                        r.name_is_dos = is_dos;
                        r.parent = le_u64(v, 0) & 0x0000_FFFF_FFFF_FFFF;
                    }
                }
            }
            // Unnamed data stream = the file's contents.
            ATTR_DATA if attr_name_len == 0 => {
                if non_resident {
                    // Sizes are valid only in the extent that starts at VCN 0.
                    if a.len() >= 0x38 && le_u64(a, 0x10) == 0 {
                        r.size = le_u64(a, 0x30);
                    }
                } else if let Some(v) = value() {
                    r.size = v.len() as u64;
                }
            }
            _ => {}
        }
        at += len;
    }
}

/// Reads the MFT of the volume whose root is `root` (like `C:\`) into `index`.
pub(crate) fn scan_volume(root: &Path, index: &Arc<RwLock<Index>>, progress: &Arc<ScanProgress>) -> io::Result<()> {
    let root_str = root.to_string_lossy();
    let drive = root_str.trim_end_matches('\\');
    let volume = File::open(format!(r"\\.\{drive}"))?;
    // Note where the change journal is now, before reading the MFT, so
    // nothing that changes during the scan is missed.
    let journal = query_journal(&volume);

    let mut data = NTFS_VOLUME_DATA_BUFFER::default();
    let mut returned = 0u32;
    unsafe {
        DeviceIoControl(
            HANDLE(volume.as_raw_handle()),
            FSCTL_GET_NTFS_VOLUME_DATA,
            None,
            0,
            Some(&mut data as *mut _ as *mut _),
            size_of::<NTFS_VOLUME_DATA_BUFFER>() as u32,
            Some(&mut returned),
            None,
        )
    }
    .map_err(|e| io::Error::other(format!("not an NTFS volume: {e}")))?;

    let cluster = data.BytesPerCluster as u64;
    let record_size = data.BytesPerFileRecordSegment as usize;
    let sector = data.BytesPerSector as usize;
    let record_count = data.MftValidDataLength as u64 / record_size as u64;

    // Record 0 describes the MFT itself; its $DATA runs say where the rest is.
    let mft_start = data.MftStartLcn as u64 * cluster;
    let mut first = vec![0u8; record_size.max(sector)];
    volume.seek_read(&mut first, mft_start)?;
    let first = &mut first[..record_size];
    if !apply_fixup(first, sector) {
        return Err(io::Error::other("MFT record 0 is damaged"));
    }
    let mut extents = None;
    let mut at = le_u16(first, 0x14) as usize;
    while at + 16 <= first.len() {
        let kind = le_u32(first, at);
        let len = le_u32(first, at + 4) as usize;
        if kind == ATTR_END || len < 16 || at + len > first.len() {
            break;
        }
        if kind == ATTR_DATA && first[at + 8] != 0 {
            // The run list's offset is at 0x20 and must fall inside the attribute.
            let runs = (len >= 0x22)
                .then(|| at + le_u16(first, at + 0x20) as usize)
                .and_then(|runs_at| first.get(runs_at..at + len));
            extents = runs.map(|runs| decode_runs(runs, cluster));
            break;
        }
        at += len;
    }
    let extents = extents.ok_or_else(|| io::Error::other("MFT has no data runs"))?;

    // Read every record, extent by extent, in large chunks.
    let already = index.read().unwrap().live_len();
    let mut records = vec![Record::default(); record_count as usize];
    let mut names = String::new();
    let mut number: u64 = 0;
    let mut buf = vec![0u8; CHUNK_BYTES as usize];
    'extents: for (offset, length) in extents {
        let mut done = 0;
        while done < length {
            let want = (length - done).min(CHUNK_BYTES) as usize;
            let chunk = &mut buf[..want];
            volume.seek_read(chunk, offset + done)?;
            for rec in chunk.chunks_exact_mut(record_size) {
                if number >= record_count {
                    break 'extents;
                }
                if apply_fixup(rec, sector) {
                    parse_record(rec, number, &mut records, &mut names);
                }
                number += 1;
            }
            done += want as u64;
            progress.entries.store(already + number as usize, Ordering::Relaxed);
        }
    }

    // Keep records that are in use, named, and reach the root through
    // folders that are kept too (this drops NTFS metadata like $Extend).
    const UNKNOWN: u8 = 0;
    const KEEP: u8 = 1;
    const DROP: u8 = 2;
    let mut state = vec![UNKNOWN; records.len()];
    state[ROOT_RECORD as usize] = KEEP;
    let mut chain = Vec::new();
    for start in 0..records.len() {
        let mut cur = start;
        while state[cur] == UNKNOWN {
            let r = &records[cur];
            let parent = r.parent as usize;
            if !r.in_use || !r.named || (cur as u64) < FIRST_USER_RECORD || parent >= records.len() || parent == cur {
                state[cur] = DROP;
                break;
            }
            chain.push(cur);
            cur = parent;
        }
        let verdict = state[cur];
        for c in chain.drain(..) {
            state[c] = verdict;
        }
    }

    crate::log(&format!("index: {} MFT read ({} records)", drive, record_count));
    // Record number -> entry id, then push entries with parents resolved.
    let pushing = std::time::Instant::now();
    let mut idx = crate::write_index(index);
    let base = idx.entries.len() as EntryId;
    let mut ids = vec![NO_PARENT; records.len()];
    let mut next = base;
    for (n, s) in state.iter().enumerate() {
        if *s == KEEP {
            ids[n] = next;
            next += 1;
        }
    }
    // Exactly the room needed: growing by doubling would leave up to half unused.
    let name_bytes: usize =
        (0..records.len()).filter(|&n| state[n] == KEEP).map(|n| records[n].name_len as usize).sum();
    idx.entries.reserve_exact((next - base) as usize);
    idx.names.reserve_exact(name_bytes + root_str.len());
    for (n, r) in records.iter().enumerate() {
        if state[n] != KEEP {
            continue;
        }
        if n as u64 == ROOT_RECORD {
            idx.add(&root_str, NO_PARENT, true, 0, r.modified);
        } else {
            let name = &names[r.name as usize..r.name as usize + r.name_len as usize];
            idx.add(name, ids[r.parent as usize], r.is_dir, r.size, r.modified);
        }
    }
    drop(records);
    drop(names);
    progress.entries.store(idx.live_len(), Ordering::Relaxed);
    let letter = drive_letter(root);
    let (journal_id, next_usn) = journal.map_or((0, 0), |(id, _, next)| (id, next));
    let root_id = ids[ROOT_RECORD as usize];
    idx.volumes.push(Volume { letter, root: root_id, record_ids: ids, journal: (journal_id, next_usn) });
    let slot = idx.volumes.len() - 1;
    drop(idx);
    crate::log(&format!("index: {drive} entries added, write lock held {:?}", pushing.elapsed()));

    if journal.is_some() {
        spawn_watcher(volume, slot, index, progress)?;
    }
    Ok(())
}

/// `C` for `C:\`.
pub(crate) fn drive_letter(root: &Path) -> char {
    root.to_string_lossy().chars().next().unwrap_or('?').to_ascii_uppercase()
}

fn open_volume(letter: char) -> io::Result<File> {
    File::open(format!(r"\\.\{letter}:"))
}

fn spawn_watcher(
    volume: File,
    slot: usize,
    index: &Arc<RwLock<Index>>,
    progress: &Arc<ScanProgress>,
) -> io::Result<()> {
    let (index, progress) = (index.clone(), progress.clone());
    progress.live.store(true, Ordering::Relaxed);
    std::thread::Builder::new()
        .name("spotty-usn".into())
        .spawn(move || watch_journal(volume, slot, index, progress))?;
    Ok(())
}

/// Loads the saved index and keeps the drives in it whose change journal
/// still holds every change made since it was saved; the journal watchers
/// replay those. Returns the roots that still have to be scanned: drives
/// that are new, or whose saved copy is out of date (those are dropped from
/// the index). Drives in the saved copy that are not wanted any more (an
/// unplugged USB drive) are dropped too. None when there is no usable copy.
pub(crate) fn load_cached(
    roots: &[PathBuf],
    index: &Arc<RwLock<Index>>,
    progress: &Arc<ScanProgress>,
) -> Option<Vec<PathBuf>> {
    let path = cache::cache_path()?;
    let t = std::time::Instant::now();
    let mut loaded = match cache::load(&path) {
        Ok(loaded) => loaded,
        Err(err) => {
            eprintln!("saved index not used: {err}");
            return None;
        }
    };
    let wanted: Vec<char> = roots.iter().map(|r| drive_letter(r)).collect();
    let mut watch = Vec::new();
    let mut gone = Vec::new();
    for (slot, v) in loaded.volumes.iter_mut().enumerate() {
        let fresh = wanted.contains(&v.letter).then(|| open_volume(v.letter).ok()).flatten().and_then(|f| {
            let (id, first, next) = query_journal(&f)?;
            (id == v.journal.0 && v.journal.1 >= first && v.journal.1 <= next).then_some(f)
        });
        match fresh {
            Some(file) => watch.push((slot, file)),
            None => {
                gone.push(v.root);
                // Nothing points into the dropped entries any more.
                v.record_ids.clear();
                v.letter = '?';
            }
        }
    }
    crate::log(&format!("index: saved copy read in {:?}, {} drives fresh", t.elapsed(), watch.len()));
    if watch.is_empty() {
        return None;
    }
    loaded.delete_roots(&gone);
    let kept: Vec<char> = loaded.volumes.iter().map(|v| v.letter).collect();
    progress.entries.store(loaded.live_len(), Ordering::Relaxed);
    *crate::write_index(index) = loaded;
    for (slot, file) in watch {
        if spawn_watcher(file, slot, index, progress).is_err() {
            return None;
        }
    }
    Some(roots.iter().filter(|r| !kept.contains(&drive_letter(r))).cloned().collect())
}

// ---- Live changes: the USN change journal ---------------------------------

/// How often the index is saved while changes come in.
const SAVE_EVERY: std::time::Duration = std::time::Duration::from_secs(300);
const RECORD_MASK: u64 = 0x0000_FFFF_FFFF_FFFF;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;

/// The journal's id, its oldest kept change number and the next one, if
/// the volume keeps a journal.
fn query_journal(volume: &File) -> Option<(u64, i64, i64)> {
    let mut data = USN_JOURNAL_DATA_V0::default();
    let mut returned = 0u32;
    unsafe {
        DeviceIoControl(
            HANDLE(volume.as_raw_handle()),
            FSCTL_QUERY_USN_JOURNAL,
            None,
            0,
            Some(&mut data as *mut _ as *mut _),
            size_of::<USN_JOURNAL_DATA_V0>() as u32,
            Some(&mut returned),
            None,
        )
    }
    .ok()?;
    Some((data.UsnJournalID, data.FirstUsn, data.NextUsn))
}

/// One finished change to a file, as the journal reports it when the file is closed.
struct Change {
    record: u64,
    parent: u64,
    reason: u32,
    is_dir: bool,
    name: Box<str>,
}

/// What to do with a change once it is matched against the index.
enum Op {
    Delete { id: EntryId, record: u64 },
    Update { id: EntryId, rename: Option<(Box<str>, EntryId)>, stat: PathBuf },
    Create { record: u64, parent: EntryId, name: Box<str>, is_dir: bool, stat: PathBuf },
}

/// Follows the change journal forever, applying creates, deletes, renames
/// and size/time changes to the index. Stops if the journal is reset.
fn watch_journal(volume: File, slot: usize, index: Arc<RwLock<Index>>, progress: Arc<ScanProgress>) {
    let (journal_id, mut usn) = index.read().unwrap().volumes[slot].journal;
    // A rescan replaces the index: this watcher then belongs to nothing.
    let epoch = progress.epoch.load(Ordering::SeqCst);
    let current = || progress.epoch.load(Ordering::SeqCst) == epoch;
    let mut buf = vec![0u8; 256 * 1024];
    let mut last_save = std::time::Instant::now();
    let mut unsaved = false;
    loop {
        if !current() || index.read().unwrap().volumes.get(slot).is_none_or(|v| v.journal.0 == 0) {
            return;
        }
        if unsaved && last_save.elapsed() >= SAVE_EVERY {
            save_cache(&index);
            last_save = std::time::Instant::now();
            unsaved = false;
        }
        let request = READ_USN_JOURNAL_DATA_V0 {
            StartUsn: usn,
            ReasonMask: u32::MAX,
            // One record per file when it is closed, with all its reasons combined.
            ReturnOnlyOnClose: 1,
            Timeout: 0,
            // Block until there is something to read.
            BytesToWaitFor: 1,
            UsnJournalID: journal_id,
        };
        let mut returned = 0u32;
        let read = unsafe {
            DeviceIoControl(
                HANDLE(volume.as_raw_handle()),
                FSCTL_READ_USN_JOURNAL,
                Some(&request as *const _ as *const _),
                size_of::<READ_USN_JOURNAL_DATA_V0>() as u32,
                Some(buf.as_mut_ptr() as *mut _),
                buf.len() as u32,
                Some(&mut returned),
                None,
            )
        };
        if let Err(err) = read {
            eprintln!("change journal stopped: {err}");
            break;
        }
        let returned = returned as usize;
        if returned < 8 {
            continue;
        }
        usn = i64::from_le_bytes(buf[0..8].try_into().unwrap());
        let changes = parse_usn_records(&buf[8..returned]);
        unsaved = true;
        if !current() {
            return;
        }
        if changes.is_empty() {
            if let Some(v) = crate::write_index(&index).volumes.get_mut(slot) {
                v.journal.1 = usn;
            }
        } else {
            apply_changes(&changes, usn, &index, slot);
            if index.read().unwrap().ranks_stale() {
                crate::rebuild_ranks(&index);
            }
            progress.entries.store(index.read().unwrap().live_len(), Ordering::Relaxed);
            progress.generation.fetch_add(1, Ordering::Release);
        }
        // Let bursts of changes collect into one batch; no pause while
        // catching up on a full buffer.
        if returned < buf.len() / 2 {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
    // A drive is no longer followed: offer a fresh scan. Not for a drive
    // that was taken out (see `crate::drop_drives`): nothing is missed.
    let taken_out = index.read().unwrap().volumes.get(slot).is_none_or(|v| v.journal.0 == 0);
    if current() && !taken_out {
        progress.live.store(false, Ordering::Relaxed);
    }
}

/// Parses USN_RECORD_V2 entries.
fn parse_usn_records(mut b: &[u8]) -> Vec<Change> {
    let mut out = Vec::new();
    while b.len() >= 60 {
        let len = le_u32(b, 0) as usize;
        if len < 60 || len > b.len() {
            break;
        }
        let r = &b[..len];
        if le_u16(r, 4) == 2 {
            let name_len = le_u16(r, 56) as usize;
            let name_off = le_u16(r, 58) as usize;
            if name_off + name_len <= len {
                let units: Vec<u16> = (0..name_len / 2).map(|k| le_u16(r, name_off + k * 2)).collect();
                out.push(Change {
                    record: le_u64(r, 8) & RECORD_MASK,
                    parent: le_u64(r, 16) & RECORD_MASK,
                    reason: le_u32(r, 40),
                    is_dir: le_u32(r, 52) & FILE_ATTRIBUTE_DIRECTORY != 0,
                    name: String::from_utf16_lossy(&units).into_boxed_str(),
                });
            }
        }
        b = &b[len..];
    }
    out
}

fn apply_changes(changes: &[Change], usn: i64, index: &RwLock<Index>, slot: usize) {
    // Each run is matched against the index as it was before the run, so a
    // run must not touch a record twice (a file deleted and its record
    // reused at once) nor put something in a folder made earlier in it.
    let mut rest = changes;
    while !rest.is_empty() {
        let mut seen = std::collections::HashSet::new();
        let end = rest.iter().position(|c| seen.contains(&c.parent) || !seen.insert(c.record)).unwrap_or(rest.len());
        apply_run(&rest[..end], usn, index, slot);
        rest = &rest[end..];
    }
}

fn apply_run(changes: &[Change], usn: i64, index: &RwLock<Index>, slot: usize) {
    // 1. Match changes against the index (read lock).
    let ops: Vec<Op> = {
        let idx = index.read().unwrap();
        if slot >= idx.volumes.len() {
            return;
        }
        let id_of = |record: u64| {
            idx.volumes[slot]
                .record_ids
                .get(record as usize)
                .copied()
                .filter(|&id| id != NO_PARENT && !idx.entries[id as usize].deleted())
        };
        changes
            .iter()
            .filter_map(|c| {
                let existing = id_of(c.record);
                if c.reason & USN_REASON_FILE_DELETE != 0 {
                    return existing.map(|id| Op::Delete { id, record: c.record });
                }
                // Changes under folders we do not index (NTFS metadata) are ignored.
                let parent = id_of(c.parent)?;
                let stat = idx.path(parent).join(&*c.name);
                Some(match existing {
                    Some(id) => {
                        let e = &idx.entries[id as usize];
                        // A drive root changes too (its record is its own
                        // parent): it never moves. Nor does a folder into
                        // itself, which would make the parents a loop.
                        let moved = e.parent != NO_PARENT
                            && (e.parent != parent || idx.name(id) != &*c.name)
                            && !idx.within(parent, id);
                        Op::Update { id, rename: moved.then(|| (c.name.clone(), parent)), stat }
                    }
                    None => Op::Create { record: c.record, parent, name: c.name.clone(), is_dir: c.is_dir, stat },
                })
            })
            .collect()
    };

    // 2. Read sizes and times from disk (no lock held).
    let meta = |path: &Path| -> (u64, i64) {
        std::fs::symlink_metadata(path)
            .map(|md| {
                let modified = md
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs() as i64);
                (md.len(), modified)
            })
            .unwrap_or((0, 0))
    };
    let metas: Vec<(u64, i64)> = ops
        .iter()
        .map(|op| match op {
            Op::Update { stat, .. } | Op::Create { stat, .. } => meta(stat),
            Op::Delete { .. } => (0, 0),
        })
        .collect();

    // 3. Apply (write lock).
    let mut idx = crate::write_index(index);
    // The index was replaced while the disk was read (a rescan).
    if slot >= idx.volumes.len() {
        return;
    }
    idx.volumes[slot].journal.1 = usn;
    for (op, (size, modified)) in ops.into_iter().zip(metas) {
        match op {
            Op::Delete { id, record } => {
                idx.mark_deleted(id);
                idx.note_changed(id);
                // Gone with its drive, if that was taken out meanwhile.
                if let Some(r) = idx.volumes[slot].record_ids.get_mut(record as usize) {
                    *r = NO_PARENT;
                }
            }
            Op::Update { id, rename, .. } => {
                if let Some((name, parent)) = rename {
                    idx.rename(id, &name, parent);
                }
                idx.set_meta(id, size, modified);
                idx.note_changed(id);
            }
            Op::Create { record, parent, name, is_dir, .. } => {
                let size = if is_dir { 0 } else { size };
                let id = idx.push(&name, parent, is_dir, size, modified);
                idx.note_changed(id);
                let ids = &mut idx.volumes[slot].record_ids;
                let at = record as usize;
                if at >= ids.len() {
                    crate::reserve_some(ids, at + 1 - ids.len());
                    ids.resize(at + 1, NO_PARENT);
                }
                ids[at] = id;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, RwLock};
    use std::time::{Duration, Instant};

    use windows::Win32::System::Ioctl::USN_REASON_FILE_CREATE;

    use super::{Change, USN_REASON_FILE_DELETE, apply_changes};
    use crate::{Index, NO_PARENT, ScanProgress, SortKey, Volume, cache};

    fn change(record: u64, parent: u64, reason: u32, is_dir: bool, name: &str) -> Change {
        Change { record, parent, reason, is_dir, name: name.into() }
    }

    /// Changes read in one go are applied in order, even when a record is
    /// deleted and reused at once, or a file lands in a folder just made.
    #[test]
    fn one_batch_in_order() {
        let mut idx = Index::default();
        let root = idx.add(r"Q:\", NO_PARENT, true, 0, 0);
        let temp = idx.add("Temp", root, true, 0, 0);
        idx.add("old.bin", temp, false, 0, 0);
        let mut record_ids = vec![NO_PARENT; 300];
        record_ids[5] = root;
        record_ids[100] = temp;
        record_ids[200] = 2;
        idx.volumes.push(Volume { letter: 'Q', root, record_ids, journal: (1, 0) });
        let index = RwLock::new(idx);
        let created = USN_REASON_FILE_CREATE;
        apply_changes(
            &[
                change(200, 100, USN_REASON_FILE_DELETE, false, "old.bin"),
                change(200, 100, created, false, "new.txt"),
                change(250, 100, created, true, "made"),
                change(251, 250, created, false, "inside.txt"),
            ],
            1,
            &index,
            0,
        );
        let idx = index.read().unwrap();
        assert!(idx.search("old.bin").is_empty());
        assert_eq!(idx.search("new.txt").len(), 1);
        let inside = idx.search("inside.txt");
        assert_eq!(inside.len(), 1);
        assert_eq!(idx.path(inside[0]), std::path::Path::new(r"Q:\Temp\made\inside.txt"));
    }

    /// A damaged record whose attributes are too short to hold a value's
    /// length and offset is skipped, not read past its end.
    #[test]
    fn short_attribute() {
        for kind in [super::ATTR_STANDARD_INFORMATION, super::ATTR_FILE_NAME, super::ATTR_DATA] {
            let mut rec = vec![0u8; 1024];
            rec[0x14..0x16].copy_from_slice(&0x38u16.to_le_bytes());
            rec[0x16] = 1; // in use
            rec[0x38..0x3C].copy_from_slice(&kind.to_le_bytes());
            rec[0x3C..0x40].copy_from_slice(&16u32.to_le_bytes());
            // The attribute ends at the record's end, so nothing follows it.
            let rec = &rec[..0x48];
            let mut records = vec![super::Record::default(); 64];
            let mut names = String::new();
            super::parse_record(rec, 30, &mut records, &mut names);
            assert!(!records[30].named);
        }
    }

    /// The figures in the README, on this machine's system drive. Needs an
    /// administrator prompt (the MFT and the change journal):
    /// `cargo test --release -p spotty-index whole_drive -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn whole_drive() {
        let (roots, _) = crate::default_roots();
        let root = &roots[0];
        let index = Arc::new(RwLock::new(Index::default()));
        let progress = Arc::new(ScanProgress::default());
        let t = Instant::now();
        super::scan_volume(root, &index, &progress).expect("reading the MFT needs administrator rights");
        println!("MFT: {:?}, {} entries", t.elapsed(), index.read().unwrap().len());
        let t = Instant::now();
        crate::rebuild_ranks(&index);
        println!("ranks: {:?}", t.elapsed());
        println!("{}", index.read().unwrap().memory_report());
        {
            let idx = index.read().unwrap();
            for q in ["", "report", "dog발", "*.dll", "ext:pdf", "size:>1gb", "pdf | hwp", "path:windows type:folder"]
            {
                let t = Instant::now();
                let mut hits = idx.search(q);
                let found = t.elapsed();
                let t = Instant::now();
                idx.sort(&mut hits, SortKey::Size, true);
                println!("search {q:?}: {found:?}, {} hits, sorted by size in {:?}", hits.len(), t.elapsed());
            }
        }
        let file = std::env::temp_dir().join("spotty-whole-drive.bin");
        let t = Instant::now();
        cache::save(&index.read().unwrap(), &file).unwrap();
        println!("save: {:?} ({} MB)", t.elapsed(), fs::metadata(&file).unwrap().len() >> 20);
        let t = Instant::now();
        let loaded = cache::load(&file).unwrap();
        println!("load: {:?} ({} entries)", t.elapsed(), loaded.len());
        fs::remove_file(&file).ok();

        // A new file showing up through the change journal.
        let name = format!("spotty-live-{}.txt", std::process::id());
        let path = std::env::temp_dir().join(&name);
        let t = Instant::now();
        fs::write(&path, "x").unwrap();
        while index.read().unwrap().search(&name).is_empty() {
            assert!(t.elapsed() < Duration::from_secs(10), "the new file never showed up");
            std::thread::sleep(Duration::from_millis(5));
        }
        println!("new file found: {:?}", t.elapsed());
        fs::remove_file(&path).ok();
        progress.epoch.fetch_add(1, Ordering::SeqCst);

        // Without administrator rights: folders read one by one.
        let walked = RwLock::new(Index::default());
        let t = Instant::now();
        crate::walk::scan_root(root, &[], &walked, &ScanProgress::default());
        println!("folder walk: {:?}, {} entries", t.elapsed(), walked.read().unwrap().len());
    }
}
