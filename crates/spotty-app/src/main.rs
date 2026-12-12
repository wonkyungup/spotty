// A window program: no console window next to it (debug builds keep one,
// for panics and eprintln! while developing).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! Spotty: type a name, see every matching file instantly.
//!
//! Laid out like Windows Explorer without its navigation pane: tabs on top,
//! a search box where the address bar would be, a toolbar, a details table,
//! an optional details pane on the right and a status bar.

mod chips;
mod hotkey;
#[cfg(any(windows, target_os = "macos"))]
mod hotkey_dialog;
mod i18n;
#[cfg(target_os = "macos")]
mod mac;
mod palette;
#[cfg(target_os = "macos")]
mod permission;
mod search_tab;
mod settings;
#[cfg(windows)]
mod tray;
#[cfg(target_os = "macos")]
#[path = "tray_mac.rs"]
mod tray;
mod table;
#[cfg(windows)]
mod win;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::Input;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::table::DataTable;
use gpui_component::theme::ThemeMode;
use gpui_component::{ActiveTheme, Icon, IconName, Root, Sizable, StyledExt, h_flex, v_flex};
use spotty_index::{Index, ScanProgress, default_roots, scan_in_background};

use crate::i18n::{Lang, t};
use crate::palette::Palette;
use crate::search_tab::{SearchTab, TabSeed};
use crate::settings::{Placement, SavedTab, Theme};
use crate::table::{format_size, format_time, kind_label};

/// How often searches re-run while files change on disk.
const LIVE_REFRESH: Duration = Duration::from_secs(1);
/// How long the list must be left alone before live updates are applied.
const LIVE_IDLE: Duration = Duration::from_millis(1500);

/// The index and its scan, shared by every window.
#[derive(Clone)]
struct Shared {
    index: Arc<RwLock<Index>>,
    progress: Arc<ScanProgress>,
    /// What is scanned, for scanning again; changes when drives are picked.
    roots: Arc<RwLock<Vec<PathBuf>>>,
    /// Whole drives (no folders given): the drives can be picked.
    drive_mode: bool,
    excluded: Vec<PathBuf>,
    /// Command-line arguments, for starting again as administrator.
    args: Vec<std::ffi::OsString>,
}

/// Every open Spotty window, so a tab dragged out of one can land in another.
#[derive(Default)]
struct Windows(Vec<(AnyWindowHandle, WeakEntity<Spotty>)>);

impl Global for Windows {}

/// A tab being dragged by its title.
struct TabDrag {
    ix: usize,
    start: Point<Pixels>,
    /// Where along the tab it is held, so the tab stays under the pointer.
    grab: Pixels,
    /// The pointer, along the strip.
    x: Pixels,
    /// Moved far enough to count as a drag rather than a click.
    active: bool,
    /// Currently outside the tab strip: dropping here tears the tab off.
    outside: bool,
}

/// Pointer travel before a press on a tab becomes a drag.
const DRAG_THRESHOLD: f32 = 6.;
/// How far above or below the tab strip the pointer may stray and still
/// reorder tabs instead of tearing one off.
const STRIP_SLACK: f32 = 24.;

struct Spotty {
    index: Arc<RwLock<Index>>,
    progress: Arc<ScanProgress>,
    shared: Shared,
    tabs: Vec<Entity<SearchTab>>,
    active: usize,
    show_details: bool,
    /// Last scroll, click or drag in the list. Live updates wait until the
    /// user has been still for a moment, so rows never shift mid-scroll.
    last_interaction: Instant,
    drag: Option<TabDrag>,
    /// Where the tab strip and each tab were last drawn (window coordinates).
    strip_bounds: Bounds<Pixels>,
    tab_bounds: Vec<Bounds<Pixels>>,
    /// Watches for the end of an OS-driven window move (tab tear-off).
    _move_watch: Option<Task<()>>,
    /// Follows the pointer for a tab that arrived mid-drag from another window.
    _track: Option<Task<()>>,
    _poll_task: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl Spotty {
    /// A window with the given tabs, or one empty tab.
    fn new(
        shared: Shared,
        seeds: Vec<TabSeed>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let index = shared.index.clone();
        let progress = shared.progress.clone();

        // Closed with the X button or Alt+F4: remember where it was first
        // (otherwise only the last once-a-second save is kept).
        let me = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            me.update(cx, |this, cx| this.remember(window, cx)).ok();
            true
        });

