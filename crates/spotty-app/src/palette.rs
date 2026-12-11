//! Colors shared with 1Terminal (`lib/theme/colors.dart`, IntelliJ-style
//! tabs in `lib/widgets/terminal/ide_tab.dart`): GitHub's dark and light
//! palettes, applied over gpui-component's theme so every widget matches.

use gpui::{App, Hsla, Window, rgb};
use gpui_component::theme::{Theme, ThemeMode};

#[derive(Clone, Copy)]
pub struct Palette {
    pub bg: Hsla,
    pub sidebar: Hsla,
    pub border: Hsla,
    pub accent: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub selected: Hsla,
    pub hover: Hsla,
    /// Tab bar.
    pub bar_bg: Hsla,
    pub bar_divider: Hsla,
    pub tab_text: Hsla,
    pub tab_muted: Hsla,
    pub tab_active: Hsla,
    pub tab_hover: Hsla,
    pub tab_active_border: Hsla,
}

fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}

impl Palette {
    pub fn dark() -> Self {
        Self {
            bg: c(0x0D1117),
            sidebar: c(0x161B22),
            border: c(0x30363D),
            accent: c(0x00D4FF),
            text: c(0xC9D1D9),
            muted: c(0x8B949E),
            selected: c(0x21262D),
            hover: c(0x1C2128),
            bar_bg: c(0x0D1117),
            bar_divider: c(0x21262D),
            tab_text: c(0xDFE1E5),
            tab_muted: c(0x9DA0A8),
            tab_active: c(0x30363D),
            tab_hover: c(0x21262D),
            tab_active_border: c(0x444C56),
        }
    }

    pub fn light() -> Self {
        Self {
            bg: c(0xF6F8FA),
            sidebar: c(0xFFFFFF),
            border: c(0xD0D7DE),
            accent: c(0x0969DA),
            text: c(0x1F2328),
            muted: c(0x656D76),
            selected: c(0xEFF1F3),
            hover: c(0xEAEEF2),
            bar_bg: c(0xF6F8FA),
            bar_divider: c(0xD0D7DE),
            tab_text: c(0x1F2328),
            tab_muted: c(0x656D76),
            tab_active: c(0xCFD4DC),
            tab_hover: c(0xE2E5EA),
            tab_active_border: c(0xB7BDC6),
        }
    }

    pub fn of(cx: &App) -> Self {
        if Theme::global(cx).is_dark() {
            Self::dark()
        } else {
            Self::light()
        }
    }
}

/// Switches light/dark and repaints gpui-component's widgets in our colors.
pub fn apply(mode: ThemeMode, window: Option<&mut Window>, cx: &mut App) {
    Theme::change(mode, window, cx);
    recolor(cx);
}

/// Follows the OS light/dark setting.
pub fn follow_system(window: Option<&mut Window>, cx: &mut App) {
    Theme::sync_system_appearance(window, cx);
    recolor(cx);
}

fn recolor(cx: &mut App) {
    let p = Palette::of(cx);
    // Through Theme::update, so the semantic tokens the widgets read follow.
    Theme::update(cx, |t| {
        t.background = p.bg;
        t.foreground = p.text;
        t.border = p.border;
        t.muted = p.selected;
        t.muted_foreground = p.muted;
        t.accent = p.hover;
        t.accent_foreground = p.text;
        t.ring = p.accent;
        t.caret = p.accent;
        t.selection = p.accent.opacity(0.3);
        t.input = p.border;
        t.popover = p.sidebar;
        t.popover_foreground = p.text;
        t.secondary = p.selected;
        t.secondary_hover = p.hover;
        t.secondary_active = p.tab_active;
        t.secondary_foreground = p.text;
        t.sidebar = p.sidebar;
        t.sidebar_border = p.border;
        t.title_bar = p.bar_bg;
        t.title_bar_border = p.bar_divider;
        t.list_hover = p.hover;
        // Selected rows: a tint of the accent, visible on either background.
        t.list_active = p.accent.opacity(0.16);
        t.list_active_border = p.accent;
        t.table = p.bg;
        t.table_head = p.bg;
        t.table_head_foreground = p.muted;
        t.table_hover = p.hover;
        t.table_active = p.accent.opacity(0.16);
        t.table_active_border = p.accent;
        t.table_even = p.bg;
        t.table_row_border = p.bar_divider;
        t.status_bar = p.bg;
        t.status_bar_border = p.bar_divider;
        t.scrollbar = p.bg;
    });
}
