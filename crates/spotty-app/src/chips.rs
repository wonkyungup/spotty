//! Filters as chips in the search box.
//!
//! Typing `/` opens a menu of filters (extension, path, size, date, exclude).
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
    /// Files or folders only.
    Type,
    Path,
    Size,
    Date,
    Exclude,
    /// Files with a twin: no value.
    Dupe,
}

pub const KINDS: [Kind; 8] = [
    Kind::Category,
    Kind::Ext,
    Kind::Type,
    Kind::Path,
    Kind::Size,
    Kind::Date,
    Kind::Dupe,
    Kind::Exclude,
];

impl Kind {
    /// What is written in the query.
    pub fn prefix(self) -> &'static str {
        match self {
            Kind::Category => "kind:",
            Kind::Ext => "ext:",
            Kind::Type => "type:",
            Kind::Path => "path:",
            Kind::Size => "size:",
            Kind::Date => "dm:",
            Kind::Exclude => "-",
            Kind::Dupe => "dupe:",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Kind::Category => t().filter_kind,
            Kind::Ext => t().filter_ext,
            Kind::Type => t().filter_type,
            Kind::Path => t().filter_path,
            Kind::Size => t().filter_size,
            Kind::Date => t().filter_date,
            Kind::Exclude => t().filter_exclude,
            Kind::Dupe => t().filter_dupe,
        }
    }

    /// What the filter does, then examples of values with their meaning.
    pub fn help(self) -> (&'static str, Vec<(&'static str, &'static str)>) {
        let text = match self {
            Kind::Category => t().help_kind,
            Kind::Ext => t().help_ext,
            Kind::Type => t().help_type,
            Kind::Path => t().help_path,
            Kind::Size => t().help_size,
            Kind::Date => t().help_date,
            Kind::Exclude => t().help_exclude,
            Kind::Dupe => t().hint_dupe,
        };
        let mut lines = text.lines();
        let what = lines.next().unwrap_or("");
        let examples = lines.filter_map(|l| l.split_once('|')).collect();
        (what, examples)
    }

    /// Takes no value: picked, it is a chip at once.
    pub fn bare(self) -> bool {
        self == Kind::Dupe
    }

    /// Whether `/typed` picks this filter: by its name in the current
    /// language or in English.
    fn matches(self, typed: &str) -> bool {
        let typed = typed.to_lowercase();
        let english: &[&str] = match self {
            Kind::Category => &["kind", "category"],
            Kind::Ext => &["ext", "extension"],
            Kind::Type => &["type", "file", "folder"],
            Kind::Path => &["path", "folder"],
            Kind::Size => &["size"],
            Kind::Date => &["date", "dm", "modified"],
            Kind::Exclude => &["exclude", "not", "-"],
            Kind::Dupe => &["dupe", "duplicate", "same"],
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
        let value = if self.value.contains(char::is_whitespace) {
            format!("\"{}\"", self.value)
        } else {
            self.value.clone()
        };
        format!("{}{value}", self.kind.prefix())
    }

    /// `ext:pdf`, `크기:>1mb`, `-temp`: a filter with a value, as a chip.
    pub fn from_token(token: &str) -> Option<Chip> {
        let lower = token.to_lowercase();
        let kinds: [(&str, Kind); 13] = [
            ("dupe:", Kind::Dupe),
            ("중복:", Kind::Dupe),
            ("kind:", Kind::Category),
            ("종류:", Kind::Category),
            ("type:", Kind::Type),
            ("ext:", Kind::Ext),
            ("path:", Kind::Path),
            ("size:", Kind::Size),
            ("크기:", Kind::Size),
            ("dm:", Kind::Date),
            ("modified:", Kind::Date),
            ("날짜:", Kind::Date),
            ("-", Kind::Exclude),
        ];
        let (prefix, kind) = kinds.into_iter().find(|(p, _)| lower.starts_with(p))?;
        // The prefix is ASCII or the same length lowercased: cut the original.
        let value = token[prefix.len()..].trim_matches('"').to_string();
        // `-` alone, or `--x`: not a filter.
        if (value.is_empty() && !kind.bare()) || (kind == Kind::Exclude && value.starts_with('-')) {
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

/// The word being typed at the end of the text ("" after a space).
pub fn last_word(text: &str) -> &str {
    text.rsplit(char::is_whitespace).next().unwrap_or("")
}

/// The filter waiting for its value: the text ends in its prefix.
pub fn waiting(text: &str) -> Option<Kind> {
    let word = last_word(text).to_lowercase();
    KINDS.into_iter().find(|k| !k.bare() && word == k.prefix())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_round_trip() {
        let chip = Chip::from_token("path:\"Program Files\"").unwrap();
        assert_eq!(chip, Chip { kind: Kind::Path, value: "Program Files".into() });
        assert_eq!(chip.token(), "path:\"Program Files\"");
        assert_eq!(Chip::from_token("크기:>1mb").unwrap().token(), "size:>1mb");
        assert_eq!(Chip::from_token("-temp").unwrap().kind, Kind::Exclude);
        assert_eq!(Chip::from_token("-"), None);
        assert_eq!(Chip::from_token("ext:"), None);
        assert_eq!(Chip::from_token("report"), None);

        let (chips, rest) = split("ext:pdf path:\"My Docs\" report -old");
        assert_eq!(chips.len(), 2);
        assert_eq!(rest, "report -old", "chips come first; the rest stays text");
        assert_eq!(last_word("report ext:"), "ext:");
        assert_eq!(waiting("report ext:"), Some(Kind::Ext));
        assert_eq!(waiting("report ext:p"), None);
        assert_eq!(waiting("report -"), Some(Kind::Exclude));
        for kind in KINDS {
            if !kind.bare() {
                let (what, examples) = kind.help();
                assert!(!what.is_empty() && !examples.is_empty(), "{kind:?}");
            }
        }
    }
}
