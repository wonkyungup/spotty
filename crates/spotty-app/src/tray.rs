//! Running in the background on Windows: an icon in the notification area,
//! a global hotkey (once the user picks one) that brings Spotty to the
//! front, and starting at sign-in.
//!
//! All of it lives on one thread with a hidden window that receives the
//! icon's clicks, the hotkey and "show yourself" from a second copy of
//! Spotty. What happens is sent to the UI as [`TrayEvent`]s.

use std::cell::RefCell;
use std::sync::atomic::{AtomicIsize, AtomicU8, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey, UnregisterHotKey,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ChangeWindowMessageFilterEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, FindWindowW, GetCursorPos, GetMessageW, GetSystemMetrics, HICON, IMAGE_ICON, InsertMenuW,
    LR_DEFAULTCOLOR, LoadImageW, MF_BYPOSITION, MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, MSGFLT_ALLOW,
    PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SM_CXSMICON, SM_CYSMICON,
    SetForegroundWindow, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx, TranslateMessage, WINDOW_EX_STYLE, WM_APP,
    WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY, WM_HOTKEY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_RBUTTONUP, WNDCLASSW, WS_POPUP,
};
use windows::core::{HSTRING, PCWSTR, w};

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

const CLASS: PCWSTR = w!("SpottyTray");
/// The icon's clicks.
const WM_TRAY: u32 = WM_APP + 1;
/// Sent by a second copy of Spotty: show a window.
const WM_SHOW: u32 = WM_APP + 2;
/// The hotkey setting changed.
const WM_RELOAD_HOTKEY: u32 = WM_APP + 3;
const HOTKEY: i32 = 1;

const MENU_OPEN: u32 = 1;
const MENU_KEEP: u32 = 2;
const MENU_AUTOSTART: u32 = 3;
const MENU_QUIT: u32 = 4;
const MENU_HOTKEY: u32 = 5;
const MENU_ABOUT: u32 = 6;

/// The hidden window, once it exists.
static HWND_RAW: AtomicIsize = AtomicIsize::new(0);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HotkeyState {
    Off,
    Registered,
    /// Another program holds the combination.
    Taken,
}

static HOTKEY_STATE: AtomicU8 = AtomicU8::new(0);

pub fn hotkey_state() -> HotkeyState {
    match HOTKEY_STATE.load(Ordering::Acquire) {
        1 => HotkeyState::Registered,
        2 => HotkeyState::Taken,
        _ => HotkeyState::Off,
    }
}

/// Registers the hotkey in settings again (after it was changed).
pub fn reload_hotkey() {
    let raw = HWND_RAW.load(Ordering::Acquire);
    if raw != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(raw as *mut _)), WM_RELOAD_HOTKEY, WPARAM(0), LPARAM(0));
        }
    }
}

unsafe fn register_hotkey(hwnd: HWND) {
    unsafe {
        let _ = UnregisterHotKey(Some(hwnd), HOTKEY);
        let state = match crate::hotkey::current() {
            None => HotkeyState::Off,
            Some(h) => {
                let mut mods = MOD_NOREPEAT;
                for (on, m) in [(h.ctrl, MOD_CONTROL), (h.alt, MOD_ALT), (h.shift, MOD_SHIFT), (h.win, MOD_WIN)] {
                    if on {
                        mods |= m;
                    }
                }
                let mods: HOT_KEY_MODIFIERS = mods;
                match RegisterHotKey(Some(hwnd), HOTKEY, mods, h.vk().unwrap_or(0)) {
                    Ok(()) => HotkeyState::Registered,
                    Err(_) => {
                        crate::log(&format!("tray: {} is taken by another program", h.label()));
                        HotkeyState::Taken
                    }
                }
            }
        };
        HOTKEY_STATE.store(state as u8, Ordering::Release);
        // The tooltip names the hotkey.
        update_tip(hwnd);
    }
}

thread_local! {
    static EVENTS: RefCell<Option<Sender<TrayEvent>>> = const { RefCell::new(None) };
    static TASKBAR_CREATED: RefCell<u32> = const { RefCell::new(0) };
}

/// If another copy of Spotty is running in the background, asks it to show
/// a window. True if there was one (this copy should exit).
pub fn signal_running_instance() -> bool {
    let Ok(hwnd) = (unsafe { FindWindowW(CLASS, PCWSTR::null()) }) else { return false };
    if hwnd.is_invalid() {
        return false;
    }
    // Let it take the foreground: it was asked by the user, through us.
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        PostMessageW(Some(hwnd), WM_SHOW, WPARAM(0), LPARAM(0)).is_ok()
    }
}

