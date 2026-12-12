//! What a search box query means.
//!
//! - `report 2026`: names containing every word (case ignored)
//! - `"annual report"`: a phrase with spaces in it
//! - `-temp`: names *not* containing a word (any term can be negated)
//! - `ext:pdf` or `ext:pdf;docx`: files with one of these extensions
//! - `path:projects` or any word with `\` or `/` in it, like `src\main`:
//!   the full path contains it

use rayon::prelude::*;

use crate::{Entry, EntryId, Index, NO_PARENT, SortKey};

#[derive(Debug, PartialEq)]
enum Filter {
    Name(String),
    Ext(Vec<String>),
    Path(String),
}

#[derive(Debug, PartialEq)]
struct Term {
    filter: Filter,
    negated: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Query {
    terms: Vec<Term>,
}

/// Splits on whitespace, keeping "quoted phrases" together. A quote may
/// start mid-word (`path:"Program Files"`).
fn tokens(query: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut any = false;
    for ch in query.chars() {
        match ch {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => {
                cur.push(c);
                any = true;
            }
        }
    }
    if any {
        out.push(cur);
    }
    out
}

/// `/` and `\` both separate folders; paths are matched with `\` on Windows.
fn normalize_path(s: &str) -> String {
    let sep = std::path::MAIN_SEPARATOR;
    s.chars().map(|c| if c == '/' || c == '\\' { sep } else { c }).collect()
}

impl Query {
    pub(crate) fn parse(query: &str) -> Query {
        let mut terms = Vec::new();
        for token in tokens(query) {
            if token == "-" {
                continue;
            }
            let (negated, body) = match token.strip_prefix('-') {
                Some(rest) if !rest.is_empty() => (true, rest),
                _ => (false, token.as_str()),
            };
            let lower = body.to_lowercase();
            let filter = if let Some(exts) = lower.strip_prefix("ext:") {
                let exts: Vec<String> = exts
                    .split([';', ','])
                    .map(|e| e.trim_start_matches('.').to_string())
                    .filter(|e| !e.is_empty())
                    .collect();
                if exts.is_empty() {
                    // Still being typed: "ext:" alone matches everything.
                    continue;
                }
                Filter::Ext(exts)
            } else if let Some(path) = lower.strip_prefix("path:") {
                if path.is_empty() {
                    continue;
                }
                Filter::Path(normalize_path(path))
            } else if lower.contains(['\\', '/']) {
                Filter::Path(normalize_path(&lower))
            } else if lower.is_empty() {
                continue;
            } else {
                Filter::Name(lower)
            };
            terms.push(Term { filter, negated });
        }
        Query { terms }
    }

    fn needs_paths(&self) -> bool {
        self.terms.iter().any(|t| matches!(t.filter, Filter::Path(_)))
    }
}

/// Lowercased full paths of folders, built only when a query looks at paths.
struct FolderPaths(Vec<Option<Box<str>>>);

impl FolderPaths {
    fn build(index: &Index) -> FolderPaths {
        let entries = &index.entries;
        let mut paths: Vec<Option<Box<str>>> = vec![None; entries.len()];
        let mut chain = Vec::new();
        for start in 0..entries.len() {
            if !entries[start].is_dir() || paths[start].is_some() {
                continue;
            }
            // Walk up to a folder whose path is known, then build down.
            let mut cur = start as EntryId;
            while cur != NO_PARENT && paths[cur as usize].is_none() {
                chain.push(cur);
                cur = entries[cur as usize].parent;
            }
            while let Some(id) = chain.pop() {
                let e = &entries[id as usize];
                let path = match e.parent {
                    NO_PARENT => index.lower_name(e).into_owned(),
                    p => join(paths[p as usize].as_deref().unwrap_or(""), &index.lower_name(e)),
                };
                paths[id as usize] = Some(path.into_boxed_str());
            }
        }
        FolderPaths(paths)
    }

