//! Live changes reported as folders whose contents changed (what FSEvents
//! reports on macOS), on every system: each folder is read again and
//! compared with what the index holds for it.
//!
//! A file added, removed, renamed, resized or touched in a folder is found
//! by comparing the folder's entries by name. A folder that is new is read
//! with everything under it; a folder that is gone is removed with
//! everything under it. A "deep" change (the system lost track of what
//! changed below a folder) compares the whole tree under it.
//!
//! The index is only read while folders are read and compared; the write
//! lock is held just to apply what was found.

#![cfg_attr(windows, allow(dead_code))]

use std::collections::HashMap;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::RwLock;

use crate::walk::{self, Child};
use crate::{EntryId, Index, NO_PARENT, stored_time, write_index};

/// A folder whose contents changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Changed {
    pub(crate) path: PathBuf,
    /// Compare everything under it, not just what is directly in it.
    pub(crate) deep: bool,
}

/// What comparing folders with the disk found.
#[derive(Default)]
struct Plan {
    /// Entries gone from disk, with everything under them.
    delete: Vec<EntryId>,
    /// New size and time.
    meta: Vec<(EntryId, u64, i64)>,
    /// New entries: the folder they are in (id and path) and what they are.
    add: Vec<(EntryId, PathBuf, Child)>,
}

/// Brings the index in line with the disk for these folders. Folders in
/// `excluded` (and under them) are left alone. True if anything changed.
pub(crate) fn apply(index: &RwLock<Index>, excluded: &[PathBuf], mut changed: Vec<Changed>) -> bool {
    let mut any = false;
    // A folder that is gone is looked for in its parent, then its parent's
    // parent, and so on: bounded by how deep paths go.
    for _ in 0..64 {
        changed = tidy(changed, excluded);
        if changed.is_empty() {
            break;
        }
        let (plan, retry) = plan(&index.read().unwrap(), &changed, excluded);
        changed = retry;
        if plan.delete.is_empty() && plan.meta.is_empty() && plan.add.is_empty() {
            continue;
        }
        any = true;
        let todo = {
            let mut idx = write_index(index);
            apply_plan(&mut idx, plan, excluded)
        };
        walk::walk(todo, excluded, index, None, true);
    }
    any
}

/// Sorted, each folder once, none that a deep change above it covers, none excluded.
fn tidy(mut changed: Vec<Changed>, excluded: &[PathBuf]) -> Vec<Changed> {
    changed.retain(|c| c.path.is_absolute() && !excluded.iter().any(|x| c.path.starts_with(x)));
    changed.sort_by(|a, b| a.path.cmp(&b.path));
    let mut out: Vec<Changed> = Vec::with_capacity(changed.len());
    for c in changed {
        if let Some(last) = out.last_mut()
            && last.path == c.path
        {
            last.deep |= c.deep;
            continue;
        }
        out.push(c);
    }
    // Sorted, so a folder comes right before the ones under it.
    let mut kept: Vec<Changed> = Vec::with_capacity(out.len());
    let mut deep_above: Vec<PathBuf> = Vec::new();
    for c in out {
        while deep_above.last().is_some_and(|d| !c.path.starts_with(d)) {
            deep_above.pop();
        }
        if !deep_above.is_empty() {
            continue;
        }
        if c.deep {
            deep_above.push(c.path.clone());
        }
        kept.push(c);
    }
    kept
}

/// Compares the folders with the disk. Also returns the folders to look at
/// next: the parents of those that are gone.
fn plan(idx: &Index, changed: &[Changed], excluded: &[PathBuf]) -> (Plan, Vec<Changed>) {
    let mut retry = Vec::new();
    let mut targets: Vec<(EntryId, PathBuf, bool)> = Vec::new();
    for (c, found) in changed.iter().zip(resolve(idx, changed.iter().map(|c| c.path.as_path()))) {
        let Some((id, whole)) = found else { continue };
        if !whole {
            // Not in the index: the deepest folder that is, which finds the
            // rest as new.
            targets.push((id, idx.path(id), false));
        } else if idx.entries[id as usize].is_dir() {
            targets.push((id, c.path.clone(), c.deep));
        } else {
            // A file in the index, a folder on disk: its parent sorts it out.
            match idx.entries[id as usize].parent {
                NO_PARENT => {}
                p => targets.push((p, idx.path(p), false)),
            }
        }
    }
    targets.sort_by_key(|t| (t.0, !t.2));
    targets.dedup_by_key(|t| t.0);

    let children = children_of(idx, &targets);
    let mut plan = Plan::default();
    // A folder reached twice (a target, and under a deep one) is read once.
    let mut seen = std::collections::HashSet::new();
    // One level at a time, its folders read at once.
    let mut level: Vec<(EntryId, PathBuf, bool)> = targets;
    while !level.is_empty() {
        level.retain(|t| seen.insert(t.0));
        let paths: Vec<&Path> = level.iter().map(|t| t.1.as_path()).collect();
        let listings = walk::read_dirs(&paths);
        let mut next = Vec::new();
        for ((id, path, deep), listing) in std::mem::take(&mut level).into_iter().zip(listings) {
            compare(idx, id, &path, deep, listing, &children, excluded, &mut plan, &mut next, &mut retry);
        }
        level = next;
    }
    plan.delete = with_everything_under(idx, &plan.delete);
    (plan, retry)
}

