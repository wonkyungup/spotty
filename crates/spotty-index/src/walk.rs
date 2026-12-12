//! Walking folders, on every system: a fresh scan of a folder tree, and
//! reading the folders live changes point at.
//!
//! Folders are read on a pool of threads; one thread adds what they find to
//! the index, in batches, so searches can run during a scan. How a folder is
//! read is up to the system ([`read_dir`]): `getattrlistbulk` on macOS, which
//! returns names, kinds, sizes and times in one call for many entries;
//! `std::fs` elsewhere (on Windows that is the directory listing too).

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{RwLock, mpsc};
use std::time::UNIX_EPOCH;

use crate::{EntryId, Index, NO_PARENT, ScanProgress, write_index};

/// One file or folder found in a folder.
#[derive(Debug, Clone)]
pub(crate) struct Child {
    pub(crate) name: String,
    pub(crate) is_dir: bool,
    pub(crate) size: u64,
    /// Seconds since the Unix epoch, 0 when unknown.
    pub(crate) modified: i64,
    /// A folder another file system is mounted on: recorded, not entered.
    pub(crate) mount: bool,
}

/// What is in a folder, symlinks as themselves (never followed).
#[cfg(target_os = "macos")]
pub(crate) fn read_dir(dir: &Path) -> io::Result<Vec<Child>> {
    crate::macos::read_dir(dir)
}

/// What is in a folder, symlinks and junctions as themselves (never followed).
#[cfg(not(target_os = "macos"))]
pub(crate) fn read_dir(dir: &Path) -> io::Result<Vec<Child>> {
    let mut out = Vec::new();
    for item in std::fs::read_dir(dir)?.flatten() {
        let Ok(ft) = item.file_type() else { continue };
        // On Windows, symlinks and junctions report is_symlink, not is_dir.
        let is_dir = ft.is_dir();
        // On Windows this comes from the directory listing, no extra call.
        let (size, modified) = match item.metadata() {
            Ok(md) => (if is_dir { 0 } else { md.len() }, unix_time(md.modified())),
            Err(_) => (0, 0),
        };
        let name = item.file_name().to_string_lossy().into_owned();
        out.push(Child { name, is_dir, size, modified, mount: false });
    }
    Ok(out)
}

pub(crate) fn unix_time(t: io::Result<std::time::SystemTime>) -> i64 {
    t.ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

/// Folders read at once while scanning: reading is mostly waiting on the
/// disk, so more than the cores.
fn readers() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(4, 16)
}

/// Reads several folders at once (one at a time when there are few).
pub(crate) fn read_dirs(dirs: &[&Path]) -> Vec<io::Result<Vec<Child>>> {
    use rayon::prelude::*;
    if dirs.len() > 2 {
        if let Ok(pool) = rayon::ThreadPoolBuilder::new()
            .num_threads(readers())
            .thread_name(|i| format!("spotty-read-{i}"))
            .build()
        {
            return pool.install(|| dirs.par_iter().map(|d| read_dir(d)).collect());
        }
    }
    dirs.iter().map(|d| read_dir(d)).collect()
}

/// Whether to go into a folder found at `path`.
fn enter(child: &Child, path: &Path, excluded: &[PathBuf]) -> bool {
    child.is_dir && !child.mount && !excluded.iter().any(|x| x == path)
}

/// Adds `root` and everything under it to the index. Folders in `excluded`
/// are recorded but not entered; folders that cannot be read are skipped.
pub(crate) fn scan_root(root: &Path, excluded: &[PathBuf], index: &RwLock<Index>, progress: &ScanProgress) {
    let modified = unix_time(std::fs::symlink_metadata(root).and_then(|m| m.modified()));
    let root_id = write_index(index).add(&root.to_string_lossy(), NO_PARENT, true, 0, modified);
    walk(vec![(root.to_path_buf(), root_id)], excluded, index, Some(progress), false);
}

/// Reads the folders in `todo` and everything under them into the index,
/// each under the entry id given. With `noted`, every entry added is noted
/// as a change (for live updates). Returns how many entries were added.
pub(crate) fn walk(
    todo: Vec<(PathBuf, EntryId)>,
    excluded: &[PathBuf],
    index: &RwLock<Index>,
    progress: Option<&ScanProgress>,
    noted: bool,
) -> usize {
    if todo.is_empty() {
        return 0;
    }
    let pool = match rayon::ThreadPoolBuilder::new()
        .num_threads(readers())
        .thread_name(|i| format!("spotty-walk-{i}"))
        .build()
    {
        Ok(pool) => pool,
        Err(err) => {
            eprintln!("could not start folder readers: {err}");
            return 0;
        }
    };
    type Read = (EntryId, PathBuf, Vec<Child>);
    let (tx, rx) = mpsc::channel::<Read>();
    let spawn = |dir: PathBuf, id: EntryId| {
        let tx = tx.clone();
        pool.spawn(move || {
            let children = read_dir(&dir).unwrap_or_default();
            let _ = tx.send((id, dir, children));
        });
    };
    let mut pending = 0usize;
    for (dir, id) in todo {
        spawn(dir, id);
        pending += 1;
    }
    let mut added = 0;
    let mut batch: Vec<Read> = Vec::new();
    while pending > 0 {
        // Wait for one folder, then take whatever else is ready, so the
        // write lock is taken once per batch rather than once per folder.
        let Ok(first) = rx.recv() else { break };
        batch.push(first);
        let mut entries = batch[0].2.len();
        while entries < 20_000 {
            match rx.try_recv() {
                Ok(read) => {
                    entries += read.2.len();
                    batch.push(read);
                }
                Err(_) => break,
            }
        }
        pending -= batch.len();
        let mut next = Vec::new();
        {
            let mut idx = write_index(index);
            for (parent, dir, children) in batch.drain(..) {
                for c in children {
                    let id = if noted {
                        idx.push(&c.name, parent, c.is_dir, c.size, c.modified)
                    } else {
                        idx.add(&c.name, parent, c.is_dir, c.size, c.modified)
                    };
                    if noted {
                        idx.note_changed(id);
                    }
                    added += 1;
                    let path = dir.join(&c.name);
                    if enter(&c, &path, excluded) {
                        next.push((path, id));
                    }
                }
            }
            if let Some(p) = progress {
                p.entries.store(idx.entries.len(), Ordering::Relaxed);
            }
        }
        for (dir, id) in next {
            spawn(dir, id);
            pending += 1;
        }
    }
    added
}