        // Redraw the loading screen while the scan runs; afterwards, search
        // again whenever the change journal reports new changes.
        let poll_task = cx.spawn_in(window, async move |this, cx| {
            // The scan whose results the tabs show; none yet.
            let mut shown_epoch = u64::MAX;
            let mut seen_generation = 0;
            let mut last_refresh = Instant::now();
            let mut tick = 0u32;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                tick = tick.wrapping_add(1);
                let ok = this.update_in(cx, |this, window, cx| {
                    // Once a second, remember the window the user is in.
                    if tick % 4 == 0 && window.is_window_active() {
                        this.remember(window, cx);
                    }
                    // Epoch first: if it is new and the scan is done, that scan is.
                    let epoch = this.progress.epoch.load(Ordering::SeqCst);
                    let done = this.progress.done.load(Ordering::SeqCst);
                    let generation = this.progress.generation.load(Ordering::Acquire);
                    if done && epoch != shown_epoch {
                        // A scan finished: show everything.
                        shown_epoch = epoch;
                        seen_generation = generation;
                        this.refresh_tabs(true, cx);
                    } else if done
                        && generation != seen_generation
                        && last_refresh.elapsed() >= LIVE_REFRESH
                        && this.last_interaction.elapsed() >= LIVE_IDLE
                    {
                        seen_generation = generation;
                        last_refresh = Instant::now();
                        this.refresh_tabs(false, cx);
                    }
                    // Only the loading screen needs redrawing on a timer.
                    if !done {
                        cx.notify();
                    }
                });
                if ok.is_err() {
                    break;
                }
            }
        });

        let mut this = Self {
            index,
            progress,
            shared,
            tabs: Vec::new(),
            active: 0,
            show_details: false,
            last_interaction: Instant::now(),
            drag: None,
            strip_bounds: Bounds::default(),
            tab_bounds: Vec::new(),
            _move_watch: None,
            _track: None,
            _poll_task: poll_task,
            _subscriptions: Vec::new(),
        };
        // Before key bindings, so the search box does not act on them first.
        let me = cx.entity().downgrade();
        let this_window = window.window_handle().window_id();
        let intercept = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle().window_id() != this_window {
                return;
            }
            let handled = me
                .update(cx, |this, cx| this.search_box_key(&event.keystroke, window, cx))
                .unwrap_or(false);
            if handled {
                cx.stop_propagation();
            }
        });
        this._subscriptions.push(intercept);
        if seeds.is_empty() {
            this.new_tab(window, cx);
        } else {
            for seed in seeds {
                this.insert_tab(seed, usize::MAX, window, cx);
            }
        }
        this
    }

    /// Adds a tab carrying another tab's query and sort, at `at` (clamped).
    fn insert_tab(
        &mut self,
        seed: TabSeed,
        at: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let index = self.index.clone();
        let tab = cx.new(|cx| SearchTab::from_seed(index, seed, window, cx));
        self._subscriptions
            .push(cx.observe(&tab, |_, _, cx| cx.notify()));
        let at = at.min(self.tabs.len());
        self.tabs.insert(at, tab);
        self.activate(at, window, cx);
    }

    /// Removes a tab without closing the window; the caller handles the last one.
    fn take_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> TabSeed {
        let seed = self.tabs.remove(ix).read(cx).seed(cx);
        if !self.tabs.is_empty() {
            let active = if self.active > ix {
                self.active - 1
            } else {
                self.active
            };
            self.activate(active.min(self.tabs.len() - 1), window, cx);
        }
        seed
    }

    // ---- Dragging tabs: reorder along the strip; pulled off it, the tab
    // becomes a window that follows the pointer (Windows moves it), and is
    // merged into another window if released over that window's tabs.

    fn drag_move(&mut self, pos: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let in_strip = self.strip_contains(pos);
        let Some(drag) = &mut self.drag else { return };
        drag.x = pos.x;
        if !drag.active {
            let d = pos - drag.start;
            if d.x.abs() < px(DRAG_THRESHOLD) && d.y.abs() < px(DRAG_THRESHOLD) {
                return;
            }
            drag.active = true;
        }
        if !in_strip {
            let ix = drag.ix;
            self.tear_off(ix, pos, window, cx);
            return;
        }
        // Reorder in place: the tab slides with the pointer and takes the
        // place of a neighbour once its middle passes into that one's slot.
        let width = self.tab_bounds.get(drag.ix).map_or(px(0.), |b| b.size.width);
        let middle = pos.x - drag.grab + width / 2.;
        let target = self
            .tab_bounds
            .iter()
            .position(|b| middle < b.right())
            .or_else(|| self.tab_bounds.len().checked_sub(1));
        if let Some(target) = target.filter(|&t| t != drag.ix && t < self.tabs.len()) {
            let tab = self.tabs.remove(drag.ix);
            self.tabs.insert(target, tab);
            // Keep the same tab active.
            self.active = if self.active == drag.ix {
                target
            } else if drag.ix < self.active && target >= self.active {
                self.active - 1
            } else if drag.ix > self.active && target <= self.active {
                self.active + 1
            } else {
                self.active
            };
            drag.ix = target;
        }
        cx.notify();
    }

    fn drag_end(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else { return };
        cx.notify();
        if drag.active {
            // The press was a drag, not a click on the tab.
            cx.stop_propagation();
        }
    }

    /// The tab leaves the strip: it becomes a window under the pointer that
    /// keeps following it. A window's only tab takes the window along.
    fn tear_off(&mut self, ix: usize, pos: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.drag = None;
        cx.notify();
        if self.tabs.len() == 1 {
            self.follow_pointer(window, cx);
            return;
        }
        // Where the pointer holds the tab, so the new window's tab sits there.
        let grab = self.tab_bounds.get(ix).map_or(point(px(20.), px(16.)), |b| pos - b.origin);
        let screen = window.bounds().origin + pos;
        // The first tab is drawn at (6, 5) in a window.
        let client = screen - grab - point(px(6.), px(5.));
        let size = window.bounds().size;
        let seed = self.take_tab(ix, window, cx);
        let shared = self.shared.clone();
        cx.spawn(async move |_, cx| {
            let opened = cx.update(|cx| {
                // Opened anywhere that fits; moved under the pointer below.
                let bounds = Bounds::centered(None, size, cx);
                open_spotty_window(shared, vec![seed], Some(WindowBounds::Windowed(bounds)), cx)
            });
            let Ok(handle) = opened.await else { return };
            let handle: AnyWindowHandle = handle.into();
            handle
                .update(cx, |_, window, cx| {
                    let view = cx
                        .global::<Windows>()
                        .0
                        .iter()
                        .find(|(h, _)| *h == handle)
                        .and_then(|(_, v)| v.upgrade());
                    #[cfg(windows)]
                    win::place_client(window, client);
                    if let Some(view) = view {
                        view.update(cx, |v, cx| v.follow_pointer(window, cx));
                    }
                })
                .ok();
        })
        .detach();
    }

    /// Lets Windows move this window with the pointer until the button is
    /// released, then merges it into a window whose tabs it was dropped on.
    fn follow_pointer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(windows)]
        {
            let Some(hwnd) = win::hwnd(window) else { return };
            win::begin_os_move(hwnd);
            self._move_watch = Some(cx.spawn_in(window, async move |this, cx| {
                // Give the move loop a moment to start before watching the button.
                cx.background_executor().timer(Duration::from_millis(100)).await;
                while win::left_button_down() {
                    cx.background_executor().timer(Duration::from_millis(16)).await;
                    // Over another window's tabs: join them right away, like Chrome.
                    let joined = this
                        .update_in(cx, |this, window, cx| this.try_attach(window, cx))
                        .unwrap_or(true);
                    if joined {
                        return;
                    }
                }
                this.update_in(cx, |this, window, cx| this.dropped(window, cx)).ok();
            }));
        }
        #[cfg(not(windows))]
        let _ = (window, cx);
    }

    /// While this window follows the pointer: if the pointer is over another
    /// window's tabs, this window's tab joins them there, still held, and
    /// this window goes away. True if it did.
    fn try_attach(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        #[cfg(windows)]
        {
            let Some((handle, view, local)) = self.strip_under_pointer(cx) else {
                return false;
            };
            let Some(hwnd) = win::hwnd(window) else { return false };
            // Held at the same point of the tab as before.
            let grab = win::cursor_in(window)
                .zip(self.tab_bounds.first())
                .map_or(px(20.), |(p, b)| (p.x - b.left()).clamp(px(0.), b.size.width));
            let at = view
                .read(cx)
                .tab_bounds
                .iter()
                .position(|b| local.x < b.center().x)
                .unwrap_or(usize::MAX);
            let seeds: Vec<TabSeed> = self.tabs.iter().map(|t| t.read(cx).seed(cx)).collect();
            win::end_os_move(hwnd);
            cx.defer(move |cx| {
                handle
                    .update(cx, |_, window, cx| {
                        window.activate_window();
                        view.update(cx, |v, cx| {
                            let at = at.min(v.tabs.len());
                            for (i, seed) in seeds.into_iter().enumerate() {
                                v.insert_tab(seed, at + i, window, cx);
                            }
                            v.drag = Some(TabDrag {
                                ix: at,
                                start: local,
                                grab,
                                x: local.x,
                                active: true,
                                outside: false,
                            });
                            v.track_pointer(window, cx);
                            cx.notify();
                        });
                    })
                    .ok();
            });
            window.remove_window();
            true
        }
        #[cfg(not(windows))]
        {
            let _ = (window, cx);
            false
        }
    }

    /// Another window's tab strip under the pointer, with the pointer there.
    #[cfg(windows)]
    fn strip_under_pointer(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<(AnyWindowHandle, Entity<Spotty>, Point<Pixels>)> {
        let me = cx.entity().downgrade();
        let others: Vec<(AnyWindowHandle, WeakEntity<Spotty>)> = cx
            .global::<Windows>()
            .0
            .iter()
            .filter(|(_, v)| *v != me)
            .cloned()
            .collect();
        others.into_iter().find_map(|(handle, view)| {
            let view = view.upgrade()?;
            let local = handle.update(cx, |_, w, _| win::cursor_in(w)).ok().flatten()?;
            view.read(cx).strip_contains(local).then_some((handle, view, local))
        })
    }

    /// A tab arrived here mid-drag (the button went down in another window):
    /// follow the pointer by polling until the button is released.
    fn track_pointer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(windows)]
        {
            self._track = Some(cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_millis(16)).await;
                    let held = win::left_button_down();
                    let going = this
                        .update_in(cx, |this, window, cx| {
                            if this.drag.is_none() {
                                return false;
                            }
                            if !held {
                                this.drag = None;
                                cx.notify();
                                return false;
                            }
                            if let Some(pos) = win::cursor_in(window) {
                                this.drag_move(pos, window, cx);
                            }
                            true
                        })
                        .unwrap_or(false);
                    if !going {
                        break;
                    }
                }
            }));
        }
        #[cfg(not(windows))]
        let _ = (window, cx);
    }

    /// After a window was dragged by its tab: over another window's tabs, all
    /// of this window's tabs move there and this window closes.
    fn dropped(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(windows)]
        {
            let me = cx.entity().downgrade();
            let others: Vec<(AnyWindowHandle, WeakEntity<Spotty>)> = cx
                .global::<Windows>()
                .0
                .iter()
                .filter(|(_, v)| *v != me)
                .cloned()
                .collect();
            let target = others.into_iter().find_map(|(handle, view)| {
                let view = view.upgrade()?;
                let local = handle.update(cx, |_, w, _| win::cursor_in(w)).ok().flatten()?;
                view.read(cx).strip_contains(local).then_some((handle, view, local))
            });
            let Some((handle, view, local)) = target else { return };
            let at = view
                .read(cx)
                .tab_bounds
                .iter()
                .position(|b| local.x < b.center().x)
                .unwrap_or(usize::MAX);
            let seeds: Vec<TabSeed> = self.tabs.iter().map(|t| t.read(cx).seed(cx)).collect();
            cx.defer(move |cx| {
                handle
                    .update(cx, |_, window, cx| {
                        view.update(cx, |v, cx| {
                            for (i, seed) in seeds.into_iter().enumerate() {
                                v.insert_tab(seed, at.saturating_add(i), window, cx);
                            }
                        });
                        window.activate_window();
                    })
                    .ok();
            });
            window.remove_window();
        }
        #[cfg(not(windows))]
        let _ = (window, cx);
    }

    fn strip_contains(&self, pos: Point<Pixels>) -> bool {
        let b = self.strip_bounds;
        pos.x >= b.left()
            && pos.x < b.right()
            && pos.y >= b.top() - px(STRIP_SLACK)
            && pos.y < b.bottom() + px(STRIP_SLACK)
    }

    fn scanning(&self) -> bool {
        !self.progress.done.load(Ordering::Acquire)
    }

    /// Searches again in the active tab now; others when they are next shown.
    fn refresh_tabs(&mut self, all: bool, cx: &mut Context<Self>) {
        for (ix, tab) in self.tabs.iter().enumerate() {
            if all {
                tab.update(cx, |tab, cx| tab.run_search(false, cx));
            } else if ix == self.active {
                tab.update(cx, |tab, cx| tab.refresh_live(cx));
            } else {
                tab.update(cx, |tab, _| tab.stale = true);
            }
        }
    }

    fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.index.clone();
        let tab = cx.new(|cx| SearchTab::new(index, window, cx));
        self._subscriptions
            .push(cx.observe(&tab, |_, _, cx| cx.notify()));
        self.tabs.push(tab);
        self.activate(self.tabs.len() - 1, window, cx);
    }

    fn close_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() == 1 {
            // Ctrl+W on the last tab closes the window: keep where it was.
            self.remember(window, cx);
            window.remove_window();
            return;
        }
        self.tabs.remove(ix);
        let active = if self.active > ix {
            self.active - 1
        } else {
            self.active
        };
        self.activate(active.min(self.tabs.len() - 1), window, cx);
    }

    /// Live updates stopped: forget the index and scan the disk again. Every
    /// window's results refer to the old index, so they are cleared first.
    fn rescan(&mut self, cx: &mut Context<Self>) {
        let views: Vec<Entity<Spotty>> =
            cx.global::<Windows>().0.iter().filter_map(|(_, v)| v.upgrade()).collect();
        let me = cx.entity();
        for view in views {
            if view == me {
                self.clear_results(cx);
            } else {
                view.update(cx, |v, cx| v.clear_results(cx));
            }
        }
        let s = self.shared.clone();
        let roots = s.roots.read().unwrap().clone();
        spotty_index::rescan(roots, s.excluded, s.index, s.progress);
        cx.notify();
    }

    /// Adds or removes a drive from the index (never the last one).
    #[cfg(windows)]
    fn toggle_drive(&mut self, letter: char, cx: &mut Context<Self>) {
        let mut roots = self.shared.roots.read().unwrap().clone();
        let path = PathBuf::from(format!("{letter}:\\"));
        if let Some(at) = roots.iter().position(|r| *r == path) {
            if roots.len() == 1 {
                return;
            }
            roots.remove(at);
        } else {
            roots.push(path);
            // Keep drive order, so the list reads C:, D:, ...
            roots.sort();
        }
        let letters: Vec<char> =
            roots.iter().filter_map(|r| r.to_string_lossy().chars().next()).collect();
        settings::update(|s| s.drives = letters);
        *self.shared.roots.write().unwrap() = roots.clone();
        log(&format!("drives: {roots:?}"));
        // Every window's results refer to the old index.
        let views: Vec<Entity<Spotty>> =
            cx.global::<Windows>().0.iter().filter_map(|(_, v)| v.upgrade()).collect();
        let me = cx.entity();
        for view in views {
            if view == me {
                self.clear_results(cx);
            } else {
                view.update(cx, |v, cx| v.clear_results(cx));
            }
        }
        let s = self.shared.clone();
        spotty_index::restart(roots, s.excluded, s.index, s.progress);
        cx.notify();
    }

    /// Without administrator rights there is no live updating and scanning
    /// walks folders slowly: start again elevated (through the scheduled
    /// task when it is set up, so without a UAC prompt) and quit this copy.
    fn relaunch_elevated(&mut self, cx: &mut Context<Self>) {
        #[cfg(windows)]
        {
            // SAFETY: single-threaded here, before anything reads it again.
            unsafe { std::env::remove_var("SPOTTY_NO_ELEVATE") };
            // Out of the way first: the new copy looks for a running one.
            tray::stop();
            let args = &self.shared.args;
            let started = (args.is_empty() && win::task_registered() && win::run_task())
                || win::relaunch_as_admin(args);
            log(&format!("restart as administrator: {started}"));
            if started {
                cx.quit();
            }
        }
        #[cfg(not(windows))]
        let _ = cx;
    }

    /// Saves where this window is and what its tabs hold, for the next run.
    fn remember(&self, window: &Window, cx: &App) {
        let (bounds, maximized) = match window.window_bounds() {
            WindowBounds::Windowed(b) => (b, false),
            WindowBounds::Maximized(b) | WindowBounds::Fullscreen(b) => (b, true),
        };
        let tabs: Vec<SavedTab> = self
            .tabs
            .iter()
            .map(|t| {
                let seed = t.read(cx).seed(cx);
                SavedTab { query: seed.query, sort: seed.sort }
            })
            .collect();
        let (active, details) = (self.active, self.show_details);
        settings::update(|s| {
            s.window = Some(Placement {
                x: bounds.origin.x.as_f32(),
                y: bounds.origin.y.as_f32(),
                width: bounds.size.width.as_f32(),
                height: bounds.size.height.as_f32(),
                maximized,
            });
            s.tabs = tabs;
            s.active_tab = active;
            s.details = details;
        });
    }

    /// Puts the current language's words where they were set once (the
    /// search boxes' placeholders); everything else is redrawn.
    fn relabel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            let input = tab.read(cx).input.clone();
            input.update(cx, |i, cx| i.set_placeholder(t().search, window, cx));
        }
        cx.notify();
    }

    fn clear_results(&mut self, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            tab.update(cx, |t, cx| t.clear(cx));
        }
        cx.notify();
    }

    /// Searches the tab again right away (F5).
    fn refresh_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix != self.active {
            self.activate(ix, window, cx);
        }
        if !self.scanning() {
            self.tabs[ix].update(cx, |t, cx| t.run_search(false, cx));
        }
    }

    fn activate(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.active = ix;
        let tab = self.tabs[ix].clone();
        let (input, stale) = {
            let t = tab.read(cx);
            (t.input.clone(), t.stale)
        };
        if stale && !self.scanning() {
            tab.update(cx, |tab, cx| tab.run_search(false, cx));
        }
        input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    fn active_tab(&self) -> &Entity<SearchTab> {
        &self.tabs[self.active]
    }

    /// Keys in the search box for the `/` filter menu and chips. Seen before
    /// the box itself: its Enter would also open the selected file, and its
    /// Backspace would empty the text before a chip could be removed.
    fn search_box_key(&mut self, ks: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let m = &ks.modifiers;
        if m.control || m.platform || m.alt {
            return false;
        }
        let tab = self.active_tab().clone();
        let input = tab.read(cx).input.clone();
        if !input.read(cx).focus_handle(cx).is_focused(window) {
            return false;
        }
        // A filter being written: Enter adds it only when its value works
        // (and never opens the selected file); Esc drops it.
        if let Some((_, value)) = tab.read(cx).editing(cx) {
            match ks.key.as_str() {
                "enter" if value == chips::Value::Good => {
                    return tab.update(cx, |t, cx| t.chip_from_text(window, cx));
                }
                "enter" => {}
                "escape" => tab.update(cx, |t, cx| t.cancel_waiting(window, cx)),
                _ => return false,
            }
            return true;
        }
        let menu = tab.read(cx).menu(cx);
        match (menu, ks.key.as_str()) {
            (Some(_), "down") => tab.update(cx, |t, cx| t.menu_move(1, cx)),
            (Some(_), "up") => tab.update(cx, |t, cx| t.menu_move(-1, cx)),
            (Some((kinds, selected)), "enter" | "tab") => {
                tab.update(cx, |t, cx| t.pick(kinds[selected], window, cx))
            }
            (Some(_), "escape") => tab.update(cx, |t, cx| t.close_menu(window, cx)),
            (None, "enter") if !m.shift => return tab.update(cx, |t, cx| t.chip_from_text(window, cx)),
            (None, "backspace") => return tab.update(cx, |t, cx| t.pop_chip(cx)),
            _ => return false,
        }
        true
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let ks = &event.keystroke;
        let cmd = ks.modifiers.control || ks.modifiers.platform;
        let tab = self.active_tab().clone();
        match (cmd, ks.modifiers.shift, ks.key.as_str()) {
            (true, _, "t") => self.new_tab(window, cx),
            (false, _, "f5") => self.refresh_tab(self.active, window, cx),
            (true, _, "w") => self.close_tab(self.active, window, cx),
            (true, false, "tab") => {
                let next = (self.active + 1) % self.tabs.len();
                self.activate(next, window, cx);
            }
            (true, true, "tab") => {
                let prev = (self.active + self.tabs.len() - 1) % self.tabs.len();
                self.activate(prev, window, cx);
            }
            // With the `/` menu open the arrows are its (see search_box_key).
            (false, _, "down" | "up") if tab.read(cx).menu(cx).is_some() => {}
            (false, shift, "down") => tab.update(cx, |t, cx| t.move_selection(1, shift, cx)),
            (false, shift, "up") => tab.update(cx, |t, cx| t.move_selection(-1, shift, cx)),
            (false, shift, "pagedown") => tab.update(cx, |t, cx| t.move_selection(20, shift, cx)),
            (false, shift, "pageup") => tab.update(cx, |t, cx| t.move_selection(-20, shift, cx)),
            // Ctrl+A selects every row, unless the search box is being edited.
            (true, false, "a") => {
                let input = tab.read(cx).input.clone();
                if input.read(cx).focus_handle(cx).is_focused(window) {
                    return;
                }
                tab.update(cx, |t, cx| t.select_all(cx));
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    /// 1Terminal's IntelliJ-style tab bar: rounded pills, the active one
    /// filled and outlined so it stands out in both themes.
    fn render_tab_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let me = cx.entity().downgrade();
        let tab_count = self.tabs.len();
        let dragging = self
            .drag
            .as_ref()
            .filter(|d| d.active)
            .map(|d| (d.ix, d.outside));
        // The held tab is drawn where the pointer has it, within the strip.
        let slide = self.drag.as_ref().filter(|d| d.active).and_then(|d| {
            let b = self.tab_bounds.get(d.ix)?;
            let lo = self.strip_bounds.left() + px(4.);
            let hi = (self.strip_bounds.right() - b.size.width - px(40.)).max(lo);
            Some((d.ix, (d.x - d.grab).clamp(lo, hi) - b.left()))
        });
        let mut strip = h_flex()
            .relative()
            .h(px(42.))
            .px_1()
            .flex_none()
            .bg(p.bar_bg)
            .border_b_1()
            .border_color(p.bar_divider);
        for (ix, tab) in self.tabs.iter().enumerate() {
            let active = ix == self.active;
            let title = tab.read(cx).title();
            let lifted = dragging.is_some_and(|(d, _)| d == ix);
            let torn = dragging.is_some_and(|(d, out)| d == ix && out);
            let offset = slide.filter(|(d, _)| *d == ix).map(|(_, o)| o);
            let me = me.clone();
            let pill = h_flex()
                    .id(("tab", ix))
                    .relative()
                    .when_some(offset, |d, o| d.left(o))
                    .when(lifted, |d| d.shadow_md().bg(p.tab_active))
                    .when(torn, |d| d.opacity(0.45))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, e: &MouseDownEvent, _, _| {
                            let left = this.tab_bounds.get(ix).map_or(e.position.x, |b| b.left());
                            this.drag = Some(TabDrag {
                                ix,
                                start: e.position,
                                grab: e.position.x - left,
                                x: e.position.x,
                                active: false,
                                outside: false,
                            });
                        }),
                    )
                    // Remember where this tab is, for reordering by drag.
                    .child(
                        canvas(
                            move |bounds, _, cx| {
                                // Its place in the strip, without the slide.
                                let mut bounds = bounds;
                                bounds.origin.x -= offset.unwrap_or_default();
                                me.update(cx, |this, _| {
                                    this.tab_bounds.resize(tab_count, Bounds::default());
                                    if let Some(b) = this.tab_bounds.get_mut(ix) {
                                        *b = bounds;
                                    }
                                })
                                .ok();
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    )
                    .h(px(32.))
                    .w(px(180.))
                    .min_w(px(60.))
                    .flex_shrink(1.)
                    .mx(px(2.))
                    .pl_3()
                    .pr_1()
                    .gap_2()
                    .rounded(px(7.))
                    .border_1()
                    .border_color(if active {
                        p.tab_active_border
                    } else {
                        transparent_black()
                    })
                    .when(active, |d| d.bg(p.tab_active))
                    .when(!active, |d| d.hover(move |d| d.bg(p.tab_hover)))
                    .on_click(cx.listener(move |this, _, window, cx| this.activate(ix, window, cx)))
                    .child(
                        Icon::new(IconName::Search)
                            .size(px(14.))
                            .text_color(p.tab_muted),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .truncate()
                            .text_color(if active { p.tab_text } else { p.tab_muted })
                            .child(title),
                    )
                    .child(
                        div()
                            .id(("close", ix))
                            .size(px(20.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.))
                            .text_xs()
                            .text_color(p.tab_muted)
                            .hover(move |d| d.bg(p.tab_hover).text_color(p.tab_text))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_tab(ix, window, cx);
                            }))
                            .child(Icon::new(IconName::Close).size(px(14.))),
                    );
            // Painted last, so the held tab passes over its neighbours.
            strip = if offset.is_some() {
                strip.child(deferred(pill).with_priority(1))
            } else {
                strip.child(pill)
            };
        }
        strip
            .child(
                div()
                    .id("new-tab")
                    .size(px(30.))
                    .ml(px(3.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(7.))
                    .text_color(p.tab_muted)
                    .hover(move |d| d.bg(p.tab_hover).text_color(p.tab_text))
                    .on_click(cx.listener(|this, _, window, cx| this.new_tab(window, cx)))
                    .child(Icon::new(IconName::Plus).size(px(16.))),
            )
            .child(
                canvas(
                    move |bounds, _, cx| {
                        me.update(cx, |this, _| this.strip_bounds = bounds).ok();
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
    }

    /// Explorer's command bar: theme and the details pane. Sorting is done
    /// by clicking the column headers, per tab.
    /// The tab's chips, in front of the search text.
    fn render_chips(&self, tab: &Entity<SearchTab>, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let chips = tab.read(cx).chips.clone();
        h_flex().gap_1().children(chips.into_iter().enumerate().map(|(ix, chip)| {
            let tab = tab.downgrade();
            h_flex()
                .id(("chip", ix))
                .flex_none()
                .gap_1()
                .pl_2()
                .pr_1()
                .rounded(px(10.))
                .bg(theme.accent)
                .text_color(theme.accent_foreground)
                .text_xs()
                .child(div().opacity(0.7).child(chip.kind.label()))
                .child(chip.value.clone())
                .child(
                    div()
                        .id(("chip-x", ix))
                        .px_1()
                        .rounded(px(8.))
                        .cursor_pointer()
                        .hover(|d| d.bg(theme.muted))
                        .child("×")
                        .on_click(move |_, _, cx| {
                            tab.update(cx, |t, cx| t.remove_chip(ix, cx)).ok();
                        }),
                )
        }))
    }

    /// Under the search box: the `/` menu of filters, or the hint for the
    /// filter waiting for its value.
    fn render_filter_popup(&self, tab: &Entity<SearchTab>, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme().clone();
        let (menu, editing) = {
            let t = tab.read(cx);
            (t.menu(cx), t.editing(cx))
        };
        let panel = |width: f32| {
            v_flex()
                .absolute()
                .top_full()
                .left(px(12.))
                .w(px(width))
                .p_1()
                .rounded(px(6.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .text_color(theme.popover_foreground)
                .shadow_lg()
                .text_sm()
        };
        let body = if let Some((kinds, selected)) = menu {
            let mut list = panel(240.).child(
                div().px_2().py_1().text_xs().text_color(theme.muted_foreground).child(t().filter_title),
            );
            for (ix, kind) in kinds.into_iter().enumerate() {
                let tab = tab.downgrade();
                list = list.child(
                    h_flex()
                        .id(("filter", ix))
                        .gap_2()
                        .px_2()
                        .py_1()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .when(ix == selected, |d| d.bg(theme.list_active))
                        .hover(|d| d.bg(theme.list_active))
                        .items_center()
                        .child(Icon::empty().path(kind.icon()).size(px(15.)).text_color(theme.muted_foreground))
                        .child(div().w(px(110.)).child(kind.label()))
                        .child(div().text_color(theme.ring).child(kind.prefix()))
                        .on_click(move |_, window, cx| {
                            tab.update(cx, |t, cx| t.pick(kind, window, cx)).ok();
                        }),
                );
            }
            list
        } else if let Some((kind, value)) = editing {
            // What the filter does and how its values are written.
            let (what, examples) = kind.help();
            let mut rows = v_flex().px_2().pb_1().gap(px(2.));
            for (example, meaning) in examples {
                rows = rows.child(
                    h_flex()
                        .gap_3()
                        .child(div().w(px(170.)).flex_none().text_color(theme.ring).child(example))
                        .child(div().text_color(theme.muted_foreground).child(meaning)),
                );
            }
            panel(560.)
                .child(
                    h_flex()
                        .gap_2()
                        .px_2()
                        .pt_1()
                        .items_center()
                        .child(Icon::empty().path(kind.icon()).size(px(15.)).text_color(theme.ring))
                        .child(div().font_semibold().child(kind.label()))
                        .child(div().text_color(theme.ring).child(kind.prefix()))
                        .child({
                            let (text, color) = match value {
                                chips::Value::Missing => (t().filter_enter, theme.muted_foreground),
                                chips::Value::Good => (t().filter_add, theme.ring),
                                chips::Value::Bad => (t().filter_bad, theme.danger),
                            };
                            div().ml_auto().text_xs().text_color(color).child(text)
                        }),
                )
                .child(div().px_2().pb_1().text_xs().text_color(theme.muted_foreground).child(what))
                .child(rows)
        } else {
            return None;
        };
        Some(deferred(body).with_priority(2).into_any_element())
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();

        let is_dark = theme.is_dark();
        let theme_button = Button::new("theme")
            .ghost()
            .small()
            .icon(if is_dark {
                IconName::Moon
            } else {
                IconName::Sun
            })
            .label(if is_dark { t().dark } else { t().light })
            .dropdown_menu(move |menu, _, _| {
                menu.item(
                    PopupMenuItem::new(t().light)
                        .icon(IconName::Sun)
                        .checked(!is_dark)
                        .on_click(|_, window, cx| {
                            palette::apply(ThemeMode::Light, Some(window), cx);
                            settings::update(|s| s.theme = Theme::Light);
                        }),
                )
                .item(
                    PopupMenuItem::new(t().dark)
                        .icon(IconName::Moon)
                        .checked(is_dark)
                        .on_click(|_, window, cx| {
                            palette::apply(ThemeMode::Dark, Some(window), cx);
                            settings::update(|s| s.theme = Theme::Dark);
                        }),
                )
                .separator()
                .item(
                    PopupMenuItem::new(t().follow_system)
                        .icon(IconName::Settings)
                        .on_click(|_, window, cx| {
                            palette::follow_system(Some(window), cx);
                            settings::update(|s| s.theme = Theme::System);
                        }),
                )
            });

        let current = i18n::lang();
        let language_button = Button::new("language")
            .ghost()
            .small()
            .label(format!("🌐 {}", current.native_name()))
            .tooltip(t().language)
            .dropdown_menu(move |menu, _, _| {
                Lang::ALL.iter().fold(menu, |menu, &lang| {
                    menu.item(
                        PopupMenuItem::new(lang.native_name())
                            .checked(lang == current)
                            .on_click(move |_, _, cx| switch_language(lang, cx)),
                    )
                })
            });

        // Which drives are searched: the system drive to begin with.
        #[cfg(windows)]
        let drive_button = self.shared.drive_mode.then(|| {
            let chosen = self.shared.roots.read().unwrap().clone();
            let letters: Vec<String> = chosen
                .iter()
                .filter_map(|r| r.to_string_lossy().chars().next())
                .map(|l| format!("{l}:"))
                .collect();
            let me = cx.entity().downgrade();
            Button::new("drives")
                .ghost()
                .small()
                .icon(IconName::HardDrive)
                .label(letters.join(", "))
                .tooltip(t().drives)
                .dropdown_menu(move |menu, _, _| {
                    spotty_index::local_drives().into_iter().fold(menu, |menu, d| {
                        let name = if !d.label.is_empty() {
                            d.label.clone()
                        } else if d.removable {
                            t().usb_drive.to_string()
                        } else {
                            t().local_disk.to_string()
                        };
                        let me = me.clone();
                        let letter = d.letter;
                        menu.item(
                            PopupMenuItem::new(format!("{name} ({letter}:)"))
                                .checked(chosen.contains(&d.root))
                                .on_click(move |_, _, cx| {
                                    me.update(cx, |this, cx| this.toggle_drive(letter, cx)).ok();
                                }),
                        )
                    })
                })
        });
        #[cfg(not(windows))]
        let drive_button: Option<Button> = None;

        h_flex()
            .px_2()
            .py_1()
            .gap_1()
            .border_b_1()
            .border_color(theme.border)
            .children(drive_button)
            .child(theme_button)
            .child(language_button)
            .child(div().flex_1())
            .child(
                Button::new("toggle-details")
                    .ghost()
                    .small()
                    .toggled(self.show_details)
                    .icon(IconName::PanelRight)
                    .label(t().details)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_details = !this.show_details;
                        cx.notify();
                    })),
            )
    }

    /// Shown while the drive is being read: the Spotty dog sniffing around.
    fn render_loading(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let found = self.progress.entries.load(Ordering::Relaxed);
        const TRACK: f32 = 360.;
        let dots = (0..3usize).map(|i| {
            div().child("•").with_animation(
                ("dot", i),
                Animation::new(Duration::from_millis(1200)).repeat(),
                move |d, t| {
                    let phase = (t * 3.0 - i as f32).rem_euclid(3.0);
                    d.opacity(if phase < 1.0 { 1.0 } else { 0.25 })
                },
            )
        });
        v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .gap_3()
            .child(
                div()
                    .relative()
                    .w(px(TRACK))
                    .h(px(90.))
                    // Paw prints fading in behind the dog.
                    .child(
                        h_flex()
                            .absolute()
                            .bottom_0()
                            .w_full()
                            .justify_between()
                            .text_color(theme.muted_foreground)
                            .children((0..8usize).map(|i| {
                                div().text_sm().child("🐾").with_animation(
                                    ("paw", i),
                                    Animation::new(Duration::from_millis(2400)).repeat(),
                                    move |d, t| {
                                        // The dog walks right to left: prints appear after it passes.
                                        let at = 1.0 - (i as f32 + 0.5) / 8.0;
                                        let since = (t - at).rem_euclid(1.0);
                                        d.opacity((1.0 - since * 1.6).max(0.0) * 0.7)
                                    },
                                )
                            })),
                    )
                    .child(
                        div()
                            .absolute()
                            .bottom(px(14.))
                            .text_size(px(52.))
                            .child("🐕")
                            .with_animation(
                                "dog",
                                Animation::new(Duration::from_millis(2400)).repeat(),
                                |d, t| {
                                    let x = (TRACK - 60.0) * (1.0 - t);
                                    let hop = (t * std::f32::consts::PI * 10.0).sin().abs() * 8.0;
                                    d.left(px(x)).bottom(px(14.0 + hop))
                                },
                            ),
                    ),
            )
            .child(
                h_flex()
                    .gap_1()
                    .text_lg()
                    .font_semibold()
                    .child(t().sniffing)
                    .children(dots),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(i18n::found(found)),
            )
    }

    fn render_details(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let header = h_flex()
            .px_4()
            .py_2()
            .justify_between()
            .child(div().text_sm().font_semibold().child(t().details))
            .child(
                div()
                    .id("close-details")
                    .px_1()
                    .rounded(px(4.))
                    .text_color(theme.muted_foreground)
                    .hover(|d| d.bg(theme.secondary_hover))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_details = false;
                        cx.notify();
                    }))
                    .child(Icon::new(IconName::Close).size(px(16.))),
            );
        let pane = v_flex()
            .w(px(300.))
            .h_full()
            .flex_none()
            .border_l_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .child(header);

        // Several items: how many, and their total size, as Explorer shows.
        let table = self.active_tab().read(cx).table.clone();
        let chosen = &table.read(cx).delegate().selected;
        if chosen.len() > 1 {
            let idx = self.index.read().unwrap();
            let (mut files, mut bytes) = (0usize, 0u64);
            for &id in chosen {
                if !idx.is_dir(id) {
                    files += 1;
                    bytes += idx.size(id);
                }
            }
            let count = chosen.len();
            drop(idx);
            return pane.child(
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .px_6()
                    .child(
                        Icon::new(IconName::Copy)
                            .size(px(64.))
                            .text_color(theme.muted_foreground),
                    )
                    .child(
                        div()
                            .text_base()
                            .font_semibold()
                            .child(i18n::selected(count)),
                    )
                    .when(files > 0, |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(i18n::files_total(files, &format_size(bytes))),
                        )
                    }),
            );
        }

        let Some(id) = self.active_tab().read(cx).selected_entry(cx) else {
            return pane.child(
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .px_6()
                    .child(div().text_size(px(72.)).child("🐶").with_animation(
                        "tilt",
                        Animation::new(Duration::from_millis(2000)).repeat(),
                        |d, t| {
                            let bob = (t * std::f32::consts::TAU).sin() * 4.0;
                            d.mt(px(bob))
                        },
                    ))
                    .child(div().text_sm().font_semibold().child(t().what_to_find))
                    .child(
                        div()
                            .text_xs()
                            .text_center()
                            .text_color(theme.muted_foreground)
                            .child(t().select_for_details),
                    ),
            );
        };

        let idx = self.index.read().unwrap();
        let is_dir = idx.is_dir(id);
        let path = idx.path(id);
        let mut rows = vec![(t().kind, kind_label(is_dir, idx.extension(id)))];
        if !is_dir {
            rows.push((t().size, format_size(idx.size(id))));
        }
        rows.push((t().location, idx.parent_path(id).display().to_string()));
        rows.push((t().modified, format_time(idx.modified(id))));
        let name = idx.name(id).to_string();
        let icon = entry_icon(&path, is_dir, idx.extension(id), true);
        drop(idx);

        pane.child(
            div()
                .h(px(200.))
                .flex()
                .items_center()
                .justify_center()
                .border_b_1()
                .border_color(theme.border)
                .child(icon),
        )
        .child(
            v_flex()
                .p_5()
                .gap_3()
                .child(div().text_lg().font_semibold().child(name))
                .children(rows.into_iter().map(|(label, value)| {
                    h_flex()
                        .gap_4()
                        .justify_between()
                        .text_sm()
                        .child(
                            div()
                                .flex_none()
                                .text_color(theme.muted_foreground)
                                .child(label),
                        )
                        .child(div().text_right().truncate().child(value))
                }))
                .child(
                    h_flex().pt_2().child(
                        Button::new("properties")
                            .small()
                            .icon(IconName::Settings)
                            .label(t().properties)
                            // Shell calls pump messages; outside the update, or a
                            // timer re-entering gpui finds the app borrowed.
                            .on_click(move |_, _, cx| {
                                let path = path.clone();
                                cx.spawn(async move |_| show_properties(&path)).detach();
                            }),
                    ),
                ),
        )
    }
}

