//! Windows-only helpers: shell icons and running as administrator.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;

use gpui::RenderImage;
use image::{Frame, RgbaImage};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits, GetObjectW, HGDIOBJ,
    ReleaseDC,
};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
use windows::Win32::UI::Controls::{IImageList, ILD_TRANSPARENT};
use windows::Win32::UI::Shell::{
    IsUserAnAdmin, SHFILEINFOW, SHGFI_SYSICONINDEX, SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW, SHGetImageList,
    SHIL_JUMBO, SHIL_SMALL, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO, SW_SHOWNORMAL};
use windows::core::HSTRING;

pub fn is_admin() -> bool {
    unsafe { IsUserAnAdmin().as_bool() }
}

/// Starts this program again through UAC. True if the elevated copy started
/// (the caller should exit); false if the user said no.
pub fn relaunch_as_admin(args: &[OsString]) -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let params: Vec<String> = args.iter().map(|a| format!("\"{}\"", a.to_string_lossy())).collect();
    let result = unsafe {
        ShellExecuteW(
            None,
            &HSTRING::from("runas"),
            &HSTRING::from(exe.as_os_str()),
            &HSTRING::from(params.join(" ")),
            None,
            SW_SHOWNORMAL,
        )
    };
    result.0 as isize > 32
}

// ---- Starting as administrator without UAC --------------------------------
//
// A scheduled task registered with "run with highest privileges" can be
// started by its user without a UAC prompt. Spotty registers one the first
// time it runs as administrator (the user has just said yes to UAC) and
// starts through it afterwards.

const TASK_NAME: &str = "Spotty";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn schtasks(args: &[&str]) -> Option<std::process::Output> {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("schtasks").args(args).creation_flags(CREATE_NO_WINDOW).output().ok()
}

/// True if the task exists and starts this very program.
pub fn task_registered() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Some(out) = schtasks(&["/Query", "/TN", TASK_NAME, "/XML", "ONE"]) else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let xml = console_text(&out.stdout).to_lowercase();
    xml.contains(&xml_escape(&exe.to_string_lossy()).to_lowercase())
}

/// What a console program printed: UTF-8, or else the console code page
/// (CP949 on Korean Windows), so a path like "dog발" reads back the same.
pub(crate) fn console_text(bytes: &[u8]) -> String {
    use windows::Win32::Globalization::{CP_OEMCP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS, MultiByteToWideChar};
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    unsafe {
        let flags = MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0);
        let n = MultiByteToWideChar(CP_OEMCP, flags, bytes, None);
        if n <= 0 {
            return String::from_utf8_lossy(bytes).into_owned();
        }
        let mut wide = vec![0u16; n as usize];
        MultiByteToWideChar(CP_OEMCP, flags, bytes, Some(&mut wide));
        String::from_utf16_lossy(&wide)
    }
}

/// Starts the elevated copy through the task. True if it started.
pub fn run_task() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
    // Let the new window come to the front: it is started by Task Scheduler.
    unsafe { AllowSetForegroundWindow(ASFW_ANY).ok() };
    schtasks(&["/Run", "/TN", TASK_NAME]).is_some_and(|o| o.status.success())
}

/// Registers (or updates) the task for this program. Needs administrator rights.
pub fn register_task() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    // No time limit (the default stops tasks after 3 days), normal priority
    // (the default is below normal), on battery too, several windows allowed.
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Starts Spotty with administrator rights (to read the MFT) without a UAC prompt.</Description></RegistrationInfo>
  <Principals><Principal id="Author"><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>Parallel</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>4</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>{}</Command></Exec></Actions>
</Task>
"#,
        xml_escape(&exe.to_string_lossy())
    );
    // schtasks wants the file in UTF-16 with a byte order mark.
    let mut bytes = vec![0xFF, 0xFE];
    bytes.extend(xml.encode_utf16().flat_map(u16::to_le_bytes));
    let file = std::env::temp_dir().join(format!("spotty-task-{}.xml", std::process::id()));
    if std::fs::write(&file, bytes).is_err() {
        return false;
    }
    let ok = schtasks(&["/Create", "/TN", TASK_NAME, "/XML", &file.to_string_lossy(), "/F"])
        .is_some_and(|o| o.status.success());
    std::fs::remove_file(&file).ok();
    ok
}

