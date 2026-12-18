//! Running in the background on macOS, as `tray.rs` does on Windows and with
//! the same functions: an icon in the menu bar, a global hotkey (once the
//! user picks one) that brings Spotty to the front, opening at login, and
//! a second copy handing over to the running one.
//!
//! The menu bar icon and the hotkey live on the main thread (AppKit and
//! Carbon want it there); a second copy knocks on a local socket. What
//! happens is sent to the UI as [`TrayEvent`]s.

use std::cell::RefCell;
use std::ffi::c_void;
use std::io::Write;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicPtr, AtomicU8, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

use objc2::rc::Retained;
use objc2::runtime::{NSObject, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSControlStateValueOff, NSControlStateValueOn, NSMenu, NSMenuDelegate, NSMenuItem, NSStatusBar, NSStatusItem,
    NSVariableStatusItemLength,
};
use objc2_foundation::{NSObjectProtocol, NSSize, NSString};

use crate::i18n::t;
use crate::settings;

pub enum TrayEvent {
    /// Bring a window to the front, opening one if there is none.
    Show,
    /// Open the hotkey dialog.
    Hotkey,
    /// Open the About window.
    About,
    Quit,
}

/// Starts Spotty with no window (at login).
pub const BACKGROUND_FLAG: &str = "--background";

const MENU_OPEN: isize = 1;
const MENU_KEEP: isize = 2;
const MENU_AUTOSTART: isize = 3;
const MENU_QUIT: isize = 4;
const MENU_HOTKEY: isize = 5;
const MENU_ABOUT: isize = 6;

static EVENTS: Mutex<Option<Sender<TrayEvent>>> = Mutex::new(None);

fn send(event: TrayEvent) {
    if let Some(tx) = EVENTS.lock().unwrap().as_ref() {
        let _ = tx.send(event);
    }
}

define_class!(
    /// Receives the menu's clicks, and sets its check marks as it opens.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SpottyTrayTarget"]
    struct TrayTarget;

    impl TrayTarget {
        #[unsafe(method(picked:))]
        fn picked(&self, sender: &NSMenuItem) {
            match sender.tag() {
                MENU_OPEN => send(TrayEvent::Show),
                MENU_HOTKEY => send(TrayEvent::Hotkey),
                MENU_ABOUT => send(TrayEvent::About),
                MENU_KEEP => settings::update(|s| s.background = !s.background),
                MENU_AUTOSTART => set_autostart(!autostart_enabled()),
                MENU_QUIT => send(TrayEvent::Quit),
                _ => {}
            }
        }
    }

    unsafe impl NSObjectProtocol for TrayTarget {}

    unsafe impl NSMenuDelegate for TrayTarget {
        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, menu: &NSMenu) {
            fill_menu(menu, self);
        }
    }
);

struct Status {
    bar: Retained<NSStatusBar>,
    item: Retained<NSStatusItem>,
    _menu: Retained<NSMenu>,
    _target: Retained<TrayTarget>,
}

thread_local! {
    /// The menu bar icon, on the main thread.
    static STATUS: RefCell<Option<Status>> = const { RefCell::new(None) };
}

fn menu_item(
    mtm: MainThreadMarker,
    target: &TrayTarget,
    title: &str,
    tag: isize,
    checked: Option<bool>,
) -> Retained<NSMenuItem> {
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
    if let Some(on) = checked {
        item.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
    }
    item
}

/// The menu as it is now: words in the current language, current checks.
fn fill_menu(menu: &NSMenu, target: &TrayTarget) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let t = t();
    menu.removeAllItems();
    let hotkey = match crate::hotkey::current() {
        Some(h) => format!("{} ({})", t.tray_hotkey, h.label()),
        None => t.tray_hotkey.to_string(),
    };
    menu.addItem(&menu_item(mtm, target, t.tray_open, MENU_OPEN, None));
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    menu.addItem(&menu_item(mtm, target, &hotkey, MENU_HOTKEY, None));
    menu.addItem(&menu_item(mtm, target, t.tray_keep_running, MENU_KEEP, Some(settings::get().background)));
    menu.addItem(&menu_item(mtm, target, t.mac_autostart, MENU_AUTOSTART, Some(autostart_enabled())));
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    menu.addItem(&menu_item(mtm, target, t.tray_about, MENU_ABOUT, None));
    menu.addItem(&menu_item(mtm, target, t.tray_quit, MENU_QUIT, None));
}

/// Puts the icon in the menu bar, registers the hotkey and listens for a
/// second copy. Call on the main thread.
pub fn start() -> Receiver<TrayEvent> {
    let (tx, rx) = channel();
    *EVENTS.lock().unwrap() = Some(tx);
    if let Some(mtm) = MainThreadMarker::new() {
        let target: Retained<TrayTarget> = unsafe { msg_send![TrayTarget::alloc(mtm), init] };
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        fill_menu(&menu, &target);
        menu.setDelegate(Some(ProtocolObject::from_ref(&*target)));
        let bar = NSStatusBar::systemStatusBar();
        let item = bar.statusItemWithLength(NSVariableStatusItemLength);
        if let Some(button) = item.button(mtm) {
            if let Some(icon) = crate::mac::app_icon() {
                icon.setSize(NSSize::new(18.0, 18.0));
                button.setImage(Some(&icon));
            }
            button.setToolTip(Some(&NSString::from_str("Spotty")));
        }
        item.setMenu(Some(&menu));
        STATUS.with_borrow_mut(|s| *s = Some(Status { bar, item, _menu: menu, _target: target }));
        register_hotkey();
    }
    listen_for_second_copy();
    rx
}