impl Render for Spotty {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = self.active_tab().clone();
        let (input, table, results, selected) = {
            let t = tab.read(cx);
            (
                t.input.clone(),
                t.table.clone(),
                t.result_count(cx),
                t.selected_count(cx),
            )
        };
        let scanning = self.scanning();
        let indexed = self.progress.entries.load(Ordering::Relaxed);
        let theme = cx.theme().clone();

        let mut status = Vec::new();
        if scanning {
            status.push(i18n::indexing(indexed));
        } else {
            status.push(i18n::items(results));
            if selected > 0 {
                status.push(i18n::selected(selected));
            }
            let live = if self.progress.live.load(Ordering::Relaxed) {
                t().live_on
            } else {
                t().live_off
            };
            status.push(format!("{} · {live}", i18n::total(indexed)));
        }

        let body = if scanning {
            self.render_loading(cx).into_any_element()
        } else {
            div()
                .flex_1()
                .h_full()
                .overflow_hidden()
                .on_scroll(cx.listener(|this, _, _, _| this.last_interaction = Instant::now()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| this.last_interaction = Instant::now()),
                )
                .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, _| {
                    if e.pressed_button.is_some() {
                        this.last_interaction = Instant::now();
                    }
                }))
                .child(DataTable::new(&table).small().bordered(false))
                .into_any_element()
        };

        // While a tab is held, follow the pointer anywhere: the window keeps
        // the mouse captured, so this sees it even outside the window.
        let drag_view = self.drag.is_some().then(|| cx.entity().downgrade());
        let drag_layer = canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let Some(view) = drag_view else { return };
                let v = view.clone();
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        v.update(cx, |this, cx| this.drag_move(e.position, window, cx)).ok();
                    }
                });
                window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                        view.update(cx, |this, cx| this.drag_end(cx)).ok();
                    }
                });
            },
        )
        .absolute()
        .size_full();

        v_flex()
            .relative()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .capture_key_down(cx.listener(Self::on_key_down))
            .child(drag_layer)
            .child(self.render_tab_strip(cx))
            // Where Explorer has its address bar.
            .child(
                div()
                    .relative()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(Input::new(&input).prefix(self.render_chips(&tab, cx)))
                    .children(self.render_filter_popup(&tab, cx)),
            )
            .child(self.render_toolbar(cx))
            .child(
                h_flex()
                    .flex_1()
                    .overflow_hidden()
                    .child(body)
                    .when(self.show_details, |d| d.child(self.render_details(cx))),
            )
            .child(
                h_flex()
                    .px_3()
                    .py_1()
                    .gap_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(status.join("  |  "))
                    // Without live updates the list can go stale: offer a fresh scan.
                    .when(!scanning && !self.progress.live.load(Ordering::Relaxed), |d| {
                        // Not elevated: rescanning would be slow and still not live,
                        // so offer to start again as administrator instead.
                        let elevated = can_read_mft();
                        d.child(
                            div()
                                .id("rescan")
                                .px_1()
                                .rounded(px(3.))
                                .text_color(theme.ring)
                                .cursor_pointer()
                                .hover(|d| d.underline())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if elevated {
                                        this.rescan(cx)
                                    } else {
                                        this.relaunch_elevated(cx)
                                    }
                                }))
                                .child(if elevated { t().rescan } else { t().restart_admin }),
                        )
                    }),
            )
    }
}

