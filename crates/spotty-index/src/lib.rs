//! Spotty's in-memory file name index.
//!
//! Every file and folder under the scanned roots is one 24-byte [`Entry`]:
//! where its name is in one string holding every name, the id of its parent
//! (so a path is stored once per folder instead of once per file), its size
//! and its modification time. No lowercase copies are kept: case is ignored
//! while comparing (byte by byte for ASCII names). Search is a
//! case-insensitive substring match on names, with filters for extensions,
//! paths and excluded words (see [`query`]), run in parallel.

use std::borrow::Cow;
use std::cell::RefCell;
#[cfg(windows)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock, RwLockWriteGuard, TryLockError};

#[cfg(any(windows, target_os = "macos"))]
mod cache;
mod live;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod ntfs;
mod query;
mod walk;
pub use query::is_filter;
mod ranks;

use ranks::Ranks;

static LOGGER: std::sync::OnceLock<fn(&str)> = std::sync::OnceLock::new();

/// Where the index reports what it is doing (the app's log file).
pub fn set_logger(f: fn(&str)) {
    let _ = LOGGER.set(f);
}

pub(crate) fn log(msg: &str) {
    if let Some(f) = LOGGER.get() {
        f(msg);
    }
}

/// Index of an entry in [`Index`].
pub type EntryId = u32;

const NO_PARENT: EntryId = EntryId::MAX;

const DIR: u8 = 1;
/// Removed from disk after the scan; kept so ids stay stable.
const DELETED: u8 = 2;
/// The name is lowercase already: searched as it is.
const LOWER: u8 = 4;
/// The name is ASCII: case is ignored byte by byte.
const ASCII: u8 = 8;

/// One file or folder, in 24 bytes; its name is in [`Index::names`].
#[derive(Debug, Clone, Copy)]
struct Entry {
    /// Bytes; 0 for folders.
    size: u64,
    /// Where the name starts in [`Index::names`].
    name: u32,
    parent: EntryId,
    /// Seconds since the Unix epoch; 0 when unknown.
    modified: u32,
    name_len: u16,
    /// [`DIR`], [`DELETED`], [`LOWER`], [`ASCII`].
    flags: u8,
}

impl Entry {
    fn is_dir(&self) -> bool {
        self.flags & DIR != 0
    }

    fn deleted(&self) -> bool {
        self.flags & DELETED != 0
    }
}

/// [`LOWER`] and [`ASCII`], as they apply to a name.
fn name_flags(name: &str) -> u8 {
    if name.is_ascii() {
        ASCII | if name.bytes().any(|b| b.is_ascii_uppercase()) { 0 } else { LOWER }
    } else {
        let lower = name.chars().all(|c| {
            let mut l = c.to_lowercase();
            l.next() == Some(c) && l.next().is_none()
        });
        if lower { LOWER } else { 0 }
    }
}

/// Times are kept as unsigned seconds: before 1970 or after 2106 is unknown.
fn stored_time(t: i64) -> u32 {
    u32::try_from(t).unwrap_or(0)
}

/// Lowercased one character at a time, the way names are compared.
fn lowercase(s: &str) -> String {
    s.chars().flat_map(char::to_lowercase).collect()
}

/// Whether `hay` holds `needle` (lowercase ASCII), ignoring case.
fn contains_ignore_ascii_case(hay: &[u8], needle: &[u8]) -> bool {
    let Some((&first, rest)) = needle.split_first() else { return true };
    if needle.len() > hay.len() {
        return false;
    }
    let upper = first.to_ascii_uppercase();
    (0..=hay.len() - needle.len()).any(|i| {
        let c = hay[i];
        (c == first || c == upper) && hay[i + 1..i + needle.len()].eq_ignore_ascii_case(rest)
    })
}

/// Makes room for `more` items, growing by a sixteenth instead of doubling.
/// A full index is tens of MB held exactly: doubling it for the first file
/// the change journal adds would leave as much again unused.
fn reserve_some<T>(v: &mut Vec<T>, more: usize) {
    if v.capacity() - v.len() < more {
        v.reserve_exact(more.max(v.len() / 16).max(1024));
    }
}

thread_local! {
    /// Room to lowercase a non-ASCII name in while searching.
    static LOWERED: RefCell<String> = const { RefCell::new(String::new()) };
}

/// What to order search results by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    Name,
    Path,
    Modified,
    Kind,
    Size,
}

/// All entries seen so far. Roots are stored with their full path as the name.
#[derive(Debug, Default)]
pub struct Index {
    entries: Vec<Entry>,
    /// Every name, one after another. A rename adds the new name at the end
    /// and leaves the old one unused until the index is saved and loaded.
    names: String,
    deleted: usize,
    /// Precomputed sort orders.
    ranks: Ranks,
    /// Entries the change journal touched, newest last: the last
    /// `changes.len()` of `change_seq` changes (see [`Index::update_results`]).
    changes: Vec<EntryId>,
    change_seq: u64,
    /// The NTFS drives read through their MFT, whose change journals are
    /// followed (Windows); the disk whose FSEvents history is followed (macOS).
    #[cfg(any(windows, target_os = "macos"))]
    volumes: Vec<Volume>,
}

/// One NTFS drive in the index.
#[cfg(windows)]
#[derive(Debug, Default)]
pub(crate) struct Volume {
    /// Drive letter, uppercase.
    pub(crate) letter: char,
    /// The drive's root entry.
    pub(crate) root: EntryId,
    /// NTFS record number -> entry id, for applying USN journal changes.
    pub(crate) record_ids: Vec<EntryId>,
    /// Change journal id and the position the index is in step with.
    pub(crate) journal: (u64, i64),
}

/// The whole disk (`/`), saved with where its FSEvents history was.
#[cfg(target_os = "macos")]
#[derive(Debug, Default)]
pub(crate) struct Volume {
    /// The `/` entry.
    pub(crate) root: EntryId,
    /// Which event history `event_id` belongs to.
    pub(crate) history: [u8; 16],
    /// The last event the index is in step with.
    pub(crate) event_id: u64,
    /// The macOS build the index was made on.
    pub(crate) system: String,
}

