//! What is particular to macOS: reading folders with `getattrlistbulk`, and
//! following changes on disk through FSEvents.
//!
//! A file's size here is the space it takes on disk (what `du` reports),
//! not its length: sparse files such as Docker's disk image are mostly
//! holes, and cloned or compressed files share or save space.
//!
//! FSEvents reports folders whose contents changed (paths as the user sees
//! them: `/Users/...`, not `/System/Volumes/Data/Users/...`), each with an
//! event id that only grows. [`live`](crate::live) reads those folders
//! again. The index is saved with the last event id it is in step with; on
//! the next start FSEvents replays what changed since then, as the change
//! journal does on Windows. A saved index is used only while the event
//! history it refers to is still the same (the history has an id of its
//! own) and macOS was not updated (which replaces the system's files).

use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char, c_void};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock, mpsc};
use std::time::{Duration, Instant};

use core_foundation_sys::array::{CFArrayCreate, kCFTypeArrayCallBacks};
use core_foundation_sys::base::{CFAllocatorRef, CFIndex, CFRelease, kCFAllocatorDefault};
use core_foundation_sys::runloop::{
    CFRunLoopGetCurrent, CFRunLoopRef, CFRunLoopRun, CFRunLoopStop, kCFRunLoopDefaultMode,
};
use core_foundation_sys::string::{CFStringCreateWithBytes, CFStringRef, kCFStringEncodingUTF8};
use core_foundation_sys::uuid::{CFUUIDGetUUIDBytes, CFUUIDRef};

use crate::live::{self, Changed};
use crate::walk::Child;
use crate::{Index, NO_PARENT, ScanProgress, Volume, cache, write_index};

// ---- Reading folders ------------------------------------------------------

const ATTR_CMN_ERROR: u32 = 0x2000_0000;
const VDIR: u32 = 2;

thread_local! {
    /// Room for what one `getattrlistbulk` call returns, per thread.
    static BULK: RefCell<Vec<u64>> = RefCell::new(vec![0u64; 32 * 1024]);
}

