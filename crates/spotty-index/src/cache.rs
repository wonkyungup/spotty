//! The index saved to disk, so the next start shows results at once instead
//! of reading the MFT again (what Everything does with Everything.db).
//!
//! One file for every NTFS drive, each saved with the change journal
//! position it matches. On load, each journal replays whatever changed while
//! Spotty was closed. A drive whose journal was reset or has dropped those
//! changes is left out and scanned again; the others are used as saved.
//! Drives that are not followed through a journal (FAT, exFAT, folders
//! walked without administrator rights) are not saved.
//!
//! On macOS the whole disk is saved the same way, with the FSEvents event
//! id it matches instead of a journal position (see [`crate::macos`]).
//! Only the part that describes the drives differs between the two.
//!
//! Deleted entries are left out when saving and ids renumbered; the sort
//! orders are saved with them, so nothing has to be rebuilt on load.

use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};

use crate::ranks::{Ranks, UNRANKED};
use crate::{DIR, Entry, EntryId, Index, NO_PARENT, Volume, name_flags};

const MAGIC: &[u8; 4] = b"SPTY";
/// 3: names saved together, ahead of the entries.
#[cfg(windows)]
const VERSION: u32 = 3;
/// macOS 4: sizes are the space taken on disk, no longer the length.
/// 5: names composed (NFC), as they are typed.
#[cfg(target_os = "macos")]
const VERSION: u32 = 5;
/// What one entry takes in the file: flags, name length, parent, size, time.
const ENTRY_BYTES: u64 = 1 + 2 + 4 + 8 + 4;

/// `%LOCALAPPDATA%\Spotty\index.bin`.
#[cfg(windows)]
pub(crate) fn cache_path() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join("Spotty").join("index.bin"))
}

/// `~/Library/Application Support/Spotty/index.bin`.
#[cfg(target_os = "macos")]
pub(crate) fn cache_path() -> Option<PathBuf> {
    let base = std::env::var_os("HOME")?;
    Some(PathBuf::from(base).join("Library/Application Support/Spotty/index.bin"))
}

/// One save at a time: every drive's watcher saves now and then.
static SAVING: Mutex<()> = Mutex::new(());

/// Saves the index; failures only cost a slower start.
pub(crate) fn save_cache(index: &RwLock<Index>) {
    let _one = SAVING.lock().unwrap_or_else(|e| e.into_inner());
    let Some(path) = cache_path() else { return };
    let t = std::time::Instant::now();
    let idx = index.read().unwrap();
    if let Err(err) = save(&idx, &path) {
        crate::log(&format!("index: could not save: {err}"));
    }
    crate::log(&format!("index: saved in {:?} (read lock held)", t.elapsed()));
}

/// Whether a drive is followed live, so that its saved copy can be brought
/// up to date on the next start.
#[cfg(windows)]
fn followed(v: &Volume) -> bool {
    v.journal.0 != 0 && !v.record_ids.is_empty()
}

#[cfg(target_os = "macos")]
fn followed(v: &Volume) -> bool {
    v.event_id != 0
}