/// Changes the UI language in every window, and keeps it for next time.
fn switch_language(lang: Lang, cx: &mut App) {
    i18n::set(lang);
    // Deferred: the menu that asked runs inside one of these windows.
    cx.defer(|cx| {
        let windows = cx.global::<Windows>().0.clone();
        for (handle, view) in windows {
            let Some(view) = view.upgrade() else { continue };
            handle
                .update(cx, |_, window, cx| view.update(cx, |v, cx| v.relabel(window, cx)))
                .ok();
        }
        cx.refresh_windows();
    });
}

/// Opens a file with its default app, or shows it in Explorer/Finder.
pub(crate) fn open_path(path: &Path, reveal: bool) {
    #[cfg(windows)]
    if reveal {
        // Not "explorer /select,": Rust quotes the whole argument when the
        // path has a space, and Explorer then opens Documents instead.
        win::reveal(&[path.to_path_buf()]);
        return;
    }
    let result = if cfg!(target_os = "windows") {
        Command::new("explorer").arg(path).spawn()
    } else if cfg!(target_os = "macos") {
        let mut cmd = Command::new("open");
        if reveal {
            cmd.arg("-R");
        }
        cmd.arg(path).spawn()
    } else {
        let target = if reveal {
            path.parent().unwrap_or(path)
        } else {
            path
        };
        Command::new("xdg-open").arg(target).spawn()
    };
    if let Err(err) = result {
        eprintln!("failed to open {}: {err}", path.display());
    }
}