/// Removes the task. Needs administrator rights. True if it is gone.
pub fn unregister_task() -> bool {
    let gone = || schtasks(&["/Query", "/TN", TASK_NAME]).is_none_or(|o| !o.status.success());
    gone() || (schtasks(&["/Delete", "/TN", TASK_NAME, "/F"]).is_some_and(|o| o.status.success()) && gone())
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum IconSize {
    /// 16 px, for table rows.
    Small,
    /// 256 px, for the details pane.
    Jumbo,
}

/// Icons already loaded, by type (or path) and size; None where there is none.
type IconCache = HashMap<(String, IconSize), Option<Arc<RenderImage>>>;

thread_local! {
    static CACHE: RefCell<IconCache> = RefCell::new(HashMap::new());
}

/// Extensions whose icon comes from the file itself, not its type.
const OWN_ICON: [&str; 7] = ["exe", "lnk", "ico", "cur", "url", "msc", "cpl"];

/// The icon Explorer shows for this entry, cached by type (or by path for
/// programs and shortcuts, which carry their own icon).
pub fn icon(path: &Path, is_dir: bool, ext: &str, size: IconSize) -> Option<Arc<RenderImage>> {
    let ext = ext.to_ascii_lowercase();
    let own = !is_dir && OWN_ICON.contains(&ext.as_str());
    let key = if is_dir {
        "<dir>".to_string()
    } else if own {
        path.to_string_lossy().into_owned()
    } else {
        format!(".{ext}")
    };
    CACHE.with(|cache| {
        if let Some(hit) = cache.borrow().get(&(key.clone(), size)) {
            return hit.clone();
        }
        let image = if own {
            load(path, is_dir, false, size)
        } else {
            // Look up by type only: no disk access.
            let fake = if is_dir { "folder".to_string() } else { format!("file.{ext}") };
            load(Path::new(&fake), is_dir, true, size)
        };
        cache.borrow_mut().insert((key, size), image.clone());
        image
    })
}

fn load(path: &Path, is_dir: bool, by_type: bool, size: IconSize) -> Option<Arc<RenderImage>> {
    unsafe {
        let mut info = SHFILEINFOW::default();
        let attrs = if is_dir { FILE_ATTRIBUTE_DIRECTORY } else { FILE_ATTRIBUTE_NORMAL };
        let mut flags = SHGFI_SYSICONINDEX;
        if by_type {
            flags |= SHGFI_USEFILEATTRIBUTES;
        }
        let ok = SHGetFileInfoW(
            &HSTRING::from(path.as_os_str()),
            attrs,
            Some(&mut info),
            size_of::<SHFILEINFOW>() as u32,
            flags,
        );
        if ok == 0 {
            return None;
        }
        let list_kind = match size {
            IconSize::Small => SHIL_SMALL,
            IconSize::Jumbo => SHIL_JUMBO,
        };
        let list: IImageList = SHGetImageList(list_kind as i32).ok()?;
        let hicon = list.GetIcon(info.iIcon, ILD_TRANSPARENT.0).ok()?;
        let image = hicon_to_image(hicon);
        let _ = DestroyIcon(hicon);
        image
    }
}

/// Copies an icon's pixels out as BGRA, which is what GPUI renders.
unsafe fn hicon_to_image(hicon: HICON) -> Option<Arc<RenderImage>> {
    unsafe {
        let mut ii = ICONINFO::default();
        GetIconInfo(hicon, &mut ii).ok()?;
        let free = |ii: &ICONINFO| {
            let _ = DeleteObject(HGDIOBJ(ii.hbmColor.0));
            let _ = DeleteObject(HGDIOBJ(ii.hbmMask.0));
        };
        if ii.hbmColor.is_invalid() {
            free(&ii);
            return None;
        }
        let mut bm = BITMAP::default();
        GetObjectW(HGDIOBJ(ii.hbmColor.0), size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut _));
        let (w, h) = (bm.bmWidth, bm.bmHeight);
        if w <= 0 || h <= 0 {
            free(&ii);
            return None;
        }

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        let dc = GetDC(None);
        let lines =
            GetDIBits(dc, ii.hbmColor, 0, h as u32, Some(pixels.as_mut_ptr() as *mut _), &mut bmi, DIB_RGB_COLORS);
        ReleaseDC(None, dc);
        free(&ii);
        if lines == 0 {
            return None;
        }
        // Old icons have no alpha channel: treat them as opaque.
        if pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 0) {
            pixels.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[3] = 255);
        }
        let buffer = RgbaImage::from_raw(w as u32, h as u32, pixels)?;
        Some(Arc::new(RenderImage::new([Frame::new(buffer)])))
    }
}