impl Index {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Entries that still exist (roots included).
    pub fn live_len(&self) -> usize {
        self.entries.len() - self.deleted
    }

    /// Adds an entry found by a scan (which builds the sort orders after).
    fn add(&mut self, name: &str, parent: EntryId, is_dir: bool, size: u64, modified: i64) -> EntryId {
        let (start, name_len, flags) = self.store_name(name);
        reserve_some(&mut self.entries, 1);
        self.entries.push(Entry {
            size: if is_dir { 0 } else { size },
            name: start,
            parent,
            modified: stored_time(modified),
            name_len,
            flags: flags | if is_dir { DIR } else { 0 },
        });
        (self.entries.len() - 1) as EntryId
    }

    /// Adds an entry after the sort orders were built.
    fn push(&mut self, name: &str, parent: EntryId, is_dir: bool, size: u64, modified: i64) -> EntryId {
        let id = self.add(name, parent, is_dir, size, modified);
        self.ranks.note_added();
        id
    }

    /// Appends a name to [`Self::names`]: where it starts, its length, its flags.
    fn store_name(&mut self, name: &str) -> (u32, u16, u8) {
        let mut len = name.len().min(u16::MAX as usize);
        while !name.is_char_boundary(len) {
            len -= 1;
        }
        let name = &name[..len];
        let start = self.names.len() as u32;
        if self.names.capacity() - self.names.len() < len {
            self.names.reserve_exact(len.max(self.names.len() / 16).max(64 * 1024));
        }
        self.names.push_str(name);
        (start, len as u16, name_flags(name))
    }

    /// What the index holds, in MB, for the log.
    pub fn memory_report(&self) -> String {
        let mb = |b: usize| b as f64 / 1048576.0;
        let r = &self.ranks;
        #[cfg(windows)]
        let records: usize = self.volumes.iter().map(|v| v.record_ids.capacity() * 4).sum();
        #[cfg(not(windows))]
        let records = 0;
        format!(
            "entries {:.1} MB ({} of {}), names {:.1} MB ({} used), ranks {:.1} MB, record ids {:.1} MB",
            mb(self.entries.capacity() * std::mem::size_of::<Entry>()),
            self.entries.len(),
            self.entries.capacity(),
            mb(self.names.capacity()),
            self.names.len(),
            mb((r.name.capacity() + r.by_name.capacity() + r.folder.capacity()) * 4),
            mb(records),
        )
    }

    /// Counts changes so far; results remember it to be updated later.
    pub fn change_seq(&self) -> u64 {
        self.change_seq
    }

    /// Notes an entry added, deleted, renamed or resized after the scan.
    fn note_changed(&mut self, id: EntryId) {
        const KEEP: usize = 100_000;
        if self.changes.len() >= KEEP {
            self.changes.drain(..KEEP / 2);
        }
        self.changes.push(id);
        self.change_seq += 1;
    }

    /// Entries were added without being noted (a drive scanned while the
    /// saved ones were shown): results from before must be searched again.
    fn forget_changes(&mut self) {
        self.changes.clear();
        self.change_seq += 1;
    }

    /// Entries changed since `seq`; None when no longer known.
    fn changed_since(&self, seq: u64) -> Option<&[EntryId]> {
        let start = self.change_seq - self.changes.len() as u64;
        (start..=self.change_seq).contains(&seq).then(|| &self.changes[(seq - start) as usize..])
    }

    /// Gives back the room left over from growing while scanning.
    fn shrink_to_fit(&mut self) {
        self.entries.shrink_to_fit();
        self.names.shrink_to_fit();
    }

    fn name_of(&self, e: &Entry) -> &str {
        let start = e.name as usize;
        &self.names[start..start + e.name_len as usize]
    }