/// The system "Properties" dialog on Windows; Finder's Get Info elsewhere.
pub(crate) fn show_properties(path: &Path) {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Shell::{SHOP_FILEPATH, SHObjectProperties};
        use windows::core::{HSTRING, PCWSTR};
        let path = HSTRING::from(path.as_os_str());
        unsafe {
            let _ = SHObjectProperties(None, SHOP_FILEPATH, &path, PCWSTR::null());
        }
    }
    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "tell application \"Finder\" to open information window of (POSIX file \"{}\" as alias)",
            path.display()
        );
        let _ = Command::new("osascript").args(["-e", &script]).spawn();
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    open_path(path, true);
}

/// The icon Explorer would show for an entry; an emoji where there is none.
pub(crate) fn entry_icon(path: &Path, is_dir: bool, ext: &str, large: bool) -> AnyElement {
    #[cfg(windows)]
    {
        let size = if large {
            win::IconSize::Jumbo
        } else {
            win::IconSize::Small
        };
        if let Some(image) = win::icon(path, is_dir, ext, size) {
            let px_size = if large { px(128.) } else { px(16.) };
            return img(image).size(px_size).flex_none().into_any_element();
        }
    }
    let _ = (path, ext);
    div()
        .flex_none()
        .when(large, |d| d.text_size(px(96.)))
        .child(if is_dir { "📁" } else { "📄" })
        .into_any_element()
}