// ---- Explorer's context menu ------------------------------------------------

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    CMF_NORMAL, CMIC_MASK_PTINVOKE, CMINVOKECOMMANDINFO, CMINVOKECOMMANDINFOEX, DefSubclassProc, IContextMenu,
    IContextMenu2, IContextMenu3, ILCreateFromPathW, ILFindLastID, ILFree, IShellFolder, RemoveWindowSubclass,
    SHBindToParent, SHGetDesktopFolder, SetWindowSubclass,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyMenu, GetCursorPos, InsertMenuW, MF_BYPOSITION, MF_SEPARATOR, MF_STRING, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_DRAWITEM, WM_INITMENUPOPUP, WM_MEASUREITEM, WM_MENUCHAR,
};
use windows::core::{Interface, PCSTR, PCWSTR};

thread_local! {
    /// The menu being shown, for drawing its submenus ("Open with", "Send to").
    static MENU: RefCell<Option<IContextMenu>> = const { RefCell::new(None) };
}

/// Shows Explorer's context menu for `paths` at the pointer, over the active
/// window, and runs the chosen command. Blocks while the menu is open.
pub fn show_context_menu(paths: &[std::path::PathBuf]) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hwnd = GetActiveWindow();
        if hwnd.is_invalid() {
            return;
        }
        let pidls: Vec<*mut ITEMIDLIST> =
            paths.iter().map(|p| ILCreateFromPathW(&HSTRING::from(p.as_os_str()))).filter(|p| !p.is_null()).collect();
        if pidls.is_empty() {
            return;
        }
        let menu = menu_for(hwnd, &pidls);
        for p in pidls {
            ILFree(Some(p));
        }
        if let Ok(menu) = menu {
            run_menu(hwnd, &menu, paths);
        }
    }
}

/// Items in one folder are asked of that folder, as Explorer does; items
/// from several folders (search results) are asked of the desktop.
unsafe fn menu_for(hwnd: HWND, pidls: &[*mut ITEMIDLIST]) -> windows::core::Result<IContextMenu> {
    unsafe {
        let parent_of = |p: *mut ITEMIDLIST| {
            let mut last: *mut ITEMIDLIST = std::ptr::null_mut();
            let folder: windows::core::Result<IShellFolder> = SHBindToParent(p, Some(&mut last));
            folder
        };
        let first = parent_of(pidls[0])?;
        let same_folder = pidls.len() == 1 || {
            // Compare each parent folder's path with the first one's.
            let dir = |p: *mut ITEMIDLIST| {
                let mut buf = [0u16; 260];
                let _ = windows::Win32::UI::Shell::SHGetPathFromIDListW(p, &mut buf);
                let s = String::from_utf16_lossy(&buf);
                let s = s.trim_end_matches('\0').to_string();
                std::path::Path::new(&s).parent().map(|p| p.to_path_buf())
            };
            let d0 = dir(pidls[0]);
            pidls.iter().all(|&p| dir(p) == d0)
        };
        if same_folder {
            let children: Vec<*const ITEMIDLIST> =
                pidls.iter().map(|&p| ILFindLastID(p) as *const ITEMIDLIST).collect();
            first.GetUIObjectOf(hwnd, &children, None)
        } else {
            let desktop = SHGetDesktopFolder()?;
            let all: Vec<*const ITEMIDLIST> = pidls.iter().map(|&p| p as *const ITEMIDLIST).collect();
            desktop.GetUIObjectOf(hwnd, &all, None)
        }
    }
}

/// Spotty's own first item, outside the range given to the shell (1..=0x7FFF).
const OPEN_LOCATION: u32 = 0x8000;

