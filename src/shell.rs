//! The Windows shell: tray icon, menus, tooltips and other overlays, clipboard, screens.

use crate::app::WM_TRAY;
use crate::gfx::Surface;
use crate::popups;
use crate::theme::Theme;
use crate::ui::Canvas;
use crate::win::{from_wide, wide};
use std::cell::Cell;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{PCSTR, PCWSTR, w};

const CF_UNICODETEXT: u32 = 13;

pub fn clipboard_text(owner: HWND) -> Option<String> {
    unsafe {
        OpenClipboard(Some(owner)).ok()?;
        let text = (|| {
            let handle = HGLOBAL(GetClipboardData(CF_UNICODETEXT).ok()?.0);
            let data = GlobalLock(handle) as *const u16;
            if data.is_null() {
                return None;
            }
            let text = from_wide(std::slice::from_raw_parts(data, GlobalSize(handle) / 2));
            let _ = GlobalUnlock(handle);
            Some(text)
        })();
        let _ = CloseClipboard();
        text
    }
}

pub fn set_clipboard_text(owner: HWND, text: &str) -> bool {
    let text = wide(text);
    unsafe {
        if OpenClipboard(Some(owner)).is_err() {
            return false;
        }
        let done = (|| -> windows_core::Result<()> {
            EmptyClipboard()?;
            let handle = GlobalAlloc(GMEM_MOVEABLE, text.len() * 2)?;
            let data = GlobalLock(handle) as *mut u16;
            if data.is_null() {
                let _ = GlobalFree(Some(handle));
                return Err(windows_core::Error::empty());
            }
            std::ptr::copy_nonoverlapping(text.as_ptr(), data, text.len());
            let _ = GlobalUnlock(handle);
            SetClipboardData(CF_UNICODETEXT, Some(HANDLE(handle.0))).map(|_| ())
        })();
        let _ = CloseClipboard();
        done.is_ok()
    }
}

/// The work area and scale of the screen the mouse is on.
pub fn cursor_monitor() -> (RECT, f32) {
    unsafe {
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        let monitor = MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let (mut x, mut y) = (96, 96);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y);
        (info.rcWork, x as f32 / 96.0)
    }
}

/// Brings a window to the front even when Windows' focus-stealing protection would block it, by
/// briefly sharing input state with the window now in front.
pub fn force_foreground(hwnd: HWND) {
    unsafe {
        let front = GetForegroundWindow();
        let other = GetWindowThreadProcessId(front, None);
        let mine = GetCurrentThreadId();
        // never attach to a hung window: that would hang us with it
        if !front.0.is_null() && other != mine && !IsHungAppWindow(front).as_bool() && AttachThreadInput(mine, other, true).as_bool() {
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            let _ = AttachThreadInput(mine, other, false);
        } else {
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

/// Opens a web address or a folder.
pub fn open(target: &str) {
    let target = wide(target);
    unsafe {
        ShellExecuteW(None, w!("open"), PCWSTR(target.as_ptr()), None, None, SW_SHOWNORMAL);
    }
}

pub fn wait_for_exit(pid: u32, milliseconds: u32) {
    unsafe {
        if let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            WaitForSingleObject(process, milliseconds);
            let _ = CloseHandle(process);
        }
    }
}

// ---------- tray ----------

fn notify_data(host: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: host, uID: 1, ..Default::default() }
}

fn put<const N: usize>(to: &mut [u16; N], text: &str) {
    let mut n = 0;
    for ch in text.chars() {
        let mut units = [0; 2];
        let units = ch.encode_utf16(&mut units);
        if n + units.len() >= N {
            break;
        }
        to[n..n + units.len()].copy_from_slice(units);
        n += units.len();
    }
    to[n] = 0;
}

pub fn add_tray(host: HWND) {
    let mut data = notify_data(host);
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    data.uCallbackMessage = WM_TRAY;
    unsafe {
        let instance = GetModuleHandleW(None).ok().map(|m| HINSTANCE(m.0));
        let icon = LoadImageW(instance, PCWSTR(1 as _), IMAGE_ICON, GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), LR_DEFAULTCOLOR);
        data.hIcon = icon.map(|h| HICON(h.0)).unwrap_or_default();
        put(&mut data.szTip, "RiftSwitch");
        let _ = Shell_NotifyIconW(NIM_ADD, &data);
    }
}

pub fn remove_tray(host: HWND) {
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &notify_data(host));
    }
}

pub fn balloon(host: HWND, title: &str, message: &str, warning: bool) {
    let mut data = notify_data(host);
    data.uFlags = NIF_INFO;
    data.dwInfoFlags = if warning { NIIF_WARNING } else { NIIF_NONE };
    put(&mut data.szInfoTitle, title);
    put(&mut data.szInfo, if message.is_empty() { " " } else { message });
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
    }
}

