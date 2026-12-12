//! The global hotkey that brings Spotty to the front, as the user picked it.
//! Kept in settings as text like `ctrl+alt+space`; empty means none, which
//! is how Spotty starts: a hotkey is only taken once the user picks one.

use gpui::Keystroke;

pub const DEFAULT: &str = "";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    /// gpui's name for the key: "a", "1", "space", "f5", "`", ...
    pub key: String,
}

impl Hotkey {
    pub fn parse(text: &str) -> Option<Hotkey> {
        let mut h = Hotkey { ctrl: false, alt: false, shift: false, win: false, key: String::new() };
        for part in text.split('+').map(|p| p.trim().to_lowercase()) {
            match part.as_str() {
                "ctrl" | "control" => h.ctrl = true,
                "alt" => h.alt = true,
                "shift" => h.shift = true,
                "win" | "super" | "cmd" => h.win = true,
                "" => return None,
                key => {
                    if !h.key.is_empty() {
                        return None;
                    }
                    h.key = key.to_string();
                }
            }
        }
        h.usable().then_some(h)
    }

    /// The combination just pressed, if it can be a global hotkey.
    pub fn from_keystroke(ks: &Keystroke) -> Option<Hotkey> {
        let m = &ks.modifiers;
        let h = Hotkey {
            ctrl: m.control,
            alt: m.alt,
            shift: m.shift,
            win: m.platform,
            key: ks.key.to_lowercase(),
        };
        h.usable().then_some(h)
    }

    /// A key the system can register, with Ctrl, Alt or Win (⌃, ⌥ or ⌘ on
    /// macOS) held, or a function key, so ordinary typing is never taken over.
    fn usable(&self) -> bool {
        let function_key = self.key.len() > 1 && self.key.starts_with('f') && self.key[1..].parse::<u8>().is_ok();
        #[cfg(target_os = "macos")]
        let known = self.mac_keycode().is_some();
        #[cfg(not(target_os = "macos"))]
        let known = self.vk().is_some();
        known && (self.ctrl || self.alt || self.win || function_key)
    }

