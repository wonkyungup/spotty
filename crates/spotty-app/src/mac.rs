//! macOS shell integration: the right-click menu, as a native menu with
//! what Finder offers for files (open, open with, show in Finder, get info,
//! copy, move to Trash).

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicIsize, Ordering};

use objc2::rc::Retained;
use objc2::runtime::NSObject;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSEvent, NSImage, NSMenu, NSMenuItem, NSPasteboard, NSPasteboardTypeString, NSScreen, NSWindow,
    NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{NSArray, NSData, NSFileManager, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSURL};

use crate::i18n::t;

/// The tag of the item picked in the menu that is open, 0 for none.
static PICKED: AtomicIsize = AtomicIsize::new(0);

const OPEN: isize = 1;
const REVEAL: isize = 2;
const GET_INFO: isize = 3;
const COPY_PATH: isize = 4;
const TRASH: isize = 5;
/// `OPEN_WITH + i`: the i-th app that can open the file.
const OPEN_WITH: isize = 100;

define_class!(
    /// Receives the menu's clicks and notes which item it was.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SpottyMenuTarget"]
    struct MenuTarget;

    impl MenuTarget {
        #[unsafe(method(picked:))]
        fn picked(&self, sender: &NSMenuItem) {
            PICKED.store(sender.tag(), Ordering::Relaxed);
        }
    }
);

impl MenuTarget {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        unsafe { msg_send![Self::alloc(mtm), init] }
    }
}

fn item(mtm: MainThreadMarker, target: &MenuTarget, title: &str, tag: isize) -> Retained<NSMenuItem> {
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            Some(sel!(picked:)),
            &NSString::from_str(""),
        )
    };
    unsafe { item.setTarget(Some(target)) };
    item.setTag(tag);
    item
}

fn file_url(path: &std::path::Path) -> Retained<NSURL> {
    NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()))
}

/// The apps that can open a file, its default app first.
fn apps_for(path: &std::path::Path) -> Vec<Retained<NSURL>> {
    let ws = NSWorkspace::sharedWorkspace();
    let url = file_url(path);
    let default = ws.URLForApplicationToOpenURL(&url);
    let mut apps: Vec<Retained<NSURL>> = default.iter().cloned().collect();
    for app in ws.URLsForApplicationsToOpenURL(&url).iter() {
        if !apps.iter().any(|a| a.isEqual(Some(&app))) {
            apps.push(app);
        }
    }
    apps
}

/// The app's name as Finder shows it.
fn app_name(app: &NSURL) -> String {
    match app.path() {
        Some(path) => NSFileManager::defaultManager().displayNameAtPath(&path).to_string(),
        None => String::new(),
    }
    .trim_end_matches(".app")
    .to_string()
}

/// Shows the menu at the pointer and does what was picked.
pub fn show_context_menu(paths: &[PathBuf]) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let Some(first) = paths.first() else { return };
    let t = t();
    let target = MenuTarget::new(mtm);
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    menu.addItem(&item(mtm, &target, t.mac_open, OPEN));

    // Open With, for the files' kind (the first one's).
    let apps = if first.is_dir() { Vec::new() } else { apps_for(first) };
    if !apps.is_empty() {
        let sub = NSMenu::new(mtm);
        sub.setAutoenablesItems(false);
        let ws = NSWorkspace::sharedWorkspace();
        for (i, app) in apps.iter().enumerate() {
            let mut name = app_name(app);
            if i == 0 {
                name = format!("{name} ({})", t.mac_default_app);
            }
            let entry = item(mtm, &target, &name, OPEN_WITH + i as isize);
            if let Some(path) = app.path() {
                let icon = ws.iconForFile(&path);
                icon.setSize(NSSize::new(16.0, 16.0));
                entry.setImage(Some(&icon));
            }
            sub.addItem(&entry);
            if i == 0 && apps.len() > 1 {
                sub.addItem(&NSMenuItem::separatorItem(mtm));
            }
        }
        let open_with = item(mtm, &target, t.mac_open_with, 0);
        open_with.setSubmenu(Some(&sub));
        menu.addItem(&open_with);
    }
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    menu.addItem(&item(mtm, &target, t.mac_reveal, REVEAL));
    menu.addItem(&item(mtm, &target, t.mac_get_info, GET_INFO));
    menu.addItem(&item(mtm, &target, t.mac_copy_path, COPY_PATH));
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    menu.addItem(&item(mtm, &target, t.mac_trash, TRASH));

    PICKED.store(0, Ordering::Relaxed);
    // Runs until the menu closes; without a view the point is on screen.
    menu.popUpMenuPositioningItem_atLocation_inView(None, NSEvent::mouseLocation(), None);
    match PICKED.swap(0, Ordering::Relaxed) {
        OPEN => {
            for p in paths {
                crate::open_path(p, false);
            }
        }
        REVEAL => reveal(paths),
        GET_INFO => {
            // Finder opens one window each: a few at most.
            for p in paths.iter().take(10) {
                crate::show_properties(p);
            }
        }
        COPY_PATH => {
            let text: Vec<String> = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
            let board = NSPasteboard::generalPasteboard();
            board.clearContents();
            board.setString_forType(&NSString::from_str(&text.join("\n")), unsafe { NSPasteboardTypeString });
        }
        TRASH => {
            let fm = NSFileManager::defaultManager();
            for p in paths {
                if let Err(err) = fm.trashItemAtURL_resultingItemURL_error(&file_url(p), None) {
                    crate::log(&format!("could not move {} to the Trash: {err:?}", p.display()));
                }
            }
        }
        tag if tag >= OPEN_WITH => {
            if let Some(app) = apps.get((tag - OPEN_WITH) as usize).and_then(|a| a.path()) {
                let _ = Command::new("open").arg("-a").arg(app.to_string()).args(paths).spawn();
            }
        }
        _ => {}
    }
}

