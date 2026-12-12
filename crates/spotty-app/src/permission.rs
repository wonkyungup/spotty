//! Full Disk Access on macOS. Without it macOS hides much of the disk
//! (Mail, Safari, other apps' data, parts of ~/Library) and Spotty would
//! show an index with holes in it, so nothing is indexed until it is
//! granted: a window explains how, and stays until then. Closing it
//! brings it back; quitting is the only other way out.
//!
//! Once granted (checked every second) the window goes, the disk is read
//! from scratch (a saved index may be from before, with the holes) and the
//! main window opens.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use gpui::*;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, Root, Sizable, StyledExt, h_flex, v_flex};

use crate::i18n::t;
use crate::{Shared, log, open_main_window, quit};

/// Folders only Full Disk Access opens. The first exists on every Mac.
const PROTECTED: [&str; 2] = ["/Library/Application Support/com.apple.TCC", "Library/Mail"];

/// Whether this process may read the whole disk. When it is not an app of
/// its own (started from a terminal), macOS asks this of the terminal.
pub fn granted() -> bool {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    for p in PROTECTED {
        let path = if p.starts_with('/') { PathBuf::from(p) } else { home.join(p) };
        match std::fs::read_dir(&path) {
            Ok(_) => return true,
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return false,
            // Not there: try the next one.
            Err(_) => {}
        }
    }
    // Nothing to tell by: do not stand in the way.
    true
}

/// Waiting for access: what to start once it is there, and the window.
struct Waiting {
    shared: Shared,
    window: Option<AnyWindowHandle>,
    granted: bool,
}

impl Global for Waiting {}

/// Shows the window and waits for access; then starts indexing and opens
/// the main window.
pub fn wait(shared: Shared, cx: &mut App) {
    log("no Full Disk Access: waiting for it");
    cx.set_global(Waiting { shared, window: None, granted: false });
    open(cx);
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            if granted() {
                cx.update(done);
                break;
            }
        }
    })
    .detach();
}

fn done(cx: &mut App) {
    log("Full Disk Access granted");
    let waiting = cx.global_mut::<Waiting>();
    waiting.granted = true;
    let shared = waiting.shared.clone();
    // Kept on the global: closing it below must not look like the last
    // window closing (the main window may still be opening).
    let window = waiting.window;
    let roots = shared.roots.read().unwrap().clone();
    // Not the saved index: it may be from before, without what was hidden.
    spotty_index::rescan(roots, shared.excluded.clone(), shared.index.clone(), shared.progress.clone());
    open_main_window(shared, cx);
    if let Some(window) = window {
        window.update(cx, |_, window, _| window.remove_window()).ok();
    }
}

/// While waiting for access: brings that window forward (true). The main
/// window waits until then.
pub fn bring_to_front(cx: &mut App) -> bool {
    let Some(w) = cx.try_global::<Waiting>() else { return false };
    if w.granted {
        return false;
    }
    if let Some(handle) = w.window {
        handle.update(cx, |_, window, _| window.activate_window()).ok();
    }
    cx.activate(true);
    true
}

/// When a window closes: true if it was this one (then it comes back
/// unless access was granted, and closing it never quits Spotty).
pub fn closed(id: WindowId, cx: &mut App) -> bool {
    let Some(w) = cx.try_global::<Waiting>() else { return false };
    if w.window.is_none_or(|h| h.window_id() != id) {
        return false;
    }
    if !w.granted {
        cx.global_mut::<Waiting>().window = None;
        open(cx);
    }
    true
}

fn open(cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(560.), px(400.)), cx);
    let opening = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some(format!("Spotty · {}", t().perm_title).into()),
                ..Default::default()
            }),
            is_resizable: false,
            ..Default::default()
        },
        |window, cx| {
            let view = cx.new(|_| AccessWindow);
            cx.new(|cx| Root::new(view, window, cx))
        },
    );
    cx.spawn(async move |cx| {
        if let Ok(handle) = opening.await {
            cx.update(|cx| {
                if cx.try_global::<Waiting>().is_some_and(|w| !w.granted) {
                    cx.global_mut::<Waiting>().window = Some(handle.into());
                } else {
                    // Granted while it opened.
                    handle.update(cx, |_, window, _| window.remove_window()).ok();
                }
            });
            handle.update(cx, |_, window, _| window.activate_window()).ok();
        }
    })
    .detach();
}

/// The Full Disk Access pane of System Settings.
fn open_settings() {
    let pane = "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles";
    if let Err(err) = Command::new("open").arg(pane).spawn() {
        log(&format!("could not open System Settings: {err}"));
    }
}

/// The app bundle Spotty runs from, if it does.
fn bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.ancestors()
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .map(Path::to_path_buf)
}

/// The app to turn on in the list: Spotty, or the terminal it was started
/// from (macOS asks the terminal then).
fn app_name() -> String {
    if bundle().is_some() {
        return "Spotty".into();
    }
    match std::env::var("TERM_PROGRAM").as_deref() {
        Ok("Apple_Terminal") => "Terminal".into(),
        Ok("iTerm.app") => "iTerm".into(),
        Ok("vscode") => "Visual Studio Code".into(),
        Ok(other) if !other.is_empty() => other.trim_end_matches(".app").into(),
        _ => t().perm_terminal.into(),
    }
}

/// Some apps only get access once started again.
fn restart(cx: &mut App) {
    let started = match bundle() {
        Some(app) => Command::new("open").arg("-n").arg(app).spawn(),
        None => match std::env::current_exe() {
            Ok(exe) => {
                let args = cx.global::<Waiting>().shared.args.clone();
                Command::new(exe).args(args).spawn()
            }
            Err(err) => Err(err),
        },
    };
    match started {
        Ok(_) => {
            log("restarting for Full Disk Access");
            quit(cx);
        }
        Err(err) => log(&format!("could not restart: {err}")),
    }
}

struct AccessWindow;

impl Render for AccessWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let t = t();
        let app = app_name();
        let steps = t.perm_steps.replace("{app}", &app);
        v_flex()
            .size_full()
            .p_6()
            .gap_4()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(div().text_size(px(32.)).child("🔒"))
                    .child(div().text_lg().font_semibold().child(t.perm_title)),
            )
            .child(div().text_sm().text_color(theme.muted_foreground).child(t.perm_why))
            .child(
                v_flex()
                    .gap_1p5()
                    .p_3()
                    .rounded(px(8.))
                    .bg(theme.secondary)
                    .text_sm()
                    .children(steps.lines().map(|l| div().child(l.to_string())).collect::<Vec<_>>()),
            )
            .child(div().flex_1())
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().text_xs().text_color(theme.muted_foreground).child(t.perm_waiting))
                    .child(div().flex_1())
                    .child(Button::new("quit").ghost().small().label(t.perm_quit).on_click(|_, _, cx| quit(cx)))
                    .child(
                        Button::new("restart")
                            .small()
                            .label(t.perm_restart)
                            .tooltip(t.perm_restart_hint)
                            .on_click(|_, _, cx| restart(cx)),
                    )
                    .child(
                        Button::new("settings")
                            .primary()
                            .small()
                            .label(t.perm_open)
                            .on_click(|_, _, _| open_settings()),
                    ),
            )
    }
}