unsafe fn run_menu(hwnd: HWND, menu: &IContextMenu, paths: &[std::path::PathBuf]) {
    unsafe {
        let Ok(hmenu) = CreatePopupMenu() else { return };
        if menu.QueryContextMenu(hmenu, 0, 1, 0x7FFF, CMF_NORMAL).is_err() {
            let _ = DestroyMenu(hmenu);
            return;
        }
        // Like Explorer's search results: open the folder with the item selected.
        let label = HSTRING::from(crate::i18n::t().open_location);
        let _ = InsertMenuW(hmenu, 0, MF_BYPOSITION | MF_STRING, OPEN_LOCATION as usize, PCWSTR(label.as_ptr()));
        let _ = InsertMenuW(hmenu, 1, MF_BYPOSITION | MF_SEPARATOR, 0, PCWSTR::null());
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        MENU.with(|m| *m.borrow_mut() = Some(menu.clone()));
        let _ = SetWindowSubclass(hwnd, Some(menu_subclass), 1, 0);
        let cmd = TrackPopupMenuEx(hmenu, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, pt.x, pt.y, hwnd, None);
        let _ = RemoveWindowSubclass(hwnd, Some(menu_subclass), 1);
        MENU.with(|m| m.borrow_mut().take());
        if cmd.0 as u32 == OPEN_LOCATION {
            reveal(paths);
        } else if cmd.0 > 0 {
            let verb = (cmd.0 - 1) as usize;
            let info = CMINVOKECOMMANDINFOEX {
                cbSize: size_of::<CMINVOKECOMMANDINFOEX>() as u32,
                // CMIC_MASK_UNICODE (same value as SEE_MASK_UNICODE).
                fMask: CMIC_MASK_PTINVOKE | 0x4000,
                hwnd,
                // A command offset, passed where a verb name would go.
                lpVerb: PCSTR(verb as *const u8),
                lpVerbW: PCWSTR(verb as *const u16),
                nShow: SW_SHOWNORMAL.0,
                ptInvoke: pt,
                ..Default::default()
            };
            let _ = menu.InvokeCommand(&info as *const _ as *const CMINVOKECOMMANDINFO);
        }
        let _ = DestroyMenu(hmenu);
    }
}

/// Passes menu drawing messages to the shell while the menu is open, or
/// submenus such as "Open with" and "Send to" stay empty.
unsafe extern "system" fn menu_subclass(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    unsafe {
        if matches!(msg, WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR) {
            let handled = MENU.with(|m| {
                let m = m.borrow();
                let menu = m.as_ref()?;
                if let Ok(m3) = menu.cast::<IContextMenu3>() {
                    let mut result = LRESULT(0);
                    if m3.HandleMenuMsg2(msg, wparam, lparam, Some(&mut result)).is_ok() {
                        return Some(result);
                    }
                }
                if let Ok(m2) = menu.cast::<IContextMenu2>()
                    && m2.HandleMenuMsg(msg, wparam, lparam).is_ok()
                {
                    return Some(LRESULT(0));
                }
                None
            });
            if let Some(result) = handled {
                return result;
            }
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }
}

/// Opens each item's folder in Explorer with the items selected: one window
/// per folder (at most ten), every selected item of that folder highlighted.
pub fn reveal(paths: &[std::path::PathBuf]) {
    use windows::Win32::UI::Shell::SHOpenFolderAndSelectItems;
    let mut folders: Vec<(std::path::PathBuf, Vec<&std::path::PathBuf>)> = Vec::new();
    for path in paths {
        let Some(dir) = path.parent() else { continue };
        if let Some(i) = folders.iter().position(|(d, _)| d == dir) {
            folders[i].1.push(path);
        } else if folders.len() < 10 {
            folders.push((dir.to_path_buf(), vec![path]));
        }
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        for (dir, items) in folders {
            let folder = ILCreateFromPathW(&HSTRING::from(dir.as_os_str()));
            if folder.is_null() {
                continue;
            }
            let pidls: Vec<*mut ITEMIDLIST> = items
                .iter()
                .map(|p| ILCreateFromPathW(&HSTRING::from(p.as_os_str())))
                .filter(|p| !p.is_null())
                .collect();
            let refs: Vec<*const ITEMIDLIST> = pidls.iter().map(|&p| p as *const _).collect();
            let _ = SHOpenFolderAndSelectItems(folder, Some(&refs), 0);
            for p in pidls {
                ILFree(Some(p));
            }
            ILFree(Some(folder));
        }
    }
}

// ---- Moving windows with the pointer (tab tear-off) --------------------------

use windows::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos};