/// Finder windows with these items selected.
pub fn reveal(paths: &[PathBuf]) {
    let urls: Vec<Retained<NSURL>> = paths.iter().map(|p| file_url(p)).collect();
    NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&urls));
}

/// Spotty's icon (the same file Windows puts in the executable).
pub fn app_icon() -> Option<Retained<NSImage>> {
    static ICO: &[u8] = include_bytes!("../assets/spotty.ico");
    NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(ICO))
}

/// Shows Spotty's icon in the Dock and the app switcher. An app bundle
/// would carry it; started as a plain program, macOS shows a blank one.
pub fn set_app_icon() {
    // Bundled (Spotty.app), the bundle's own icon is shown.
    if std::env::current_exe().is_ok_and(|e| e.ancestors().any(|p| p.extension().is_some_and(|x| x == "app"))) {
        return;
    }
    let Some(mtm) = MainThreadMarker::new() else { return };
    if let Some(icon) = app_icon() {
        unsafe { NSApplication::sharedApplication(mtm).setApplicationIconImage(Some(&icon)) };
    }
}

/// A window carried along by the pointer (a torn-off tab), at the same
/// point under it, until the button is released.
pub struct Carried {
    window: Retained<objc2_app_kit::NSWindow>,
    /// From the pointer to the window's top-left corner (AppKit points).
    dx: f64,
    dy: f64,
}

fn ns_window(window: &gpui::Window) -> Option<Retained<objc2_app_kit::NSWindow>> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let RawWindowHandle::AppKit(h) = HasWindowHandle::window_handle(window).ok()?.as_raw() else { return None };
    let view: &objc2_app_kit::NSView = unsafe { h.ns_view.cast().as_ref() };
    view.window()
}

impl Carried {
    /// The window placed so the pointer is at `at` in its content (top-left
    /// origin, logical pixels). It does not take the keyboard.
    pub fn at(window: &gpui::Window, at: gpui::Point<gpui::Pixels>) -> Option<Carried> {
        let w = ns_window(window)?;
        let frame = w.frame();
        let content = w.contentRectForFrameRect(frame);
        let titlebar = frame.size.height - content.size.height;
        let carried = Carried { dx: at.x.as_f32() as f64, dy: titlebar + at.y.as_f32() as f64, window: w };
        carried.step();
        Some(carried)
    }

    /// Moves the window under the pointer.
    pub fn step(&self) {
        let mouse = NSEvent::mouseLocation();
        let top_left = objc2_foundation::NSPoint::new(mouse.x - self.dx, mouse.y + self.dy);
        self.window.setFrameTopLeftPoint(top_left);
    }
}

/// Where the pointer is in `window`'s content (top-left origin, logical
/// pixels), even when it is outside it.
pub fn pointer_in(window: &gpui::Window) -> Option<gpui::Point<gpui::Pixels>> {
    let w = ns_window(window)?;
    let content = w.contentRectForFrameRect(w.frame());
    let mouse = NSEvent::mouseLocation();
    Some(gpui::point(
        gpui::px((mouse.x - content.origin.x) as f32),
        gpui::px((content.origin.y + content.size.height - mouse.y) as f32),
    ))
}

/// Where the pointer is on screen as gpui places new windows: from the top
/// left of the primary display.
pub fn cursor() -> Option<gpui::Point<gpui::Pixels>> {
    let primary = NSScreen::screens(MainThreadMarker::new()?).firstObject()?.frame();
    let mouse = NSEvent::mouseLocation();
    Some(gpui::point(gpui::px(mouse.x as f32), gpui::px((primary.size.height - mouse.y) as f32)))
}

/// How tall a Spotty window's title bar is.
pub fn title_bar() -> gpui::Pixels {
    let Some(mtm) = MainThreadMarker::new() else { return gpui::px(0.) };
    let content = NSRect::new(NSPoint::new(0., 0.), NSSize::new(100., 100.));
    let frame = NSWindow::frameRectForContentRect_styleMask(content, NSWindowStyleMask::Titled, mtm);
    gpui::px((frame.size.height - content.size.height) as f32)
}

/// Where to open a window for its content to start at `client`: higher, by
/// its title bar.
pub fn open_origin(client: gpui::Point<gpui::Pixels>) -> gpui::Point<gpui::Pixels> {
    gpui::point(client.x, client.y - title_bar())
}

/// How many windows are in front of `window`; none if it is not on screen.
pub fn depth(window: &gpui::Window) -> Option<isize> {
    let w = ns_window(window)?;
    (w.isVisible() && !w.isMiniaturized()).then(|| w.orderedIndex())
}
