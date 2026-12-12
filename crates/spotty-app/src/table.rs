//! The results list, laid out like Explorer's details view.

use std::collections::HashSet;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use chrono::{DateTime, Local, Timelike};
use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_component::table::{Column, TableDelegate, TableState};
use gpui_component::{ActiveTheme, Icon, IconName, StyledExt, h_flex, v_flex};
use spotty_index::{EntryId, Index, SortKey};

use crate::i18n::{self, t};

pub(crate) const COLUMNS: [(SortKey, &str, f32); 5] = [
    (SortKey::Name, "name", 320.),
    (SortKey::Path, "path", 360.),
    (SortKey::Modified, "modified", 150.),
    (SortKey::Kind, "kind", 110.),
    (SortKey::Size, "size", 110.),
];

/// A column's header, in the current language.
fn column_title(key: SortKey) -> &'static str {
    let t = t();
    match key {
        SortKey::Name => t.name,
        SortKey::Path => t.path,
        SortKey::Modified => t.modified,
        SortKey::Kind => t.kind,
        SortKey::Size => t.size,
    }
}

pub struct ResultsTable {
    index: Arc<RwLock<Index>>,
    pub results: Arc<Vec<EntryId>>,
    /// Current column sort, reapplied to every new search.
    pub sort: Option<(SortKey, bool)>,
    /// Selected entries, by id so the selection survives re-sorting and
    /// live updates. The table's own selected row is the focused one.
    pub selected: HashSet<EntryId>,
    /// Where a Shift-click range starts.
    pub anchor: Option<EntryId>,
    columns: Vec<Column>,
}

impl ResultsTable {
    pub fn new(index: Arc<RwLock<Index>>) -> Self {
        let columns = COLUMNS
            .iter()
            .map(|&(key, id, width)| Column::new(id, column_title(key)).width(px(width)))
            .collect();
        // Like Explorer: by name to start with.
        Self {
            index,
            results: Arc::new(Vec::new()),
            sort: Some((SortKey::Name, false)),
            selected: HashSet::new(),
            anchor: None,
            columns,
        }
    }

    /// Selects only this row.
    pub fn select_only(&mut self, row: usize) {
        self.selected.clear();
        if let Some(&id) = self.results.get(row) {
            self.selected.insert(id);
            self.anchor = Some(id);
        }
    }

    /// Selects the rows from the anchor to `row`; `add` keeps what was selected.
    pub fn select_range(&mut self, row: usize, add: bool) {
        let Some(&id) = self.results.get(row) else {
            return;
        };
        let from = self
            .anchor
            .and_then(|a| self.results.iter().position(|&r| r == a))
            .unwrap_or(row);
        if !add {
            self.selected.clear();
        }
        let (a, b) = if from <= row {
            (from, row)
        } else {
            (row, from)
        };
        self.selected.extend(self.results[a..=b].iter().copied());
        self.anchor.get_or_insert(id);
    }

    pub fn select_all(&mut self) {
        self.selected = self.results.iter().copied().collect();
    }

    /// Selected entries in list order.
    pub fn selected_in_order(&self) -> Vec<EntryId> {
        if self.selected.is_empty() {
            return Vec::new();
        }
        self.results
            .iter()
            .copied()
            .filter(|id| self.selected.contains(id))
            .collect()
    }
}