/// The native handle of a gpui window.
pub fn hwnd(window: &gpui::Window) -> Option<HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as *mut _)),
        _ => None,
    }
}

/// Un-minimizes a window (activating alone leaves it on the taskbar).
pub fn restore(window: &gpui::Window) {
    use windows::Win32::UI::WindowsAndMessaging::{IsIconic, SW_RESTORE, ShowWindow};
    if let Some(h) = hwnd(window) {
        unsafe {
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
        }
    }
}

/// Takes a maximized window back to its own size.
pub fn unmaximize(window: &gpui::Window) {
    use windows::Win32::UI::WindowsAndMessaging::{IsZoomed, SW_RESTORE, ShowWindow};
    if let Some(h) = hwnd(window) {
        unsafe {
            if IsZoomed(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
        }
    }
}

/// Whether the main mouse button is held now (the right one, if swapped).
pub fn left_button_down() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON};
    unsafe {
        let button = if GetSystemMetrics(SM_SWAPBUTTON) != 0 { VK_RBUTTON } else { VK_LBUTTON };
        GetAsyncKeyState(button.0 as i32) as u16 & 0x8000 != 0
    }
}

/// Whether mouse events still go to `window` wherever the pointer is, as
/// they do from a press until its release.
pub fn has_capture(window: &gpui::Window) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetCapture;
    hwnd(window).is_some_and(|h| unsafe { GetCapture() } == h)
}

/// Whether `window` is the one seen under the pointer, title bar included.
/// Looks past Spotty's own ghost of a held tab, and past overlays that let
/// clicks through.
pub fn under_pointer(window: &gpui::Window) -> bool {
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows::Win32::UI::WindowsAndMessaging::{
        GW_HWNDNEXT, GWL_EXSTYLE, GetCursorPos, GetTopWindow, GetWindow, GetWindowLongW, GetWindowThreadProcessId,
        IsIconic, IsWindowVisible, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
    };
    let Some(me) = hwnd(window) else { return false };
    unsafe {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_err() {
            return false;
        }
        // From the front to the back.
        let mut next = GetTopWindow(None);
        while let Ok(h) = next {
            next = GetWindow(h, GW_HWNDNEXT);
            let mut r = RECT::default();
            if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() || GetWindowRect(h, &mut r).is_err() {
                continue;
            }
            if pt.x < r.left || pt.x >= r.right || pt.y < r.top || pt.y >= r.bottom {
                continue;
            }
            if h == me {
                return true;
            }
            let style = GetWindowLongW(h, GWL_EXSTYLE) as u32;
            let mut pid = 0;
            GetWindowThreadProcessId(h, Some(&mut pid));
            let ghost = pid == std::process::id() && style & WS_EX_TOOLWINDOW.0 != 0;
            // Visible by its style only: on another virtual desktop, or a
            // suspended Store app.
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, 4);
            if !ghost && style & WS_EX_TRANSPARENT.0 == 0 && cloaked == 0 {
                return false;
            }
        }
    }
    false
}

/// Where the pointer is on screen now (device pixels).
pub fn pointer() -> Option<POINT> {
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let mut pt = POINT::default();
    unsafe { GetCursorPos(&mut pt).ok()? };
    Some(pt)
}

/// A window kept under the pointer, moved there every frame while the
/// button is held. Windows' own move loop (SC_MOVE) would fix the
/// distance to the pointer when it starts, a moment after the window opens:
/// a quick drag leaves the window trailing behind the pointer.
pub struct Carried {
    hwnd: HWND,
    /// From the pointer to the window's top-left corner (device pixels).
    dx: i32,
    dy: i32,
}

impl Carried {
    /// The window placed so the pointer is at `at` in its client area
    /// (logical pixels).
    pub fn at(window: &gpui::Window, at: gpui::Point<gpui::Pixels>) -> Option<Carried> {
        let carried = Self::held(window, at)?;
        carried.step();
        Some(carried)
    }

    /// The window placed so that `spot`, a place on screen, is at `at` in it.
    pub fn place(window: &gpui::Window, at: gpui::Point<gpui::Pixels>, spot: POINT) {
        if let Some(carried) = Self::held(window, at) {
            carried.put(spot);
        }
    }