/// What is in a folder: name, kind, size and time for many entries per
/// call, with no call per file. Symlinks are listed as themselves.
pub(crate) fn read_dir(dir: &Path) -> io::Result<Vec<Child>> {
    let c_dir = CString::new(dir.as_os_str().as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    // Not following a symlink: its target is listed where it really is.
    let fd =
        unsafe { libc::open(c_dir.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    struct Fd(i32);
    impl Drop for Fd {
        fn drop(&mut self) {
            unsafe { libc::close(self.0) };
        }
    }
    let fd = Fd(fd);
    let mut attrs = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_RETURNED_ATTRS
            | ATTR_CMN_ERROR
            | libc::ATTR_CMN_NAME
            | libc::ATTR_CMN_OBJTYPE
            | libc::ATTR_CMN_MODTIME,
        volattr: 0,
        dirattr: libc::ATTR_DIR_MOUNTSTATUS,
        // Space taken on disk, as `du` counts it: a sparse disk image that
        // could grow to 460 GB but holds 2 GB counts as 2 GB.
        fileattr: libc::ATTR_FILE_ALLOCSIZE,
        forkattr: 0,
    };
    let mut out = Vec::new();
    BULK.with_borrow_mut(|buf| -> io::Result<()> {
        loop {
            let bytes = buf.len() * 8;
            let n = unsafe {
                libc::getattrlistbulk(
                    fd.0,
                    &mut attrs as *mut _ as *mut c_void,
                    buf.as_mut_ptr() as *mut c_void,
                    bytes,
                    0,
                )
            };
            if n < 0 {
                return Err(io::Error::last_os_error());
            }
            if n == 0 {
                return Ok(());
            }
            let raw = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, bytes) };
            let mut at = 0;
            for _ in 0..n {
                let Some(len) = u32_at(raw, at) else { break };
                let len = len as usize;
                if len == 0 || at + len > raw.len() {
                    break;
                }
                if let Some(child) = parse_entry(&raw[at..at + len]) {
                    out.push(child);
                }
                at += len;
            }
        }
    })?;
    Ok(out)
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn i64_at(b: &[u8], at: usize) -> Option<i64> {
    Some(i64::from_ne_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

/// One entry as `getattrlistbulk` packs it: the length, which attributes
/// were returned, then those attributes in order.
fn parse_entry(r: &[u8]) -> Option<Child> {
    // length, then attribute_set_t: common, vol, dir, file, fork.
    let common = u32_at(r, 4)?;
    let dirattr = u32_at(r, 12)?;
    let fileattr = u32_at(r, 16)?;
    let mut at = 24;
    if common & ATTR_CMN_ERROR != 0 {
        if u32_at(r, at)? != 0 {
            return None;
        }
        at += 4;
    }
    let mut name = None;
    if common & libc::ATTR_CMN_NAME != 0 {
        // attrreference_t: offset from itself, length with the trailing NUL.
        let offset = i32::from_ne_bytes(r.get(at..at + 4)?.try_into().ok()?);
        let len = u32_at(r, at + 4)? as usize;
        let start = usize::try_from(at as i64 + offset as i64).ok()?;
        let bytes = r.get(start..start + len.saturating_sub(1))?;
        name = Some(composed(String::from_utf8_lossy(bytes).into_owned()));
        at += 8;
    }
    let mut kind = 0;
    if common & libc::ATTR_CMN_OBJTYPE != 0 {
        kind = u32_at(r, at)?;
        at += 4;
    }
    let mut modified = 0;
    if common & libc::ATTR_CMN_MODTIME != 0 {
        modified = i64_at(r, at)?;
        at += 16;
    }
    let mut mount = false;
    if dirattr & libc::ATTR_DIR_MOUNTSTATUS != 0 {
        mount = u32_at(r, at)? & libc::DIR_MNTSTATUS_MNTPOINT != 0;
        at += 4;
    }
    let mut size = 0;
    if fileattr & libc::ATTR_FILE_ALLOCSIZE != 0 {
        size = i64_at(r, at)?.max(0) as u64;
    }
    let is_dir = kind == VDIR;
    Some(Child { name: name?, is_dir, size: if is_dir { 0 } else { size }, modified, mount })
}

// ---- FSEvents -------------------------------------------------------------

type FSEventStreamRef = *mut c_void;
type FSEventStreamCallback = extern "C" fn(FSEventStreamRef, *mut c_void, usize, *mut c_void, *const u32, *const u64);

#[repr(C)]
struct FSEventStreamContext {
    version: CFIndex,
    info: *mut c_void,
    retain: *const c_void,
    release: *const c_void,
    copy_description: *const c_void,
}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn FSEventStreamCreate(
        allocator: CFAllocatorRef,
        callback: FSEventStreamCallback,
        context: *const FSEventStreamContext,
        paths: *const c_void,
        since_when: u64,
        latency: f64,
        flags: u32,
    ) -> FSEventStreamRef;
    fn FSEventStreamScheduleWithRunLoop(stream: FSEventStreamRef, run_loop: CFRunLoopRef, mode: CFStringRef);
    fn FSEventStreamStart(stream: FSEventStreamRef) -> u8;
    fn FSEventStreamStop(stream: FSEventStreamRef);
    fn FSEventStreamInvalidate(stream: FSEventStreamRef);
    fn FSEventStreamRelease(stream: FSEventStreamRef);
    fn FSEventsGetCurrentEventId() -> u64;
    fn FSEventsCopyUUIDForDevice(dev: libc::dev_t) -> CFUUIDRef;
}

const CREATE_NO_DEFER: u32 = 0x02;
const EVENT_MUST_SCAN_SUBDIRS: u32 = 0x01;
const EVENT_HISTORY_DONE: u32 = 0x10;
const EVENT_ROOT_CHANGED: u32 = 0x20;
const EVENT_MOUNT: u32 = 0x40;
const EVENT_UNMOUNT: u32 = 0x80;

/// How often the index is saved while changes come in.
const SAVE_EVERY: Duration = Duration::from_secs(300);

/// The newest event id: a scan that starts now misses nothing after it.
pub(crate) fn current_event_id() -> u64 {
    unsafe { FSEventsGetCurrentEventId() }
}

/// The id of the event history of the disk that holds the user's files.
fn history_id() -> Option<[u8; 16]> {
    let disk = ["/System/Volumes/Data", "/"].iter().find_map(|p| std::fs::symlink_metadata(p).ok())?;
    let dev = std::os::unix::fs::MetadataExt::dev(&disk) as libc::dev_t;
    let uuid = unsafe { FSEventsCopyUUIDForDevice(dev) };
    if uuid.is_null() {
        return None;
    }
    let b = unsafe { CFUUIDGetUUIDBytes(uuid) };
    unsafe { CFRelease(uuid as *const c_void) };
    Some([
        b.byte0, b.byte1, b.byte2, b.byte3, b.byte4, b.byte5, b.byte6, b.byte7, b.byte8, b.byte9, b.byte10, b.byte11,
        b.byte12, b.byte13, b.byte14, b.byte15,
    ])
}

/// The macOS build, like `25A354`: it changes when macOS is updated.
fn os_build() -> String {
    let mut buf = [0u8; 64];
    let mut len = buf.len();
    let ok = unsafe {
        libc::sysctlbyname(
            c"kern.osversion".as_ptr(),
            buf.as_mut_ptr() as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    } == 0;
    if !ok {
        return String::new();
    }
    let end = buf[..len].iter().position(|&b| b == 0).unwrap_or(len);
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

/// Whether these roots are the whole disk, which is what gets saved.
pub(crate) fn is_whole_disk(roots: &[PathBuf]) -> bool {
    roots.len() == 1 && roots[0] == Path::new("/")
}

/// The saved index, if it is still in step with the disk: then it is the
/// index, and the changes since it was saved are replayed. Returns the
/// roots still to scan (none), as on Windows.
pub(crate) fn load_cached(
    roots: &[PathBuf],
    excluded: &[PathBuf],
    index: &Arc<RwLock<Index>>,
    progress: &Arc<ScanProgress>,
) -> Option<Vec<PathBuf>> {
    if !is_whole_disk(roots) {
        return None;
    }
    let path = cache::cache_path()?;
    let t = Instant::now();
    let loaded = match cache::load(&path) {
        Ok(loaded) => loaded,
        Err(err) => {
            eprintln!("saved index not used: {err}");
            return None;
        }
    };
    let v = loaded.volumes.first()?;
    let why_not = if Some(v.history) != history_id() {
        Some("the event history was reset")
    } else if v.system != os_build() {
        Some("macOS was updated")
    } else if v.event_id == 0 || v.event_id > current_event_id() {
        Some("its event id is unknown")
    } else if loaded.entries.get(v.root as usize).is_none_or(|e| e.parent != NO_PARENT) {
        Some("it is damaged")
    } else {
        None
    };
    if let Some(why) = why_not {
        crate::log(&format!("index: saved copy not used: {why}"));
        return None;
    }
    let since = v.event_id;
    crate::log(&format!("index: saved copy read in {:?}, replaying changes since event {since}", t.elapsed()));
    progress.entries.store(loaded.live_len(), Ordering::Relaxed);
    *write_index(index) = loaded;
    watch(roots.to_vec(), excluded.to_vec(), since, index, progress);
    Some(Vec::new())
}

/// After a scan of the whole disk: what to save it with.
pub(crate) fn note_scanned(index: &RwLock<Index>, since: u64) {
    let Some(history) = history_id() else { return };
    let mut idx = write_index(index);
    let root = (0..idx.entries.len()).find(|&i| idx.entries[i].parent == NO_PARENT && idx.name(i as u32) == "/");
    if let Some(root) = root {
        idx.volumes = vec![Volume { root: root as u32, history, event_id: since, system: os_build() }];
    }
}

/// One FSEvents event: a folder whose contents changed.
struct Event {
    path: String,
    flags: u32,
    id: u64,
}

/// Follows changes under `roots` from event `since` on, applying them to
/// the index until a new scan replaces it.
pub(crate) fn watch(
    roots: Vec<PathBuf>,
    excluded: Vec<PathBuf>,
    since: u64,
    index: &Arc<RwLock<Index>>,
    progress: &Arc<ScanProgress>,
) {
    let (tx, rx) = mpsc::channel::<Vec<Event>>();
    let started =
        std::thread::Builder::new().name("spotty-fsevents".into()).spawn(move || run_stream(&roots, since, tx));
    if started.is_err() {
        return;
    }
    let (index, progress) = (index.clone(), progress.clone());
    progress.live.store(true, Ordering::Relaxed);
    let _ = std::thread::Builder::new().name("spotty-live".into()).spawn(move || follow(rx, excluded, index, progress));
}

/// Runs an FSEvents stream on this thread, sending what it reports, until
/// nobody listens any more.
fn run_stream(roots: &[PathBuf], since: u64, tx: mpsc::Sender<Vec<Event>>) {
    unsafe {
        let strings: Vec<*const c_void> = roots
            .iter()
            .map(|r| {
                let b = r.as_os_str().as_bytes();
                CFStringCreateWithBytes(kCFAllocatorDefault, b.as_ptr(), b.len() as CFIndex, kCFStringEncodingUTF8, 0)
                    as *const c_void
            })
            .collect();
        let paths =
            CFArrayCreate(kCFAllocatorDefault, strings.as_ptr(), strings.len() as CFIndex, &kCFTypeArrayCallBacks);
        for s in strings {
            CFRelease(s);
        }
        let info = Box::into_raw(Box::new(tx));
        let context = FSEventStreamContext {
            version: 0,
            info: info as *mut c_void,
            retain: std::ptr::null(),
            release: std::ptr::null(),
            copy_description: std::ptr::null(),
        };
        let stream = FSEventStreamCreate(
            kCFAllocatorDefault,
            on_events,
            &context,
            paths as *const c_void,
            since,
            0.3,
            CREATE_NO_DEFER,
        );
        CFRelease(paths as *const c_void);
        if stream.is_null() {
            crate::log("index: could not follow changes (FSEvents)");
            drop(Box::from_raw(info));
            return;
        }
        FSEventStreamScheduleWithRunLoop(stream, CFRunLoopGetCurrent(), kCFRunLoopDefaultMode);
        if FSEventStreamStart(stream) == 0 {
            crate::log("index: could not start following changes (FSEvents)");
            FSEventStreamInvalidate(stream);
        } else {
            // Until on_events stops it.
            CFRunLoopRun();
        }
        FSEventStreamRelease(stream);
        drop(Box::from_raw(info));
    }
}

extern "C" fn on_events(
    stream: FSEventStreamRef,
    info: *mut c_void,
    count: usize,
    paths: *mut c_void,
    flags: *const u32,
    ids: *const u64,
) {
    let tx = unsafe { &*(info as *const mpsc::Sender<Vec<Event>>) };
    let paths = paths as *const *const c_char;
    let events = (0..count)
        .map(|i| unsafe {
            Event {
                path: CStr::from_ptr(*paths.add(i)).to_string_lossy().into_owned(),
                flags: *flags.add(i),
                id: *ids.add(i),
            }
        })
        .collect();
    if tx.send(events).is_err() {
        // The index this stream was for is gone.
        unsafe {
            FSEventStreamStop(stream);
            FSEventStreamInvalidate(stream);
            CFRunLoopStop(CFRunLoopGetCurrent());
        }
    }
}

/// Applies what the stream reports, in batches.
fn follow(
    rx: mpsc::Receiver<Vec<Event>>,
    excluded: Vec<PathBuf>,
    index: Arc<RwLock<Index>>,
    progress: Arc<ScanProgress>,
) {
    // A rescan replaces the index: this then belongs to nothing.
    let epoch = progress.epoch.load(Ordering::SeqCst);
    let current = || progress.epoch.load(Ordering::SeqCst) == epoch;
    let own = cache::cache_path().and_then(|p| p.parent().map(Path::to_path_buf));
    let mut last_save = Instant::now();
    let mut unsaved = false;
    let mut replaying = true;
    loop {
        let first = match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(events) => Some(events),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        if !current() {
            return;
        }
        if unsaved && last_save.elapsed() >= SAVE_EVERY {
            cache::save_cache(&index);
            last_save = Instant::now();
            unsaved = false;
        }
        let Some(mut events) = first else { continue };
        // Let bursts of changes collect into one batch.
        let until = Instant::now() + Duration::from_millis(200);
        while let Some(left) = until.checked_duration_since(Instant::now()) {
            match rx.recv_timeout(left) {
                Ok(more) => events.extend(more),
                Err(_) => break,
            }
        }
        let last_id = events.iter().map(|e| e.id).max().unwrap_or(0);
        let mut changed = Vec::new();
        for e in &events {
            if e.flags & EVENT_HISTORY_DONE != 0 {
                if replaying {
                    crate::log("index: caught up with the changes made while closed");
                }
                replaying = false;
                continue;
            }
            if e.flags & (EVENT_ROOT_CHANGED | EVENT_MOUNT | EVENT_UNMOUNT) != 0
                && e.flags & EVENT_MUST_SCAN_SUBDIRS == 0
            {
                continue;
            }
            changed.push(Changed { path: user_path(&e.path), deep: e.flags & EVENT_MUST_SCAN_SUBDIRS != 0 });
        }
        // Spotty saving its own index is no reason to save it again.
        let only_own = changed.iter().all(|c| own.as_deref() == Some(c.path.as_path()));
        let t = Instant::now();
        let any = live::apply(&index, &excluded, changed);
        if !current() {
            return;
        }
        {
            let mut idx = write_index(&index);
            if let Some(v) = idx.volumes.first_mut() {
                v.event_id = v.event_id.max(last_id);
            }
        }
        if !only_own {
            unsaved = true;
        }
        if any {
            if index.read().unwrap().ranks_stale() {
                crate::rebuild_ranks(&index);
            }
            progress.entries.store(index.read().unwrap().live_len(), Ordering::Relaxed);
            progress.generation.fetch_add(1, Ordering::Release);
            if t.elapsed() > Duration::from_millis(500) {
                crate::log(&format!("index: {} folder changes applied in {:?}", events.len(), t.elapsed()));
            }
        }
    }
    // FSEvents stopped: offer a fresh scan.
    if current() {
        progress.live.store(false, Ordering::Relaxed);
    }
}

/// A path as the index holds it: without the trailing `/`, and with the
/// data volume's own paths (`/System/Volumes/Data/Users`) turned into the
/// ones the user sees (`/Users`), should FSEvents report those.
fn user_path(reported: &str) -> PathBuf {
    let reported = composed(reported.to_string());
    let reported = reported.as_str();
    let trimmed = if reported.len() > 1 { reported.trim_end_matches('/') } else { reported };
    const DATA: &str = "/System/Volumes/Data/";
    if let Some(rest) = trimmed.strip_prefix(DATA) {
        for (shown, inside) in firmlinks() {
            if rest == inside || rest.strip_prefix(inside.as_str()).is_some_and(|r| r.starts_with('/')) {
                return PathBuf::from(format!("{shown}{}", &rest[inside.len()..]));
            }
        }
    }
    PathBuf::from(trimmed)
}

/// A name as typed (NFC): macOS often keeps names decomposed (NFD), with
/// Korean syllables and accented letters in pieces (`발` as ㅂ + ㅏ + ㄹ),
/// which a search for what was typed would never find. The disk finds a
/// file by either form, so opening it by this name still works.
pub(crate) fn composed(name: String) -> String {
    use unicode_normalization::{IsNormalized, UnicodeNormalization, is_nfc_quick};
    if name.is_ascii() || is_nfc_quick(name.chars()) == IsNormalized::Yes { name } else { name.nfc().collect() }
}

/// `/usr/share/firmlinks`: (`/Users`, `Users`) and the like, longest first.
fn firmlinks() -> &'static [(String, String)] {
    static LINKS: std::sync::OnceLock<Vec<(String, String)>> = std::sync::OnceLock::new();
    LINKS.get_or_init(|| {
        let text = std::fs::read_to_string("/usr/share/firmlinks").unwrap_or_default();
        let mut links: Vec<(String, String)> = text
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|(a, b)| (a.trim().to_string(), b.trim().to_string()))
            .filter(|(a, b)| a.starts_with('/') && !b.is_empty())
            .collect();
        links.sort_by_key(|(_, inside)| std::cmp::Reverse(inside.len()));
        links
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn find_dir_composed(got: &[crate::walk::Child]) -> bool {
        got.iter().any(|c| c.name == "dog발" && c.is_dir)
    }

    #[test]
    fn reads_folders_like_std() {
        let tmp = std::env::temp_dir().join(format!("spotty-bulk-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("sub")).unwrap();
        fs::write(tmp.join("한글 파일.txt"), "12345").unwrap();
        // Named decomposed, as Finder often leaves Korean names.
        fs::create_dir(tmp.join("dog\u{1107}\u{1161}\u{11af}")).unwrap();
        std::os::unix::fs::symlink(tmp.join("sub"), tmp.join("link")).unwrap();
        for i in 0..3000 {
            fs::write(tmp.join(format!("f{i}")), "").unwrap();
        }
        let mut got = read_dir(&tmp).unwrap();
        got.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(got.len(), 3004);
        assert!(find_dir_composed(&got), "read back composed, as typed");
        let find = |n: &str| got.iter().find(|c| c.name == n).unwrap();
        let f = find("한글 파일.txt");
        // A 5-byte file takes a block on disk.
        assert!(!f.is_dir && f.size >= 5 && f.size % 512 == 0, "{}", f.size);
        assert!(f.modified > 1_600_000_000);
        assert!(find("sub").is_dir);
        assert!(!find("link").is_dir, "a symlink is not followed");
        assert!(!find("sub").mount);
        assert!(read_dir(&tmp.join("link")).is_err());
        assert!(read_dir(&tmp.join("nope")).is_err_and(|e| e.kind() == io::ErrorKind::NotFound));
        fs::remove_dir_all(&tmp).unwrap();
        // Another disk is mounted on /System/Volumes/Data.
        let volumes = read_dir(Path::new("/System/Volumes")).unwrap();
        assert!(volumes.iter().any(|c| c.name == "Data" && c.mount));
    }

    #[test]
    fn paths_as_the_user_sees_them() {
        assert_eq!(user_path("/Users/me/"), PathBuf::from("/Users/me"));
        assert_eq!(user_path("/"), PathBuf::from("/"));
        // Decomposed (as macOS keeps many names) comes out composed.
        assert_eq!(user_path("/Users/me/dog\u{1107}\u{1161}\u{11af}"), PathBuf::from("/Users/me/dog발"));
        assert_eq!(composed("cafe\u{301}".into()), "café");
        assert_eq!(user_path("/System/Volumes/Data/Users/me/"), PathBuf::from("/Users/me"));
        assert_eq!(user_path("/System/Volumes/Data/usr/local/bin"), PathBuf::from("/usr/local/bin"));
        assert!(!os_build().is_empty());
        assert!(history_id().is_some());
    }

    #[test]
    fn saved_with_its_event_id() {
        let tmp = std::env::temp_dir().join(format!("spotty-mac-cache-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("Docs")).unwrap();
        fs::write(tmp.join("Docs/a.txt"), "1").unwrap();
        let index = Arc::new(RwLock::new(Index::default()));
        crate::walk::scan_root(&tmp, &[], &index, &ScanProgress::default());
        crate::rebuild_ranks(&index);
        let history = history_id().unwrap();
        index.write().unwrap().volumes = vec![Volume { root: 0, history, event_id: 42, system: os_build() }];
        let file = tmp.join("index.bin");
        cache::save(&index.read().unwrap(), &file).unwrap();
        let loaded = cache::load(&file).unwrap();
        let v = &loaded.volumes[0];
        assert_eq!((v.root, v.history, v.event_id, v.system.as_str()), (0, history, 42, os_build().as_str()));
        assert_eq!(loaded.live_len(), 3);
        assert_eq!(loaded.path(loaded.search("a.txt")[0]), tmp.join("Docs/a.txt"));
        // Not followed: not saved.
        index.write().unwrap().volumes[0].event_id = 0;
        cache::save(&index.read().unwrap(), &file).unwrap();
        assert_eq!(cache::load(&file).unwrap().len(), 0);
        fs::remove_dir_all(&tmp).unwrap();
    }

    /// `cargo test --release -p spotty-index whole_disk -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn whole_disk() {
        let (roots, excluded) = crate::default_roots();
        let index = Arc::new(RwLock::new(Index::default()));
        let t = Instant::now();
        let progress = ScanProgress::default();
        for root in &roots {
            crate::walk::scan_root(root, &excluded, &index, &progress);
        }
        println!("walk: {:?}, {} entries", t.elapsed(), index.read().unwrap().len());
        let t = Instant::now();
        crate::rebuild_ranks(&index);
        println!("ranks: {:?}", t.elapsed());
        println!("{}", index.read().unwrap().memory_report());
        {
            let idx = index.read().unwrap();
            for q in ["", "report", "dog발", "*.dmg", "ext:pdf", "size:>1gb", "pdf | hwp", "path:library type:folder"]
            {
                let t = Instant::now();
                let mut hits = idx.search(q);
                let found = t.elapsed();
                let t = Instant::now();
                idx.sort(&mut hits, crate::SortKey::Size, true);
                println!("search {q:?}: {found:?}, {} hits, sorted by size in {:?}", hits.len(), t.elapsed());
            }
        }
        index.write().unwrap().volumes = vec![Volume { root: 0, history: [0; 16], event_id: 1, system: String::new() }];
        let file = std::env::temp_dir().join("spotty-whole-disk.bin");
        let t = Instant::now();
        cache::save(&index.read().unwrap(), &file).unwrap();
        println!("save: {:?} ({} MB)", t.elapsed(), fs::metadata(&file).unwrap().len() >> 20);
        let t = Instant::now();
        let loaded = cache::load(&file).unwrap();
        println!("load: {:?} ({} entries)", t.elapsed(), loaded.len());
        fs::remove_file(&file).ok();
        // Catching up: a thousand folders reported changed.
        let dirs: Vec<PathBuf> = {
            let idx = index.read().unwrap();
            (0..idx.len() as u32).filter(|&i| idx.is_dir(i)).step_by(150).take(1000).map(|i| idx.path(i)).collect()
        };
        let n = dirs.len();
        let t = Instant::now();
        live::apply(&index, &excluded, dirs.into_iter().map(|path| Changed { path, deep: false }).collect());
        println!("{n} folders compared: {:?}", t.elapsed());
        // A deep look at a big folder that did not change.
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let t = Instant::now();
        let any = live::apply(&index, &excluded, vec![Changed { path: home, deep: true }]);
        println!("deep compare of ~: {:?} (changed: {any})", t.elapsed());
    }

    /// FSEvents end to end: a file made after the scan shows up.
    #[test]
    fn follows_changes() {
        let tmp = std::env::temp_dir().join(format!("spotty-fsevents-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("a")).unwrap();
        let tmp = tmp.canonicalize().unwrap();
        let index = Arc::new(RwLock::new(Index::default()));
        let progress = crate::scan_in_background(vec![tmp.clone()], Vec::new(), index.clone());
        let wait = |what: &str, ok: &dyn Fn() -> bool| {
            let t = Instant::now();
            while !ok() {
                assert!(t.elapsed() < Duration::from_secs(10), "timed out waiting for {what}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        wait("the scan", &|| progress.done.load(Ordering::Acquire));
        assert!(progress.live.load(Ordering::Relaxed));
        let generation = progress.generation.load(Ordering::Acquire);
        fs::write(tmp.join("a/made later.txt"), "x").unwrap();
        fs::create_dir_all(tmp.join("b/c")).unwrap();
        fs::write(tmp.join("b/c/deeper.txt"), "y").unwrap();
        let count = |q: &str| index.read().unwrap().search(q).len();
        wait("the change", &|| count("made later") == 1 && count("deeper") == 1);
        assert!(progress.generation.load(Ordering::Acquire) > generation);
        fs::remove_file(tmp.join("a/made later.txt")).unwrap();
        wait("the removal", &|| count("made later") == 0);
        fs::remove_dir_all(&tmp).unwrap();
        // Stops with the next change once the index is replaced.
        progress.epoch.fetch_add(1, Ordering::SeqCst);
    }
}
