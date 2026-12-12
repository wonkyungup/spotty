//! What a search box query means.
//!
//! - `report 2026`: names containing every word (case ignored)
//! - `"annual report"`: a phrase with spaces in it
//! - `-temp`: names *not* containing a word (any term can be negated)
//! - `ext:pdf` or `ext:pdf;docx`: files with one of these extensions
//! - `path:projects` or any word with `\` or `/` in it, like `src\main`:
//!   the full path contains it
//! - `size:>100mb`, `size:<1kb`, `size:10mb..1gb`, `size:100mb` (that
//!   much or more), `size:empty`: files by size
//! - `dm:today`, `dm:yesterday`, `dm:7d` (also `2w`, `3m`, `1y`: that
//!   long ago until now), `dm:2026-12-01`, `dm:2026-12`, `dm:2026`, with
//!   `>`, `<` or `a..b` too: by date modified, in local time
//!
//! - `kind:image` (also `document`, `video`, `audio`, `archive`, `program`,
//!   `code`; several with `;`): files with one of that kind's extensions
//! - `type:file`, `type:folder`: only files, or only folders
//! - `dupe:`: files whose name (case ignored) and size another file shares
//!
//! Korean works as well: `크기:`, `날짜:`, `오늘`, `어제`, `7일`, `2주`,
//! `3개월`, `1년`, `종류:이미지`, `종류:문서`, `type:폴더`.

use chrono::{DateTime, Local, Months, NaiveDate, TimeZone};
use rayon::prelude::*;

use crate::{Entry, EntryId, Index, NO_PARENT, SortKey};

#[derive(Debug, PartialEq)]
enum Filter {
    Name(String),
    Ext(Vec<String>),
    Path(String),
    /// File size in bytes: from (inclusive) to (exclusive).
    Size(u64, u64),
    /// Modification time in Unix seconds: from (inclusive) to (exclusive).
    Modified(i64, i64),
    /// Folders (true) or files (false) only.
    Dir(bool),
    /// Files with the same name and size as another.
    Dupe,
}