    fn held(window: &gpui::Window, at: gpui::Point<gpui::Pixels>) -> Option<Carried> {
        let hwnd = hwnd(window)?;
        let scale = window.scale_factor();
        let mut outer = RECT::default();
        let mut inner = POINT::default();
        unsafe {
            GetWindowRect(hwnd, &mut outer).ok()?;
            if !ClientToScreen(hwnd, &mut inner).as_bool() {
                return None;
            }
        }
        let dx = (inner.x - outer.left) + (at.x.as_f32() * scale) as i32;
        let dy = (inner.y - outer.top) + (at.y.as_f32() * scale) as i32;
        Some(Carried { hwnd, dx, dy })
    }

    /// Moves the window under the pointer.
    pub fn step(&self) {
        if let Some(pt) = pointer() {
            self.put(pt);
        }
    }

    fn put(&self, pt: POINT) {
        let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
        unsafe {
            let _ = SetWindowPos(self.hwnd, None, pt.x - self.dx, pt.y - self.dy, 0, 0, flags);
        }
    }
}

/// The origin to open a new window at so its client area starts at `client`
/// (screen, logical pixels), measured on `like`, a window with the same frame.
/// gpui grows the bounds it is given by the frame split evenly on each side,
/// while the title bar is all on top: given `client` alone, the new window
/// would open half a title bar too high and have to jump into place.
pub fn open_origin(like: &gpui::Window, client: gpui::Point<gpui::Pixels>) -> gpui::Point<gpui::Pixels> {
    let Some(hwnd) = hwnd(like) else { return client };
    let scale = like.scale_factor();
    unsafe {
        let mut outer = RECT::default();
        let mut client_rect = RECT::default();
        let mut inner = POINT::default();
        if GetWindowRect(hwnd, &mut outer).is_err()
            || windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut client_rect).is_err()
            || !ClientToScreen(hwnd, &mut inner).as_bool()
        {
            return client;
        }
        // The frame around the client area, all of it and to its top left.
        let frame_w = (outer.right - outer.left) - (client_rect.right - client_rect.left);
        let frame_h = (outer.bottom - outer.top) - (client_rect.bottom - client_rect.top);
        let dx = (frame_w / 2 - (inner.x - outer.left)) as f32 / scale;
        let dy = (frame_h / 2 - (inner.y - outer.top)) as f32 / scale;
        gpui::point(client.x + gpui::px(dx), client.y + gpui::px(dy))
    }
}

/// Where the pointer is in `window`'s client area (logical pixels), even
/// when it is outside it.
pub fn pointer_in(window: &gpui::Window) -> Option<gpui::Point<gpui::Pixels>> {
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let hwnd = hwnd(window)?;
    let mut pt = POINT::default();
    unsafe {
        GetCursorPos(&mut pt).ok()?;
        if !ScreenToClient(hwnd, &mut pt).as_bool() {
            return None;
        }
    }
    let scale = window.scale_factor();
    Some(gpui::point(gpui::px(pt.x as f32 / scale), gpui::px(pt.y as f32 / scale)))
}

/// Where the pointer is on screen, in `window`'s logical pixels.
pub fn cursor(window: &gpui::Window) -> Option<gpui::Point<gpui::Pixels>> {
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let mut pt = POINT::default();
    unsafe { GetCursorPos(&mut pt).ok()? };
    let scale = window.scale_factor();
    Some(gpui::point(gpui::px(pt.x as f32 / scale), gpui::px(pt.y as f32 / scale)))
}

/// How many windows are in front of `window`; none if it is not on screen.
pub fn depth(window: &gpui::Window) -> Option<isize> {
    use windows::Win32::UI::WindowsAndMessaging::{GW_HWNDPREV, GetWindow, IsIconic, IsWindowVisible};
    let mut h = hwnd(window)?;
    unsafe {
        if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
            return None;
        }
        let mut depth = 0;
        // Bounded: the order may change while it is walked.
        while depth < 10_000
            && let Ok(above) = GetWindow(h, GW_HWNDPREV)
        {
            h = above;
            depth += 1;
        }
        Some(depth)
    }
}
