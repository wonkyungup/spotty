//! One tab: a search box and its results table over the shared index.
//! Each tab keeps its own query, results, sort order and selection.

use std::sync::{Arc, RwLock};

use gpui::*;
use gpui_component::input::{InputEvent, InputState};
use gpui_component::table::{TableEvent, TableState};
use spotty_index::{EntryId, Index, SortKey};

use crate::chips::{self, Chip, Kind};
use crate::open_path;
use crate::table::ResultsTable;

/// What a tab carries when it moves to another window: its query and sort.
/// The tab is rebuilt there, since its widgets belong to the window that
/// made them.
pub struct TabSeed {
    pub query: String,
    pub sort: Option<(SortKey, bool)>,
}

pub struct SearchTab {
    pub input: Entity<InputState>,
    pub table: Entity<TableState<ResultsTable>>,
    index: Arc<RwLock<Index>>,
    /// The whole query: the chips' words, then the text.
    pub query: String,
    /// Filters made into chips, in front of the text.
    pub chips: Vec<Chip>,
    /// The highlighted line of the `/` menu.
    menu_selected: usize,
    /// The highlighted value button while a filter waits for its value.
    preset_selected: usize,
    /// The sort of the latest search, from when it was started: a header
    /// click is noticed by comparing with it. (Compared with the sort of
    /// finished results instead, every redraw during a slow search started
    /// it over, so it never finished.)
    requested_sort: Option<(SortKey, bool)>,
    /// The index changed since this tab last searched.
    pub stale: bool,
    search_task: Option<Task<()>>,
    /// A search is running; live refreshes wait for it instead of
    /// replacing it (on a slow machine they would never finish).
    searching: bool,
    /// The index's change count the results are up to date with, so live
    /// updates apply only what changed since; None: search again.
    results_seq: Option<u64>,
    _subscriptions: Vec<Subscription>,
}

/// Every entry matching `query`, sorted.
fn search(idx: &Index, query: &str, sort: Option<(SortKey, bool)>) -> Vec<EntryId> {
    let mut hits = idx.search(query);
    if let Some((key, descending)) = sort {
        idx.sort(&mut hits, key, descending);
    }
    hits
}

impl SearchTab {
    pub fn new(index: Arc<RwLock<Index>>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(crate::i18n::t().search));
        let table = cx.new(|cx| {
            TableState::new(ResultsTable::new(index.clone()), window, cx)
                .col_movable(false)
                .col_selectable(false)
                // The delegate keeps the multi-selection; see ResultsTable::render_tr.
                .select_on_modifier_click(false)
                .sortable(false)
        });

        let subscriptions = vec![
            cx.subscribe(&input, |this, input, event: &InputEvent, cx| match event {
                InputEvent::Change => {
                    let _ = input;
                    this.menu_selected = 0;
                    this.preset_selected = 0;
                    this.update_query(cx);
                    this.run_search(true, cx);
                }
                InputEvent::PressEnter { secondary, .. } => this.open_selected(*secondary, cx),
                _ => {}
            }),
            cx.subscribe(&table, |this, _, event: &TableEvent, cx| match event {
                TableEvent::DoubleClickedRow(_) => this.open_selected(false, cx),
                TableEvent::SelectRow(_) => cx.notify(),
                TableEvent::RightClickedRow(Some(row)) => this.context_menu(*row, cx),
                _ => {}
            }),
            // A column header click changes the delegate's sort: search again
            // in the background rather than sorting a million rows here.
            cx.observe(&table, |this, table, cx| {
                if table.read(cx).delegate().sort != this.requested_sort {
                    this.run_search(false, cx);
                }
                cx.notify();
            }),
        ];