/// Takes the icon out of the menu bar and stops listening.
pub fn stop() {
    STATUS.with_borrow_mut(|s| {
        if let Some(s) = s.take() {
            s.bar.removeStatusItem(&s.item);
        }
    });
    if let Some(path) = socket_path() {
        let _ = std::fs::remove_file(path);
    }
}

// ---- One copy at a time ---------------------------------------------------

fn socket_path() -> Option<PathBuf> {
    crate::dirs_local().map(|d| d.join("spotty.sock"))
}

/// If another copy of Spotty is running, asks it to show a window. True if
/// there was one (this copy should exit).
pub fn signal_running_instance() -> bool {
    let Some(path) = socket_path() else { return false };
    match UnixStream::connect(&path) {
        Ok(mut stream) => stream.write_all(b"show").is_ok(),
        Err(_) => false,
    }
}

fn listen_for_second_copy() {
    let Some(path) = socket_path() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // Left behind by a copy that did not quit cleanly: nobody answers it.
    let _ = std::fs::remove_file(&path);
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(err) => {
            crate::log(&format!("tray: cannot listen for a second copy: {err}"));
            return;
        }
    };
    let _ = std::thread::Builder::new().name("spotty-instance".into()).spawn(move || {
        for stream in listener.incoming() {
            if stream.is_ok() {
                send(TrayEvent::Show);
            }
        }
    });
}

/// Starting hidden after a restart is a Windows matter (UAC); never here.
pub fn take_hidden_note() -> bool {
    false
}

// ---- Opening at login -----------------------------------------------------

/// A LaunchAgent: works for Spotty started from anywhere, bundled or not.
fn agent_path() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/LaunchAgents/app.spotty.plist"))
}

pub fn autostart_enabled() -> bool {
    agent_path().is_some_and(|p| p.exists())
}

fn set_autostart(on: bool) {
    let Some(path) = agent_path() else { return };
    if !on {
        let _ = std::fs::remove_file(&path);
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    let escape = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>app.spotty</string>
    <key>ProgramArguments</key>
    <array>
        <string>{}</string>
        <string>{BACKGROUND_FLAG}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
</dict>
</plist>
"#,
        escape(&exe.to_string_lossy())
    );
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(err) = std::fs::write(&path, plist) {
        crate::log(&format!("tray: could not set opening at login: {err}"));
    }
}

// ---- The global hotkey (Carbon) -------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HotkeyState {
    Off,
    Registered,
    /// Another program holds the combination.
    Taken,
}

static HOTKEY_STATE: AtomicU8 = AtomicU8::new(0);
static HOTKEY_REF: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

pub fn hotkey_state() -> HotkeyState {
    match HOTKEY_STATE.load(Ordering::Acquire) {
        1 => HotkeyState::Registered,
        2 => HotkeyState::Taken,
        _ => HotkeyState::Off,
    }
}

#[repr(C)]
struct EventTypeSpec {
    event_class: u32,
    event_kind: u32,
}

#[repr(C)]
struct EventHotKeyId {
    signature: u32,
    id: u32,
}

type EventHandler = extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> i32;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> *mut c_void;
    fn InstallEventHandler(
        target: *mut c_void,
        handler: EventHandler,
        count: u32,
        types: *const EventTypeSpec,
        user_data: *mut c_void,
        out: *mut *mut c_void,
    ) -> i32;
    fn RegisterEventHotKey(
        key_code: u32,
        modifiers: u32,
        id: EventHotKeyId,
        target: *mut c_void,
        options: u32,
        out: *mut *mut c_void,
    ) -> i32;
    fn UnregisterEventHotKey(hotkey: *mut c_void) -> i32;
}

/// 'keyb' and kEventHotKeyPressed.
const KEYBOARD: u32 = u32::from_be_bytes(*b"keyb");
const HOTKEY_PRESSED: u32 = 5;
const SIGNATURE: u32 = u32::from_be_bytes(*b"SPTY");

extern "C" fn on_hotkey(_: *mut c_void, _: *mut c_void, _: *mut c_void) -> i32 {
    send(TrayEvent::Show);
    0
}

/// Registers the hotkey in settings again (after it was changed). Call on
/// the main thread.
pub fn reload_hotkey() {
    register_hotkey();
}

fn register_hotkey() {
    static HANDLER: std::sync::Once = std::sync::Once::new();
    HANDLER.call_once(|| unsafe {
        let spec = EventTypeSpec { event_class: KEYBOARD, event_kind: HOTKEY_PRESSED };
        InstallEventHandler(
            GetApplicationEventTarget(),
            on_hotkey,
            1,
            &spec,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
    });
    let old = HOTKEY_REF.swap(std::ptr::null_mut(), Ordering::AcqRel);
    if !old.is_null() {
        unsafe { UnregisterEventHotKey(old) };
    }
    let state = match crate::hotkey::current() {
        None => HotkeyState::Off,
        Some(h) => {
            let mut mods = 0u32;
            for (on, m) in [(h.win, 0x100), (h.shift, 0x200), (h.alt, 0x800), (h.ctrl, 0x1000)] {
                if on {
                    mods |= m;
                }
            }
            let mut out = std::ptr::null_mut();
            let id = EventHotKeyId { signature: SIGNATURE, id: 1 };
            let err = match h.mac_keycode() {
                Some(code) => unsafe { RegisterEventHotKey(code, mods, id, GetApplicationEventTarget(), 0, &mut out) },
                None => -1,
            };
            if err == 0 {
                HOTKEY_REF.store(out, Ordering::Release);
                HotkeyState::Registered
            } else {
                crate::log(&format!("tray: {} could not be registered ({err})", h.label()));
                HotkeyState::Taken
            }
        }
    };
    HOTKEY_STATE.store(state as u8, Ordering::Release);
}
