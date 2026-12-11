//! The index saved to disk, so the next start shows results at once instead
//! of reading the MFT again (what Everything does with Everything.db).
//!
//! Saved with the change journal position it matches. On load, the journal
//! replays whatever changed while Spotty was closed. If the journal was reset
//! or has dropped those changes, the cache is ignored and the volume is
//! scanned again.
//!
//! Deleted entries are left out when saving and ids renumbered; the sort
//! orders are saved with them, so nothing has to be rebuilt on load.

use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use crate::ranks::{Ranks, UNRANKED};
use crate::{Entry, EntryId, Index, NO_PARENT};

const MAGIC: &[u8; 4] = b"SPTY";
const VERSION: u32 = 1;

/// `%LOCALAPPDATA%\Spotty\index-C.bin` for `C:\`.
pub(crate) fn cache_path(root: &Path) -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    let letter = root.to_string_lossy().chars().next()?.to_ascii_uppercase();
    Some(PathBuf::from(base).join("Spotty").join(format!("index-{letter}.bin")))
}

/// What a cache holds besides the index: the journal it is in step with.
pub(crate) struct Saved {
    pub journal_id: u64,
    pub usn: i64,
}

pub(crate) fn save(idx: &Index, path: &Path) -> io::Result<()> {
    let n = idx.entries.len();
    // Keep live entries whose folders are all live too.
    let mut keep: Vec<bool> = idx.entries.iter().map(|e| !e.deleted).collect();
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
    w.write_all(&idx.journal.0.to_le_bytes())?;
    w.write_all(&idx.journal.1.to_le_bytes())?;

    w.write_all(&next.to_le_bytes())?;
    for (i, e) in idx.entries.iter().enumerate() {
        if !keep[i] {
            continue;
        }
        let flags = e.is_dir as u8 | (e.lower.is_some() as u8) << 1;
        w.write_all(&[flags])?;
        write_str(&mut w, &e.name)?;
        if let Some(lower) = &e.lower {
            write_str(&mut w, lower)?;
        }
        w.write_all(&map(e.parent).to_le_bytes())?;
        w.write_all(&e.size.to_le_bytes())?;
        w.write_all(&e.modified.to_le_bytes())?;
    }

    w.write_all(&(idx.record_ids.len() as u32).to_le_bytes())?;
    for &id in &idx.record_ids {
        w.write_all(&map(id).to_le_bytes())?;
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
    fs::rename(&tmp, path)
}

/// Reads a cache into a fresh index (ranks included).
pub(crate) fn load(path: &Path) -> io::Result<(Index, Saved)> {
    let mut bytes = Vec::new();
    File::open(path)?.read_to_end(&mut bytes)?;
    let mut r = Reader { b: &bytes, at: 0 };
    if r.take(4)? != MAGIC || r.u32()? != VERSION {
        return Err(bad());
    }
    let saved = Saved { journal_id: r.u64()?, usn: r.u64()? as i64 };

    let count = r.u32()? as usize;
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        let flags = r.take(1)?[0];
        let name = r.string()?;
        let lower = if flags & 2 != 0 { Some(r.string()?) } else { None };
        let parent = r.u32()?;
        if parent != NO_PARENT && parent as usize >= count {
            return Err(bad());
        }
        entries.push(Entry {
            name,
            lower,
            parent,
            is_dir: flags & 1 != 0,
            size: r.u64()?,
            modified: r.u64()? as i64,
            deleted: false,
        });
    }
    let record_ids = r.u32s()?;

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
    if r.take(4)? != MAGIC {
        return Err(bad());
    }

    let index = Index {
        entries,
        deleted: 0,
        ranks: Ranks { name, by_name, folder, exts, stale },
        record_ids,
        journal: (saved.journal_id, saved.usn),
    };
    Ok((index, saved))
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

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        let s = self.b.get(self.at..self.at + n).ok_or_else(bad)?;
        self.at += n;
        Ok(s)
    }
    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn string(&mut self) -> io::Result<Box<str>> {
        let len = u16::from_le_bytes(self.take(2)?.try_into().unwrap()) as usize;
        std::str::from_utf8(self.take(len)?).map(Into::into).map_err(|_| bad())
    }
    fn u32s(&mut self) -> io::Result<Vec<u32>> {
        let len = self.u32()? as usize;
        let raw = self.take(len.checked_mul(4).ok_or_else(bad)?)?;
        Ok(raw.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect())
    }
}