    /// The name lowercased; borrowed when it already is.
    fn lower_name(&self, e: &Entry) -> Cow<'_, str> {
        let name = self.name_of(e);
        if e.flags & LOWER != 0 { Cow::Borrowed(name) } else { Cow::Owned(lowercase(name)) }
    }

    /// Whether the name holds `needle` (lowercase), case ignored.
    fn name_contains(&self, e: &Entry, needle: &str) -> bool {
        let name = self.name_of(e);
        if e.flags & LOWER != 0 {
            name.contains(needle)
        } else if e.flags & ASCII != 0 {
            // An ASCII name lowercases to ASCII: nothing else can be in it.
            needle.is_ascii() && contains_ignore_ascii_case(name.as_bytes(), needle.as_bytes())
        } else {
            LOWERED.with_borrow_mut(|buf| {
                buf.clear();
                buf.extend(name.chars().flat_map(char::to_lowercase));
                buf.contains(needle)
            })
        }
    }

    /// Extension as written in the name, "" for folders and files without one.
    fn ext_of(&self, e: &Entry) -> &str {
        if e.is_dir() {
            return "";
        }
        match self.name_of(e).rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() => ext,
            _ => "",
        }
    }

    /// The extension lowercased; borrowed when it already is.
    fn lower_ext(&self, e: &Entry) -> Cow<'_, str> {
        let ext = self.ext_of(e);
        if e.flags & LOWER != 0 || (ext.is_ascii() && !ext.bytes().any(|b| b.is_ascii_uppercase())) {
            Cow::Borrowed(ext)
        } else {
            Cow::Owned(lowercase(ext))
        }
    }

    /// Name order: the lowercased names compared, without lowercasing them.
    fn cmp_names(&self, a: &Entry, b: &Entry) -> std::cmp::Ordering {
        let (x, y) = (self.name_of(a), self.name_of(b));
        if a.flags & b.flags & LOWER != 0 {
            x.cmp(y)
        } else if a.flags & b.flags & ASCII != 0 {
            x.bytes().map(|c| c.to_ascii_lowercase()).cmp(y.bytes().map(|c| c.to_ascii_lowercase()))
        } else {
            x.chars().flat_map(char::to_lowercase).cmp(y.chars().flat_map(char::to_lowercase))
        }
    }

    fn mark_deleted(&mut self, id: EntryId) {
        let e = &mut self.entries[id as usize];
        if !e.deleted() {
            e.flags |= DELETED;
            self.deleted += 1;
        }
    }

    /// The root each entry lives under (for roots, themselves).
    #[cfg_attr(not(windows), allow(dead_code))]
    fn roots_of(&self) -> Vec<EntryId> {
        let n = self.entries.len();
        let mut root = vec![NO_PARENT; n];
        let mut chain = Vec::new();
        for start in 0..n {
            let mut cur = start;
            while root[cur] == NO_PARENT {
                chain.push(cur);
                match self.entries[cur].parent {
                    NO_PARENT => {
                        root[cur] = cur as EntryId;
                        break;
                    }
                    p => cur = p as usize,
                }
            }
            let r = root[cur];
            for c in chain.drain(..) {
                root[c] = r;
            }
        }
        root
    }

    /// The whole drives in the index (like `D:\`), with their root entries.
    #[cfg(windows)]
    fn drive_roots(&self) -> Vec<(EntryId, PathBuf)> {
        (self.entries.iter().enumerate())
            .filter(|(_, e)| e.parent == NO_PARENT && !e.deleted())
            .map(|(id, e)| (id as EntryId, PathBuf::from(self.name_of(e).to_ascii_uppercase())))
            .filter(|(_, root)| is_drive_root(root))
            .collect()
    }

    /// Drops every entry under these roots (the roots too).
    #[cfg(windows)]
    fn delete_roots(&mut self, gone: &[EntryId]) {
        if gone.is_empty() {
            return;
        }
        let root = self.roots_of();
        for (id, r) in root.into_iter().enumerate() {
            if gone.contains(&r) {
                self.mark_deleted(id as EntryId);
            }
        }
    }

    /// Renames or moves an entry in place (live changes read folders again
    /// instead on macOS).
    #[cfg_attr(not(windows), allow(dead_code))]
    fn rename(&mut self, id: EntryId, name: &str, parent: EntryId) {
        self.ranks.invalidate(id);
        let (start, name_len, flags) = self.store_name(name);
        let e = &mut self.entries[id as usize];
        e.name = start;
        e.name_len = name_len;
        e.flags = (e.flags & (DIR | DELETED)) | flags;
        e.parent = parent;
    }

    fn set_meta(&mut self, id: EntryId, size: u64, modified: i64) {
        let e = &mut self.entries[id as usize];
        e.size = if e.is_dir() { 0 } else { size };
        e.modified = stored_time(modified);
    }

    pub fn name(&self, id: EntryId) -> &str {
        self.name_of(&self.entries[id as usize])
    }

    pub fn is_dir(&self, id: EntryId) -> bool {
        self.entries[id as usize].is_dir()
    }

    pub fn size(&self, id: EntryId) -> u64 {
        self.entries[id as usize].size
    }

    /// Seconds since the Unix epoch, 0 when unknown.
    pub fn modified(&self, id: EntryId) -> i64 {
        self.entries[id as usize].modified as i64
    }

    /// Extension as written in the name (not lowercased), "" if none.
    pub fn extension(&self, id: EntryId) -> &str {
        self.ext_of(&self.entries[id as usize])
    }

    /// Whether `id` is `folder` or somewhere inside it.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn within(&self, id: EntryId, folder: EntryId) -> bool {
        let mut cur = id;
        // Bounded, so a damaged index cannot loop here.
        for _ in 0..=self.entries.len() {
            if cur == folder {
                return true;
            }
            if cur == NO_PARENT {
                return false;
            }
            cur = self.entries[cur as usize].parent;
        }
        true
    }

    /// Full path of an entry, rebuilt from its parents.
    pub fn path(&self, id: EntryId) -> PathBuf {
        let mut parts = Vec::new();
        let mut cur = id;
        while cur != NO_PARENT && parts.len() <= self.entries.len() {
            let entry = &self.entries[cur as usize];
            parts.push(self.name_of(entry));
            cur = entry.parent;
        }
        let mut path = PathBuf::new();
        for part in parts.iter().rev() {
            path.push(part);
        }
        path
    }

    /// Path of the folder that contains an entry.
    pub fn parent_path(&self, id: EntryId) -> PathBuf {
        match self.entries[id as usize].parent {
            NO_PARENT => PathBuf::new(),
            parent => self.path(parent),
        }
    }
}

/// Progress of a running scan, readable from any thread.
#[derive(Debug, Default)]
pub struct ScanProgress {
    pub entries: AtomicUsize,
    pub done: AtomicBool,
    /// True when a drive was read through its MFT (fast path, needs admin).
    pub used_mft: AtomicBool,
    /// True while changes on disk are being followed live.
    pub live: AtomicBool,
    /// Bumped after every batch of live changes, so views know to search again.
    pub generation: AtomicU64,
    /// Bumped when a new scan starts (see [`rescan`]): results from before
    /// refer to an index that is gone.
    pub epoch: AtomicU64,
    /// The letter of the drive being read now (as a `u32`), 0 when none is:
    /// set also while saved drives are already shown and others are read.
    pub reading: AtomicU32,
}

impl ScanProgress {
    /// The drive being read now, like `C`.
    pub fn reading(&self) -> Option<char> {
        char::from_u32(self.reading.load(Ordering::Relaxed)).filter(|&c| c != '\0')
    }
}

/// The roots to scan when none are given: every local drive on Windows
/// (fixed disks and USB drives, see [`local_drives`]), the whole disk
/// elsewhere.
pub fn default_roots() -> (Vec<PathBuf>, Vec<PathBuf>) {
    #[cfg(windows)]
    {
        let mut roots: Vec<PathBuf> = local_drives().into_iter().map(|d| d.root).collect();
        if roots.is_empty() {
            roots.push(PathBuf::from("C:\\"));
        }
        (roots, Vec::new())
    }
    #[cfg(not(windows))]
    if cfg!(target_os = "macos") {
        // `/System/Volumes/Data` holds the same files as `/Users` etc.
        // (firmlinks), and `/Volumes` holds other disks.
        let excluded = ["/System/Volumes", "/Volumes", "/dev", "/private/var/vm"];
        (vec![PathBuf::from("/")], excluded.iter().map(PathBuf::from).collect())
    } else {
        let excluded = ["/proc", "/sys", "/dev", "/run", "/mnt", "/media"];
        (vec![PathBuf::from("/")], excluded.iter().map(PathBuf::from).collect())
    }
}