        Self {
            input,
            table,
            index,
            query: String::new(),
            chips: Vec::new(),
            menu_selected: 0,
            preset_selected: 0,
            requested_sort: None,
            stale: true,
            search_task: None,
            searching: false,
            results_seq: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn from_seed(
        index: Arc<RwLock<Index>>,
        seed: TabSeed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut tab = Self::new(index, window, cx);
        tab.table
            .update(cx, |t, _| t.delegate_mut().sort = seed.sort);
        let (chips, text) = chips::split(&seed.query);
        tab.chips = chips;
        tab.input.update(cx, |i, cx| i.set_value(text, window, cx));
        tab.update_query(cx);
        tab.stale = true;
        tab
    }

    pub fn seed(&self, cx: &App) -> TabSeed {
        TabSeed {
            query: self.query.clone(),
            sort: self.sort(cx),
        }
    }

    fn text(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    /// What follows `/` when the `/` menu is open: the text ends in a word
    /// that starts with `/` and names a filter, and the caret is at its end.
    fn menu_typed(&self, cx: &App) -> Option<String> {
        let input = self.input.read(cx);
        let text = input.value();
        let word = chips::last_word(&text);
        let typed = word.strip_prefix('/')?;
        (input.cursor() == text.len() && !chips::offered(typed).is_empty()).then(|| typed.to_string())
    }

    /// The filters the `/` menu offers and the highlighted one.
    pub fn menu(&self, cx: &App) -> Option<(Vec<Kind>, usize)> {
        let kinds = chips::offered(&self.menu_typed(cx)?);
        let selected = self.menu_selected.min(kinds.len() - 1);
        Some((kinds, selected))
    }

    /// The filter waiting for its value (the text ends in `ext:`).
    pub fn waiting(&self, cx: &App) -> Option<Kind> {
        chips::waiting(&self.text(cx))
    }

    /// The value buttons of the filter waiting for its value, and the
    /// highlighted one.
    pub fn presets(&self, cx: &App) -> Option<(Kind, Vec<(String, String)>, usize)> {
        let kind = self.waiting(cx)?;
        let presets = kind.presets();
        if presets.is_empty() {
            return None;
        }
        let selected = self.preset_selected.min(presets.len() - 1);
        Some((kind, presets, selected))
    }

    pub fn preset_move(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Some((_, presets, selected)) = self.presets(cx) {
            let n = presets.len() as isize;
            self.preset_selected = (selected as isize + delta).rem_euclid(n) as usize;
            cx.notify();
        }
    }

    /// A value button: the waiting filter becomes a chip with it.
    pub fn use_preset(&mut self, kind: Kind, value: String, window: &mut Window, cx: &mut Context<Self>) {
        self.add_chip(Chip { kind, value });
        self.replace_last_word("", window, cx);
    }

    /// Esc while a filter waits for its value: it goes away.
    pub fn cancel_waiting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_last_word("", window, cx);
    }

    /// Every filter must hold, so a second extension or kind would find
    /// nothing: it joins the first (pdf or docx) instead.
    fn add_chip(&mut self, chip: Chip) {
        let joins = matches!(chip.kind, Kind::Ext | Kind::Category);
        match self.chips.iter_mut().find(|c| joins && c.kind == chip.kind) {
            Some(first) => {
                first.value.push(';');
                first.value.push_str(&chip.value);
            }
            None => self.chips.push(chip),
        }
    }

    pub fn menu_move(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Some((kinds, selected)) = self.menu(cx) {
            let n = kinds.len() as isize;
            self.menu_selected = (selected as isize + delta).rem_euclid(n) as usize;
            cx.notify();
        }
    }

    /// The text with its last word replaced.
    fn replace_last_word(&mut self, with: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text(cx);
        let keep = &text[..text.len() - chips::last_word(&text).len()];
        let new = format!("{keep}{with}");
        self.input.update(cx, |i, cx| i.set_value(new, window, cx));
        self.update_query(cx);
        self.run_search(true, cx);
        cx.notify();
    }

    /// Picks a filter from the `/` menu: its prefix waits for the value.
    pub fn pick(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        self.menu_selected = 0;
        self.preset_selected = 0;
        if kind.bare() {
            if !self.chips.iter().any(|c| c.kind == kind) {
                self.chips.push(Chip { kind, value: String::new() });
            }
            self.replace_last_word("", window, cx);
            return;
        }
        self.replace_last_word(kind.prefix(), window, cx);
    }

    /// Esc in the `/` menu: the `/` word goes away.
    pub fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_last_word("", window, cx);
    }