/// Puts the icon in the notification area and registers the hotkey.
pub fn start() -> Receiver<TrayEvent> {
    let (tx, rx) = channel();
    std::thread::Builder::new()
        .name("spotty-tray".into())
        .spawn(move || run(tx))
        .expect("failed to start the tray thread");
    rx
}

/// Removes the icon (before quitting, or it lingers until hovered) and
/// waits for the hidden window to go, so a copy started right after (when
/// restarting as administrator) does not take this one for a running copy.
pub fn stop() {
    use windows::Win32::UI::WindowsAndMessaging::{SMTO_ABORTIFHUNG, SendMessageTimeoutW};
    let raw = HWND_RAW.swap(0, Ordering::AcqRel);
    if raw != 0 {
        let hwnd = HWND(raw as *mut _);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &icon_data(hwnd));
            let _ = SendMessageTimeoutW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 1000, None);
        }
    }
}

fn run(tx: Sender<TrayEvent>) {
    EVENTS.with(|e| *e.borrow_mut() = Some(tx));
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else { return };
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: module.into(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassW(&class);
        // A real (never shown) window rather than a message-only one, so a
        // second copy can find it and Explorer's restart message reaches it.
        let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS,
            w!("Spotty"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(module.into()),
            None,
        ) else {
            crate::log("tray: no window");
            return;
        };
        HWND_RAW.store(hwnd.0 as isize, Ordering::Release);
        // A second copy may run without administrator rights while this one
        // has them: let its message through.
        let _ = ChangeWindowMessageFilterEx(hwnd, WM_SHOW, MSGFLT_ALLOW, None);
        TASKBAR_CREATED.with(|t| *t.borrow_mut() = RegisterWindowMessageW(w!("TaskbarCreated")));
        add_icon(hwnd);
        register_hotkey(hwnd);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    HWND_RAW.store(0, Ordering::Release);
}

fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: hwnd, uID: 1, ..Default::default() }
}

unsafe fn add_icon(hwnd: HWND) {
    unsafe {
        let mut data = icon_data(hwnd);
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        data.uCallbackMessage = WM_TRAY;
        // Resource 1: the icon built into the program (see build.rs).
        if let Ok(module) = GetModuleHandleW(None)
            && let Ok(icon) = LoadImageW(
                Some(module.into()),
                PCWSTR(1 as _),
                IMAGE_ICON,
                GetSystemMetrics(SM_CXSMICON),
                GetSystemMetrics(SM_CYSMICON),
                LR_DEFAULTCOLOR,
            )
        {
            data.hIcon = HICON(icon.0);
        }
        fill_tip(&mut data);
        let _ = Shell_NotifyIconW(NIM_ADD, &data);
    }
}

/// "Spotty (Ctrl+Alt+Space)", or just "Spotty" without a working hotkey.
fn fill_tip(data: &mut NOTIFYICONDATAW) {
    let tip = match (hotkey_state(), crate::hotkey::current()) {
        (HotkeyState::Registered, Some(h)) => format!("Spotty  ({})", h.label()),
        _ => "Spotty".to_string(),
    };
    let tip: Vec<u16> = tip.encode_utf16().collect();
    let n = tip.len().min(data.szTip.len() - 1);
    data.szTip = [0; 128];
    data.szTip[..n].copy_from_slice(&tip[..n]);
}

unsafe fn update_tip(hwnd: HWND) {
    use windows::Win32::UI::Shell::NIM_MODIFY;
    let mut data = icon_data(hwnd);
    data.uFlags = NIF_TIP;
    fill_tip(&mut data);
    let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
}

fn send(event: TrayEvent) {
    EVENTS.with(|e| {
        if let Some(tx) = &*e.borrow() {
            let _ = tx.send(event);
        }
    });
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        let restarted = TASKBAR_CREATED.with(|t| *t.borrow());
        match msg {
            WM_TRAY => match (lparam.0 & 0xFFFF) as u32 {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => send(TrayEvent::Show),
                WM_RBUTTONUP | WM_CONTEXTMENU => show_menu(hwnd),
                _ => {}
            },
            WM_HOTKEY if wparam.0 as i32 == HOTKEY => send(TrayEvent::Show),
            WM_SHOW => send(TrayEvent::Show),
            WM_RELOAD_HOTKEY => register_hotkey(hwnd),
            WM_CLOSE => {
                let _ = Shell_NotifyIconW(NIM_DELETE, &icon_data(hwnd));
                let _ = DestroyWindow(hwnd);
            }
            WM_DESTROY => PostQuitMessage(0),
            // Explorer restarted: the icon has to be added again.
            m if m != 0 && m == restarted => add_icon(hwnd),
            _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
        }
        LRESULT(0)
    }
}