/// Walks `roots` on a background thread, adding entries to `index` in
/// batches so searches can run while the scan is still going. Folders in
/// `excluded` are not entered. Symlinks and junctions are recorded but not
/// followed. Folders the user cannot read are skipped.
pub fn scan_in_background(roots: Vec<PathBuf>, excluded: Vec<PathBuf>, index: Arc<RwLock<Index>>) -> Arc<ScanProgress> {
    let progress = Arc::new(ScanProgress::default());
    start_scan(roots, excluded, index, progress.clone(), true);
    progress
}

/// Throws the index away and scans again from scratch, ignoring the saved
/// copy: for when live updates stopped and the index may be out of date.
/// Ids from before are invalid afterwards.
pub fn rescan(roots: Vec<PathBuf>, excluded: Vec<PathBuf>, index: Arc<RwLock<Index>>, progress: Arc<ScanProgress>) {
    *write_index(&index) = Index::default();
    progress.entries.store(0, Ordering::Relaxed);
    progress.used_mft.store(false, Ordering::Relaxed);
    progress.live.store(false, Ordering::Relaxed);
    progress.done.store(false, Ordering::SeqCst);
    progress.reading.store(0, Ordering::Relaxed);
    progress.epoch.fetch_add(1, Ordering::SeqCst);
    start_scan(roots, excluded, index, progress, false);
}

fn start_scan(
    roots: Vec<PathBuf>,
    excluded: Vec<PathBuf>,
    index: Arc<RwLock<Index>>,
    p: Arc<ScanProgress>,
    use_cache: bool,
) {
    std::thread::Builder::new()
        .name("spotty-scan".into())
        .spawn(move || {
            // Whole drives only (the default): a saved copy of some folders
            // would be read back for the whole drive.
            #[cfg(windows)]
            let drives = roots.iter().all(|r| is_drive_root(r));
            #[cfg(target_os = "macos")]
            let drives = macos::is_whole_disk(&roots);
            #[cfg(not(any(windows, target_os = "macos")))]
            let drives = false;
            // Changes from here on are replayed after the scan.
            #[cfg(target_os = "macos")]
            let since = macos::current_event_id();
            // Saved drives plus what changed since: shown at once, while the
            // drives that were not saved are read in the background.
            let mut todo = roots.clone();
            let mut shown = false;
            #[cfg(windows)]
            let cached = use_cache && drives;
            #[cfg(windows)]
            let load_cached = |roots: &[PathBuf]| ntfs::load_cached(roots, &index, &p);
            #[cfg(target_os = "macos")]
            let cached = use_cache && drives;
            #[cfg(target_os = "macos")]
            let load_cached = |roots: &[PathBuf]| macos::load_cached(roots, &excluded, &index, &p);
            #[cfg(any(windows, target_os = "macos"))]
            if cached && let Some(rest) = load_cached(&roots) {
                p.used_mft.store(true, Ordering::Relaxed);
                // Named before the saved drives show, so [`follow_drives`]
                // never takes the drives still to read for plugged-in ones.
                #[cfg(windows)]
                if let Some(first) = rest.iter().find(|r| is_drive_root(r)) {
                    p.reading.store(ntfs::drive_letter(first) as u32, Ordering::Relaxed);
                }
                p.done.store(true, Ordering::Release);
                log(&format!("index: {}", index.read().unwrap().memory_report()));
                shown = true;
                todo = rest;
            }
            if shown && todo.is_empty() {
                return;
            }
            for root in todo {
                #[cfg(windows)]
                if is_drive_root(&root) {
                    p.reading.store(ntfs::drive_letter(&root) as u32, Ordering::Relaxed);
                    if read_drive(&root, &index, &p) {
                        continue;
                    }
                }
                walk::scan_root(&root, &excluded, &index, &p);
            }
            {
                let mut idx = write_index(&index);
                idx.shrink_to_fit();
                if shown {
                    idx.forget_changes();
                }
            }
            // Sort orders for the whole index, before anything is shown.
            rebuild_ranks(&index);
            log(&format!("index: {}", index.read().unwrap().memory_report()));
            p.entries.store(index.read().unwrap().live_len(), Ordering::Relaxed);
            if shown {
                // Already on screen: have the views search again.
                p.generation.fetch_add(1, Ordering::Release);
            }
            p.reading.store(0, Ordering::Relaxed);
            p.done.store(true, Ordering::Release);
            // Save a fresh scan so the next start is instant.
            #[cfg(windows)]
            if drives && p.used_mft.load(Ordering::Relaxed) {
                cache::save_cache(&index);
            }
            // Follow changes from when the scan started; the whole disk is
            // saved with that point, to replay from there next time.
            #[cfg(target_os = "macos")]
            {
                if drives {
                    macos::note_scanned(&index, since);
                }
                macos::watch(roots.clone(), excluded.clone(), since, &index, &p);
                if drives {
                    cache::save_cache(&index);
                }
            }
            let _ = (drives, &excluded);
        })
        .expect("failed to start scan thread");
}

/// A drive that can be indexed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drive {
    /// `C:\`
    pub root: PathBuf,
    pub letter: char,
    /// The volume's name, "" if it has none.
    pub label: String,
    pub removable: bool,
    /// Where Windows is.
    pub system: bool,
}