/// 1234567 -> "1,234,567"
pub(crate) fn group(n: impl ToString) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn main() {
    log_panics();
    spotty_index::set_logger(log);
    i18n::init();
    let all: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    // `--background`: start in the notification area (menu bar), with no window.
    #[cfg(any(windows, target_os = "macos"))]
    let background_flag = all.iter().any(|a| a == tray::BACKGROUND_FLAG);
    #[cfg(not(any(windows, target_os = "macos")))]
    let background_flag = false;
    let raw: Vec<std::ffi::OsString> = all
        .iter()
        .filter(|a| !a.to_string_lossy().starts_with("--"))
        .cloned()
        .collect();
    #[cfg(windows)]
    log(&format!("start pid {} admin {} args {all:?}", std::process::id(), win::is_admin()));
    // Already running in the background: show that copy instead.
    #[cfg(any(windows, target_os = "macos"))]
    if raw.is_empty() && tray::signal_running_instance() {
        log("already running: asked it to show a window");
        return;
    }
    // Reading the MFT needs administrator rights: ask once through UAC.
    // If the user says no, carry on and walk folders instead.
    #[cfg(windows)]
    if std::env::var_os("SPOTTY_NO_ELEVATE").is_none() {
        if !win::is_admin() {
            // Through the scheduled task when it is set up: no UAC prompt.
            if raw.is_empty() && win::task_registered() {
                if background_flag {
                    tray::leave_hidden_note();
                }
                if win::run_task() {
                    log("handed over to the scheduled task");
                    return;
                }
            }
            if win::relaunch_as_admin(&all) {
                log("relaunched through UAC");
                return;
            }
            log("not elevated: walking folders");
        } else if raw.is_empty() {
            // The user just allowed UAC: set up the task so it is the last time.
            std::thread::spawn(|| {
                if !win::task_registered() {
                    win::register_task();
                }
            });
        }
    }
    #[cfg(any(windows, target_os = "macos"))]
    let hidden = background_flag || tray::take_hidden_note();
    #[cfg(not(any(windows, target_os = "macos")))]
    let hidden = background_flag;
    // Roots: command-line arguments, or every local drive.
    let args: Vec<PathBuf> = raw.iter().map(PathBuf::from).collect();
    let drive_mode = args.is_empty();
    let (roots, excluded) = if args.is_empty() {
        picked_drives().unwrap_or_else(default_roots)
    } else {
        (args, Vec::new())
    };
    // Leave a core for the UI thread while searches and sorts run.
    let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
    rayon::ThreadPoolBuilder::new()
        .num_threads(cores.saturating_sub(1).max(1))
        .build_global()
        .ok();

    // macOS hides much of the disk without Full Disk Access: nothing is
    // indexed until it is granted (see permission.rs).
    #[cfg(target_os = "macos")]
    let need_access = !permission::granted();
    #[cfg(not(target_os = "macos"))]
    let need_access = false;
    let index = Arc::new(RwLock::new(Index::default()));
    let progress = if need_access {
        Arc::new(ScanProgress::default())
    } else {
        scan_in_background(roots.clone(), excluded.clone(), index.clone())
    };
    // In the background only for the whole machine: a copy started on some
    // folders goes away with its window.
    let in_tray = cfg!(any(windows, target_os = "macos")) && raw.is_empty();
    let roots = Arc::new(RwLock::new(roots));
    let shared = Shared { index, progress, roots, excluded, args: raw, drive_mode };

    let app = gpui_platform::application().with_assets(AppAssets);
    // macOS: clicking the Dock icon with no window open opens one.
    #[cfg(target_os = "macos")]
    {
        let shared = shared.clone();
        app.on_reopen(move |cx| {
            if cx.windows().is_empty() {
                show_window(shared.clone(), cx);
            }
        });
    }
    app.run(move |cx| {
            #[cfg(target_os = "macos")]
            mac::set_app_icon();
            gpui_component::init(cx);
            match settings::get().theme {
                Theme::Dark => palette::apply(ThemeMode::Dark, None, cx),
                Theme::Light => palette::apply(ThemeMode::Light, None, cx),
                Theme::System => palette::follow_system(None, cx),
            }
            cx.set_global(Windows::default());
            // Quitting is decided below, not by gpui (which quits when the
            // last window closes).
            cx.set_quit_mode(QuitMode::Explicit);
            // Closing the last window quits, unless Spotty keeps running in
            // the notification area.
            cx.on_window_closed(move |cx, id| {
                #[cfg(target_os = "macos")]
                if permission::closed(id, cx) {
                    return;
                }
                cx.global_mut::<Windows>()
                    .0
                    .retain(|(h, v)| h.window_id() != id && v.upgrade().is_some());
                if cx.windows().is_empty() {
                    if in_tray && settings::get().background {
                        log("last window closed: still running in the background");
                    } else {
                        log("last window closed");
                        quit(cx);
                    }
                }
            })
            .detach();
            #[cfg(any(windows, target_os = "macos"))]
            if in_tray {
                let events = tray::start();
                let shared = shared.clone();
                cx.spawn(async move |cx| loop {
                    cx.background_executor().timer(Duration::from_millis(100)).await;
                    while let Ok(event) = events.try_recv() {
                        let shared = shared.clone();
                        cx.update(|cx| match event {
                            tray::TrayEvent::Show => show_window(shared, cx),
                            tray::TrayEvent::Hotkey => hotkey_dialog::open(cx),
                            tray::TrayEvent::Quit => quit(cx),
                        });
                    }
                })
                .detach();
            }
            if need_access {
                #[cfg(target_os = "macos")]
                permission::wait(shared, cx);
            } else if hidden && in_tray {
                log("started in the background");
            } else {
                open_main_window(shared, cx);
            }
            cx.activate(true);
        });
    #[cfg(any(windows, target_os = "macos"))]
    tray::stop();
    log("exit");
}

