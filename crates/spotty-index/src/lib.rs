//! Spotty's in-memory file name index.
//!
//! Every file and folder under the scanned roots is one [`Entry`]: its name,
//! the id of its parent (so a path is stored once per folder instead of once
//! per file), its size and its modification time. Search is a
//! case-insensitive substring match on names, with filters for extensions,
//! paths and excluded words (see [`query`]), run in parallel.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock, RwLockWriteGuard, TryLockError};
use std::time::UNIX_EPOCH;

#[cfg(windows)]
mod cache;
#[cfg(windows)]
mod ntfs;
mod query;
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

#[derive(Debug)]
struct Entry {
    name: Box<str>,
    /// Lowercased name, or `None` when it is already lowercase.
    lower: Option<Box<str>>,
    parent: EntryId,
    is_dir: bool,
    /// Bytes; 0 for folders.
    size: u64,
    /// Seconds since the Unix epoch; 0 when unknown.
    modified: i64,
    /// Removed from disk after the scan; kept so ids stay stable.
    deleted: bool,
}

impl Entry {
    fn new(name: Box<str>, parent: EntryId, is_dir: bool, size: u64, modified: i64) -> Self {
        let lowered = name.to_lowercase();
        let lower = (*lowered != *name).then(|| lowered.into_boxed_str());
        Self { name, lower, parent, is_dir, size, modified, deleted: false }
    }

    fn lower(&self) -> &str {
        self.lower.as_deref().unwrap_or(&self.name)
    }