    /// Enter after `ext:pdf`: the filter becomes a chip. False when the
    /// last word is not a filter (Enter then opens the selected file).
    pub fn chip_from_text(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let text = self.text(cx);
        let Some(chip) = Chip::from_token(chips::last_word(&text)) else { return false };
        self.add_chip(chip);
        let rest = text[..text.len() - chips::last_word(&text).len()].trim_end().to_string();
        let rest = if rest.is_empty() { rest } else { rest + " " };
        self.input.update(cx, |i, cx| i.set_value(rest, window, cx));
        self.update_query(cx);
        self.run_search(true, cx);
        cx.notify();
        true
    }

    /// Backspace in an empty box: the last chip goes.
    pub fn pop_chip(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.text(cx).is_empty() || self.chips.is_empty() {
            return false;
        }
        self.chips.pop();
        self.update_query(cx);
        self.run_search(true, cx);
        cx.notify();
        true
    }

    pub fn remove_chip(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.chips.len() {
            self.chips.remove(ix);
            self.update_query(cx);
            self.run_search(true, cx);
            cx.notify();
        }
    }

    /// The chips' words, then the text (without a `/` word being typed).
    fn update_query(&mut self, cx: &App) {
        let mut text = self.text(cx);
        if self.menu_typed(cx).is_some() {
            text.truncate(text.len() - chips::last_word(&text).len());
        }
        let mut parts: Vec<String> = self.chips.iter().map(Chip::token).collect();
        if !text.trim().is_empty() {
            parts.push(text.trim().to_string());
        }
        self.query = parts.join(" ");
    }

    /// Tab title: the query, or "All files" when empty.
    pub fn title(&self) -> SharedString {
        let q = self.query.trim();
        if q.is_empty() {
            crate::i18n::t().all_files.into()
        } else {
            q.to_string().into()
        }
    }

    pub fn result_count(&self, cx: &App) -> usize {
        self.table.read(cx).delegate().results.len()
    }

    pub fn sort(&self, cx: &App) -> Option<(SortKey, bool)> {
        self.table.read(cx).delegate().sort
    }

    pub fn selected_entry(&self, cx: &App) -> Option<EntryId> {
        let table = self.table.read(cx);
        let row = table.selected_row()?;
        table.delegate().results.get(row).copied()
    }

    /// Searches in the background. `fresh`: the query changed, so jump to the
    /// top; otherwise keep the selected entry selected.
    /// For live updates: puts what changed into the results (a full search
    /// of every file only when that cannot be done), unless a search is
    /// still running.
    pub fn refresh_live(&mut self, cx: &mut Context<Self>) {
        if self.searching {
            return;
        }
        let sort = self.sort(cx);
        let Some(since) = self.results_seq.filter(|_| sort == self.requested_sort) else {
            self.run_search(false, cx);
            return;
        };
        self.searching = true;
        let query = self.query.clone();
        let index = self.index.clone();
        let results = self.table.read(cx).delegate().results.clone();
        let update = cx.background_spawn(async move {
            let idx = index.read().unwrap();
            let seq = idx.change_seq();
            let mut hits = (*results).clone();
            if !idx.update_results(&mut hits, &query, sort, since) {
                hits = search(&idx, &query, sort);
            }
            (hits, seq)
        });
        self.search_task = Some(cx.spawn(async move |this, cx| {
            let (hits, seq) = update.await;
            this.update(cx, |this, cx| {
                this.searching = false;
                this.results_seq = Some(seq);
                this.set_results(hits, false, cx);
            })
            .ok();
        }));
    }

