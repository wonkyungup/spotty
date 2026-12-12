//! Precomputed sort orders, so sorting a million results compares integers
//! instead of strings or rebuilt paths.
//!
//! Built once after the scan (about a second for 1.6M entries) and rebuilt
//! in the background when many entries have changed since. Entries added or
//! renamed after the last build get a key by binary search instead, so the
//! order stays right in between.

use std::collections::HashSet;

use rayon::prelude::*;

use crate::{EntryId, Index, NO_PARENT, SortKey};

pub(crate) const UNRANKED: u32 = u32::MAX;
/// Rebuild once this many entries were added or renamed since the last build.
pub(crate) const REBUILD_AFTER: usize = 20_000;

#[derive(Debug, Default)]
pub(crate) struct Ranks {
    /// Position of each entry in name order.
    pub(crate) name: Vec<u32>,
    /// Entry ids in name order.
    pub(crate) by_name: Vec<EntryId>,
    /// Position of each folder in path order (depth-first, siblings by name).
    pub(crate) folder: Vec<u32>,
    /// Every extension seen, sorted.
    pub(crate) exts: Vec<Box<str>>,
    /// Entries added or renamed since this was built.
    pub(crate) stale: usize,
}

impl Ranks {
    pub(crate) fn build(index: &Index) -> Ranks {
        let entries = &index.entries;
        let n = entries.len();

        let mut by_name: Vec<EntryId> = (0..n as EntryId).collect();
        by_name.par_sort_by(|&a, &b| index.cmp_names(&entries[a as usize], &entries[b as usize]));
        let mut name = vec![0u32; n];
        for (rank, &id) in by_name.iter().enumerate() {
            name[id as usize] = rank as u32;
        }

        // Folders grouped under their parent, siblings in name order.
        let mut dirs: Vec<EntryId> = (0..n as EntryId)
            .filter(|&i| entries[i as usize].is_dir() && !entries[i as usize].deleted())
            .collect();
        dirs.par_sort_by_key(|&d| ((entries[d as usize].parent as u64) << 32) | name[d as usize] as u64);
        let mut first = vec![u32::MAX; n];
        let mut count = vec![0u32; n];
        let mut roots = Vec::new();
        for (i, &d) in dirs.iter().enumerate() {
            match entries[d as usize].parent {
                NO_PARENT => roots.push(d),
                p => {
                    let p = p as usize;
                    if first[p] == u32::MAX {
                        first[p] = i as u32;
                    }
                    count[p] += 1;
                }
            }
        }
        // Depth-first walk numbers the folders in path order.
        let mut folder = vec![UNRANKED; n];
        let mut next = 0u32;
        let mut stack: Vec<EntryId> = roots.into_iter().rev().collect();
        while let Some(d) = stack.pop() {
            folder[d as usize] = next;
            next += 1;
            let start = first[d as usize];
            if start != u32::MAX {
                let range = start as usize..(start + count[d as usize]) as usize;
                stack.extend(dirs[range].iter().rev());
            }
        }

        // Lowercased; a copy is made only for an extension not seen yet.
        let exts = entries
            .par_iter()
            .fold(HashSet::new, |mut seen: HashSet<Box<str>>, e| {
                let ext = index.lower_ext(e);
                if !seen.contains(&*ext) {
                    seen.insert(ext.into());
                }
                seen
            })
            .reduce(HashSet::new, |mut a, b| {
                a.extend(b);
                a
            });
        let mut exts: Vec<Box<str>> = exts.into_iter().collect();
        exts.sort();

        Ranks { name, by_name, folder, exts, stale: 0 }
    }

    /// Marks an entry renamed: its stored ranks no longer apply.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn invalidate(&mut self, id: EntryId) {
        if let Some(r) = self.name.get_mut(id as usize) {
            *r = UNRANKED;
        }
        self.stale += 1;
    }

    pub(crate) fn note_added(&mut self) {
        self.stale += 1;
    }
}

impl Index {
    /// Ranked entries get odd keys, others the even key just before the
    /// ranked entry they would precede, so the two never tie.
    fn name_key(&self, id: EntryId) -> u64 {
        match self.ranks.name.get(id as usize) {
            Some(&r) if r != UNRANKED => r as u64 * 2 + 1,
            // Added or renamed since the build: find where it would go.
            _ => {
                let e = &self.entries[id as usize];
                self.ranks
                    .by_name
                    .partition_point(|&o| self.cmp_names(&self.entries[o as usize], e).is_lt())
                    as u64
                    * 2
            }
        }
    }

    /// Path-order position of a folder; new folders borrow their parent's.
    fn folder_key(&self, mut id: EntryId) -> u32 {
        while id != NO_PARENT {
            match self.ranks.folder.get(id as usize) {
                Some(&r) if r != UNRANKED => return r,
                _ => id = self.entries[id as usize].parent,
            }
        }
        0
    }

    fn ext_key(&self, id: EntryId) -> u32 {
        let ext = self.lower_ext(&self.entries[id as usize]);
        self.ranks.exts.partition_point(|e| **e < *ext) as u32
    }

    pub(crate) fn sort_key(&self, id: EntryId, key: SortKey) -> u128 {
        let e = &self.entries[id as usize];
        let name = self.name_key(id) as u128;
        match key {
            SortKey::Name => name,
            // Folder path first, then name within the folder.
            SortKey::Path => {
                let folder = match e.parent {
                    NO_PARENT => 0,
                    p => self.folder_key(p) as u128 + 1,
                };
                (folder << 40) | name
            }
            // Folders before files, then by extension.
            SortKey::Kind => {
                let file = (!e.is_dir()) as u128;
                (file << 100) | ((self.ext_key(id) as u128) << 40) | name
            }
            SortKey::Modified => (((e.modified as i128 + (1 << 62)) as u128) << 40) | name,
            SortKey::Size => ((e.size as u128) << 40) | name,
        }
    }

    /// Sorts ids in place by one column; ties go by name.
    pub fn sort(&self, ids: &mut [EntryId], key: SortKey, descending: bool) {
        let mut keyed: Vec<(u128, EntryId)> =
            ids.par_iter().map(|&id| (self.sort_key(id, key), id)).collect();
        if descending {
            keyed.par_sort_unstable_by(|a, b| b.cmp(a));
        } else {
            keyed.par_sort_unstable();
        }
        for (slot, (_, id)) in ids.iter_mut().zip(keyed) {
            *slot = id;
        }
    }

    /// True when enough has changed that the ranks should be rebuilt.
    pub(crate) fn ranks_stale(&self) -> bool {
        self.ranks.stale >= REBUILD_AFTER || self.ranks.name.len() < self.entries.len() / 2
    }
}