    /// Lowercased extension, "" for folders and files without one.
    fn ext(&self) -> &str {
        if self.is_dir {
            return "";
        }
        match self.lower().rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() => ext,
            _ => "",
        }
    }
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
    deleted: usize,
    /// Precomputed sort orders.
    ranks: Ranks,
    /// The NTFS drives read through their MFT, whose change journals are followed.
    #[cfg(windows)]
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

    fn push(&mut self, entry: Entry) -> EntryId {
        self.entries.push(entry);
        self.ranks.note_added();
        (self.entries.len() - 1) as EntryId
    }

    fn mark_deleted(&mut self, id: EntryId) {
        let e = &mut self.entries[id as usize];
        if !e.deleted {
            e.deleted = true;
            self.deleted += 1;
        }
    }

    /// The root each entry lives under (for roots, themselves).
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

    /// Renames or moves an entry in place.
    fn rename(&mut self, id: EntryId, name: Box<str>, parent: EntryId) {
        self.ranks.invalidate(id);
        let e = &mut self.entries[id as usize];
        let fresh = Entry::new(name, parent, e.is_dir, e.size, e.modified);
        e.name = fresh.name;
        e.lower = fresh.lower;
        e.parent = parent;
    }

    fn set_meta(&mut self, id: EntryId, size: u64, modified: i64) {
        let e = &mut self.entries[id as usize];
        e.size = if e.is_dir { 0 } else { size };
        e.modified = modified;
    }

    pub fn name(&self, id: EntryId) -> &str {
        &self.entries[id as usize].name
    }

    pub fn is_dir(&self, id: EntryId) -> bool {
        self.entries[id as usize].is_dir
    }

    pub fn size(&self, id: EntryId) -> u64 {
        self.entries[id as usize].size
    }

    /// Seconds since the Unix epoch, 0 when unknown.
    pub fn modified(&self, id: EntryId) -> i64 {
        self.entries[id as usize].modified
    }

    /// Extension as written in the name (not lowercased), "" if none.
    pub fn extension(&self, id: EntryId) -> &str {
        let e = &self.entries[id as usize];
        let len = e.ext().len();
        if len == 0 { "" } else { &e.name[e.name.len() - len..] }
    }

    /// Full path of an entry, rebuilt from its parents.
    pub fn path(&self, id: EntryId) -> PathBuf {
        let mut parts = Vec::new();
        let mut cur = id;
        while cur != NO_PARENT {
            let entry = &self.entries[cur as usize];
            parts.push(&*entry.name);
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
}

/// The roots to scan when none are given: the system drive on Windows
/// (the user adds others, see [`local_drives`]), the whole disk elsewhere.
pub fn default_roots() -> (Vec<PathBuf>, Vec<PathBuf>) {
    #[cfg(windows)]
    {
        let system = local_drives().into_iter().find(|d| d.system).map(|d| d.root);
        (vec![system.unwrap_or_else(|| PathBuf::from("C:\\"))], Vec::new())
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
pub fn scan_in_background(
    roots: Vec<PathBuf>,
    excluded: Vec<PathBuf>,
    index: Arc<RwLock<Index>>,
) -> Arc<ScanProgress> {
    let progress = Arc::new(ScanProgress::default());
    start_scan(roots, excluded, index, progress.clone(), true);
    progress
}

/// Throws the index away and scans again from scratch, ignoring the saved
/// copy: for when live updates stopped and the index may be out of date.
/// Ids from before are invalid afterwards.
pub fn rescan(
    roots: Vec<PathBuf>,
    excluded: Vec<PathBuf>,
    index: Arc<RwLock<Index>>,
    progress: Arc<ScanProgress>,
) {
    *write_index(&index) = Index::default();
    progress.entries.store(0, Ordering::Relaxed);
    progress.used_mft.store(false, Ordering::Relaxed);
    progress.live.store(false, Ordering::Relaxed);
    progress.done.store(false, Ordering::SeqCst);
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
            #[cfg(not(windows))]
            let drives = false;
            // Saved drives plus what changed since: shown at once, while the
            // drives that were not saved are read in the background.
            let mut todo = roots.clone();
            let mut shown = false;
            #[cfg(windows)]
            if use_cache && drives {
                if let Some(rest) = ntfs::load_cached(&roots, &index, &p) {
                    p.used_mft.store(true, Ordering::Relaxed);
                    p.done.store(true, Ordering::Release);
                    shown = true;
                    todo = rest;
                }
            }
            if shown && todo.is_empty() {
                return;
            }
            for root in todo {
                #[cfg(windows)]
                if is_drive_root(&root) {
                    match ntfs::scan_volume(&root, &index, &p) {
                        Ok(()) => {
                            p.used_mft.store(true, Ordering::Relaxed);
                            continue;
                        }
                        Err(err) => eprintln!("MFT scan of {} failed ({err}); walking folders", root.display()),
                    }
                }
                scan_root(&root, &excluded, &index, &p);
            }
            // Sort orders for the whole index, before anything is shown.
            rebuild_ranks(&index);
            p.entries.store(index.read().unwrap().live_len(), Ordering::Relaxed);
            if shown {
                // Already on screen: have the views search again.
                p.generation.fetch_add(1, Ordering::Release);
            }
            p.done.store(true, Ordering::Release);
            // Save a fresh scan so the next start is instant.
            #[cfg(windows)]
            if drives && p.used_mft.load(Ordering::Relaxed) {
                ntfs::save_cache(&index);
            }
            let _ = drives;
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
    let system = std::env::var("SystemDrive")
        .ok()
        .and_then(|d| d.chars().next())
        .unwrap_or('C')
        .to_ascii_uppercase();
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
            let ok = unsafe {
                GetVolumeInformationW(&HSTRING::from(&root), Some(&mut name), None, None, None, None)
            };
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

/// Starts over with other roots (drives added or removed), using the saved
/// index for those it holds. Ids from before are invalid afterwards.
pub fn restart(
    roots: Vec<PathBuf>,
    excluded: Vec<PathBuf>,
    index: Arc<RwLock<Index>>,
    progress: Arc<ScanProgress>,
) {
    *write_index(&index) = Index::default();
    progress.entries.store(0, Ordering::Relaxed);
    progress.used_mft.store(false, Ordering::Relaxed);
    progress.live.store(false, Ordering::Relaxed);
    progress.done.store(false, Ordering::SeqCst);
    progress.epoch.fetch_add(1, Ordering::SeqCst);
    start_scan(roots, excluded, index, progress, true);
}

/// `C:\` and the like.
#[cfg(windows)]
fn is_drive_root(p: &Path) -> bool {
    let s = p.to_string_lossy();
    let b = s.as_bytes();
    b.len() == 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\'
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

const BATCH: usize = 20_000;

type Pending = Vec<(Entry, Option<PathBuf>)>;

fn scan_root(root: &Path, excluded: &[PathBuf], index: &RwLock<Index>, progress: &ScanProgress) {
    let root_id = {
        let mut idx = write_index(index);
        idx.entries.push(Entry::new(root.to_string_lossy().into(), NO_PARENT, true, 0, 0));
        (idx.entries.len() - 1) as EntryId
    };

    // Folders still to read, with their entry id.
    let mut stack: Vec<(PathBuf, EntryId)> = vec![(root.to_path_buf(), root_id)];
    let mut batch: Pending = Vec::with_capacity(BATCH);

    let flush = |batch: &mut Pending, stack: &mut Vec<(PathBuf, EntryId)>| {
        let mut idx = write_index(index);
        for (entry, dir_path) in batch.drain(..) {
            let id = idx.entries.len() as EntryId;
            idx.entries.push(entry);
            if let Some(path) = dir_path {
                stack.push((path, id));
            }
        }
        progress.entries.store(idx.entries.len(), Ordering::Relaxed);
    };

    while let Some((dir, dir_id)) = stack.pop() {
        let Ok(read) = fs::read_dir(&dir) else { continue };
        for item in read.flatten() {
            let Ok(ft) = item.file_type() else { continue };
            let name = item.file_name().to_string_lossy().into_owned().into_boxed_str();
            // On Windows, symlinks and junctions report is_symlink, not is_dir.
            let is_dir = ft.is_dir();
            // On Windows this comes from the directory listing, no extra call.
            let (size, modified) = match item.metadata() {
                Ok(md) => (
                    if is_dir { 0 } else { md.len() },
                    md.modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map_or(0, |d| d.as_secs() as i64),
                ),
                Err(_) => (0, 0),
            };
            let dir_path = is_dir
                .then(|| item.path())
                .filter(|p| !excluded.iter().any(|x| x == p));
            batch.push((Entry::new(name, dir_id, is_dir, size, modified), dir_path));
            if batch.len() >= BATCH {
                flush(&mut batch, &mut stack);
            }
        }
        if stack.is_empty() && !batch.is_empty() {
            flush(&mut batch, &mut stack);
        }
    }
    flush(&mut batch, &mut stack);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(root: &Path, excluded: Vec<PathBuf>) -> Arc<RwLock<Index>> {
        let index = Arc::new(RwLock::new(Index::default()));
        let progress = scan_in_background(vec![root.to_path_buf()], excluded, index.clone());
        while !progress.done.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        index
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
        fs::write(tmp.join("Alpha/beta/Report Final.TXT"), "12345").unwrap();
        fs::write(tmp.join("Alpha/notes.md"), "1").unwrap();

        let index = scan(&tmp, vec![tmp.join("skip")]);
        let idx = index.read().unwrap();
        // root, Alpha, beta, 2 files, skip (recorded but not entered)
        assert_eq!(idx.len(), 6);
        assert!(idx.search("inner").is_empty());

        let hits = idx.search("report fin");
        assert_eq!(hits.len(), 1);
        assert_eq!(idx.path(hits[0]), tmp.join("Alpha/beta/Report Final.TXT"));
        assert_eq!(idx.size(hits[0]), 5);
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

        // Filters: extension, excluded words, paths, phrases.
        assert_eq!(idx.search("ext:txt").len(), 1);
        assert_eq!(idx.search("ext:md;txt").len(), 2);
        assert_eq!(idx.search("ext:txt").len(), idx.search("ext:TXT").len());
        let no_report = idx.search("-report");
        assert!(no_report.iter().all(|&id| !idx.name(id).contains("Report")));
        assert_eq!(no_report.len(), 4);
        assert_eq!(idx.search("path:beta ext:txt").len(), 1);
        assert_eq!(idx.search("alpha/beta").len(), 2, "beta and the file in it");
        assert_eq!(idx.search("beta\\report").len(), 1, "reaching into the name");
        assert_eq!(idx.search("path:alpha -path:beta").len(), 2, "Alpha and notes.md");
        assert_eq!(idx.search("\"report final\"").len(), 1);
        assert!(idx.search("\"final report\"").is_empty());

        // Entries added after the ranks were built still sort into place.
        drop(idx);
        {
            let mut idx = index.write().unwrap();
            let alpha = idx.search("alpha")[0];
            idx.push(Entry::new("aaa_new.txt".into(), alpha, false, 1, 1));
        }
        let idx = index.read().unwrap();
        let mut all = idx.search("");
        idx.sort(&mut all, SortKey::Name, false);
        assert_eq!(idx.name(all[0]), "aaa_new.txt");
        idx.sort(&mut all, SortKey::Name, true);
        assert_eq!(idx.name(*all.last().unwrap()), "aaa_new.txt");
        fs::remove_dir_all(&tmp).unwrap();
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
        idx.push(Entry::new("C:\\".into(), NO_PARENT, true, 0, 0));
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
            let id = idx.push(Entry::new(name.into(), parent, is_dir, rnd() % 1_000_000, (rnd() % 1_000_000_000) as i64));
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
        for key in [SortKey::Name, SortKey::Path, SortKey::Modified, SortKey::Kind, SortKey::Size] {
            let mut ids = all.clone();
            let t = Instant::now();
            idx.sort(&mut ids, key, false);
            println!("sort {key:?}: {:?}", t.elapsed());
        }
        #[cfg(windows)]
        {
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