unsafe fn show_menu(hwnd: HWND) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let t = t();
        let keep = settings::get().background;
        let autostart = autostart_enabled();
        let check = |on: bool| if on { MF_CHECKED } else { MF_UNCHECKED };
        // "Hotkey… (Ctrl+Alt+Space)", or "(None)" before one is picked.
        let hotkey = match crate::hotkey::current() {
            Some(h) if hotkey_state() == HotkeyState::Taken => format!("{} ({} ⚠)", t.tray_hotkey, h.label()),
            Some(h) => format!("{} ({})", t.tray_hotkey, h.label()),
            None => format!("{} ({})", t.tray_hotkey, t.hotkey_off),
        };
        let items: [Option<(u32, &str, _)>; 8] = [
            Some((MENU_OPEN, t.tray_open, MF_STRING)),
            None,
            Some((MENU_HOTKEY, hotkey.as_str(), MF_STRING)),
            Some((MENU_KEEP, t.tray_keep_running, MF_STRING | check(keep))),
            Some((MENU_AUTOSTART, t.tray_autostart, MF_STRING | check(autostart))),
            None,
            Some((MENU_ABOUT, t.tray_about, MF_STRING)),
            Some((MENU_QUIT, t.tray_quit, MF_STRING)),
        ];
        for (pos, item) in items.into_iter().enumerate() {
            match item {
                Some((id, label, flags)) => {
                    let label = HSTRING::from(label);
                    let _ = InsertMenuW(menu, pos as u32, MF_BYPOSITION | flags, id as usize, PCWSTR(label.as_ptr()));
                }
                None => {
                    let _ = InsertMenuW(menu, pos as u32, MF_BYPOSITION | MF_SEPARATOR, 0, PCWSTR::null());
                }
            }
        }

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        // Without this the menu stays open when clicking elsewhere.
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenuEx(menu, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, pt.x, pt.y, hwnd, None);
        let _ = DestroyMenu(menu);
        match cmd.0 as u32 {
            MENU_OPEN => send(TrayEvent::Show),
            MENU_HOTKEY => send(TrayEvent::Hotkey),
            MENU_ABOUT => send(TrayEvent::About),
            MENU_KEEP => settings::update(|s| s.background = !keep),
            MENU_AUTOSTART => set_autostart(!autostart),
            MENU_QUIT => send(TrayEvent::Quit),
            _ => {}
        }
    }
}

// ---- Starting at sign-in ---------------------------------------------------
//
// A value under HKCU\...\Run starts Spotty without administrator rights; it
// then hands over to the scheduled task (no UAC prompt) as any start does,
// and `--background` keeps the window closed.

const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
/// The flag that starts Spotty in the notification area, with no window.
pub const BACKGROUND_FLAG: &str = "--background";

fn reg(args: &[&str]) -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new("reg")
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .is_ok_and(|o| o.status.success())
}

pub fn autostart_enabled() -> bool {
    reg(&["query", RUN_KEY, "/v", "Spotty"])
}

/// True if the sign-in entry starts this very program (not another copy).
pub fn autostart_is_this() -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let Ok(exe) = std::env::current_exe() else { return false };
    std::process::Command::new("reg")
        .args(["query", RUN_KEY, "/v", "Spotty"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .is_ok_and(|o| {
            o.status.success()
                && crate::win::console_text(&o.stdout).to_lowercase().contains(&exe.to_string_lossy().to_lowercase())
        })
}

pub fn set_autostart(on: bool) {
    let done = if on {
        let Ok(exe) = std::env::current_exe() else { return };
        let command = format!("\"{}\" {BACKGROUND_FLAG}", exe.display());
        reg(&["add", RUN_KEY, "/v", "Spotty", "/t", "REG_SZ", "/d", &command, "/f"])
    } else {
        reg(&["delete", RUN_KEY, "/v", "Spotty", "/f"])
    };
    crate::log(&format!("start at sign-in {on}: {done}"));
}

// ---- Starting hidden through the scheduled task ----------------------------
//
// The task takes no arguments, so a copy started with `--background` that
// hands over to it leaves a note for the elevated copy to find.

fn note_path() -> Option<std::path::PathBuf> {
    crate::dirs_local().map(|d| d.join("start-hidden"))
}

pub fn leave_hidden_note() {
    if let Some(p) = note_path() {
        let _ = std::fs::write(p, "");
    }
}

/// True (once) if a copy started with `--background` just handed over to us.
pub fn take_hidden_note() -> bool {
    let Some(p) = note_path() else { return false };
    let fresh =
        std::fs::metadata(&p).and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age.as_secs() < 60));
    let _ = std::fs::remove_file(&p);
    fresh
}