/// Compares what the index holds in folder `id` with what is on disk.
#[allow(clippy::too_many_arguments)]
fn compare(
    idx: &Index,
    id: EntryId,
    path: &Path,
    deep: bool,
    listing: io::Result<Vec<Child>>,
    children: &HashMap<EntryId, Vec<EntryId>>,
    excluded: &[PathBuf],
    plan: &mut Plan,
    next: &mut Vec<(EntryId, PathBuf, bool)>,
    retry: &mut Vec<Changed>,
) {
    {
        let listing = match listing {
            Ok(listing) => listing,
            Err(err) if gone(&err) => {
                if let Some(parent) = path.parent()
                    && idx.entries[id as usize].parent != NO_PARENT
                {
                    retry.push(Changed { path: parent.to_path_buf(), deep: false });
                }
                return;
            }
            // Cannot be read (no permission): left as it is.
            Err(_) => return,
        };
        let mut by_name: HashMap<&str, EntryId> = HashMap::new();
        for &child in children.get(&id).map_or(&[][..], Vec::as_slice) {
            // The same name twice (should not happen): the second goes.
            if by_name.insert(idx.name(child), child).is_some() {
                plan.delete.push(child);
            }
        }
        for c in listing {
            match by_name.remove(c.name.as_str()) {
                Some(have) if idx.entries[have as usize].is_dir() == c.is_dir => {
                    let e = &idx.entries[have as usize];
                    let size = if c.is_dir { 0 } else { c.size };
                    if e.size != size || e.modified != stored_time(c.modified) {
                        plan.meta.push((have, size, c.modified));
                    }
                    if deep && c.is_dir && !c.mount {
                        let child_path = path.join(&c.name);
                        if !excluded.contains(&child_path) {
                            next.push((have, child_path, true));
                        }
                    }
                }
                // A file became a folder or the other way round.
                Some(have) => {
                    plan.delete.push(have);
                    plan.add.push((id, path.to_path_buf(), c));
                }
                None => plan.add.push((id, path.to_path_buf(), c)),
            }
        }
        plan.delete.extend(by_name.into_values());
    }
}

/// Whether a folder could not be read because it is no longer there (or is
/// no longer a folder).
fn gone(err: &io::Error) -> bool {
    #[cfg(unix)]
    if matches!(err.raw_os_error(), Some(libc_errno::ENOTDIR | libc_errno::ELOOP)) {
        return true;
    }
    #[cfg(windows)]
    if err.raw_os_error() == Some(267) {
        // ERROR_DIRECTORY: not a folder.
        return true;
    }
    err.kind() == io::ErrorKind::NotFound
}

#[cfg(unix)]
mod libc_errno {
    pub(super) const ENOTDIR: i32 = 20;
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
    pub(super) const ELOOP: i32 = 62;
    #[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "freebsd")))]
    pub(super) const ELOOP: i32 = 40;
}

fn apply_plan(idx: &mut Index, plan: Plan, excluded: &[PathBuf]) -> Vec<(PathBuf, EntryId)> {
    for id in plan.delete {
        if !idx.entries[id as usize].deleted() {
            idx.mark_deleted(id);
            idx.note_changed(id);
        }
    }
    for (id, size, modified) in plan.meta {
        idx.set_meta(id, size, modified);
        idx.note_changed(id);
    }
    let mut todo = Vec::new();
    for (parent, dir, c) in plan.add {
        let id = idx.push(&c.name, parent, c.is_dir, c.size, c.modified);
        idx.note_changed(id);
        let path = dir.join(&c.name);
        if c.is_dir && !c.mount && !excluded.contains(&path) {
            todo.push((path, id));
        }
    }
    todo
}

