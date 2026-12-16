//! Filters as chips in the search box.
//!
//! Typing `/` opens a menu of filters (kind, extension, path, size, date,
//! files or folders).
//! Picking one writes its prefix (`ext:`) and waits, with a hint, for the
//! value; Enter then turns `ext:pdf` into a chip that sits in front of the
//! text. A filter typed by hand becomes a chip the same way. Backspace in an
//! empty box removes the last chip. The search itself still sees one query:
//! the chips' words followed by the text.

use crate::i18n::t;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Kinds of file: images, documents, ...
    Category,
    Ext,
    Path,
    Size,
    Date,
    /// Files or folders only.
    Type,
    /// Not a filter: the `/` menu's last item, which reads every drive
    /// again (as F5 does). It has no prefix and never becomes a chip.
    Reload,
}

pub const KINDS: [Kind; 7] = [Kind::Category, Kind::Type, Kind::Ext, Kind::Path, Kind::Size, Kind::Date, Kind::Reload];

impl Kind {
    /// What is written in the query.
    pub fn prefix(self) -> &'static str {
        match self {
            Kind::Category => "kind:",
            Kind::Ext => "ext:",
            Kind::Path => "path:",
            Kind::Size => "size:",
            Kind::Date => "dm:",
            Kind::Type => "type:",
            Kind::Reload => "",
        }
    }

    /// The icon in front of it in the `/` menu.
    pub fn icon(self) -> &'static str {
        match self {
            Kind::Category => "icons/shapes.svg",
            Kind::Type => "icons/folder.svg",
            Kind::Ext => "icons/file-type.svg",
            Kind::Path => "icons/folder-tree.svg",
            Kind::Size => "icons/hard-drive.svg",
            Kind::Date => "icons/calendar-days.svg",
            Kind::Reload => "icons/refresh-cw.svg",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Kind::Category => t().filter_kind,
            Kind::Ext => t().filter_ext,
            Kind::Path => t().filter_path,
            Kind::Size => t().filter_size,
            Kind::Date => t().filter_date,
            Kind::Type => t().filter_type,
            Kind::Reload => t().reload,
        }
    }

    /// What the filter does, then examples as they are written
    /// (`size:>100mb`) with their meaning.
    pub fn help(self) -> (&'static str, Vec<(&'static str, &'static str)>) {
        let text = match self {
            Kind::Category => t().help_kind,
            Kind::Ext => t().help_ext,
            Kind::Path => t().help_path,
            Kind::Size => t().help_size,
            Kind::Date => t().help_date,
            Kind::Type => t().help_type,
            Kind::Reload => "",
        };
        let mut lines = text.lines();
        let what = lines.next().unwrap_or("");
        let examples = lines.filter_map(|l| l.split_once('|')).collect();
        (what, examples)
    }

    /// Whether `/typed` picks this filter: by its name in the current
    /// language or in English.
    fn matches(self, typed: &str) -> bool {
        let typed = typed.to_lowercase();
        let english: &[&str] = match self {
            Kind::Category => &["kind", "category"],
            Kind::Ext => &["ext", "extension"],
            Kind::Path => &["path", "folder"],
            Kind::Size => &["size"],
            Kind::Date => &["date", "dm", "modified"],
            Kind::Type => &["type", "file", "folder"],
            Kind::Reload => &["refresh", "reload", "index"],
        };
        typed.is_empty()
            || self.label().to_lowercase().starts_with(&typed)
            || english.iter().any(|e| e.starts_with(&typed))
    }
}