    pub fn run_search(&mut self, fresh: bool, cx: &mut Context<Self>) {
        self.stale = false;
        self.searching = true;
        let query = self.query.clone();
        let index = self.index.clone();
        let sort = self.sort(cx);
        self.requested_sort = sort;
        let search = cx.background_spawn(async move {
            let idx = index.read().unwrap();
            (search(&idx, &query, sort), idx.change_seq())
        });
        // Replacing the task drops (cancels) a search the user typed past.
        self.search_task = Some(cx.spawn(async move |this, cx| {
            let (hits, seq) = search.await;
            this.update(cx, |this, cx| {
                this.searching = false;
                this.results_seq = Some(seq);
                this.set_results(hits, fresh, cx);
            })
            .ok();
        }));
    }

    fn set_results(&mut self, hits: Vec<EntryId>, fresh: bool, cx: &mut Context<Self>) {
        let keep = if fresh { None } else { self.selected_entry(cx) };
        self.table.update(cx, |table, cx| {
            let row = keep.and_then(|id| hits.iter().position(|&h| h == id));
            table.delegate_mut().results = Arc::new(hits);
            if fresh {
                table.delegate_mut().selected.clear();
            }
            if table.delegate().results.is_empty() {
                // Nothing to select.
            } else if let Some(row) = row {
                table.set_selected_row(row, cx);
            } else if fresh || keep.is_some() {
                table.set_selected_row(0, cx);
                table.delegate_mut().select_only(0);
                table.scroll_to_row(0, cx);
            }
            cx.notify();
        });
        cx.notify();
    }

    /// Arrow keys: move the focused row; with Shift, extend the selection.
    pub fn move_selection(&mut self, delta: isize, extend: bool, cx: &mut Context<Self>) {
        self.table.update(cx, |table, cx| {
            let count = table.delegate().results.len();
            if count == 0 {
                return;
            }
            let current = table.selected_row().unwrap_or(0) as isize;
            let next = (current + delta).clamp(0, count as isize - 1) as usize;
            table.set_selected_row(next, cx);
            if extend {
                table.delegate_mut().select_range(next, false);
            } else {
                table.delegate_mut().select_only(next);
            }
            table.scroll_to_row(next.saturating_sub(5), cx);
        });
        cx.notify();
    }

    /// Drops results and selection (the index is being rebuilt).
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.search_task = None;
        self.searching = false;
        self.results_seq = None;
        self.stale = true;
        self.table.update(cx, |t, cx| {
            let d = t.delegate_mut();
            d.results = Arc::new(Vec::new());
            d.selected.clear();
            d.anchor = None;
            t.clear_selection(cx);
            cx.notify();
        });
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.table.update(cx, |t, cx| {
            t.delegate_mut().select_all();
            cx.notify();
        });
    }

    /// Selected entries in list order.
    pub fn selected_entries(&self, cx: &App) -> Vec<EntryId> {
        self.table.read(cx).delegate().selected_in_order()
    }

    pub fn selected_count(&self, cx: &App) -> usize {
        self.table.read(cx).delegate().selected.len()
    }

    /// Right-click: the row joins the selection if it is not in it already
    /// (as in Explorer), then the shell's own menu for the selection opens.
    fn context_menu(&mut self, row: usize, cx: &mut Context<Self>) {
        self.table.update(cx, |t, cx| {
            let d = t.delegate_mut();
            let hit = d.results.get(row).is_some_and(|id| d.selected.contains(id));
            if !hit {
                d.select_only(row);
                t.set_selected_row(row, cx);
            }
            cx.notify();
        });
        let ids = self.selected_entries(cx);
        let paths: Vec<std::path::PathBuf> = {
            let idx = self.index.read().unwrap();
            ids.iter().map(|&id| idx.path(id)).collect()
        };
        if paths.is_empty() {
            return;
        }
        // Outside any update: the menu runs its own message loop.
        cx.spawn(async move |_, _| crate::shell_menu(&paths))
            .detach();
    }

    pub fn open_selected(&mut self, reveal: bool, cx: &mut Context<Self>) {
        let Some(id) = self.selected_entry(cx) else {
            return;
        };
        let path = self.index.read().unwrap().path(id);
        // Outside the update: shell calls pump messages (see context_menu).
        cx.spawn(async move |_, _| open_path(&path, reveal)).detach();
    }
}