/// For each path: the folder it names, or the deepest folder of it that the
/// index holds (then false). None if no root of the index holds it.
fn resolve<'a>(idx: &Index, paths: impl Iterator<Item = &'a Path>) -> Vec<Option<(EntryId, bool)>> {
    // Every folder by (parent, name), in one pass: then each path is a few
    // lookups, however many paths and however deep.
    let mut roots: Vec<EntryId> = Vec::new();
    let mut dirs: HashMap<(EntryId, &str), EntryId> = HashMap::new();
    for (id, e) in idx.entries.iter().enumerate() {
        if !e.is_dir() || e.deleted() {
            continue;
        }
        if e.parent == NO_PARENT {
            roots.push(id as EntryId);
        } else {
            dirs.insert((e.parent, idx.name_of(e)), id as EntryId);
        }
    }
    paths
        .map(|path| {
            let root =
                roots.iter().copied().filter(|&r| path.starts_with(idx.name(r))).max_by_key(|&r| idx.name(r).len())?;
            let rest = path.strip_prefix(idx.name(root)).ok()?;
            let mut at = root;
            for c in rest.components() {
                let Component::Normal(name) = c else { continue };
                match dirs.get(&(at, &*name.to_string_lossy())) {
                    Some(&id) => at = id,
                    None => return Some((at, false)),
                }
            }
            Some((at, true))
        })
        .collect()
}

/// What the index holds directly in each target folder, and for deep
/// targets in every folder under them too.
fn children_of(idx: &Index, targets: &[(EntryId, PathBuf, bool)]) -> HashMap<EntryId, Vec<EntryId>> {
    let n = idx.entries.len();
    let mut direct = vec![false; n];
    let mut deep = vec![false; n];
    for &(id, _, d) in targets {
        direct[id as usize] = true;
        deep[id as usize] |= d;
    }
    let inside = if deep.iter().any(|&d| d) { Some(under(idx, &deep)) } else { None };
    let mut out: HashMap<EntryId, Vec<EntryId>> = HashMap::new();
    for (id, e) in idx.entries.iter().enumerate() {
        let p = e.parent;
        if p == NO_PARENT || e.deleted() {
            continue;
        }
        if direct[p as usize] || inside.as_ref().is_some_and(|m| m[p as usize]) {
            out.entry(p).or_default().push(id as EntryId);
        }
    }
    out
}

/// For every entry: whether it is marked or inside a marked folder.
fn under(idx: &Index, marked: &[bool]) -> Vec<bool> {
    const UNKNOWN: u8 = 0;
    const YES: u8 = 1;
    const NO: u8 = 2;
    let n = idx.entries.len();
    let mut state = vec![UNKNOWN; n];
    let mut chain = Vec::new();
    for start in 0..n {
        let mut cur = start;
        let verdict = loop {
            if state[cur] != UNKNOWN {
                break state[cur];
            }
            if marked[cur] {
                state[cur] = YES;
                break YES;
            }
            // Bounded, so a damaged index cannot loop here.
            if chain.len() > n {
                break NO;
            }
            chain.push(cur);
            match idx.entries[cur].parent {
                NO_PARENT => break NO,
                p => cur = p as usize,
            }
        };
        for c in chain.drain(..) {
            state[c] = verdict;
        }
    }
    state.into_iter().map(|s| s == YES).collect()
}