/// The drives that hold files on this machine (fixed disks and USB drives,
/// not network or optical drives), the system drive first.
#[cfg(windows)]
pub fn local_drives() -> Vec<Drive> {
    use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};
    use windows::core::HSTRING;
    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_FIXED: u32 = 3;
    let system = std::env::var("SystemDrive").ok().and_then(|d| d.chars().next()).unwrap_or('C').to_ascii_uppercase();
    let mask = unsafe { GetLogicalDrives() };
    let mut drives: Vec<Drive> = (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| (b'A' + i) as char)
        .filter_map(|letter| {
            let root = format!("{letter}:\\");
            let kind = unsafe { GetDriveTypeW(&HSTRING::from(&root)) };
            // An empty card reader still reports removable: skip drives with no files.
            if !(kind == DRIVE_FIXED || kind == DRIVE_REMOVABLE) || !Path::new(&root).exists() {
                return None;
            }
            let mut name = [0u16; 261];
            let ok = unsafe { GetVolumeInformationW(&HSTRING::from(&root), Some(&mut name), None, None, None, None) };
            let label = if ok.is_ok() {
                let n = name.iter().position(|&c| c == 0).unwrap_or(name.len());
                String::from_utf16_lossy(&name[..n])
            } else {
                String::new()
            };
            Some(Drive {
                root: PathBuf::from(root),
                letter,
                label,
                removable: kind == DRIVE_REMOVABLE,
                system: letter == system,
            })
        })
        .collect();
    drives.sort_by_key(|d| (!d.system, d.letter));
    drives
}

/// `C:\` and the like.
#[cfg(windows)]
fn is_drive_root(p: &Path) -> bool {
    let s = p.to_string_lossy();
    let b = s.as_bytes();
    b.len() == 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\'
}

/// Whether a drive can be taken out (a USB stick or card).
#[cfg(windows)]
fn is_removable(root: &Path) -> bool {
    use windows::Win32::Storage::FileSystem::GetDriveTypeW;
    use windows::core::HSTRING;
    const DRIVE_REMOVABLE: u32 = 2;
    unsafe { GetDriveTypeW(&HSTRING::from(root.as_os_str())) == DRIVE_REMOVABLE }
}

/// Reads a whole drive through its MFT and follows its change journal; false
/// if it has to be walked instead. A drive that can be taken out is always
/// walked: following its journal would keep it open, and Windows would then
/// refuse to eject it.
#[cfg(windows)]
fn read_drive(root: &Path, index: &Arc<RwLock<Index>>, p: &Arc<ScanProgress>) -> bool {
    if is_removable(root) {
        return false;
    }
    match ntfs::scan_volume(root, index, p) {
        Ok(()) => {
            p.used_mft.store(true, Ordering::Relaxed);
            true
        }
        Err(err) => {
            eprintln!("MFT scan of {} failed ({err}); walking folders", root.display());
            false
        }
    }
}

/// How often [`follow_drives`] looks for drives plugged in or taken out.
#[cfg(windows)]
const DRIVES_EVERY: std::time::Duration = std::time::Duration::from_secs(2);

/// Follows drives plugged in or taken out while Spotty runs: a new drive is
/// read and added to what is there, a drive taken out is dropped. The other
/// drives stay as they are, and so do the ids of their entries.
#[cfg(windows)]
pub fn follow_drives(index: Arc<RwLock<Index>>, progress: Arc<ScanProgress>) {
    std::thread::Builder::new()
        .name("spotty-drives".into())
        .spawn(move || {
            // Drives missing at the last look: one is dropped only when it
            // is still missing at the next, not for a moment's hiccup.
            let mut missing: Vec<PathBuf> = Vec::new();
            loop {
                std::thread::sleep(DRIVES_EVERY);
                // Not while a scan runs: it reads the drives it was given.
                if !progress.done.load(Ordering::Acquire) || progress.reading().is_some() {
                    continue;
                }
                let drives = local_drives();
                let present: Vec<PathBuf> = drives.iter().map(|d| d.root.clone()).collect();
                let system = std::env::var("SystemDrive").map(|d| PathBuf::from(format!("{}\\", d.to_uppercase())));
                let indexed = index.read().unwrap().drive_roots();
                let now_missing: Vec<(EntryId, PathBuf)> = (indexed.iter())
                    .filter(|(_, root)| !present.contains(root) && system.as_ref().ok() != Some(root))
                    .cloned()
                    .collect();
                let gone: Vec<(EntryId, PathBuf)> =
                    now_missing.iter().filter(|(_, root)| missing.contains(root)).cloned().collect();
                missing = now_missing.into_iter().map(|(_, root)| root).collect();
                if !gone.is_empty() {
                    drop_drives(&gone, &index, &progress);
                }
                for root in present.iter().filter(|r| !indexed.iter().any(|(_, i)| i == *r)) {
                    add_drive(root, &index, &progress);
                }
            }
        })
        .expect("failed to start the drive watcher");
}

/// Drops drives that were taken out, and everything on them.
#[cfg(windows)]
fn drop_drives(gone: &[(EntryId, PathBuf)], index: &RwLock<Index>, p: &ScanProgress) {
    log(&format!("drives taken out: {:?}", gone.iter().map(|(_, r)| r).collect::<Vec<_>>()));
    let ids: Vec<EntryId> = gone.iter().map(|&(id, _)| id).collect();
    {
        let mut idx = write_index(index);
        idx.delete_roots(&ids);
        // No longer followed: its journal watcher stops, and it is not saved.
        for v in idx.volumes.iter_mut().filter(|v| ids.contains(&v.root)) {
            v.journal = (0, 0);
            v.record_ids = Vec::new();
        }
        // Results showing those entries are searched again.
        idx.forget_changes();
        p.entries.store(idx.live_len(), Ordering::Relaxed);
    }
    p.generation.fetch_add(1, Ordering::Release);
}

/// Reads a drive just plugged in and adds it to the index.
#[cfg(windows)]
fn add_drive(root: &Path, index: &Arc<RwLock<Index>>, p: &Arc<ScanProgress>) {
    log(&format!("drive plugged in: {}", root.display()));
    let epoch = p.epoch.load(Ordering::SeqCst);
    p.reading.store(ntfs::drive_letter(root) as u32, Ordering::Relaxed);
    if !read_drive(root, index, p) {
        walk::scan_root(root, &[], index, p);
    }
    // A rescan started meanwhile: the index is a new one, read from scratch.
    if p.epoch.load(Ordering::SeqCst) != epoch {
        return;
    }
    write_index(index).forget_changes();
    rebuild_ranks(index);
    p.entries.store(index.read().unwrap().live_len(), Ordering::Relaxed);
    p.reading.store(0, Ordering::Relaxed);
    p.generation.fetch_add(1, Ordering::Release);
}