    /// The macOS virtual key code of the key (US layout positions, as
    /// Carbon's hotkeys use them).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn mac_keycode(&self) -> Option<u32> {
        const LETTERS: [u32; 26] = [
            0x00, 0x0B, 0x08, 0x02, 0x0E, 0x03, 0x05, 0x04, 0x22, 0x26, 0x28, 0x25, 0x2E, // a..m
            0x2D, 0x1F, 0x23, 0x0C, 0x0F, 0x01, 0x11, 0x20, 0x09, 0x0D, 0x07, 0x10, 0x06, // n..z
        ];
        const DIGITS: [u32; 10] = [0x1D, 0x12, 0x13, 0x14, 0x15, 0x17, 0x16, 0x1A, 0x1C, 0x19];
        const F_KEYS: [u32; 20] = [
            0x7A, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6D, 0x67, 0x6F, 0x69, 0x6B, 0x71, 0x6A,
            0x40, 0x4F, 0x50, 0x5A,
        ];
        let k = self.key.as_str();
        let mut chars = k.chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            return Some(match c {
                'a'..='z' => LETTERS[(c as u8 - b'a') as usize],
                '0'..='9' => DIGITS[(c as u8 - b'0') as usize],
                '=' => 0x18,
                '-' => 0x1B,
                ']' => 0x1E,
                '[' => 0x21,
                '\'' => 0x27,
                ';' => 0x29,
                '\\' => 0x2A,
                ',' => 0x2B,
                '/' => 0x2C,
                '.' => 0x2F,
                '`' => 0x32,
                _ => return None,
            });
        }
        if let Some(n) = k.strip_prefix('f').and_then(|n| n.parse::<usize>().ok()) {
            return (1..=20).contains(&n).then(|| F_KEYS[n - 1]);
        }
        Some(match k {
            "space" => 0x31,
            "home" => 0x73,
            "end" => 0x77,
            "pageup" => 0x74,
            "pagedown" => 0x79,
            _ => return None,
        })
    }

    /// The Windows virtual-key code of the key.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn vk(&self) -> Option<u32> {
        let k = self.key.as_str();
        let mut chars = k.chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            if c.is_ascii_alphanumeric() {
                return Some(c.to_ascii_uppercase() as u32);
            }
            return Some(match c {
                ';' => 0xBA,
                '=' => 0xBB,
                ',' => 0xBC,
                '-' => 0xBD,
                '.' => 0xBE,
                '/' => 0xBF,
                '`' => 0xC0,
                '[' => 0xDB,
                '\\' => 0xDC,
                ']' => 0xDD,
                '\'' => 0xDE,
                _ => return None,
            });
        }
        if let Some(n) = k.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
            return (1..=24).contains(&n).then(|| 0x6F + n);
        }
        Some(match k {
            "space" => 0x20,
            "pageup" => 0x21,
            "pagedown" => 0x22,
            "end" => 0x23,
            "home" => 0x24,
            "insert" => 0x2D,
            "pause" => 0x13,
            _ => return None,
        })
    }

    /// As stored in settings: `ctrl+alt+space`.
    pub fn to_text(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if self.ctrl {
            parts.push("ctrl");
        }
        if self.alt {
            parts.push("alt");
        }
        if self.shift {
            parts.push("shift");
        }
        if self.win {
            parts.push("win");
        }
        parts.push(&self.key);
        parts.join("+")
    }

    /// As shown: `Ctrl+Alt+Space`; on macOS `⌃⌥Space`, as its menus write it.
    pub fn label(&self) -> String {
        let key = match self.key.as_str() {
            "space" => "Space".to_string(),
            "pageup" => "PgUp".to_string(),
            "pagedown" => "PgDn".to_string(),
            k if k.len() == 1 => k.to_uppercase(),
            k => {
                let mut c = k.chars();
                c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
            }
        };
        if cfg!(target_os = "macos") {
            let mut out = String::new();
            for (on, sign) in [(self.ctrl, '⌃'), (self.alt, '⌥'), (self.shift, '⇧'), (self.win, '⌘')] {
                if on {
                    out.push(sign);
                }
            }
            return out + &key;
        }
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".to_string());
        }
        if self.alt {
            parts.push("Alt".to_string());
        }
        if self.shift {
            parts.push("Shift".to_string());
        }
        if self.win {
            parts.push("Win".to_string());
        }
        parts.push(key);
        parts.join("+")
    }
}

/// The hotkey in settings, if one is set.
pub fn current() -> Option<Hotkey> {
    Hotkey::parse(&crate::settings::get().hotkey)
}

#[cfg(test)]
mod tests {
    use super::Hotkey;

    #[test]
    fn parses_and_prints() {
        let h = Hotkey::parse("Ctrl+Alt+Space").unwrap();
        assert_eq!((h.to_text(), h.vk(), h.mac_keycode()), ("ctrl+alt+space".into(), Some(0x20), Some(0x31)));
        let label = Hotkey::parse("win+shift+f").unwrap().label();
        if cfg!(target_os = "macos") {
            assert_eq!((h.label(), label), ("⌃⌥Space".into(), "⇧⌘F".to_string()));
        } else {
            assert_eq!((h.label(), label), ("Ctrl+Alt+Space".into(), "Shift+Win+F".to_string()));
        }
        assert_eq!(Hotkey::parse("cmd+a").unwrap().mac_keycode(), Some(0x00));
        assert_eq!(Hotkey::parse("alt+f12").unwrap().mac_keycode(), Some(0x6F));
        assert_eq!(Hotkey::parse("f9").unwrap().vk(), Some(0x78));
        // Plain keys would take over typing; unknown keys cannot be registered.
        assert!(Hotkey::parse("a").is_none());
        assert!(Hotkey::parse("shift+a").is_none());
        assert!(Hotkey::parse("ctrl+enter").is_none());
        assert!(Hotkey::parse("").is_none());
        assert!(Hotkey::parse("ctrl+a+b").is_none());
    }
}