/// These entries and, for folders, everything under them (live entries only).
fn with_everything_under(idx: &Index, ids: &[EntryId]) -> Vec<EntryId> {
    if !ids.iter().any(|&id| idx.entries[id as usize].is_dir()) {
        return ids.to_vec();
    }
    let mut marked = vec![false; idx.entries.len()];
    for &id in ids {
        marked[id as usize] = true;
    }
    under(idx, &marked)
        .into_iter()
        .enumerate()
        .filter(|&(id, inside)| inside && !idx.entries[id].deleted())
        .map(|(id, _)| id as EntryId)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::Arc;
    use std::sync::atomic::Ordering;

    fn names(idx: &Index, q: &str) -> Vec<String> {
        let mut v: Vec<String> = idx.search(q).iter().map(|&id| idx.path(id).to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    /// Every live entry's path, sorted.
    fn all(idx: &Index) -> Vec<(String, bool, u64)> {
        let mut v: Vec<(String, bool, u64)> = (0..idx.len() as EntryId)
            .filter(|&id| !idx.entries[id as usize].deleted())
            .map(|id| (idx.path(id).to_string_lossy().into_owned(), idx.is_dir(id), idx.size(id)))
            .collect();
        v.sort();
        v
    }

    fn scan(root: &Path) -> Arc<RwLock<Index>> {
        let index = Arc::new(RwLock::new(Index::default()));
        let p = crate::scan_in_background(vec![root.to_path_buf()], Vec::new(), index.clone());
        while !p.done.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        index
    }

    #[test]
    fn folders_read_again_match_a_new_scan() {
        let tmp = std::env::temp_dir().join(format!("spotty-live-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("a/b/c")).unwrap();
        fs::create_dir_all(tmp.join("old/deep")).unwrap();
        fs::write(tmp.join("a/one.txt"), "1").unwrap();
        fs::write(tmp.join("a/b/two.txt"), "22").unwrap();
        fs::write(tmp.join("old/deep/x.md"), "x").unwrap();
        fs::write(tmp.join("flip"), "file then folder").unwrap();
        let tmp = tmp.canonicalize().unwrap();
        let index = scan(&tmp);
        let since = index.read().unwrap().change_seq();

        // Added, removed, resized, renamed, a folder moved with its contents,
        // a file turned into a folder, and a new folder with files in it.
        fs::write(tmp.join("a/new.txt"), "new").unwrap();
        fs::remove_file(tmp.join("a/one.txt")).unwrap();
        fs::write(tmp.join("a/b/two.txt"), "x".repeat(10_000)).unwrap();
        fs::rename(tmp.join("old"), tmp.join("a/b/c/moved")).unwrap();
        fs::remove_file(tmp.join("flip")).unwrap();
        fs::create_dir_all(tmp.join("flip/inner")).unwrap();
        fs::write(tmp.join("flip/inner/f.txt"), "f").unwrap();
        fs::create_dir_all(tmp.join("fresh/sub")).unwrap();
        fs::write(tmp.join("fresh/sub/z.txt"), "z").unwrap();

        // Only some of the folders are reported, one of them twice and one
        // that is gone: the rest is found from there.
        let report = |p: PathBuf, deep: bool| Changed { path: p, deep };
        let changed = vec![
            report(tmp.clone(), false),
            report(tmp.join("a"), false),
            report(tmp.join("a"), false),
            report(tmp.join("a/b"), false),
            report(tmp.join("a/b/c"), false),
            report(tmp.join("old/deep"), false),
        ];
        assert!(apply(&index, &[], changed));
        let fresh = scan(&tmp);
        assert_eq!(all(&index.read().unwrap()), all(&fresh.read().unwrap()));
        {
            let idx = index.read().unwrap();
            assert!(names(&idx, "one.txt").is_empty());
            assert_eq!(names(&idx, "x.md"), [tmp.join("a/b/c/moved/deep/x.md").to_string_lossy()]);
            // The length, or the blocks it takes on disk (macOS).
            assert!((10_000..16_384).contains(&idx.size(idx.search("two.txt")[0])));
            assert!(idx.changed_since(since).is_some_and(|c| !c.is_empty()));
        }

        // A deep change finds what a shallow one would miss.
        fs::write(tmp.join("a/b/c/moved/deep/y.md"), "y").unwrap();
        assert!(!apply(&index, &[], vec![report(tmp.join("a"), false)]), "nothing in a itself changed");
        assert!(apply(&index, &[], vec![report(tmp.join("a"), true)]));
        assert_eq!(names(&index.read().unwrap(), "y.md").len(), 1);
        // Then it settles. NTFS updates the time a folder shows in its
        // parent's listing lazily, so one more pass may still pick it up.
        assert!(
            (0..3).any(|_| !apply(&index, &[], vec![report(tmp.clone(), true)])),
            "reading the same folders again keeps finding changes"
        );
        assert_eq!(all(&index.read().unwrap()), all(&scan(&tmp).read().unwrap()));

        // Excluded folders are left alone.
        fs::write(tmp.join("fresh/sub/skip.txt"), "s").unwrap();
        assert!(!apply(&index, &[tmp.join("fresh")], vec![report(tmp.join("fresh/sub"), false)]));
        fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn tidy_drops_what_is_covered() {
        // "/a" is not absolute on Windows: start from a root that is.
        let root = PathBuf::from(if cfg!(windows) { "C:\\" } else { "/" });
        let p = |p: &str| root.join(p.trim_start_matches('/'));
        let c = |s: &str, deep| Changed { path: p(s), deep };
        let got = tidy(
            vec![
                c("/a/b", false),
                c("/a", true),
                c("/a/b/c", true),
                c("/ab", false),
                c("/x", false),
                c("/x", true),
                c("/skip/y", false),
            ],
            &[p("/skip")],
        );
        assert_eq!(got, [c("/a", true), c("/ab", false), c("/x", true)]);
    }
}