/// Takes the write lock without making readers queue behind it. On Windows a
/// writer waiting on the lock blocks new readers, which would freeze the UI
/// for as long as a big search holds its read lock.
pub(crate) fn write_index(index: &RwLock<Index>) -> RwLockWriteGuard<'_, Index> {
    loop {
        match index.try_write() {
            Ok(guard) => return guard,
            Err(TryLockError::WouldBlock) => std::thread::sleep(std::time::Duration::from_millis(1)),
            Err(TryLockError::Poisoned(e)) => return e.into_inner(),
        }
    }
}

/// Recomputes the sort orders (reading only) and swaps them in.
pub(crate) fn rebuild_ranks(index: &RwLock<Index>) {
    let t = std::time::Instant::now();
    let ranks = Ranks::build(&index.read().unwrap());
    let built = t.elapsed();
    write_index(index).ranks = ranks;
    log(&format!("index: ranks rebuilt in {built:?}, swapped in after {:?}", t.elapsed()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    fn scan(root: &Path, excluded: Vec<PathBuf>) -> Arc<RwLock<Index>> {
        let index = Arc::new(RwLock::new(Index::default()));
        let progress = scan_in_background(vec![root.to_path_buf()], excluded, index.clone());
        while !progress.done.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        index
    }

    /// A drive taken out is dropped with everything on it; the other drive
    /// and its ids stay as they were, and results are searched again.
    #[cfg(windows)]
    #[test]
    fn drop_a_drive() {
        let mut idx = Index::default();
        let q = idx.add(r"Q:\", NO_PARENT, true, 0, 0);
        let kept = idx.add("kept.txt", q, false, 1, 0);
        let r = idx.add(r"r:\", NO_PARENT, true, 0, 0);
        let docs = idx.add("Docs", r, true, 0, 0);
        idx.add("usb.txt", docs, false, 1, 0);
        idx.volumes.push(Volume { letter: 'R', root: r, record_ids: vec![r, docs], journal: (9, 1) });
        let roots: Vec<PathBuf> = idx.drive_roots().into_iter().map(|(_, root)| root).collect();
        assert_eq!(roots, [PathBuf::from(r"Q:\"), PathBuf::from(r"R:\")]);
        let seq = idx.change_seq();

        let index = RwLock::new(idx);
        let progress = ScanProgress::default();
        drop_drives(&[(r, PathBuf::from(r"R:\"))], &index, &progress);
        let idx = index.read().unwrap();
        assert!(idx.search("usb").is_empty() && idx.search("docs").is_empty());
        assert_eq!(idx.search("kept"), [kept]);
        assert_eq!(idx.drive_roots(), [(q, PathBuf::from(r"Q:\"))]);
        assert_eq!(progress.entries.load(Ordering::Relaxed), 2);
        assert!(idx.changed_since(seq).is_none(), "results are searched again");
        assert_eq!(idx.volumes[0].journal.0, 0, "no longer followed");
    }

    #[cfg(windows)]
    #[test]
    fn cache_round_trip() {
        let tmp = std::env::temp_dir().join(format!("spotty-cache-{}", std::process::id()));
        let main = tmp.join("Main");
        fs::create_dir_all(main.join("Docs/Old")).unwrap();
        fs::write(main.join("Docs/b.txt"), "12").unwrap();
        fs::write(main.join("Docs/Old/A.md"), "1").unwrap();
        fs::write(main.join("gone.txt"), "1").unwrap();
        // A second root, standing in for a drive without a journal: not saved.
        let other = tmp.join("Other");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("usb.txt"), "1").unwrap();

        let index = Arc::new(RwLock::new(Index::default()));
        let progress = scan_in_background(vec![main.clone(), other.clone()], Vec::new(), index.clone());
        while !progress.done.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        {
            let mut idx = index.write().unwrap();
            let gone = idx.search("gone")[0];
            idx.mark_deleted(gone);
            // The first root is entry 0; pretend it is drive C: with a journal.
            idx.volumes.push(Volume { letter: 'C', root: 0, record_ids: vec![0, 1], journal: (7, 42) });
        }
        let file = tmp.join("cache.bin");
        cache::save(&index.read().unwrap(), &file).unwrap();
        let loaded = cache::load(&file).unwrap();
        assert_eq!(loaded.volumes.len(), 1);
        assert_eq!((loaded.volumes[0].letter, loaded.volumes[0].journal), ('C', (7, 42)));
        // Main, Docs, Old, b.txt, A.md: nothing deleted, nothing from Other.
        assert_eq!(loaded.len(), 5);
        assert!(loaded.search("usb").is_empty());
        assert!(loaded.search("gone").is_empty());
        let hit = loaded.search("a.md")[0];
        assert_eq!(loaded.path(hit), main.join("Docs/Old/A.md"));

        // A damaged entry count is refused, not taken as a size to reserve.
        let mut bytes = fs::read(&file).unwrap();
        bytes[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        let damaged = tmp.join("damaged.bin");
        fs::write(&damaged, &bytes).unwrap();
        assert!(cache::load(&damaged).is_err());

        let idx = index.read().unwrap();
        for key in [SortKey::Name, SortKey::Path, SortKey::Size, SortKey::Kind] {
            let names = |i: &Index| {
                let mut ids = i.search("");
                i.sort(&mut ids, key, false);
                ids.iter()
                    .filter(|&&id| i.path(id).starts_with(&main))
                    .map(|&id| i.name(id).to_string())
                    .collect::<Vec<_>>()
            };
            assert_eq!(names(&loaded), names(&idx), "{key:?}");
        }
        drop(idx);
        fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn scans_searches_and_sorts() {
        let tmp = std::env::temp_dir().join(format!("spotty-test-{}", std::process::id()));
        fs::create_dir_all(tmp.join("Alpha/beta")).unwrap();
        fs::create_dir_all(tmp.join("skip/inner")).unwrap();
        // Sizes as the system reports them: the length on Windows, the
        // space on disk (whole blocks) on macOS.
        fs::write(tmp.join("Alpha/beta/Report Final.TXT"), "x".repeat(100_000)).unwrap();
        fs::write(tmp.join("Alpha/notes.md"), "1").unwrap();

        let index = scan(&tmp, vec![tmp.join("skip")]);
        let idx = index.read().unwrap();
        // root, Alpha, beta, 2 files, skip (recorded but not entered)
        assert_eq!(idx.len(), 6);
        assert!(idx.search("inner").is_empty());

        let hits = idx.search("report fin");
        assert_eq!(hits.len(), 1);
        assert_eq!(idx.path(hits[0]), tmp.join("Alpha/beta/Report Final.TXT"));
        assert!((100_000..120_000).contains(&idx.size(hits[0])), "{}", idx.size(hits[0]));
        assert_eq!(idx.extension(hits[0]), "TXT");
        assert!(idx.modified(hits[0]) > 0);

        // Folders come first.
        let hits = idx.search("a");
        assert!(idx.is_dir(hits[0]));

        let mut files = idx.search("e");
        files.retain(|&id| !idx.is_dir(id));
        idx.sort(&mut files, SortKey::Size, true);
        assert_eq!(idx.name(files[0]), "Report Final.TXT");
        idx.sort(&mut files, SortKey::Name, false);
        assert_eq!(idx.name(files[0]), "notes.md");

        // An empty query lists everything except the root.
        assert_eq!(idx.search("   ").len(), 5);

        // Filters: extension, paths, phrases.
        assert_eq!(idx.search("ext:txt").len(), 1);
        assert_eq!(idx.search("ext:md;txt").len(), 2);
        assert_eq!(idx.search("ext:txt").len(), idx.search("ext:TXT").len());
        assert_eq!(idx.search("path:beta ext:txt").len(), 1);
        assert_eq!(idx.search("alpha/beta").len(), 2, "beta and the file in it");
        assert_eq!(idx.search("beta\\report").len(), 1, "reaching into the name");
        assert_eq!(idx.search("\"report final\"").len(), 1);
        // Sizes (folders have none) and dates.
        assert_eq!(idx.search("size:>50kb"), idx.search("report"));
        assert_eq!(idx.search("size:<50kb"), idx.search("notes"));
        assert_eq!(idx.search("dm:7d").len(), 5, "everything was just made");
        assert!(idx.search("dm:<2000").is_empty());
        // Kinds and folders: .TXT and .md are documents; Alpha, beta, skip.
        assert_eq!(idx.search("kind:document").len(), 2);
        assert_eq!(idx.search("type:folder").len(), 3);
        assert_eq!(idx.search("type:file").len(), 2);
        assert!(idx.search("\"final report\"").is_empty());
        // Either word, and patterns over the whole name.
        assert_eq!(idx.search("notes | final").len(), 2);
        assert_eq!(idx.search("notes|final ext:md").len(), 1);
        assert_eq!(idx.search("*.md | *.TXT").len(), 2);
        assert!(idx.search("*.m").is_empty(), "the whole name has to fit");

        // Entries added after the ranks were built still sort into place.
        drop(idx);
        {
            let mut idx = index.write().unwrap();
            let alpha = idx.search("alpha")[0];
            idx.push("aaa_new.txt", alpha, false, 1, 1);
        }
        let idx = index.read().unwrap();
        let mut all = idx.search("");
        idx.sort(&mut all, SortKey::Name, false);
        assert_eq!(idx.name(all[0]), "aaa_new.txt");
        idx.sort(&mut all, SortKey::Name, true);
        assert_eq!(idx.name(*all.last().unwrap()), "aaa_new.txt");
        fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn names_ignore_case_without_copies() {
        assert_eq!(std::mem::size_of::<Entry>(), 24);
        let mut idx = Index::default();
        let root = idx.push("C:\\", NO_PARENT, true, 0, 0);
        let names = ["Report.PDF", "보고서 Final.docx", "ÄRGER.txt", "plain.md", "한글.HWP", "Ελλάδα.TXT"];
        for n in names {
            idx.push(n, root, false, 1, 1);
        }
        let found = |idx: &Index, q: &str| idx.search(q).iter().map(|&id| idx.name(id).to_string()).collect::<Vec<_>>();
        assert_eq!(found(&idx, "REPORT"), ["Report.PDF"]);
        assert_eq!(found(&idx, "final"), ["보고서 Final.docx"]);
        assert_eq!(found(&idx, "보고서 fin"), ["보고서 Final.docx"]);
        assert_eq!(found(&idx, "ärger"), ["ÄRGER.txt"]);
        assert_eq!(found(&idx, "ΕΛΛ"), ["Ελλάδα.TXT"]);
        assert_eq!(found(&idx, "ext:pdf;hwp"), ["Report.PDF", "한글.HWP"]);
        assert!(found(&idx, "ä.pdf").is_empty(), "letters an ASCII name cannot hold");
        assert_eq!(idx.extension(1), "PDF");
        // A folder is never moved into itself or below itself.
        assert!(idx.within(1, root) && idx.within(root, root) && !idx.within(root, 1));

        idx.ranks = Ranks::build(&idx);
        let mut all = idx.search("");
        idx.sort(&mut all, SortKey::Name, false);
        let sorted: Vec<&str> = all.iter().map(|&id| idx.name(id)).collect();
        assert_eq!(sorted, ["plain.md", "Report.PDF", "ÄRGER.txt", "Ελλάδα.TXT", "보고서 Final.docx", "한글.HWP"]);
        idx.sort(&mut all, SortKey::Kind, false);
        assert_eq!(idx.name(all[0]), "보고서 Final.docx", "docx < hwp < md < pdf < txt");

        idx.rename(1, "zeta.md", root);
        assert_eq!(found(&idx, "zeta"), ["zeta.md"]);
        assert!(found(&idx, "report").is_empty());
        idx.sort(&mut all, SortKey::Name, false);
        // plain, zeta, ärger, ελλάδα, 보고서, 한글: renamed, it sorts by its new name.
        assert_eq!(idx.name(all[1]), "zeta.md");
    }
}

#[cfg(test)]
mod live_results {
    use super::*;

    /// 200 files in C:\ and C:\Docs, sort orders built.
    fn sample() -> (Index, EntryId) {
        let mut idx = Index::default();
        let root = idx.push("C:\\", NO_PARENT, true, 0, 0);
        let docs = idx.push("Docs", root, true, 0, 5);
        for i in 0..200u64 {
            let name = format!("{}file{i}.{}", ["", "Big", "ä"][i as usize % 3], ["txt", "PDF"][i as usize % 2]);
            idx.push(&name, if i % 2 == 0 { root } else { docs }, false, (i * 37) % 101, (i * 13 % 50) as i64);
        }
        idx.ranks = Ranks::build(&idx);
        (idx, docs)
    }

    fn full(idx: &Index, q: &str, sort: Option<(SortKey, bool)>) -> Vec<EntryId> {
        let mut hits = idx.search(q);
        if let Some((key, descending)) = sort {
            idx.sort(&mut hits, key, descending);
        }
        hits
    }

    /// Results updated with the changes match a new search and sort.
    #[test]
    fn updated_results_match_a_new_search() {
        let sorts = [
            None,
            Some((SortKey::Name, false)),
            Some((SortKey::Name, true)),
            Some((SortKey::Size, true)),
            Some((SortKey::Modified, false)),
            Some((SortKey::Kind, false)),
            Some((SortKey::Path, true)),
        ];
        for q in ["", "file1", "BIG", "ext:pdf -ä"] {
            for sort in sorts {
                let (mut idx, docs) = sample();
                let since = idx.change_seq();
                let mut results = full(&idx, q, sort);
                // Added, deleted, renamed, resized.
                let added = idx.push("Big new file1.PDF", docs, false, 55, 7);
                idx.note_changed(added);
                idx.mark_deleted(5);
                idx.note_changed(5);
                idx.rename(8, "aaa file1 renamed.txt", docs);
                idx.note_changed(8);
                idx.set_meta(9, 100, 49);
                idx.note_changed(9);
                assert!(idx.update_results(&mut results, q, sort, since));
                assert_eq!(results, full(&idx, q, sort), "{q:?} {sort:?}");
            }
        }
    }

    #[test]
    fn searches_again_when_it_cannot_follow() {
        let (mut idx, docs) = sample();
        // Paths: a renamed folder changes them for everything in it.
        let since = idx.change_seq();
        let mut r = idx.search("path:docs");
        let added = idx.push("x", docs, false, 1, 1);
        idx.note_changed(added);
        assert!(!idx.update_results(&mut r, "path:docs", None, since));
        // Entries added without being noted.
        let since = idx.change_seq();
        let mut r = idx.search("");
        idx.forget_changes();
        assert!(!idx.update_results(&mut r, "", None, since));
    }
}

#[cfg(test)]
mod bench {
    use super::*;
    use std::time::Instant;

    /// `cargo test --release -p spotty-index -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn sort_1_6m() {
        let mut idx = Index::default();
        idx.push("C:\\", NO_PARENT, true, 0, 0);
        let mut seed = 12345u64;
        let mut rnd = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut dirs = vec![0u32];
        for i in 0..1_600_000u32 {
            let parent = dirs[(rnd() as usize) % dirs.len()];
            let is_dir = rnd() % 10 == 0;
            let name = format!("Name{:x}_{i}.{}", rnd() % 100_000, ["txt", "dll", "png", "md"][(rnd() % 4) as usize]);
            let id = idx.push(&name, parent, is_dir, rnd() % 1_000_000, (rnd() % 1_000_000_000) as i64);
            if is_dir {
                dirs.push(id);
            }
        }
        let t = Instant::now();
        idx.ranks = Ranks::build(&idx);
        println!("build ranks: {:?}", t.elapsed());
        let t = Instant::now();
        let all = idx.search("");
        println!("search all ({}): {:?}", all.len(), t.elapsed());
        for q in ["name1a", "NAME", "_15", "ext:png", "zzz", "kind:image", "type:folder"] {
            let t = Instant::now();
            let n = idx.search(q).len();
            println!("search {q:?} ({n}): {:?}", t.elapsed());
        }
        // A live refresh: 2,000 files changed, results sorted by size.
        let mut base = all.clone();
        idx.sort(&mut base, SortKey::Size, true);
        let since = idx.change_seq();
        for i in 0..2000u32 {
            let id = idx.push(&format!("new{i}.txt"), 0, false, i as u64, 1);
            idx.note_changed(id);
            idx.note_changed(i * 700 + 1);
        }
        let t = Instant::now();
        let mut hits = idx.search("");
        idx.sort(&mut hits, SortKey::Size, true);
        println!("refresh by searching again: {:?}", t.elapsed());
        let t = Instant::now();
        assert!(idx.update_results(&mut base, "", Some((SortKey::Size, true)), since));
        println!("refresh with the changes: {:?}", t.elapsed());
        assert_eq!(base, hits);
        for key in [SortKey::Name, SortKey::Path, SortKey::Modified, SortKey::Kind, SortKey::Size] {
            let mut ids = all.clone();
            let t = Instant::now();
            idx.sort(&mut ids, key, false);
            println!("sort {key:?}: {:?}", t.elapsed());
        }
        #[cfg(windows)]
        {
            use std::fs;
            let file = std::env::temp_dir().join("spotty-bench.bin");
            let t = Instant::now();
            idx.volumes.push(Volume { letter: 'C', root: 0, record_ids: vec![0], journal: (1, 1) });
            cache::save(&idx, &file).unwrap();
            println!("save: {:?} ({} MB)", t.elapsed(), fs::metadata(&file).unwrap().len() >> 20);
            let t = Instant::now();
            let loaded = cache::load(&file).unwrap();
            println!("load: {:?} ({} entries)", t.elapsed(), loaded.len());
            fs::remove_file(&file).ok();
        }
    }
}