/// The filters that `/typed` offers.
pub fn offered(typed: &str) -> Vec<Kind> {
    KINDS.into_iter().filter(|k| k.matches(typed)).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chip {
    pub kind: Kind,
    pub value: String,
}

impl Chip {
    /// The words the query gets for this chip.
    pub fn token(&self) -> String {
        let value =
            if self.value.contains(char::is_whitespace) { format!("\"{}\"", self.value) } else { self.value.clone() };
        format!("{}{value}", self.kind.prefix())
    }

    /// `ext:pdf`, `크기:>1mb`, `type:folder`: a filter with a value, as a chip.
    pub fn from_token(token: &str) -> Option<Chip> {
        let lower = token.to_lowercase();
        let kinds: [(&str, Kind); 11] = [
            ("type:", Kind::Type),
            ("유형:", Kind::Type),
            ("kind:", Kind::Category),
            ("종류:", Kind::Category),
            ("ext:", Kind::Ext),
            ("path:", Kind::Path),
            ("size:", Kind::Size),
            ("크기:", Kind::Size),
            ("dm:", Kind::Date),
            ("modified:", Kind::Date),
            ("날짜:", Kind::Date),
        ];
        let (prefix, kind) = kinds.into_iter().find(|(p, _)| lower.starts_with(p))?;
        // The prefix is ASCII or the same length lowercased: cut the original.
        let value = token[prefix.len()..].trim_matches('"').to_string();
        if value.is_empty() {
            return None;
        }
        Some(Chip { kind, value })
    }
}

/// Splits on whitespace outside quotes, keeping the quotes.
pub fn words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for ch in text.chars() {
        if ch == '"' {
            quoted = !quoted;
        }
        if ch.is_whitespace() && !quoted {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// A saved query split back into chips and the text after them.
pub fn split(query: &str) -> (Vec<Chip>, String) {
    let mut chips = Vec::new();
    let mut rest = Vec::new();
    for word in words(query) {
        match Chip::from_token(&word) {
            Some(chip) if rest.is_empty() => chips.push(chip),
            _ => rest.push(word),
        }
    }
    (chips, rest.join(" "))
}

/// The word being typed at the end of the text ("" after a space); a
/// quoted part (`path:"program files"`) belongs to it.
pub fn last_word(text: &str) -> &str {
    let mut quoted = false;
    let mut start = 0;
    for (i, ch) in text.char_indices() {
        if ch == '"' {
            quoted = !quoted;
        } else if ch.is_whitespace() && !quoted {
            start = i + ch.len_utf8();
        }
    }
    &text[start..]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Value {
    /// Only the prefix so far.
    Missing,
    /// Enter makes it a chip.
    Good,
    /// Not (yet) something the filter understands.
    Bad,
}

/// The filter being written at the end of the text, and how its value is.
pub fn editing(text: &str) -> Option<(Kind, Value)> {
    let word = last_word(text);
    let lower = word.to_lowercase();
    if let Some(kind) = KINDS.into_iter().find(|k| !k.prefix().is_empty() && lower == k.prefix()) {
        return Some((kind, Value::Missing));
    }
    let chip = Chip::from_token(word)?;
    let value = if spotty_index::is_filter(word) { Value::Good } else { Value::Bad };
    Some((chip.kind, value))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Refresh closes the `/` menu, by its English name too, and is never
    /// taken for a filter waiting for its value.
    #[test]
    fn refresh_in_the_menu() {
        assert_eq!(offered("").last(), Some(&Kind::Reload));
        assert_eq!(offered("refr"), [Kind::Reload]);
        assert!(!offered("ext").contains(&Kind::Reload));
        assert!(editing("").is_none() && editing("report ").is_none());
        assert!(Chip::from_token("refresh").is_none());
    }

    #[test]
    fn tokens_round_trip() {
        let chip = Chip::from_token("path:\"Program Files\"").unwrap();
        assert_eq!(chip, Chip { kind: Kind::Path, value: "Program Files".into() });
        assert_eq!(chip.token(), "path:\"Program Files\"");
        assert_eq!(Chip::from_token("크기:>1mb").unwrap().token(), "size:>1mb");
        assert_eq!(Chip::from_token("유형:폴더").unwrap().token(), "type:폴더");
        assert_eq!(Chip::from_token("type:"), None);
        assert_eq!(Chip::from_token("ext:"), None);
        assert_eq!(Chip::from_token("report"), None);

        let (chips, rest) = split("ext:pdf path:\"My Docs\" report -old");
        assert_eq!(chips.len(), 2);
        assert_eq!(rest, "report -old", "chips come first; the rest stays text");
        assert_eq!(last_word("report ext:"), "ext:");
        assert_eq!(last_word("a path:\"program files\""), "path:\"program files\"");
        assert_eq!(editing("report ext:"), Some((Kind::Ext, Value::Missing)));
        assert_eq!(editing("report ext:exe;pdf"), Some((Kind::Ext, Value::Good)));
        assert_eq!(editing("report size:>"), Some((Kind::Size, Value::Bad)));
        assert_eq!(editing("report type:"), Some((Kind::Type, Value::Missing)));
        assert_eq!(editing("report type:folder"), Some((Kind::Type, Value::Good)));
        assert_eq!(editing("report"), None);
    }

    /// Every example the help shows, in every language, is a filter that
    /// works when typed exactly as shown, and becomes one chip of its kind.
    #[test]
    fn every_example_works() {
        for lang in crate::i18n::Lang::ALL {
            crate::i18n::store(lang);
            // Refresh is no filter: it has no help to check.
            for kind in KINDS.into_iter().filter(|&k| k != Kind::Reload) {
                let (what, examples) = kind.help();
                assert!(!what.is_empty() && !examples.is_empty(), "{lang:?} {kind:?}");
                for (example, meaning) in examples {
                    assert!(!meaning.is_empty());
                    assert_eq!(last_word(example), example, "{lang:?} {example} is one word");
                    assert_eq!(editing(example), Some((kind, Value::Good)), "{lang:?} {example}");
                }
            }
        }
    }
}