/// Sent when Explorer restarts and the icon has to be added again.
pub fn taskbar_created() -> u32 {
    static ID: std::sync::LazyLock<u32> = std::sync::LazyLock::new(|| unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) });
    *ID
}

pub enum Tray {
    Click,
    Menu,
    Balloon,
    Other,
}

pub fn tray_event(lp: LPARAM) -> Tray {
    const BALLOON_CLICK: u32 = WM_USER + 5; // NIN_BALLOONUSERCLICK
    match lp.0 as u32 {
        WM_LBUTTONUP => Tray::Click,
        WM_RBUTTONUP => Tray::Menu,
        BALLOON_CLICK => Tray::Balloon,
        _ => Tray::Other,
    }
}

// ---------- menus ----------

pub enum Line<T> {
    Item { label: String, choice: T, enabled: bool, checked: bool },
    Separator,
}

impl<T> Line<T> {
    pub fn item(label: &str, choice: T, enabled: bool) -> Line<T> {
        Line::Item { label: label.to_string(), choice, enabled, checked: false }
    }
}

/// Dark or light menus. Windows has no public call for this: uxtheme's ordinals 135 and 136 are
/// what Explorer and others use (Windows 10 1903 and newer).
fn set_menu_theme(dark: bool) {
    unsafe {
        let Ok(uxtheme) = LoadLibraryExW(w!("uxtheme.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) else { return };
        let ordinal = |n: usize| GetProcAddress(uxtheme, PCSTR(n as *const u8));
        if let Some(set) = ordinal(135) {
            let set: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(set);
            set(if dark { 2 } else { 3 }); // force dark, force light
        }
        if let Some(flush) = ordinal(136) {
            let flush: unsafe extern "system" fn() = std::mem::transmute(flush);
            flush();
        }
    }
}

/// A popup menu at the mouse. Blocks until it closes.
pub fn menu<T: Clone>(owner: HWND, dark: bool, lines: Vec<Line<T>>) -> Option<T> {
    set_menu_theme(dark);
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        let mut choices = Vec::new();
        for line in lines {
            match line {
                Line::Separator => {
                    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
                }
                Line::Item { label, choice, enabled, checked } => {
                    let mut flags = MF_STRING;
                    if !enabled {
                        flags |= MF_GRAYED;
                    }
                    if checked {
                        flags |= MF_CHECKED;
                    }
                    choices.push(choice);
                    // "&" would underline the next letter
                    let label = wide(&label.replace('&', "&&"));
                    let _ = AppendMenuW(menu, flags, choices.len(), PCWSTR(label.as_ptr()));
                }
            }
        }
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        let _ = SetForegroundWindow(owner); // or a tray menu doesn't close on an outside click
        let id = TrackPopupMenuEx(menu, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, at.x, at.y, owner, None).0 as usize;
        let _ = PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        choices.get(id.checked_sub(1)?).cloned()
    }
}

// ---------- overlays ----------

/// Puts the surface on screen at `at` in a layered window, above everything, without taking focus.
pub fn present(hwnd: HWND, surface: &Surface, at: POINT) {
    let size = SIZE { cx: surface.w, cy: surface.h };
    let from = POINT::default();
    let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
    unsafe {
        let _ = UpdateLayeredWindow(hwnd, None, Some(&at), Some(&size), Some(surface.dc), Some(&from), COLORREF(0), Some(&blend), ULW_ALPHA);
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
}

thread_local!(static TIP: Cell<isize> = const { Cell::new(0) });

pub fn tooltip(hwnd: HWND, theme: Theme, content: &str, scale: f32) {
    let (w, h) = popups::tip_size(content);
    let Some(surface) = Surface::new((w * scale) as i32 + 1, (h * scale) as i32 + 1) else { return };
    surface.begin(scale, 0);
    popups::tooltip(&mut Canvas::new(&surface, theme, None, 0), content);
    surface.end();
    let (area, _) = cursor_monitor();
    let mut at = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut at);
    }
    at.x = at.x.min(area.right - surface.w).max(area.left);
    let below = at.y + (20.0 * scale) as i32;
    at.y = if below + surface.h > area.bottom { at.y - surface.h - 4 } else { below };
    present(hwnd, &surface, at);
    TIP.set(hwnd.0 as isize);
}

pub fn tooltip_shown() -> bool {
    TIP.get() != 0
}

pub fn hide_tooltip() {
    let hwnd = TIP.replace(0);
    if hwnd != 0 {
        unsafe {
            let _ = ShowWindow(HWND(hwnd as _), SW_HIDE);
        }
    }
}