#[cfg(windows)]
fn write_volume(w: &mut impl Write, v: &Volume, map: impl Fn(EntryId) -> EntryId) -> io::Result<()> {
    w.write_all(&(v.letter as u32).to_le_bytes())?;
    w.write_all(&map(v.root).to_le_bytes())?;
    w.write_all(&v.journal.0.to_le_bytes())?;
    w.write_all(&v.journal.1.to_le_bytes())?;
    w.write_all(&(v.record_ids.len() as u32).to_le_bytes())?;
    for &id in &v.record_ids {
        w.write_all(&map(id).to_le_bytes())?;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn write_volume(w: &mut impl Write, v: &Volume, map: impl Fn(EntryId) -> EntryId) -> io::Result<()> {
    w.write_all(&map(v.root).to_le_bytes())?;
    w.write_all(&v.history)?;
    w.write_all(&v.event_id.to_le_bytes())?;
    write_str(w, &v.system)
}

#[cfg(windows)]
fn read_volume(r: &mut Reader) -> io::Result<Volume> {
    let letter = char::from_u32(r.u32()?).ok_or_else(bad)?;
    let root = r.u32()?;
    let journal = (r.u64()?, r.u64()? as i64);
    let record_ids = r.u32s()?;
    Ok(Volume { letter, root, record_ids, journal })
}

#[cfg(target_os = "macos")]
fn read_volume(r: &mut Reader) -> io::Result<Volume> {
    let root = r.u32()?;
    let history = r.array::<16>()?;
    let event_id = r.u64()?;
    let system = r.string()?.into();
    Ok(Volume { root, history, event_id, system })
}

pub(crate) fn save(idx: &Index, path: &Path) -> io::Result<()> {
    let n = idx.entries.len();
    // Keep live entries whose folders are all live too, on drives whose
    // journal is followed.
    let mut keep: Vec<bool> = idx.entries.iter().map(|e| !e.deleted()).collect();
    let saved_roots: Vec<EntryId> = idx.volumes.iter().filter(|v| followed(v)).map(|v| v.root).collect();
    for (i, e) in idx.entries.iter().enumerate() {
        if e.parent == NO_PARENT && !saved_roots.contains(&(i as EntryId)) {
            keep[i] = false;
        }
    }
    loop {
        let mut changed = false;
        for i in 0..n {
            let p = idx.entries[i].parent;
            if keep[i] && p != NO_PARENT && !keep[p as usize] {
                keep[i] = false;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let mut new_id = vec![NO_PARENT; n];
    let mut next = 0;
    for i in 0..n {
        if keep[i] {
            new_id[i] = next;
            next += 1;
        }
    }
    let map = |id: EntryId| if id == NO_PARENT { NO_PARENT } else { new_id[id as usize] };

    fs::create_dir_all(path.parent().unwrap())?;
    let tmp = path.with_extension("tmp");
    let mut w = BufWriter::with_capacity(1 << 20, File::create(&tmp)?);
    w.write_all(MAGIC)?;
    w.write_all(&VERSION.to_le_bytes())?;

    w.write_all(&next.to_le_bytes())?;
    // Every name, one after another, then what each entry holds.
    let kept = || idx.entries.iter().enumerate().filter(|(i, _)| keep[*i]).map(|(_, e)| e);
    let names_len: u64 = kept().map(|e| e.name_len as u64).sum();
    w.write_all(&names_len.to_le_bytes())?;
    for e in kept() {
        w.write_all(idx.name_of(e).as_bytes())?;
    }
    for e in kept() {
        w.write_all(&[e.flags & DIR])?;
        w.write_all(&e.name_len.to_le_bytes())?;
        w.write_all(&map(e.parent).to_le_bytes())?;
        w.write_all(&e.size.to_le_bytes())?;
        w.write_all(&e.modified.to_le_bytes())?;
    }

    let volumes: Vec<&Volume> =
        idx.volumes.iter().filter(|v| saved_roots.contains(&v.root) && keep[v.root as usize]).collect();
    w.write_all(&(volumes.len() as u32).to_le_bytes())?;
    for v in volumes {
        write_volume(&mut w, v, map)?;
    }

    // Sort orders, renumbered. Entries renamed since the last build stay
    // unranked and are left out of the name order.
    let r = &idx.ranks;
    let by_name: Vec<EntryId> = r
        .by_name
        .iter()
        .filter(|&&id| {
            let i = id as usize;
            i < n && keep[i] && r.name.get(i).is_some_and(|&x| x != UNRANKED)
        })
        .map(|&id| new_id[id as usize])
        .collect();
    let mut name = vec![UNRANKED; next as usize];
    for (rank, &id) in by_name.iter().enumerate() {
        name[id as usize] = rank as u32;
    }
    let mut folder = vec![UNRANKED; next as usize];
    for i in 0..n.min(r.folder.len()) {
        if keep[i] {
            folder[new_id[i] as usize] = r.folder[i];
        }
    }
    write_u32s(&mut w, &by_name)?;
    write_u32s(&mut w, &folder)?;
    w.write_all(&(r.exts.len() as u32).to_le_bytes())?;
    for ext in &r.exts {
        write_str(&mut w, ext)?;
    }
    let stale = name.iter().filter(|&&x| x == UNRANKED).count() as u32;
    w.write_all(&stale.to_le_bytes())?;
    w.write_all(MAGIC)?;
    w.into_inner().map_err(|e| e.into_error())?.sync_all()?;
    fs::rename(&tmp, path)?;
    // Version 1 kept one file per drive (index-C.bin): no longer read.
    #[cfg(windows)]
    if let Ok(dir) = fs::read_dir(path.parent().unwrap()) {
        for f in dir.flatten() {
            let name = f.file_name().to_string_lossy().into_owned();
            let b = name.as_bytes();
            if b.len() == 11 && name.starts_with("index-") && name.ends_with(".bin") && b[6].is_ascii_alphabetic() {
                let _ = fs::remove_file(f.path());
            }
        }
    }
    Ok(())
}

/// Reads a cache into a fresh index (ranks included).
pub(crate) fn load(path: &Path) -> io::Result<Index> {
    // Read as it goes, not whole: the file is tens of MB, and only the
    // index it turns into is kept.
    let file = File::open(path)?;
    let file_len = file.metadata()?.len();
    let mut r = Reader(io::BufReader::with_capacity(1 << 20, file));
    if &r.array::<4>()? != MAGIC || r.u32()? != VERSION {
        return Err(bad());
    }

    let count = r.u32()? as usize;
    // Every entry takes ENTRY_BYTES in the file: a damaged count that the
    // file cannot hold must not reserve gigabytes (failing that aborts).
    if count as u64 > file_len / ENTRY_BYTES {
        return Err(bad());
    }
    let names_len = usize::try_from(r.u64()?).ok().filter(|&n| n <= u32::MAX as usize).ok_or_else(bad)?;
    let names = String::from_utf8(r.bytes(names_len)?).map_err(|_| bad())?;
    let mut entries = Vec::with_capacity(count);
    let mut start = 0;
    for _ in 0..count {
        let is_dir = r.array::<1>()?[0] & DIR != 0;
        let name_len = r.u16()?;
        let end = start + name_len as usize;
        // Also checks that the name ends between characters.
        let name = names.get(start..end).ok_or_else(bad)?;
        let parent = r.u32()?;
        if parent != NO_PARENT && parent as usize >= count {
            return Err(bad());
        }
        let size = r.u64()?;
        entries.push(Entry {
            size: if is_dir { 0 } else { size },
            name: start as u32,
            parent,
            modified: r.u32()?,
            name_len,
            flags: name_flags(name) | if is_dir { DIR } else { 0 },
        });
        start = end;
    }
    if start != names.len() {
        return Err(bad());
    }
    let mut volumes = Vec::new();
    for _ in 0..r.u32()? {
        let v = read_volume(&mut r)?;
        if v.root as usize >= count {
            return Err(bad());
        }
        // A root that has a parent: saved by a version that could move a
        // drive root into itself. Read the drive again.
        if entries[v.root as usize].parent != NO_PARENT {
            return Err(bad());
        }
        volumes.push(v);
    }

    let by_name = r.u32s()?;
    let folder = r.u32s()?;
    if folder.len() != count || by_name.iter().any(|&id| id as usize >= count) {
        return Err(bad());
    }
    let mut name = vec![UNRANKED; count];
    for (rank, &id) in by_name.iter().enumerate() {
        name[id as usize] = rank as u32;
    }
    let exts = (0..r.u32()?).map(|_| r.string()).collect::<io::Result<Vec<_>>>()?;
    let stale = r.u32()? as usize;
    if &r.array::<4>()? != MAGIC {
        return Err(bad());
    }

    let index = Index {
        entries,
        names,
        deleted: 0,
        ranks: Ranks { name, by_name, folder, exts, stale },
        volumes,
        changes: Vec::new(),
        change_seq: 0,
    };
    Ok(index)
}

fn bad() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "index cache is damaged or from another version")
}

fn write_str(w: &mut impl Write, s: &str) -> io::Result<()> {
    w.write_all(&(s.len() as u16).to_le_bytes())?;
    w.write_all(s.as_bytes())
}

fn write_u32s(w: &mut impl Write, v: &[u32]) -> io::Result<()> {
    w.write_all(&(v.len() as u32).to_le_bytes())?;
    for x in v {
        w.write_all(&x.to_le_bytes())?;
    }
    Ok(())
}

/// Reads the saved index from a buffered file; a file that ends early is damaged.
struct Reader(io::BufReader<File>);

impl Reader {
    fn array<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        let mut b = [0u8; N];
        self.0.read_exact(&mut b).map_err(|_| bad())?;
        Ok(b)
    }
    fn bytes(&mut self, n: usize) -> io::Result<Vec<u8>> {
        let mut v = Vec::new();
        // Grown as it is read, so a damaged length cannot ask for too much.
        (&mut self.0).take(n as u64).read_to_end(&mut v)?;
        if v.len() != n {
            return Err(bad());
        }
        Ok(v)
    }
    fn u16(&mut self) -> io::Result<u16> {
        Ok(u16::from_le_bytes(self.array()?))
    }
    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_le_bytes(self.array()?))
    }
    fn string(&mut self) -> io::Result<Box<str>> {
        let len = self.u16()? as usize;
        String::from_utf8(self.bytes(len)?).map(Into::into).map_err(|_| bad())
    }
    fn u32s(&mut self) -> io::Result<Vec<u32>> {
        let len = self.u32()? as usize;
        let mut out = Vec::new();
        let mut chunk = [0u8; 4096];
        let mut left = len;
        while left > 0 {
            let n = left.min(chunk.len() / 4);
            self.0.read_exact(&mut chunk[..n * 4]).map_err(|_| bad())?;
            out.extend(chunk[..n * 4].as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)));
            left -= n;
        }
        Ok(out)
    }
}