impl TableDelegate for ResultsTable {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.results.len()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        self.columns[col_ix].clone()
    }

    /// Like Explorer: the whole header sorts. A new column sorts ascending,
    /// the same column again flips the direction. The arrow marks the
    /// sorted column only.
    /// Explorer-style selection: click, Ctrl+click to toggle, Shift+click for
    /// a range (Ctrl+Shift adds the range).
    fn render_tr(
        &mut self,
        row_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> Stateful<Div> {
        let picked = self
            .results
            .get(row_ix)
            .is_some_and(|id| self.selected.contains(id));
        // The same colour the table gives its focused row.
        let bg = if cx.theme().list.active_highlight {
            cx.theme().tokens.table_active
        } else {
            cx.theme().tokens.accent
        };
        div()
            .id(("row", row_ix))
            .when(picked, |d| d.bg(bg))
            .on_click(cx.listener(move |table, e: &ClickEvent, _, cx| {
                let m = e.modifiers();
                let ctrl = m.secondary(cx);
                let d = table.delegate_mut();
                let Some(&id) = d.results.get(row_ix) else {
                    return;
                };
                if m.shift {
                    d.select_range(row_ix, ctrl);
                    table.set_selected_row(row_ix, cx);
                } else if ctrl {
                    d.anchor = Some(id);
                    if d.selected.remove(&id) {
                        if table.selected_row() == Some(row_ix) {
                            table.clear_selection(cx);
                        }
                    } else {
                        d.selected.insert(id);
                        table.set_selected_row(row_ix, cx);
                    }
                } else {
                    d.select_only(row_ix);
                }
                cx.notify();
            }))
    }

    /// No results: the Spotty dog sniffs back and forth, finding nothing.
    fn render_empty(
        &mut self,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .child(
                div()
                    .relative()
                    .w(px(160.))
                    .h(px(70.))
                    .child(
                        div()
                            .absolute()
                            .bottom_0()
                            .text_size(px(48.))
                            .child("🐕")
                            .with_animation(
                                "sniff",
                                Animation::new(Duration::from_millis(2600)).repeat(),
                                |d, t| {
                                    // Nose to the ground, left and right, with a little bob.
                                    let sway = (t * std::f32::consts::TAU).sin();
                                    let bob = (t * std::f32::consts::TAU * 4.0).sin().abs() * 3.0;
                                    d.left(px(50.0 + sway * 40.0)).bottom(px(bob))
                                },
                            ),
                    )
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .right_0()
                            .text_lg()
                            .text_color(muted)
                            .child("?")
                            .with_animation(
                                "puzzled",
                                Animation::new(Duration::from_millis(1300)).repeat(),
                                |d, t| d.opacity(0.35 + 0.65 * (t * std::f32::consts::PI).sin()),
                            ),
                    ),
            )
            .child(div().text_sm().font_semibold().child(t().nothing_found))
            .child(div().text_xs().text_color(muted).child(t().nothing_found_hint))
    }

    fn render_th(
        &mut self,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let key = COLUMNS[col_ix].0;
        let arrow = match self.sort {
            Some((k, false)) if k == key => Some(IconName::ChevronUp),
            Some((k, true)) if k == key => Some(IconName::ChevronDown),
            _ => None,
        };
        let muted = cx.theme().muted_foreground;
        let caret = arrow.map(|icon| Icon::new(icon).size(px(12.)).text_color(muted));
        h_flex()
            .id(("th", col_ix))
            .w_full()
            .h_full()
            .gap_1()
            .justify_between()
            .cursor_pointer()
            .on_click(cx.listener(move |table, _, _, cx| {
                let d = table.delegate_mut();
                d.sort = match d.sort {
                    Some((k, desc)) if k == key => Some((key, !desc)),
                    _ => Some((key, false)),
                };
                // The tab sees the new sort and searches again in the background.
                cx.notify();
            }))
            // Like Explorer, every header label is left-aligned (sizes themselves
            // are right-aligned), with the caret at the far edge.
            .child(column_title(key))
            .child(div().w(px(12.)).children(caret))
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let Some(&id) = self.results.get(row_ix) else {
            return div().into_any_element();
        };
        let idx = self.index.read().unwrap();
        let muted = cx.theme().muted_foreground;
        match COLUMNS[col_ix].0 {
            SortKey::Name => h_flex()
                .gap_2()
                .overflow_hidden()
                .child(crate::entry_icon(
                    &idx.path(id),
                    idx.is_dir(id),
                    idx.extension(id),
                    false,
                ))
                .child(div().truncate().child(idx.name(id).to_string()))
                .into_any_element(),
            SortKey::Path => div()
                .truncate()
                .text_color(muted)
                .child(idx.parent_path(id).display().to_string())
                .into_any_element(),
            SortKey::Modified => div()
                .text_color(muted)
                .child(format_time(idx.modified(id)))
                .into_any_element(),
            SortKey::Kind => div()
                .truncate()
                .text_color(muted)
                .child(kind_label(idx.is_dir(id), idx.extension(id)))
                .into_any_element(),
            SortKey::Size => div()
                .w_full()
                .text_right()
                .text_color(muted)
                .child(if idx.is_dir(id) {
                    String::new()
                } else {
                    format_size(idx.size(id))
                })
                .into_any_element(),
        }
    }

    fn cell_text(&self, row_ix: usize, col_ix: usize, _: &App) -> String {
        let Some(&id) = self.results.get(row_ix) else {
            return String::new();
        };
        let idx = self.index.read().unwrap();
        match COLUMNS[col_ix].0 {
            SortKey::Name => idx.name(id).to_string(),
            SortKey::Path => idx.parent_path(id).display().to_string(),
            SortKey::Modified => format_time(idx.modified(id)),
            SortKey::Kind => kind_label(idx.is_dir(id), idx.extension(id)),
            SortKey::Size => format_size(idx.size(id)),
        }
    }
}

/// Like Explorer: "2026-12-11 오후 11:41", "2026-12-11 11:41 PM".
pub(crate) fn format_time(secs: i64) -> String {
    if secs == 0 {
        return String::new();
    }
    let Some(utc) = DateTime::from_timestamp(secs, 0) else {
        return String::new();
    };
    let t = utc.with_timezone(&Local);
    let (pm, hour) = t.hour12();
    format!(
        "{} {}",
        t.format("%Y-%m-%d"),
        i18n::clock(pm, hour, t.hour(), t.minute())
    )
}

/// Like Explorer: kilobytes rounded up, "1,234KB".
/// Like Explorer's details pane: "512 B", "1.23 KB", "45.6 MB", "789 GB",
/// "1.02 TB": three significant digits in the largest unit that fits.
pub(crate) fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000. && unit < UNITS.len() - 1 {
        value /= 1024.;
        unit += 1;
    }
    // Truncate rather than round, as Explorer does (1023.9 KB is not 1.00 MB).
    let digits = if value >= 100. {
        0
    } else if value >= 10. {
        1
    } else {
        2
    };
    let scale = 10f64.powi(digits);
    let value = (value * scale).floor() / scale;
    format!("{value:.*} {}", digits as usize, UNITS[unit])
}

/// Like Explorer: "File folder", "TXT File", "File".
pub(crate) fn kind_label(is_dir: bool, ext: &str) -> String {
    if is_dir {
        t().folder.into()
    } else if ext.is_empty() {
        t().file.into()
    } else {
        i18n::ext_file(ext)
    }
}

#[cfg(test)]
mod tests {
    use super::format_size;

    #[test]
    fn sizes_read_like_explorer() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1023), "1023 B");
        assert_eq!(format_size(1024), "1.00 KB");
        assert_eq!(format_size(1536), "1.50 KB");
        assert_eq!(format_size(689 * 1024), "689 KB");
        assert_eq!(format_size(1000 * 1024), "0.97 MB");
        assert_eq!(format_size(168_429 * 1024), "164 MB");
        assert_eq!(format_size(12_539 * 1024), "12.2 MB");
        assert_eq!(format_size(5 << 30), "5.00 GB");
        assert_eq!(format_size(3 << 40), "3.00 TB");
    }
}