// The filter menu's icons, besides gpui-component's own set.
gpui_kit_assets::icon_assets!(FilterIcons, [Shapes, FileType, FolderTree, CalendarDays]);

struct AppAssets;

impl gpui::AssetSource for AppAssets {
    fn load(&self, path: &str) -> gpui::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        if let Some(bytes) = FilterIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit_assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        let mut paths = gpui_kit_assets::Assets.list(path)?;
        paths.extend(FilterIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

/// The drives picked last time that are still here, if any.
fn picked_drives() -> Option<(Vec<PathBuf>, Vec<PathBuf>)> {
    #[cfg(windows)]
    {
        let picked = settings::get().drives;
        let roots: Vec<PathBuf> = spotty_index::local_drives()
            .into_iter()
            .filter(|d| picked.contains(&d.letter))
            .map(|d| d.root)
            .collect();
        (!roots.is_empty()).then_some((roots, Vec::new()))
    }
    #[cfg(not(windows))]
    None
}

fn quit(cx: &mut App) {
    #[cfg(any(windows, target_os = "macos"))]
    tray::stop();
    cx.quit();
}

/// Brings the most recent Spotty window to the front, ready to type in,
/// or opens one as it was last time.
fn show_window(shared: Shared, cx: &mut App) {
    // Still waiting for Full Disk Access: that window comes forward instead.
    #[cfg(target_os = "macos")]
    if permission::bring_to_front(cx) {
        return;
    }
    // From the background, the app itself has to come forward too.
    #[cfg(target_os = "macos")]
    cx.activate(true);
    let last = cx.global::<Windows>().0.last().cloned();
    let Some((handle, view)) = last.and_then(|(h, v)| Some((h, v.upgrade()?))) else {
        open_main_window(shared, cx);
        return;
    };
    handle
        .update(cx, |_, window, cx| {
            #[cfg(windows)]
            win::restore(window);
            window.activate_window();
            view.update(cx, |v, cx| {
                let input = v.active_tab().read(cx).input.clone();
                input.update(cx, |i, cx| {
                    i.focus(window, cx);
                    i.select_all(window, cx);
                });
            });
        })
        .ok();
}

/// The first window: the tabs, place and details pane of last time.
fn open_main_window(shared: Shared, cx: &mut App) {
    let saved = settings::get();
    let seeds: Vec<TabSeed> = saved
        .tabs
        .iter()
        .map(|t| TabSeed { query: t.query.clone(), sort: t.sort })
        .collect();
    let bounds = saved.window.and_then(|w| restored_bounds(w, cx));
    let (active, details) = (saved.active_tab, saved.details);
    let opening = open_spotty_window(shared, seeds, bounds, cx);
    cx.spawn(async move |cx| match opening.await {
        Ok(handle) => {
            log("window open");
            let handle: AnyWindowHandle = handle.into();
            handle
                .update(cx, |_, window, cx| {
                    let view = cx
                        .global::<Windows>()
                        .0
                        .iter()
                        .find(|(h, _)| *h == handle)
                        .and_then(|(_, v)| v.upgrade());
                    if let Some(view) = view {
                        view.update(cx, |v, cx| {
                            v.show_details = details;
                            if active < v.tabs.len() {
                                v.activate(active, window, cx);
                            }
                        });
                    }
                    window.activate_window();
                })
                .ok();
        }
        Err(e) => log(&format!("window failed: {e:#}")),
    })
    .detach();
}

/// Where the window was last time, if that is still on a screen (a monitor
/// may have been unplugged since).
fn restored_bounds(w: Placement, cx: &App) -> Option<WindowBounds> {
    let bounds = Bounds::new(point(px(w.x), px(w.y)), size(px(w.width.max(480.)), px(w.height.max(320.))));
    let visible = cx.displays().iter().any(|d| d.bounds().intersects(&bounds));
    visible.then(|| {
        if w.maximized {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        }
    })
}

/// Opens a Spotty window with the given tabs (or one empty tab), at `bounds`
/// or centred on screen.
fn open_spotty_window(
    shared: Shared,
    seeds: Vec<TabSeed>,
    bounds: Option<WindowBounds>,
    cx: &mut App,
) -> Task<gpui::Result<WindowHandle<Root>>> {
    let bounds = bounds.unwrap_or_else(|| {
        WindowBounds::Windowed(Bounds::centered(None, size(px(1280.), px(770.)), cx))
    });
    cx.open_window(
        WindowOptions {
            window_bounds: Some(bounds),
            titlebar: Some(TitlebarOptions {
                title: Some("Spotty".into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        move |window, cx| {
            let view = cx.new(|cx| Spotty::new(shared, seeds, window, cx));
            let handle = window.window_handle();
            cx.global_mut::<Windows>()
                .0
                .push((handle, view.downgrade()));
            cx.new(|cx| Root::new(view, window, cx))
        },
    )
}

/// The system's own context menu for these files (Explorer's menu, with
/// every installed extension). Elsewhere there is none yet.
pub(crate) fn shell_menu(paths: &[PathBuf]) {
    #[cfg(windows)]
    win::show_context_menu(paths);
    #[cfg(target_os = "macos")]
    mac::show_context_menu(paths);
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = paths;
}

/// Whether this process can read the MFT and follow the change journal.
fn can_read_mft() -> bool {
    #[cfg(windows)]
    return win::is_admin();
    #[cfg(not(windows))]
    true
}

/// Writes panics to `Logs\crash.log` beside the saved index: launched from the
/// scheduled task or the Start menu there is no console to see them in.
fn log_panics() {
    let Some(dir) = dirs_local().map(|d| d.join("Logs")) else { return };
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = std::fs::create_dir_all(&dir);
        let trace = std::backtrace::Backtrace::force_capture();
        let line = format!(
            "{:?} {info}\n{trace}\n",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0)
        );
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("crash.log"))
        {
            let _ = f.write_all(line.as_bytes());
        }
        default(info);
    }));
}

/// `%LOCALAPPDATA%\Spotty` (Windows), `~/Library/Application Support/Spotty` (macOS).
pub(crate) fn dirs_local() -> Option<PathBuf> {
    #[cfg(windows)]
    return std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Spotty"));
    #[cfg(target_os = "macos")]
    return std::env::var_os("HOME").map(|d| PathBuf::from(d).join("Library/Application Support/Spotty"));
    #[cfg(not(any(windows, target_os = "macos")))]
    None
}

/// Appends a line to `Logs\spotty.log`: how each run started and ended, kept
/// short (the last 200 lines) since there is no console to read it in.
pub(crate) fn log(msg: &str) {
    // One writer at a time: the file is read and written back whole.
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(dir) = dirs_local().map(|d| d.join("Logs")) else { return };
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("spotty.log");
    let mut lines: Vec<String> = std::fs::read_to_string(&path)
        .map(|s| s.lines().map(str::to_owned).collect())
        .unwrap_or_default();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    lines.push(format!("{now} [{}] {msg}", std::process::id()));
    let skip = lines.len().saturating_sub(200);
    let _ = std::fs::write(&path, lines[skip..].join("\n") + "\n");
}