    fn of(&self, id: EntryId) -> &str {
        self.0.get(id as usize).and_then(|p| p.as_deref()).unwrap_or("")
    }
}

fn join(folder: &str, name: &str) -> String {
    let sep = std::path::MAIN_SEPARATOR;
    if folder.ends_with(sep) || folder.is_empty() {
        format!("{folder}{name}")
    } else {
        format!("{folder}{sep}{name}")
    }
}

impl Term {
    fn matches(&self, idx: &Index, e: &Entry, folders: Option<&FolderPaths>) -> bool {
        let hit = match &self.filter {
            Filter::Name(t) => idx.name_contains(e, t),
            Filter::Ext(exts) => {
                let ext = idx.ext_of(e);
                !ext.is_empty() && exts.iter().any(|x| same_ext(ext, x))
            }
            Filter::Path(t) => {
                let folders = folders.expect("folder paths are built for path terms");
                let parent = folders.of(e.parent);
                // Inside the folder path alone, or reaching into the name.
                parent.contains(t.as_str()) || join(parent, &idx.lower_name(e)).contains(t.as_str())
            }
        };
        hit != self.negated
    }
}

/// An extension as written against one from the query (lowercase).
fn same_ext(ext: &str, wanted: &str) -> bool {
    if ext.is_ascii() { ext.eq_ignore_ascii_case(wanted) } else { crate::lowercase(ext) == wanted }
}

impl Index {
    /// Brings results up to date with what changed since change `since`
    /// (see [`Index::change_seq`]): the changed entries are taken out and
    /// those that still match put back in place, instead of searching and
    /// sorting everything again. `results` came from [`Index::search`] with
    /// `query`, then [`Index::sort`] with `sort` if any. False when that
    /// cannot be done (too much changed, or the query looks at paths, which
    /// a renamed folder changes for everything in it): search again.
    pub fn update_results(
        &self,
        results: &mut Vec<EntryId>,
        query: &str,
        sort: Option<(SortKey, bool)>,
        since: u64,
    ) -> bool {
        let Some(changed) = self.changed_since(since) else { return false };
        let query = Query::parse(query);
        if changed.len() > 50_000 || query.needs_paths() {
            return false;
        }
        if changed.is_empty() {
            return true;
        }
        // Out: every changed entry (one bit per entry).
        let mut touched = vec![0u64; self.entries.len().div_ceil(64)];
        for &id in changed {
            touched[id as usize / 64] |= 1 << (id % 64);
        }
        let is_touched = |id: EntryId| touched[id as usize / 64] & (1 << (id % 64)) != 0;
        results.retain(|&id| !is_touched(id));

        // In: those that match, in result order. Ties go by id, as in a full
        // search and sort.
        let rank = |id: EntryId| -> (u128, EntryId) {
            match sort {
                Some((key, _)) => (self.sort_key(id, key), id),
                None => ((!self.is_dir(id)) as u128, id),
            }
        };
        let descending = matches!(sort, Some((_, true)));
        let before = |a: (u128, EntryId), b: (u128, EntryId)| if descending { a > b } else { a < b };
        let mut fresh: Vec<EntryId> = changed.to_vec();
        fresh.sort_unstable();
        fresh.dedup();
        // Each new entry ranked once: one that is not in the sort orders yet
        // is placed by comparing names.
        let mut fresh: Vec<(u128, EntryId)> = fresh
            .into_iter()
            .filter(|&id| {
                let e = &self.entries[id as usize];
                e.parent != NO_PARENT && !e.deleted() && query.terms.iter().all(|t| t.matches(self, e, None))
            })
            .map(rank)
            .collect();
        if fresh.is_empty() {
            return true;
        }
        fresh.sort_unstable_by(|&a, &b| if descending { b.cmp(&a) } else { a.cmp(&b) });
        let mut merged = Vec::with_capacity(results.len() + fresh.len());
        let mut from = 0;
        for (key, id) in fresh {
            let at = from + results[from..].partition_point(|&o| before(rank(o), (key, id)));
            merged.extend_from_slice(&results[from..at]);
            merged.push(id);
            from = at;
        }
        merged.extend_from_slice(&results[from..]);
        *results = merged;
        true
    }

    /// Ids of every entry that matches `query` (see the module docs for
    /// what it may hold); every entry when it is empty. Folders first, then
    /// files, each in scan order.
    pub fn search(&self, query: &str) -> Vec<EntryId> {
        let query = Query::parse(query);
        let folders = query.needs_paths().then(|| FolderPaths::build(self));
        let folders = folders.as_ref();
        let mut hits: Vec<EntryId> = self
            .entries
            .par_iter()
            .enumerate()
            .filter(|(_, e)| {
                // Roots carry a full path as their name; skip them.
                e.parent != NO_PARENT
                    && !e.deleted()
                    && query.terms.iter().all(|t| t.matches(self, e, folders))
            })
            .map(|(i, _)| i as EntryId)
            .collect();
        hits.par_sort_by_key(|&id| !self.entries[id as usize].is_dir());
        hits
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_quotes_and_prefixes() {
        assert_eq!(tokens(r#"a  "b c" path:"Program Files" -d"#), ["a", "b c", "path:Program Files", "-d"]);
        let q = Query::parse("Report -TEMP ext:.PDF;docx src/main");
        assert_eq!(
            q.terms,
            [
                Term { filter: Filter::Name("report".into()), negated: false },
                Term { filter: Filter::Name("temp".into()), negated: true },
                Term { filter: Filter::Ext(vec!["pdf".into(), "docx".into()]), negated: false },
                Term { filter: Filter::Path(normalize_path("src/main")), negated: false },
            ]
        );
        // Half-typed filters and a lone "-" match everything.
        assert!(Query::parse("ext: path: -").terms.is_empty());
    }
}
