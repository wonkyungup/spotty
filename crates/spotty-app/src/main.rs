// A window program: no console window next to it (debug builds keep one,
// for panics and eprintln! while developing).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! Spotty: type a name, see every matching file instantly.
//!
//! Laid out like Windows Explorer without its navigation pane: tabs on top,
//! a search box where the address bar would be, a toolbar, a details table,
//! an optional details pane on the right and a status bar.

#[cfg(any(windows, target_os = "macos"))]
mod about;
mod chips;
mod col_grips;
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
mod table;
#[cfg(windows)]
mod tray;
#[cfg(target_os = "macos")]
#[path = "tray_mac.rs"]
mod tray;
#[cfg(windows)]
mod win;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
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
    /// What is scanned, for scanning again.
    roots: Arc<RwLock<Vec<PathBuf>>>,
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
    /// The pointer.
    x: Pixels,
    y: Pixels,
    /// Moved far enough to count as a drag rather than a click.
    active: bool,
    /// Currently outside the tab strip: dropping here tears the tab off.
    outside: bool,
}

#[cfg(target_os = "macos")]
use mac::Carried;
#[cfg(windows)]
use win::Carried;

/// The held tab off the strip is drawn in a small window of its own, so it
/// shows beyond this window too. It opens a moment after it is asked for.
#[derive(Default)]
struct GhostSlot {
    handle: Option<AnyWindowHandle>,
    #[cfg(any(windows, target_os = "macos"))]
    carried: Option<Carried>,
    /// Put away before it opened: it closes as soon as it does.
    gone: bool,
}

/// What the ghost window shows: the tab, as it looks held.
struct TabGhost {
    title: SharedString,
}

impl Render for TabGhost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        h_flex()
            .size_full()
            .pl_3()
            .pr_1()
            .gap_2()
            .rounded(px(7.))
            .border_1()
            .border_color(p.tab_active_border)
            .bg(p.tab_active)
            .child(Icon::new(IconName::Search).size(px(14.)).text_color(p.tab_muted))
            .child(div().flex_1().text_sm().truncate().text_color(p.tab_text).child(self.title.clone()))
    }
}

/// How wide a tab is drawn while there is room.
const TAB_WIDTH: f32 = 180.;
/// The active tab stays wide enough for its close button.
const TAB_ACTIVE_MIN: f32 = 60.;

/// How wide each of `count` tabs is in a window this wide: as in Chrome they
/// narrow together so that all of them, and the + after them, always fit. In
/// whole screen pixels (`scale` of them to one of ours), the ones left over
/// going to the first tabs: the + stays put while it is clicked again and again.
fn tab_widths(window: f32, scale: f32, count: usize, active: usize) -> Vec<f32> {
    // The strip's padding, the + button, and the gap around each tab.
    let gap = 2. * (2. * scale).ceil();
    let room = ((window - 8. - 36.) * scale - gap * count as f32).max(0.).floor();
    let full = (TAB_WIDTH * scale).floor();
    let least = (TAB_ACTIVE_MIN * scale).floor().min(room);
    if room >= full * count as f32 {
        return vec![full / scale; count];
    }
    // Too narrow for its close button, the active tab is set apart.
    let apart = count > 1 && room / (count as f32) < least;
    let (share, sharers) = if apart { (room - least, count - 1) } else { (room, count.max(1)) };
    let each = (share / sharers as f32).floor();
    let mut left = share - each * sharers as f32;
    (0..count)
        .map(|ix| {
            if apart && ix == active {
                return least / scale;
            }
            let extra = if left >= 1. { 1. } else { 0. };
            left -= extra;
            (each + extra) / scale
        })
        .collect()
}

/// Pointer travel before a press on a tab becomes a drag.
const DRAG_THRESHOLD: f32 = 6.;
/// How far below the tab strip the pointer may stray, the tab following it,
/// and still reorder tabs instead of tearing one off. Above, the title bar
/// leaves no room to follow: leaving the window there tears it off at once.
const STRIP_SLACK: f32 = 36.;
/// How long a tab takes to glide into its slot.
const SETTLE_TIME: Duration = Duration::from_millis(160);

/// A tab gliding from where it was drawn to its slot in the strip.
struct Settle {
    tab: EntityId,
    /// Its distance from the slot when it set off.
    from: Point<Pixels>,
    start: Instant,
    /// Drawn over its neighbours: the tab just let go of.
    raised: bool,
}