/// Kinds of file, by extension: what `kind:` offers, with the words that
/// name each (English, Korean, Japanese, Chinese).
const KINDS: &[(&[&str], &[&str])] = &[
    (
        &["image", "images", "photo", "picture", "이미지", "사진", "그림", "画像", "写真", "图片", "照片"],
        &["jpg", "jpeg", "png", "gif", "bmp", "webp", "heic", "heif", "tif", "tiff", "svg", "ico", "avif", "raw", "cr2", "cr3", "nef", "arw", "dng", "psd"],
    ),
    (
        &["video", "videos", "movie", "동영상", "영상", "비디오", "動画", "ビデオ", "视频"],
        &["mp4", "mkv", "avi", "mov", "wmv", "flv", "webm", "m4v", "mpg", "mpeg", "ts", "m2ts", "3gp"],
    ),
    (
        &["audio", "music", "sound", "음악", "오디오", "소리", "音楽", "オーディオ", "音乐", "音频"],
        &["mp3", "wav", "flac", "aac", "m4a", "ogg", "wma", "opus", "mid", "midi", "aiff"],
    ),
    (
        &["document", "documents", "doc", "docs", "문서", "文書", "ドキュメント", "文档"],
        &["pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "hwp", "hwpx", "txt", "rtf", "odt", "ods", "odp", "csv", "md", "epub", "pages", "numbers", "key"],
    ),
    (
        &["archive", "archives", "zip", "compressed", "압축", "圧縮", "アーカイブ", "压缩"],
        &["zip", "rar", "7z", "tar", "gz", "bz2", "xz", "tgz", "zst", "cab", "iso", "alz", "egg"],
    ),
    (
        &["program", "programs", "app", "exe", "executable", "프로그램", "실행", "실행파일", "앱", "プログラム", "アプリ", "程序", "应用"],
        &["exe", "msi", "msix", "appx", "bat", "cmd", "ps1", "com", "lnk"],
    ),
    (
        &["code", "source", "코드", "소스", "コード", "ソース", "代码", "源码"],
        &["rs", "c", "cc", "cpp", "h", "hpp", "cs", "java", "kt", "py", "js", "mjs", "ts", "jsx", "tsx", "go", "rb", "php", "swift", "html", "css", "scss", "json", "toml", "yaml", "yml", "xml", "sql", "sh", "vue", "dart", "lua"],
    ),
];

/// `image;video`: every extension of those kinds. None if a word is not a kind.
fn kind_exts(v: &str) -> Option<Vec<String>> {
    let mut exts: Vec<String> = Vec::new();
    for word in v.split([';', ',']).filter(|w| !w.is_empty()) {
        let (_, list) = KINDS.iter().find(|(names, _)| names.contains(&word))?;
        exts.extend(list.iter().map(|e| e.to_string()));
    }
    exts.sort();
    exts.dedup();
    (!exts.is_empty()).then_some(exts)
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

/// Whether a single filter (`size:>1mb`, `-temp`) means something; a
/// half-written one (`size:>`, `kind:imag`) does not.
pub fn is_filter(token: &str) -> bool {
    !Query::parse(token).terms.is_empty()
}

impl Query {
    pub(crate) fn parse(query: &str) -> Query {
        Self::parse_at(query, Local::now())
    }

    /// `now` is what `today` and `7d` count from.
    fn parse_at(query: &str, now: DateTime<Local>) -> Query {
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
            } else if strip_any(&lower, &["dupe:", "중복:"]).is_some() {
                Filter::Dupe
            } else if let Some(v) = strip_any(&lower, &["kind:", "종류:"]) {
                let Some(exts) = kind_exts(v) else { continue };
                Filter::Ext(exts)
            } else if let Some(v) = lower.strip_prefix("type:") {
                match v {
                    "folder" | "folders" | "dir" | "폴더" | "フォルダー" | "文件夹" => Filter::Dir(true),
                    "file" | "files" | "파일" | "ファイル" | "文件" => Filter::Dir(false),
                    _ => continue,
                }
            } else if let Some(v) = strip_any(&lower, &["size:", "크기:"]) {
                // Half-typed values match everything until they make sense.
                let Some((from, to)) = parse_size(v) else { continue };
                Filter::Size(from, to)
            } else if let Some(v) = strip_any(&lower, &["dm:", "modified:", "날짜:"]) {
                let Some((from, to)) = parse_modified(v, now) else { continue };
                Filter::Modified(from, to)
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

    fn needs_dupes(&self) -> bool {
        self.terms.iter().any(|t| t.filter == Filter::Dupe)
    }

    /// `dm:today` and `dm:7d` move with the clock.
    fn has_dates(&self) -> bool {
        self.terms.iter().any(|t| matches!(t.filter, Filter::Modified(..)))
    }
}

fn strip_any<'a>(s: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    prefixes.iter().find_map(|p| s.strip_prefix(p))
}

/// `>x`, `>=x`, `<x`, `<=x`, `=x`, `a..b` or `x`, where each value stands
/// for a span [start, end) (a day, a month, a number of bytes). True when it
/// was a bare value.
fn parse_range<T: Copy>(
    v: &str,
    span: impl Fn(&str) -> Option<(T, T)>,
    lowest: T,
    highest: T,
) -> Option<((T, T), bool)> {
    let range = if let Some(x) = v.strip_prefix(">=") {
        (span(x)?.0, highest)
    } else if let Some(x) = v.strip_prefix("<=") {
        (lowest, span(x)?.1)
    } else if let Some(x) = v.strip_prefix('>') {
        (span(x)?.1, highest)
    } else if let Some(x) = v.strip_prefix('<') {
        (lowest, span(x)?.0)
    } else if let Some(x) = v.strip_prefix('=') {
        span(x)?
    } else if let Some((a, b)) = v.split_once("..") {
        (span(a)?.0, span(b)?.1)
    } else {
        return span(v).map(|s| (s, true));
    };
    Some((range, false))
}

/// `100mb`, `1.5g`, `512` (bytes): units of 1024, as Explorer shows sizes.
fn bytes(v: &str) -> Option<(u64, u64)> {
    let split = v.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(v.len());
    let (number, unit) = v.split_at(split);
    let number: f64 = number.parse().ok()?;
    let scale: u64 = match unit {
        "" | "b" => 1,
        "k" | "kb" => 1 << 10,
        "m" | "mb" => 1 << 20,
        "g" | "gb" => 1 << 30,
        "t" | "tb" => 1 << 40,
        _ => return None,
    };
    let x = (number * scale as f64) as u64;
    Some((x, x.saturating_add(1)))
}

fn parse_size(v: &str) -> Option<(u64, u64)> {
    if v == "empty" || v == "비어있음" {
        return Some((0, 1));
    }
    let ((from, to), bare) = parse_range(v, bytes, 0, u64::MAX)?;
    // `size:100mb` means at least that much: exactly 100 MB would find nothing.
    Some(if bare { (from, u64::MAX) } else { (from, to) })
}

/// Unix time of a day's local midnight.
fn midnight(day: NaiveDate) -> Option<i64> {
    let local = Local.from_local_datetime(&day.and_hms_opt(0, 0, 0)?);
    // A clock change at midnight skips it: the day starts an hour later.
    local
        .earliest()
        .or_else(|| Local.from_local_datetime(&day.and_hms_opt(1, 0, 0)?).earliest())
        .map(|t| t.timestamp())
}

/// The span a date value stands for, in Unix seconds.
fn when(v: &str, now: DateTime<Local>) -> Option<(i64, i64)> {
    let today = now.date_naive();
    let day = |d: NaiveDate| Some((midnight(d)?, midnight(d.succ_opt()?)?));
    match v {
        "today" | "오늘" => return day(today),
        "yesterday" | "어제" => return day(today.pred_opt()?),
        _ => {}
    }
    let split = v.find(|c: char| !c.is_ascii_digit()).unwrap_or(v.len());
    let (number, unit) = v.split_at(split);
    if !number.is_empty() && !unit.is_empty() && !unit.starts_with(['-', '.', '/']) {
        // 7d, 2w, 3m, 1y: from that long ago until now (and on).
        let n: u32 = number.parse().ok()?;
        let since = match unit {
            "d" | "일" => now.timestamp() - n as i64 * 86_400,
            "w" | "주" => now.timestamp() - n as i64 * 7 * 86_400,
            "m" | "개월" | "달" => now.checked_sub_months(Months::new(n))?.timestamp(),
            "y" | "년" => now.checked_sub_months(Months::new(n.checked_mul(12)?))?.timestamp(),
            _ => return None,
        };
        return Some((since, i64::MAX));
    }
    let parts: Option<Vec<u32>> = v.split(['-', '.', '/']).map(|p| p.parse().ok()).collect();
    match parts?.as_slice() {
        // Shorter numbers are a year still being typed.
        &[y] if (1970..10_000).contains(&y) => {
            let y = y as i32;
            Some((midnight(NaiveDate::from_ymd_opt(y, 1, 1)?)?, midnight(NaiveDate::from_ymd_opt(y + 1, 1, 1)?)?))
        }
        &[y, m] if y >= 1970 => {
            let first = NaiveDate::from_ymd_opt(y as i32, m, 1)?;
            Some((midnight(first)?, midnight(first.checked_add_months(Months::new(1))?)?))
        }
        &[y, m, d] if y >= 1970 => day(NaiveDate::from_ymd_opt(y as i32, m, d)?),
        _ => None,
    }
}

fn parse_modified(v: &str, now: DateTime<Local>) -> Option<(i64, i64)> {
    parse_range(v, |x| when(x, now), i64::MIN, i64::MAX).map(|(range, _)| range)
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
    fn matches(
        &self,
        idx: &Index,
        id: EntryId,
        e: &Entry,
        folders: Option<&FolderPaths>,
        dupes: Option<&[u64]>,
    ) -> bool {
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
            // Folders have no size of their own.
            Filter::Size(from, to) => !e.is_dir() && (*from..*to).contains(&e.size),
            // 0: the time is unknown.
            Filter::Modified(from, to) => e.modified != 0 && (*from..*to).contains(&(e.modified as i64)),
            Filter::Dir(want) => e.is_dir() == *want,
            Filter::Dupe => dupes.is_some_and(|d| d[id as usize / 64] & (1 << (id % 64)) != 0),
        };
        hit != self.negated
    }
}

/// A name's hash with case ignored, without lowercasing it.
fn lower_hash(name: &str) -> u64 {
    let mix = |h: u64, c: u64| (h.rotate_left(5) ^ c).wrapping_mul(0x517c_c1b7_2722_0a95);
    if name.is_ascii() {
        name.bytes().fold(0, |h, b| mix(h, b.to_ascii_lowercase() as u64))
    } else {
        name.chars().flat_map(char::to_lowercase).fold(0, |h, c| mix(h, c as u64))
    }
}

impl Index {
    /// One bit per entry: files with the same name (case ignored) and size
    /// as another file. Empty files are left out: they would all be twins.
    fn duplicates(&self) -> Vec<u64> {
        let mut keyed: Vec<(u64, u64, EntryId)> = self
            .entries
            .par_iter()
            .enumerate()
            .filter(|(_, e)| !e.is_dir() && !e.deleted() && e.parent != NO_PARENT && e.size > 0)
            .map(|(i, e)| (e.size, lower_hash(self.name_of(e)), i as EntryId))
            .collect();
        keyed.par_sort_unstable();
        let mut bits = vec![0u64; self.entries.len().div_ceil(64)];
        for twins in keyed.chunk_by(|a, b| (a.0, a.1) == (b.0, b.1)) {
            if twins.len() > 1 {
                for &(_, _, id) in twins {
                    bits[id as usize / 64] |= 1 << (id % 64);
                }
            }
        }
        bits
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
        // Dates like today or 7d move with the clock, for entries that did
        // not change too.
        // Whether a file has a twin depends on the others too.
        if changed.len() > 50_000 || query.needs_paths() || query.has_dates() || query.needs_dupes() {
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
                e.parent != NO_PARENT
                    && !e.deleted()
                    && query.terms.iter().all(|t| t.matches(self, id, e, None, None))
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
        let dupes = query.needs_dupes().then(|| self.duplicates());
        let dupes = dupes.as_deref();
        let mut hits: Vec<EntryId> = self
            .entries
            .par_iter()
            .enumerate()
            .filter(|(i, e)| {
                // Roots carry a full path as their name; skip them.
                e.parent != NO_PARENT
                    && !e.deleted()
                    && query.terms.iter().all(|t| t.matches(self, *i as EntryId, e, folders, dupes))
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

    #[test]
    fn kinds_and_types() {
        let filter = |q: &str| Query::parse(q).terms.into_iter().next().map(|t| t.filter);
        let Some(Filter::Ext(images)) = filter("kind:image") else { panic!() };
        assert!(images.contains(&"jpg".to_string()) && images.contains(&"heic".to_string()));
        assert_eq!(filter("종류:사진"), filter("kind:IMAGE"));
        let Some(Filter::Ext(both)) = filter("kind:image;video") else { panic!() };
        assert!(both.contains(&"mp4".to_string()) && both.contains(&"png".to_string()));
        assert_eq!(filter("kind:ima"), None, "still being typed");
        assert_eq!(filter("type:folder"), Some(Filter::Dir(true)));
        assert_eq!(filter("type:파일"), Some(Filter::Dir(false)));
        assert_eq!(filter("type:"), None);
    }

    #[test]
    fn sizes_and_dates() {
        let now = Local::now();
        let filter = |q: &str| Query::parse_at(q, now).terms.into_iter().next().map(|t| t.filter);
        assert_eq!(filter("size:>1kb"), Some(Filter::Size(1025, u64::MAX)));
        assert_eq!(filter("size:<1KB"), Some(Filter::Size(0, 1024)));
        assert_eq!(filter("size:<=1k"), Some(Filter::Size(0, 1025)));
        assert_eq!(filter("크기:1.5mb"), Some(Filter::Size(1_572_864, u64::MAX)));
        assert_eq!(filter("size:10mb..1gb"), Some(Filter::Size(10 << 20, (1 << 30) + 1)));
        assert_eq!(filter("size:empty"), Some(Filter::Size(0, 1)));
        assert_eq!(filter("size:>"), None, "still being typed");
        assert_eq!(filter("size:12xb"), None);

        let day = |y, m, d| midnight(NaiveDate::from_ymd_opt(y, m, d).unwrap()).unwrap();
        assert_eq!(filter("dm:2026-12-01"), Some(Filter::Modified(day(2026, 12, 1), day(2026, 12, 2))));
        assert_eq!(filter("dm:2026/12/01"), Some(Filter::Modified(day(2026, 12, 1), day(2026, 12, 2))));
        assert_eq!(filter("dm:2026.12"), Some(Filter::Modified(day(2026, 12, 1), day(2027, 1, 1))));
        assert_eq!(filter("날짜:2026"), Some(Filter::Modified(day(2026, 1, 1), day(2027, 1, 1))));
        assert_eq!(filter("dm:>2026-01-31"), Some(Filter::Modified(day(2026, 2, 1), i64::MAX)));
        assert_eq!(filter("dm:<2026"), Some(Filter::Modified(i64::MIN, day(2026, 1, 1))));
        assert_eq!(filter("dm:2025..2026-03"), Some(Filter::Modified(day(2025, 1, 1), day(2026, 4, 1))));
        assert_eq!(filter("dm:20"), None, "a year still being typed");
        assert_eq!(filter("dm:2026-13"), None);
        let today = now.date_naive();
        assert_eq!(filter("dm:오늘"), Some(Filter::Modified(midnight(today).unwrap(), midnight(today.succ_opt().unwrap()).unwrap())));
        assert_eq!(filter("dm:yesterday"), Some(Filter::Modified(midnight(today.pred_opt().unwrap()).unwrap(), midnight(today).unwrap())));
        assert_eq!(filter("dm:7일"), Some(Filter::Modified(now.timestamp() - 7 * 86_400, i64::MAX)));
        assert_eq!(filter("dm:2w"), filter("dm:14d"));
        assert_eq!(filter("dm:1y"), filter("dm:12개월"));
    }
}
