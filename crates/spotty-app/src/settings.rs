//! What Spotty remembers between runs, in `%LOCALAPPDATA%\Spotty\settings.txt`:
//! the language, the theme, where the window was and the tabs it had.
//!
//! One `key=value` per line, so it can be read and fixed by hand. Lines
//! that cannot be read are skipped; a missing file means the defaults.

use std::path::PathBuf;
use std::sync::Mutex;

use spotty_index::SortKey;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Theme {
    #[default]
    Dark,
    Light,
    System,
}

/// The window, in screen pixels.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Placement {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
}

#[derive(Clone, PartialEq, Debug)]
pub struct SavedTab {
    pub query: String,
    pub sort: Option<(SortKey, bool)>,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Settings {
    /// Language code (`ko`, `en`, ...); none means the system's.
    pub lang: Option<String>,
    pub theme: Theme,
    pub window: Option<Placement>,
    pub tabs: Vec<SavedTab>,
    pub active_tab: usize,
    pub details: bool,
    /// Keep running in the notification area when the last window closes.
    pub background: bool,
    /// The global hotkey, like `ctrl+alt+space`; empty for none.
    pub hotkey: String,
    /// Drive letters to index; empty for the system drive.
    pub drives: Vec<char>,
}

impl Settings {
    fn defaults() -> Settings {
        Settings { background: true, hotkey: crate::hotkey::DEFAULT.into(), ..Settings::default() }
    }
}

static CURRENT: Mutex<Option<Settings>> = Mutex::new(None);

fn file() -> Option<PathBuf> {
    crate::dirs_local().map(|d| d.join("settings.txt"))
}

/// The settings as last saved (read from disk the first time).
pub fn get() -> Settings {
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    current.get_or_insert_with(load).clone()
}

/// Changes the settings and saves them if anything changed.
pub fn update(change: impl FnOnce(&mut Settings)) {
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    let settings = current.get_or_insert_with(load);
    let before = settings.clone();
    change(settings);
    if *settings != before {
        if let Some(path) = file() {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            // Written aside, then swapped in: an app ended while writing
            // leaves the old settings, not an empty file.
            let tmp = path.with_extension("txt.tmp");
            if std::fs::write(&tmp, settings.to_text()).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }
}

fn load() -> Settings {
    let mut s = file()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|text| Settings::parse(&text))
        .unwrap_or_else(Settings::defaults);
    // Before settings.txt, the language was kept alone in language.txt.
    if let Some(old) = crate::dirs_local().map(|d| d.join("language.txt")) {
        if let Ok(code) = std::fs::read_to_string(&old) {
            s.lang.get_or_insert(code.trim().to_string());
            let _ = std::fs::remove_file(old);
        }
    }
    s
}

fn sort_name(key: SortKey) -> &'static str {
    match key {
        SortKey::Name => "name",
        SortKey::Path => "path",
        SortKey::Modified => "modified",
        SortKey::Kind => "kind",
        SortKey::Size => "size",
    }
}

fn sort_key(name: &str) -> Option<SortKey> {
    Some(match name {
        "name" => SortKey::Name,
        "path" => SortKey::Path,
        "modified" => SortKey::Modified,
        "kind" => SortKey::Kind,
        "size" => SortKey::Size,
        _ => return None,
    })
}

impl Settings {
    fn parse(text: &str) -> Settings {
        let mut s = Settings::defaults();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            match key.trim() {
                "language" => s.lang = Some(value.trim().to_string()).filter(|v| !v.is_empty()),
                "theme" => {
                    s.theme = match value.trim() {
                        "light" => Theme::Light,
                        "system" => Theme::System,
                        _ => Theme::Dark,
                    }
                }
                "window" => {
                    let v: Vec<&str> = value.split(',').map(str::trim).collect();
                    let num = |i: usize| v.get(i).and_then(|x| x.parse::<f32>().ok());
                    if let (Some(x), Some(y), Some(width), Some(height)) = (num(0), num(1), num(2), num(3)) {
                        let maximized = v.get(4) == Some(&"maximized");
                        s.window = Some(Placement { x, y, width, height, maximized });
                    }
                }
                // tab=<sort>,<asc|desc>,<query>: the query last, as it may hold commas.
                "tab" => {
                    let mut parts = value.splitn(3, ',');
                    let (Some(key), Some(dir), Some(query)) = (parts.next(), parts.next(), parts.next()) else {
                        continue;
                    };
                    let sort = sort_key(key).map(|k| (k, dir == "desc"));
                    s.tabs.push(SavedTab { query: query.to_string(), sort });
                }
                "active_tab" => s.active_tab = value.trim().parse().unwrap_or(0),
                "details" => s.details = value.trim() == "on",
                "background" => s.background = value.trim() != "off",
                "hotkey" => s.hotkey = value.trim().to_string(),
                "drives" => {
                    s.drives = value
                        .split(',')
                        .filter_map(|d| d.trim().chars().next())
                        .filter(char::is_ascii_alphabetic)
                        .map(|c| c.to_ascii_uppercase())
                        .collect()
                }
                _ => {}
            }
        }
        s
    }

    fn to_text(&self) -> String {
        let mut out = String::new();
        if let Some(lang) = &self.lang {
            out += &format!("language={lang}\n");
        }
        let theme = match self.theme {
            Theme::Dark => "dark",
            Theme::Light => "light",
            Theme::System => "system",
        };
        out += &format!("theme={theme}\n");
        if let Some(w) = self.window {
            let state = if w.maximized { "maximized" } else { "normal" };
            out += &format!("window={},{},{},{},{state}\n", w.x, w.y, w.width, w.height);
        }
        for tab in &self.tabs {
            let (key, dir) = match tab.sort {
                Some((k, desc)) => (sort_name(k), if desc { "desc" } else { "asc" }),
                None => ("none", "asc"),
            };
            // A query is one line: the search box has no line breaks.
            let query = tab.query.replace(['\r', '\n'], " ");
            out += &format!("tab={key},{dir},{query}\n");
        }
        out += &format!("active_tab={}\n", self.active_tab);
        out += &format!("details={}\n", if self.details { "on" } else { "off" });
        out += &format!("background={}\n", if self.background { "on" } else { "off" });
        out += &format!("hotkey={}\n", self.hotkey);
        let drives: Vec<String> = self.drives.iter().map(char::to_string).collect();
        out += &format!("drives={}\n", drives.join(","));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let s = Settings {
            lang: Some("ja".into()),
            theme: Theme::System,
            window: Some(Placement { x: -1200.0, y: 40.5, width: 1280.0, height: 770.0, maximized: true }),
            tabs: vec![
                SavedTab { query: "report, final ext:pdf".into(), sort: Some((SortKey::Size, true)) },
                SavedTab { query: String::new(), sort: None },
            ],
            active_tab: 1,
            details: true,
            background: false,
            hotkey: String::new(),
            drives: vec!['C', 'D'],
        };
        assert_eq!(Settings::parse(&s.to_text()), s);
        // Unknown and broken lines are skipped; background defaults to on.
        let s = Settings::parse("junk\nwindow=1,2\ntheme=light\nfuture=1\n");
        assert_eq!((s.theme, s.window, s.background), (Theme::Light, None, true));
        assert_eq!(s.hotkey, "", "no hotkey until one is picked");
    }
}