impl Settle {
    /// Its distance from the slot now, easing out; None once there.
    fn offset(&self, now: Instant) -> Option<Point<Pixels>> {
        let t = now.saturating_duration_since(self.start).as_secs_f32() / SETTLE_TIME.as_secs_f32();
        let k = (1. - t).powi(3);
        (t < 1.).then(|| point(self.from.x * k, self.from.y * k))
    }
}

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
    /// The held tab drawn under the pointer while it is off the strip.
    ghost: Option<Rc<RefCell<GhostSlot>>>,
    /// Ends the drag if the system takes the mouse away from it.
    #[cfg(windows)]
    _drag_watch: Option<Task<()>>,
    /// Tabs gliding into their slots after a reorder or a drop.
    settling: Vec<Settle>,
    /// Where the tab strip and each tab were last drawn (window coordinates).
    strip_bounds: Bounds<Pixels>,
    tab_bounds: Vec<Bounds<Pixels>>,
    _poll_task: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl Spotty {
    /// A window with the given tabs, or one empty tab.
    fn new(shared: Shared, seeds: Vec<TabSeed>, window: &mut Window, cx: &mut Context<Self>) -> Self {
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
            // The drive the status bar names, redrawn when another is read.
            let mut shown_reading = None;
            loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                tick = tick.wrapping_add(1);
                let ok = this.update_in(cx, |this, window, cx| {
                    // Once a second, remember the window the user is in.
                    if tick.is_multiple_of(4) && window.is_window_active() {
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
                    let reading = this.progress.reading();
                    // Only the loading screen needs redrawing on a timer, and
                    // the status bar when another drive is being read.
                    if !done || reading != shown_reading {
                        shown_reading = reading;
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
            ghost: None,
            #[cfg(windows)]
            _drag_watch: None,
            settling: Vec::new(),
            strip_bounds: Bounds::default(),
            tab_bounds: Vec::new(),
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
            let handled = me.update(cx, |this, cx| this.search_box_key(&event.keystroke, window, cx)).unwrap_or(false);
            if handled {
                cx.stop_propagation();
            }
        });
        this._subscriptions.push(intercept);
        // Closed while a tab is held: its ghost goes too, or it would stay on
        // screen and keep Spotty running.
        cx.on_release(|this, cx| this.hide_ghost(cx)).detach();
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
    fn insert_tab(&mut self, seed: TabSeed, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.index.clone();
        let tab = cx.new(|cx| SearchTab::from_seed(index, seed, window, cx));
        self._subscriptions.push(cx.observe(&tab, |_, _, cx| cx.notify()));
        let at = at.min(self.tabs.len());
        self.tabs.insert(at, tab);
        self.activate(at, window, cx);
    }

    /// Removes a tab without closing the window; the caller handles the last one.
    fn take_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> TabSeed {
        let seed = self.tabs.remove(ix).read(cx).seed(cx);
        if !self.tabs.is_empty() {
            let active = if self.active > ix { self.active - 1 } else { self.active };
            self.activate(active.min(self.tabs.len() - 1), window, cx);
        }
        seed
    }

    // ---- Dragging tabs: reorder along the strip; let go off it, the tab
    // becomes a window of its own there (or joins another window's tabs).

    fn drag_move(&mut self, pos: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let in_strip = self.strip_contains(pos);
        let Some(drag) = &mut self.drag else { return };
        drag.x = pos.x;
        drag.y = pos.y;
        if !drag.active {
            let d = pos - drag.start;
            if d.x.abs() < px(DRAG_THRESHOLD) && d.y.abs() < px(DRAG_THRESHOLD) {
                return;
            }
            drag.active = true;
            #[cfg(windows)]
            self.watch_drag(window, cx);
        }
        let Some(drag) = &mut self.drag else { return };
        // Off the strip a ghost of the tab follows the pointer, beyond the
        // window too; it becomes a window only when let go there (`drag_end`).
        let crossed = drag.outside != !in_strip;
        drag.outside = !in_strip;
        if crossed {
            cx.notify();
            if in_strip {
                self.hide_ghost(cx);
            } else {
                self.show_ghost(pos, window, cx);
            }
        }
        let Some(drag) = &mut self.drag else { return };
        if !in_strip {
            #[cfg(any(windows, target_os = "macos"))]
            if let Some(ghost) = &self.ghost
                && let Some(carried) = &ghost.borrow().carried
            {
                carried.step();
            }
            return;
        }
        // Reorder in place: the tab slides with the pointer and takes the
        // place of a neighbour once its middle passes into that one's slot.
        let width = self.tab_bounds.get(drag.ix).map_or(px(0.), |b| b.size.width);
        let middle = pos.x - drag.grab + width / 2.;
        let target =
            self.tab_bounds.iter().position(|b| middle < b.right()).or_else(|| self.tab_bounds.len().checked_sub(1));
        if let Some(target) = target.filter(|&t| t != drag.ix && t < self.tabs.len()) {
            // Where each neighbour is drawn now, so it glides from there to
            // its new slot instead of jumping.
            let now = Instant::now();
            let drawn: Vec<(EntityId, Pixels)> = self
                .tabs
                .iter()
                .zip(&self.tab_bounds)
                .map(|(t, b)| {
                    let id = t.entity_id();
                    let glide = self.settling.iter().find(|s| s.tab == id).and_then(|s| s.offset(now));
                    (id, b.left() + glide.map_or(px(0.), |g| g.x))
                })
                .collect();
            let held = self.tabs[drag.ix].entity_id();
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
            for (tab, slot) in self.tabs.iter().zip(&self.tab_bounds) {
                let id = tab.entity_id();
                let Some(&(_, was)) = drawn.iter().find(|(t, _)| *t == id).filter(|_| id != held) else { continue };
                self.settling.retain(|s| s.tab != id);
                self.settling.push(Settle {
                    tab: id,
                    from: point(was - slot.left(), px(0.)),
                    start: now,
                    raised: false,
                });
            }
        }
        cx.notify();
    }

    /// How far the held tab is drawn from its slot: under the pointer. Off the
    /// strip it goes wherever the pointer goes (nothing opens until it is let
    /// go); on it, it stays along the strip.
    fn held_offset(&self, d: &TabDrag) -> Option<Point<Pixels>> {
        let b = self.tab_bounds.get(d.ix)?;
        if d.outside {
            return Some(point(d.x - d.grab - b.left(), d.y - d.start.y));
        }
        let lo = self.strip_bounds.left() + px(4.);
        let hi = (self.strip_bounds.right() - b.size.width - px(40.)).max(lo);
        let y = (d.y - d.start.y).clamp(-b.top(), px(STRIP_SLACK));
        Some(point((d.x - d.grab).clamp(lo, hi) - b.left(), y))
    }

    /// A UAC prompt, a locked screen or another program can take the mouse in
    /// the middle of a drag; the button's release then never arrives. The tab
    /// goes back to its slot instead of staying on the pointer.
    #[cfg(windows)]
    fn watch_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self._drag_watch = Some(cx.spawn_in(window, async move |this, cx| {
            let mut released = 0;
            loop {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                let watching = this.update_in(cx, |this, window, cx| {
                    if this.drag.is_none() {
                        return false;
                    }
                    // The release itself may still be on its way: only a
                    // button that stays up counts.
                    released = if win::left_button_down() { 0 } else { released + 1 };
                    if win::has_capture(window) && released < 3 {
                        return true;
                    }
                    this.drag = None;
                    this.hide_ghost(cx);
                    cx.notify();
                    false
                });
                if !watching.unwrap_or(false) {
                    return;
                }
            }
        }));
    }

    fn drag_end(&mut self, pos: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else { return };
        self.hide_ghost(cx);
        cx.notify();
        if !drag.active {
            return;
        }
        // The press was a drag, not a click on the tab.
        cx.stop_propagation();
        // Let go over another window's tabs, it joins them; anywhere else off
        // the strip, it becomes a window there. A window's only tab already is
        // one: let go inside it, it goes back to its slot.
        // On Windows its own title bar counts as the strip below it.
        #[cfg(windows)]
        let on_title_bar = pos.y < px(0.) && win::under_pointer(window);
        #[cfg(not(windows))]
        let on_title_bar = false;
        if drag.outside && !on_title_bar {
            #[cfg(any(windows, target_os = "macos"))]
            if let Some(target) = drop_target(window, cx) {
                self.join_window(drag.ix, target, window, cx);
                return;
            }
            let size = window.viewport_size();
            let in_window = pos.x >= px(0.) && pos.y >= px(0.) && pos.x < size.width && pos.y < size.height;
            if !in_window || self.tabs.len() > 1 {
                self.release_outside(drag.ix, drag.grab, pos, window, cx);
                return;
            }
        }
        // Let go: the tab glides from under the pointer into its slot.
        if let (Some(from), Some(tab)) = (self.held_offset(&drag), self.tabs.get(drag.ix)) {
            let id = tab.entity_id();
            self.settling.retain(|s| s.tab != id);
            self.settling.push(Settle { tab: id, from, start: Instant::now(), raised: true });
        }
    }

    /// Opens the ghost of the held tab under the pointer, held where the tab
    /// was picked up.
    fn show_ghost(&mut self, pos: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if self.ghost.is_some() {
            return;
        }
        let Some(drag) = &self.drag else { return };
        let (Some(b), Some(tab)) = (self.tab_bounds.get(drag.ix), self.tabs.get(drag.ix)) else { return };
        let title = tab.read(cx).title();
        let held = point(drag.grab, (drag.start.y - b.top()).clamp(px(0.), b.size.height));
        let size = b.size;
        // On screen: where the pointer is, less where it holds the tab.
        #[cfg(windows)]
        let pointer = win::cursor(window);
        #[cfg(target_os = "macos")]
        let pointer = mac::cursor();
        #[cfg(not(any(windows, target_os = "macos")))]
        let pointer = None;
        let origin = pointer.unwrap_or(window.bounds().origin + pos) - held;
        let slot = Rc::new(RefCell::new(GhostSlot::default()));
        self.ghost = Some(slot.clone());
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(origin, size))),
                titlebar: None,
                focus: false,
                show: true,
                kind: WindowKind::PopUp,
                is_movable: false,
                is_resizable: false,
                is_minimizable: false,
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            },
            move |_, cx| cx.new(|_| TabGhost { title }),
        );
        cx.spawn(async move |this, cx| {
            let Ok(handle) = opened.await else { return };
            let handle: AnyWindowHandle = handle.into();
            handle
                .update(cx, |_, w, _| {
                    let mut s = slot.borrow_mut();
                    if s.gone {
                        w.remove_window();
                        return;
                    }
                    #[cfg(any(windows, target_os = "macos"))]
                    {
                        s.carried = Carried::at(w, held);
                    }
                    #[cfg(not(any(windows, target_os = "macos")))]
                    let _ = held;
                    s.handle = Some(handle);
                })
                .ok();
            // The tab in the strip hides now that the ghost shows it.
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    fn ghost_shown(&self) -> bool {
        self.ghost.as_ref().is_some_and(|g| g.borrow().handle.is_some())
    }

    fn hide_ghost(&mut self, cx: &mut App) {
        let Some(slot) = self.ghost.take() else { return };
        let handle = {
            let mut s = slot.borrow_mut();
            s.gone = true;
            #[cfg(any(windows, target_os = "macos"))]
            {
                s.carried = None;
            }
            s.handle.take()
        };
        if let Some(handle) = handle {
            handle.update(cx, |_, w, _| w.remove_window()).ok();
        }
    }

    /// A tab let go over another window's tabs joins them there. A window's
    /// only tab leaves nothing behind: that window closes.
    #[cfg(any(windows, target_os = "macos"))]
    fn join_window(&mut self, ix: usize, target: DropTarget, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        let (handle, view, at) = target;
        let seed = if self.tabs.len() == 1 {
            let seed = self.tabs[0].read(cx).seed(cx);
            window.remove_window();
            seed
        } else {
            self.take_tab(ix, window, cx)
        };
        handle
            .update(cx, |_, w, cx| {
                view.update(cx, |v, cx| v.insert_tab(seed, at, w, cx));
                w.activate_window();
            })
            .ok();
    }

    /// A tab let go off the strip becomes a window under the pointer. A
    /// window's only tab takes the window along.
    fn release_outside(
        &mut self,
        ix: usize,
        grab: Pixels,
        pos: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if ix >= self.tabs.len() {
            return;
        }
        // Where along the tab it was picked up: the window's tab sits there
        // under the pointer, held by its middle height.
        if self.tabs.len() == 1 {
            let at = point(grab, px(14.)) + self.tab_bounds.get(ix).map_or(point(px(6.), px(5.)), |b| b.origin);
            place_under_pointer(at, window);
            return;
        }
        // The first tab is drawn at (6, 5) in a window.
        #[cfg(windows)]
        let client = window.bounds().origin + pos - point(grab, px(14.)) - point(px(6.), px(5.));
        #[cfg(not(windows))]
        let _ = pos;
        // As big as this window, or as it is when not filling the screen.
        let size = match window.window_bounds() {
            WindowBounds::Maximized(b) | WindowBounds::Fullscreen(b) => opening_size(b),
            // macOS does not say what size a zoomed window had before.
            WindowBounds::Windowed(_) if fills_screen(window, cx) => {
                let screen = window.display(cx).map_or(DEFAULT_SIZE, |d| d.visible_bounds().size);
                DEFAULT_SIZE.min(&screen.map(|side| side * 0.8))
            }
            WindowBounds::Windowed(b) => opening_size(b),
        };
        // Opened right under the pointer, so it never shows elsewhere first.
        #[cfg(windows)]
        let origin = Some(win::open_origin(window, client));
        #[cfg(target_os = "macos")]
        let origin = mac::cursor().map(|p| mac::open_origin(p - point(grab, px(14.)) - point(px(6.), px(5.))));
        #[cfg(not(any(windows, target_os = "macos")))]
        let origin: Option<Point<Pixels>> = None;
        let seed = self.take_tab(ix, window, cx);
        let shared = self.shared.clone();
        // It opens a moment later: where the tab was let go, even if the
        // pointer has moved on by then.
        #[cfg(windows)]
        let spot = win::pointer();
        cx.spawn(async move |_, cx| {
            let opened = cx.update(|cx| {
                // Elsewhere opened anywhere that fits; moved under the pointer below.
                let bounds = match origin {
                    Some(origin) => Bounds::new(origin, size),
                    None => Bounds::centered(None, size, cx),
                };
                open_spotty_window(shared, vec![seed], Some(WindowBounds::Windowed(bounds)), cx)
            });
            let Ok(handle) = opened.await else { return };
            let handle: AnyWindowHandle = handle.into();
            handle
                .update(cx, |_, window, _| {
                    let at = point(grab, px(14.)) + point(px(6.), px(5.));
                    #[cfg(windows)]
                    if let Some(spot) = spot {
                        win::Carried::place(window, at, spot);
                        window.activate_window();
                        return;
                    }
                    place_under_pointer(at, window);
                })
                .ok();
        })
        .detach();
    }

    fn strip_contains(&self, pos: Point<Pixels>) -> bool {
        let b = self.strip_bounds;
        pos.x >= b.left() && pos.x < b.right() && pos.y >= px(0.) && pos.y < b.bottom() + px(STRIP_SLACK)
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
        self._subscriptions.push(cx.observe(&tab, |_, _, cx| cx.notify()));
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
        let active = if self.active > ix { self.active - 1 } else { self.active };
        self.activate(active.min(self.tabs.len() - 1), window, cx);
    }

    /// Clears the results of every window: they refer to an index about to
    /// be replaced.
    fn clear_all_results(&mut self, cx: &mut Context<Self>) {
        let views: Vec<Entity<Spotty>> = cx.global::<Windows>().0.iter().filter_map(|(_, v)| v.upgrade()).collect();
        let me = cx.entity();
        for view in views {
            if view == me {
                self.clear_results(cx);
            } else {
                view.update(cx, |v, cx| v.clear_results(cx));
            }
        }
    }

    /// F5, or Refresh in the `/` menu: looks for the drives again and reads
    /// them as a new start does, so a USB drive plugged in is added and one
    /// taken out is gone. Saved drives come back at once. A copy started on
    /// some folders, or one still reading, only searches the tab again.
    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.shared.args.is_empty() || self.scanning() || self.progress.reading().is_some() {
            self.refresh_tab(self.active, window, cx);
            return;
        }
        self.clear_all_results(cx);
        // Off this thread: looking for a drive just plugged in can take a
        // while, and the window must not stop answering meanwhile.
        let s = self.shared.clone();
        spotty_index::reload(s.roots, s.excluded, s.index, s.progress);
        cx.notify();
    }

    /// An item of the `/` menu: a filter waits for its value; Refresh reads
    /// the drives again.
    fn choose(&mut self, tab: &Entity<SearchTab>, kind: chips::Kind, window: &mut Window, cx: &mut Context<Self>) {
        if kind == chips::Kind::Reload {
            tab.update(cx, |t, cx| t.close_menu(window, cx));
            self.reload(window, cx);
        } else {
            tab.update(cx, |t, cx| t.pick(kind, window, cx));
        }
    }

    /// Live updates stopped: forget the index and scan the disk again. Every
    /// window's results refer to the old index, so they are cleared first.
    fn rescan(&mut self, cx: &mut Context<Self>) {
        self.clear_all_results(cx);
        let s = self.shared.clone();
        let roots = s.roots.read().unwrap().clone();
        spotty_index::rescan(roots, s.excluded, s.index, s.progress);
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
            let started =
                (args.is_empty() && win::task_registered() && win::run_task()) || win::relaunch_as_admin(args);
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
        let size = opening_size(bounds);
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
                width: size.width.as_f32(),
                height: size.height.as_f32(),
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
            (Some((kinds, selected)), "enter" | "tab") => self.choose(&tab, kinds[selected], window, cx),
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
            (false, _, "f5") => self.reload(window, cx),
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
    fn render_tab_strip(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let me = cx.entity().downgrade();
        let tab_count = self.tabs.len();
        let widths = tab_widths(window.viewport_size().width.as_f32(), window.scale_factor(), tab_count, self.active);
        let dragging = self.drag.as_ref().filter(|d| d.active).map(|d| (d.ix, d.outside));
        let ghost_shown = self.ghost_shown();
        // The held tab is drawn where the pointer has it, within the strip.
        let slide = self.drag.as_ref().filter(|d| d.active).and_then(|d| Some((d.ix, self.held_offset(d)?)));
        // Tabs still gliding into their slots; the next frame moves them on.
        let now = Instant::now();
        self.settling.retain(|s| s.offset(now).is_some() && self.tabs.iter().any(|t| t.entity_id() == s.tab));
        if !self.settling.is_empty() {
            window.request_animation_frame();
        }
        let mut strip =
            h_flex().relative().h(px(42.)).px_1().flex_none().bg(p.bar_bg).border_b_1().border_color(p.bar_divider);
        for (ix, tab) in self.tabs.iter().enumerate() {
            let active = ix == self.active;
            let title = tab.read(cx).title();
            let width = widths[ix];
            // Narrow tabs lose their close button first (the active one keeps
            // it), then their title, then their icon.
            let closable = active || width >= 90.;
            let titled = width >= if active { 80. } else { 44. };
            let lifted = dragging.is_some_and(|(d, _)| d == ix);
            let torn = dragging.is_some_and(|(d, out)| d == ix && out);
            let glide = self.settling.iter().find(|s| s.tab == tab.entity_id());
            let raised = lifted || glide.is_some_and(|s| s.raised);
            let offset = slide.filter(|(d, _)| *d == ix).map(|(_, o)| o).or_else(|| glide.and_then(|s| s.offset(now)));
            let me = me.clone();
            let pill = h_flex()
                .id(("tab", ix))
                .relative()
                .when_some(offset, |d, o| d.left(o.x).top(o.y))
                .when(raised, |d| d.shadow_md().bg(p.tab_active))
                .when(torn, |d| d.opacity(if ghost_shown { 0. } else { 0.85 }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, e: &MouseDownEvent, _, _| {
                        let left = this.tab_bounds.get(ix).map_or(e.position.x, |b| b.left());
                        this.drag = Some(TabDrag {
                            ix,
                            start: e.position,
                            grab: e.position.x - left,
                            x: e.position.x,
                            y: e.position.y,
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
                            bounds.origin -= offset.unwrap_or_default();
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
                    // Over the border too: exactly the tab's own bounds.
                    .absolute()
                    .top(px(-1.))
                    .left(px(-1.))
                    .right(px(-1.))
                    .bottom(px(-1.)),
                )
                .h(px(32.))
                .w(px(width))
                .flex_none()
                .overflow_hidden()
                .mx(px(2.))
                .map(|d| {
                    if titled {
                        d.pl(px(if width >= 90. { 12. } else { 6. })).pr_1().gap_2()
                    } else {
                        d.justify_center().gap_1()
                    }
                })
                .rounded(px(7.))
                .border_1()
                .border_color(if active { p.tab_active_border } else { p.tab_idle_border })
                .when(active, |d| d.bg(p.tab_active))
                .when(!active, |d| d.bg(p.tab_idle).hover(move |d| d.bg(p.tab_hover)))
                .on_click(cx.listener(move |this, _, window, cx| this.activate(ix, window, cx)))
                .when(width >= 18., |d| {
                    d.child(Icon::new(IconName::Search).size(px(14.)).flex_none().text_color(p.tab_muted))
                })
                .when(titled, |d| {
                    d.child(
                        div()
                            .flex_1()
                            .text_sm()
                            .truncate()
                            .text_color(if active { p.tab_text } else { p.tab_muted })
                            .child(title),
                    )
                })
                .when(closable, |d| {
                    d.child(
                        div()
                            .id(("close", ix))
                            .size(px(20.))
                            .flex_none()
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
                    )
                });
            // Painted last, so the held tab passes over its neighbours.
            strip = if raised && offset.is_some() {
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
                    .flex_none()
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
            let mut list = panel(260.)
                .child(div().px_2().py_1().text_xs().text_color(theme.muted_foreground).child(t().filter_title));
            for (ix, kind) in kinds.into_iter().enumerate() {
                let me = cx.entity().downgrade();
                let tab = tab.clone();
                let reload = kind == chips::Kind::Reload;
                // Refresh is no filter: set apart, with what it does in
                // place of a prefix.
                let (aside, aside_color) =
                    if reload { (t().reload_hint, theme.muted_foreground) } else { (kind.prefix(), theme.ring) };
                list = list.child(
                    h_flex()
                        .id(("filter", ix))
                        .gap_2()
                        .px_2()
                        .py_1()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .when(reload && ix > 0, |d| d.mt_1().border_t_1().border_color(theme.border))
                        .when(ix == selected, |d| d.bg(theme.list_active))
                        .hover(|d| d.bg(theme.list_active))
                        .items_center()
                        .child(Icon::empty().path(kind.icon()).size(px(15.)).text_color(theme.muted_foreground))
                        .child(div().w(px(110.)).flex_none().child(kind.label()))
                        .child(div().text_color(aside_color).when(reload, |d| d.text_xs()).child(aside))
                        .on_click(move |_, window, cx| {
                            me.update(cx, |this, cx| this.choose(&tab, kind, window, cx)).ok();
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
            .icon(if is_dark { IconName::Moon } else { IconName::Sun })
            .label(if is_dark { t().dark } else { t().light })
            .dropdown_menu(move |menu, _, _| {
                menu.item(PopupMenuItem::new(t().light).icon(IconName::Sun).checked(!is_dark).on_click(
                    |_, window, cx| {
                        palette::apply(ThemeMode::Light, Some(window), cx);
                        settings::update(|s| s.theme = Theme::Light);
                    },
                ))
                .item(PopupMenuItem::new(t().dark).icon(IconName::Moon).checked(is_dark).on_click(|_, window, cx| {
                    palette::apply(ThemeMode::Dark, Some(window), cx);
                    settings::update(|s| s.theme = Theme::Dark);
                }))
                .separator()
                .item(PopupMenuItem::new(t().follow_system).icon(IconName::Settings).on_click(
                    |_, window, cx| {
                        palette::follow_system(Some(window), cx);
                        settings::update(|s| s.theme = Theme::System);
                    },
                ))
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

        h_flex()
            .px_2()
            .py_1()
            .gap_1()
            .border_b_1()
            .border_color(theme.border)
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
                    .child(div().absolute().bottom(px(14.)).text_size(px(52.)).child("🐕").with_animation(
                        "dog",
                        Animation::new(Duration::from_millis(2400)).repeat(),
                        |d, t| {
                            let x = (TRACK - 60.0) * (1.0 - t);
                            let hop = (t * std::f32::consts::PI * 10.0).sin().abs() * 8.0;
                            d.left(px(x)).bottom(px(14.0 + hop))
                        },
                    )),
            )
            .child(h_flex().gap_1().text_lg().font_semibold().child(t().sniffing).children(dots))
            .child(div().text_sm().text_color(theme.muted_foreground).child(i18n::found(found)))
    }

    fn render_details(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let header =
            h_flex().px_4().py_2().justify_between().child(div().text_sm().font_semibold().child(t().details)).child(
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
                    .child(Icon::new(IconName::Copy).size(px(64.)).text_color(theme.muted_foreground))
                    .child(div().text_base().font_semibold().child(i18n::selected(count)))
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
                        div().text_xs().text_center().text_color(theme.muted_foreground).child(t().select_for_details),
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
                        .child(div().flex_none().text_color(theme.muted_foreground).child(label))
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = self.active_tab().clone();
        let (input, table, results, selected) = {
            let t = tab.read(cx);
            (t.input.clone(), t.table.clone(), t.result_count(cx), t.selected_count(cx))
        };
        let scanning = self.scanning();
        let indexed = self.progress.entries.load(Ordering::Relaxed);
        let theme = cx.theme().clone();

        // The drive being read, by letter (Windows): while nothing is shown
        // yet, or behind saved drives that already are.
        let reading = self.progress.reading();
        let mut status = Vec::new();
        if scanning {
            status.push(match reading {
                Some(letter) => format!("{} {}", i18n::reading_drive(letter), group(indexed)),
                None => i18n::indexing(indexed),
            });
        } else {
            if let Some(letter) = reading {
                status.push(i18n::reading_drive(letter));
            }
            status.push(i18n::items(results));
            if selected > 0 {
                status.push(i18n::selected(selected));
            }
            let live = if self.progress.live.load(Ordering::Relaxed) { t().live_on } else { t().live_off };
            status.push(format!("{} · {live}", i18n::total(indexed)));
        }

        let body = if scanning {
            self.render_loading(cx).into_any_element()
        } else {
            div()
                .relative()
                .flex_1()
                .h_full()
                .overflow_hidden()
                .on_scroll(cx.listener(|this, _, _, _| this.last_interaction = Instant::now()))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, _| this.last_interaction = Instant::now()))
                .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, _| {
                    if e.pressed_button.is_some() {
                        this.last_interaction = Instant::now();
                    }
                }))
                .child(DataTable::new(&table).small().bordered(false))
                // Column borders that are easy to catch, over the header.
                .child(col_grips::render(&table, cx))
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
                window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                        view.update(cx, |this, cx| this.drag_end(e.position, window, cx)).ok();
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
            .child(self.render_tab_strip(window, cx))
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
                                    if elevated { this.rescan(cx) } else { this.relaunch_elevated(cx) }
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
            handle.update(cx, |_, window, cx| view.update(cx, |v, cx| v.relabel(window, cx))).ok();
        }
        cx.refresh_windows();
        #[cfg(target_os = "macos")]
        app_menu::relabel(cx);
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
        let target = if reveal { path.parent().unwrap_or(path) } else { path };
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
        let size = if large { win::IconSize::Jumbo } else { win::IconSize::Small };
        if let Some(image) = win::icon(path, is_dir, ext, size) {
            let px_size = if large { px(128.) } else { px(16.) };
            return img(image).size(px_size).flex_none().into_any_element();
        }
    }
    let _ = (path, ext);
    div().flex_none().when(large, |d| d.text_size(px(96.))).child(if is_dir { "📁" } else { "📄" }).into_any_element()
}

/// 1234567 -> "1,234,567"
pub(crate) fn group(n: impl ToString) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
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
    // For the installer, which runs as administrator: set up (or take away)
    // the scheduled task, so the first start needs no UAC prompt, then exit.
    #[cfg(windows)]
    for (flag, register) in [("--register-task", true), ("--unregister-task", false)] {
        if all.iter().any(|a| a == flag) {
            let ok = if register {
                win::register_task()
            } else {
                // Only what starts this copy: another one (a portable copy,
                // a build) keeps its own. Starting at sign-in goes too, as it
                // would start a removed program.
                if tray::autostart_is_this() {
                    tray::set_autostart(false);
                }
                !win::task_registered() || win::unregister_task()
            };
            log(&format!("{flag}: {ok}"));
            std::process::exit(if ok { 0 } else { 1 });
        }
    }
    // `--background`: start in the notification area (menu bar), with no window.
    #[cfg(any(windows, target_os = "macos"))]
    let background_flag = all.iter().any(|a| a == tray::BACKGROUND_FLAG);
    #[cfg(not(any(windows, target_os = "macos")))]
    let background_flag = false;
    let raw: Vec<std::ffi::OsString> = all.iter().filter(|a| !a.to_string_lossy().starts_with("--")).cloned().collect();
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
    let (roots, excluded) = if args.is_empty() { default_roots() } else { (args, Vec::new()) };
    // Leave a core for the UI thread while searches and sorts run.
    let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
    rayon::ThreadPoolBuilder::new().num_threads(cores.saturating_sub(1).max(1)).build_global().ok();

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
    let shared = Shared { index, progress, roots, excluded, args: raw };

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
        // Quitting (⌘Q, a menu, the tray, logging out): keep the window
        // as it is now, not as it was at the last once-a-second save.
        cx.on_app_quit(|cx| {
            remember_front_window(cx);
            async {}
        })
        .detach();
        #[cfg(target_os = "macos")]
        mac::set_app_icon();
        #[cfg(target_os = "macos")]
        app_menu::install(cx);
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
            cx.global_mut::<Windows>().0.retain(|(h, v)| h.window_id() != id && v.upgrade().is_some());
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
            cx.spawn(async move |cx| {
                loop {
                    cx.background_executor().timer(Duration::from_millis(100)).await;
                    while let Ok(event) = events.try_recv() {
                        let shared = shared.clone();
                        cx.update(|cx| match event {
                            tray::TrayEvent::Show => show_window(shared, cx),
                            tray::TrayEvent::Hotkey => hotkey_dialog::open(cx),
                            tray::TrayEvent::About => about::open(cx),
                            tray::TrayEvent::Quit => quit(cx),
                        });
                    }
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

/// macOS: the app menu (Spotty ▸ Hide, Hide Others, Show All, Quit) and
/// its keys. Without it ⌘Q does nothing. Quit ends Spotty, menu bar icon
/// and all, as the menu bar icon's Quit does.
#[cfg(target_os = "macos")]
mod app_menu {
    use gpui::{App, KeyBinding, Menu, MenuItem, actions};

    use crate::i18n::t;

    actions!(spotty, [Quit, Hide, HideOthers, ShowAll]);

    pub fn install(cx: &mut App) {
        cx.on_action(|_: &Quit, cx| crate::quit(cx));
        cx.on_action(|_: &Hide, cx| cx.hide());
        cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
        cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-h", Hide, None),
            KeyBinding::new("alt-cmd-h", HideOthers, None),
        ]);
        relabel(cx);
    }

    /// In the current language.
    pub fn relabel(cx: &mut App) {
        let t = t();
        cx.set_menus([Menu {
            name: "Spotty".into(),
            items: vec![
                MenuItem::action(t.mac_hide, Hide),
                MenuItem::action(t.mac_hide_others, HideOthers),
                MenuItem::action(t.mac_show_all, ShowAll),
                MenuItem::separator(),
                MenuItem::action(t.mac_quit, Quit),
            ],
            disabled: false,
        }]);
    }
}

// The filter menu's icons, besides gpui-component's own set.
gpui_kit_assets::icon_assets!(FilterIcons, [Shapes, FileType, FolderTree, CalendarDays, RefreshCw]);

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

/// Saves the window in front (or the latest one) for the next run.
fn remember_front_window(cx: &mut App) {
    let Some(windows) = cx.try_global::<Windows>().map(|w| w.0.clone()) else { return };
    let active = cx.active_window();
    let front = windows.iter().find(|(h, _)| Some(*h) == active).or(windows.last()).cloned();
    let Some((handle, view)) = front else { return };
    let Some(view) = view.upgrade() else { return };
    handle.update(cx, |_, window, cx| view.read(cx).remember(window, cx)).ok();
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
    let seeds: Vec<TabSeed> = saved.tabs.iter().map(|t| TabSeed { query: t.query.clone(), sort: t.sort }).collect();
    let bounds = saved.window.and_then(|w| restored_bounds(w, cx));
    let (active, details) = (saved.active_tab, saved.details);
    let opening = open_spotty_window(shared, seeds, bounds, cx);
    cx.spawn(async move |cx| match opening.await {
        Ok(handle) => {
            log("window open");
            let handle: AnyWindowHandle = handle.into();
            handle
                .update(cx, |_, window, cx| {
                    let view =
                        cx.global::<Windows>().0.iter().find(|(h, _)| *h == handle).and_then(|(_, v)| v.upgrade());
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
    visible.then_some(if w.maximized { WindowBounds::Maximized(bounds) } else { WindowBounds::Windowed(bounds) })
}

/// How large a window opens when nothing says otherwise.
const DEFAULT_SIZE: Size<Pixels> = size(px(1280.), px(770.));

/// The size to open a window with for it to have these bounds. macOS counts
/// the title bar in a window's bounds but not in the size it opens with: as
/// they are, each window would be taller than the last by it.
fn opening_size(bounds: Bounds<Pixels>) -> Size<Pixels> {
    #[cfg(target_os = "macos")]
    return size(bounds.size.width, bounds.size.height - mac::title_bar());
    #[cfg(not(target_os = "macos"))]
    bounds.size
}

/// Whether the window leaves (almost) nothing of its screen uncovered:
/// maximized, full screen, or as large as either. macOS's Fill leaves a small
/// margin and does not count as maximized.
fn fills_screen(window: &Window, cx: &App) -> bool {
    const MARGIN: Pixels = px(24.);
    if window.is_maximized() || window.is_fullscreen() {
        return true;
    }
    let Some(display) = window.display(cx) else { return false };
    let (screen, own) = (display.visible_bounds().size, window.bounds().size);
    own.width >= screen.width - MARGIN && own.height >= screen.height - MARGIN
}

/// A window, its view, and where among its tabs.
#[cfg(any(windows, target_os = "macos"))]
type DropTarget = (AnyWindowHandle, Entity<Spotty>, usize);

/// Another Spotty window whose tab strip the pointer is over, and where among
/// its tabs: before the first whose middle is past the pointer. Only the
/// frontmost Spotty window under the pointer counts, so a tab never lands in
/// one hidden behind `me`.
#[cfg(any(windows, target_os = "macos"))]
fn drop_target(me: &Window, cx: &mut App) -> Option<DropTarget> {
    #[cfg(target_os = "macos")]
    use mac::{depth, pointer_in};
    #[cfg(windows)]
    use win::{depth, pointer_in};
    // Where the pointer is in a window that is under it, and how far back
    // that window is.
    let under = |w: &Window| {
        let pos = pointer_in(w)?;
        let inside = Bounds::new(Point::default(), w.viewport_size()).contains(&pos);
        if inside { Some((depth(w)?, pos)) } else { None }
    };
    let mine = under(me).map(|(depth, _)| depth);
    let my_handle = me.window_handle();
    let others: Vec<(AnyWindowHandle, WeakEntity<Spotty>)> =
        cx.global::<Windows>().0.iter().filter(|(h, _)| *h != my_handle).cloned().collect();
    let (depth, pos, handle, view) = others
        .into_iter()
        .filter_map(|(handle, view)| {
            let view = view.upgrade()?;
            let (depth, pos) = handle.update(cx, |_, w, _| under(w)).ok().flatten()?;
            // Nor in one hidden behind another program's window.
            #[cfg(windows)]
            if !handle.update(cx, |_, w, _| win::under_pointer(w)).unwrap_or(false) {
                return None;
            }
            Some((depth, pos, handle, view))
        })
        .min_by_key(|(depth, ..)| *depth)?;
    if mine.is_some_and(|mine| mine < depth) {
        return None;
    }
    let v = view.read(cx);
    let at = v.strip_contains(pos).then(|| v.tab_bounds.iter().filter(|b| b.center().x < pos.x).count())?;
    Some((handle, view, at))
}

/// Moves the window so the pointer is at `at` in it, and brings it to the front.
fn place_under_pointer(at: Point<Pixels>, window: &mut Window) {
    #[cfg(windows)]
    {
        // A maximized window cannot be placed: back to its own size first.
        win::unmaximize(window);
        let _ = win::Carried::at(window, at);
    }
    #[cfg(target_os = "macos")]
    let _ = mac::Carried::at(window, at);
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = at;
    window.activate_window();
}

/// Opens a Spotty window with the given tabs (or one empty tab), at `bounds`
/// or centred on screen.
fn open_spotty_window(
    shared: Shared,
    seeds: Vec<TabSeed>,
    bounds: Option<WindowBounds>,
    cx: &mut App,
) -> Task<gpui::Result<WindowHandle<Root>>> {
    let bounds = bounds.unwrap_or_else(|| WindowBounds::Windowed(Bounds::centered(None, DEFAULT_SIZE, cx)));
    cx.open_window(
        WindowOptions {
            window_bounds: Some(bounds),
            titlebar: Some(TitlebarOptions { title: Some("Spotty".into()), ..Default::default() }),
            ..Default::default()
        },
        move |window, cx| {
            let view = cx.new(|cx| Spotty::new(shared, seeds, window, cx));
            let handle = window.window_handle();
            cx.global_mut::<Windows>().0.push((handle, view.downgrade()));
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
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
        );
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("crash.log")) {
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
    let mut lines: Vec<String> =
        std::fs::read_to_string(&path).map(|s| s.lines().map(str::to_owned).collect()).unwrap_or_default();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    lines.push(format!("{now} [{}] {msg}", std::process::id()));
    let skip = lines.len().saturating_sub(200);
    let _ = std::fs::write(&path, lines[skip..].join("\n") + "\n");
}

#[cfg(test)]
mod tab_tests {
    // Not everything: gpui has a `test` of its own.
    use super::{TAB_WIDTH, tab_widths};

    #[test]
    fn tabs_always_fit() {
        for (window, most) in [(360., 50), (1000., 150), (1280., 200), (3440., 500)] {
            for scale in [1., 1.25, 1.5, 1.75, 2.] {
                let mut filled = None;
                for count in 1..=most {
                    let widths = tab_widths(window, scale, count, count - 1);
                    assert_eq!(widths.len(), count);
                    assert!(widths.iter().all(|w| (0. ..=TAB_WIDTH).contains(w)));
                    // On screen every width and gap is whole pixels.
                    let gap = 2. * (2. * scale as f64).ceil();
                    let tabs: f64 = widths.iter().map(|w| (*w as f64 * scale as f64).round() + gap).sum();
                    let end = tabs / scale as f64 + 8. + 33.;
                    assert!(end <= window as f64, "{count} tabs in {window} at {scale}: {end}");
                    // Once the strip is full, the + no longer moves.
                    if widths[0] < 170. {
                        let was = *filled.get_or_insert(end);
                        assert!((end - was).abs() < 1.01, "{count} tabs in {window} at {scale}: {was} -> {end}");
                    }
                }
            }
        }
        assert_eq!(tab_widths(1280., 1., 3, 0), vec![TAB_WIDTH; 3]);
    }
}
