//! A notification-area (tray) icon for the tray agent: a hidden window with a message loop, `Shell_NotifyIconW`, a
//! popup menu, balloon notifications (shown as toasts on Windows 10 and 11), a single-instance mutex and the per-user
//! `Run` value that starts a program at sign-in. The caller drives everything through [`Tray::next_event`]; the
//! window procedure only queues events, so no caller code runs inside it.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::io;

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, REG_SZ, RRF_RT_REG_SZ,
};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::HiDpi::{GetDpiForSystem, GetSystemMetricsForDpi, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_ERROR, NIIF_INFO, NIIF_RESPECT_QUIET_TIME, NIIF_WARNING,
    NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIN_SELECT, NOTIFYICONDATAW, NOTIFYICON_VERSION_4,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIcon, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW,
    GetCursorPos, GetMessageW, PostMessageW, PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, SetForegroundWindow, SetTimer,
    TrackPopupMenu, TranslateMessage, HICON, MF_CHECKED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MSG, SM_CXSMICON, TPM_NONOTIFY,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_CONTEXTMENU, WM_DESTROY, WM_NULL, WM_TIMER, WNDCLASSEXW, WS_OVERLAPPED,
};

/// What [`Tray::next_event`] reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// The timer set with [`Tray::set_timer`] fired.
    Timer,
    /// The user clicked the icon or pressed the menu key on it; show the menu at this screen position.
    Menu { x: i32, y: i32 },
    /// Explorer restarted. The icon was added again already; the display scale may have changed.
    TaskbarCreated,
    /// The window was closed (sign-out, or the message loop ended).
    Quit,
}

/// One line of a popup menu. Ids must not be 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuEntry {
    Item { id: u32, label: String, enabled: bool, checked: bool },
    Separator,
}

/// The icon a balloon notification carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Info,
    Warning,
    Error,
}

const CALLBACK: u32 = WM_APP + 1;
const ICON_ID: u32 = 1;
const TIMER_ID: usize = 1;
/// `NIN_SELECT | NINF_KEY`: the icon was chosen with the keyboard.
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;

thread_local! {
    static EVENTS: RefCell<VecDeque<Event>> = const { RefCell::new(VecDeque::new()) };
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
    /// Set while a [`Tray`] destroys its own window, which must not end the thread's message loop.
    static DROPPING: Cell<bool> = const { Cell::new(false) };
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Copies `s` into a fixed, NUL-terminated buffer, cutting it short if needed (never inside a surrogate pair).
fn fill(dst: &mut [u16], s: &str) {
    let mut n = 0;
    for unit in s.encode_utf16() {
        if n + 1 >= dst.len() {
            break;
        }
        dst[n] = unit;
        n += 1;
    }
    if n > 0 && (0xD800..0xDC00).contains(&dst[n - 1]) {
        n -= 1;
    }
    dst[n] = 0;
}

fn push(e: Event) {
    EVENTS.with(|q| q.borrow_mut().push_back(e));
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        CALLBACK => {
            // NOTIFYICON_VERSION_4: the event is in the low word of lParam, the anchor point in wParam.
            let event = (lparam as usize & 0xFFFF) as u32;
            if matches!(event, WM_CONTEXTMENU | NIN_SELECT | NIN_KEYSELECT) {
                let x = i32::from((wparam & 0xFFFF) as u16 as i16);
                let y = i32::from(((wparam >> 16) & 0xFFFF) as u16 as i16);
                push(Event::Menu { x, y });
            }
            0
        }
        WM_TIMER => {
            push(Event::Timer);
            0
        }
        // Dropping a tray destroys its window too. Quitting then would end the next tray of this thread at once, such
        // as the one made after a failed first try.
        WM_DESTROY if DROPPING.with(Cell::get) => 0,
        WM_DESTROY => {
            push(Event::Quit);
            // SAFETY: called on the thread that owns the message loop.
            unsafe { PostQuitMessage(0) };
            0
        }
        _ if msg != 0 && msg == TASKBAR_CREATED.with(Cell::get) => {
            push(Event::TaskbarCreated);
            0
        }
        // SAFETY: the arguments are exactly those Windows passed to this window procedure.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// The notification-area icon and its hidden window. Create it, run [`Tray::next_event`] on the same thread.
#[derive(Debug)]
pub struct Tray {
    hwnd: HWND,
    icon: HICON,
    tip: String,
}

impl Tray {
    /// Creates the hidden window and adds an icon (`size` × `size` RGBA pixels) with tooltip `tip`.
    pub fn new(tip: &str, rgba: &[u8], size: u32) -> io::Result<Self> {
        let mut tray = Self::window(tip)?;
        tray.icon = make_icon(rgba, size)?;
        tray.add()?;
        Ok(tray)
    }

    /// Creates the hidden window, without an icon yet.
    fn window(tip: &str) -> io::Result<Self> {
        // SAFETY: no arguments besides a predefined context value; failure (already set) is harmless.
        unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let class = wide("DiskVanguardTray");
        // SAFETY: a null module name asks for this executable's handle.
        let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
        // SAFETY: WNDCLASSEXW is plain data; every field not set below may be zero.
        let mut wc: WNDCLASSEXW = unsafe { std::mem::zeroed() };
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(wndproc);
        wc.hInstance = instance;
        wc.lpszClassName = class.as_ptr();
        // SAFETY: `wc` is fully initialised and `class` outlives the call. A second registration fails harmlessly.
        unsafe { RegisterClassExW(&wc) };
        let title = wide("Disk Vanguard tray");
        // SAFETY: the class was registered above; the strings are NUL-terminated and outlive the call. A top-level
        // window that is never shown (not a message-only one) also receives the "TaskbarCreated" broadcast.
        let hwnd = unsafe {
            CreateWindowExW(0, class.as_ptr(), title.as_ptr(), WS_OVERLAPPED, 0, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(), instance, std::ptr::null())
        };
        if hwnd.is_null() {
            return Err(io::Error::last_os_error());
        }
        let msg = wide("TaskbarCreated");
        // SAFETY: `msg` is NUL-terminated.
        TASKBAR_CREATED.with(|c| c.set(unsafe { RegisterWindowMessageW(msg.as_ptr()) }));
        Ok(Self { hwnd, icon: std::ptr::null_mut(), tip: tip.to_string() })
    }

    fn data(&self) -> NOTIFYICONDATAW {
        // SAFETY: NOTIFYICONDATAW is plain data; zero is valid for every field.
        let mut d: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        d.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        d.hWnd = self.hwnd;
        d.uID = ICON_ID;
        d
    }

    fn shell(&self, message: u32, d: &NOTIFYICONDATAW) -> io::Result<()> {
        // SAFETY: `d` is a fully initialised NOTIFYICONDATAW with its size set.
        if unsafe { Shell_NotifyIconW(message, d) } == 0 { Err(io::Error::other("Shell_NotifyIconW failed")) } else { Ok(()) }
    }

    fn add(&self) -> io::Result<()> {
        let mut d = self.data();
        d.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        d.uCallbackMessage = CALLBACK;
        d.hIcon = self.icon;
        fill(&mut d.szTip, &self.tip);
        self.shell(NIM_ADD, &d)?;
        d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        self.shell(NIM_SETVERSION, &d)
    }

    /// The icon size the notification area uses at the current display scale (16 px at 100 %, 20 at 125 %, …).
    pub fn icon_size(&self) -> u32 {
        // SAFETY: plain queries without pointers.
        let px = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem()) };
        u32::try_from(px).unwrap_or(16).clamp(16, 64)
    }

    /// Replaces the icon with `size` × `size` RGBA pixels.
    pub fn set_icon(&mut self, rgba: &[u8], size: u32) -> io::Result<()> {
        let icon = make_icon(rgba, size)?;
        let mut d = self.data();
        d.uFlags = NIF_ICON;
        d.hIcon = icon;
        let r = self.shell(NIM_MODIFY, &d);
        let old = std::mem::replace(&mut self.icon, icon);
        // SAFETY: `old` was created by make_icon and is no longer used by the shell after NIM_MODIFY.
        unsafe { DestroyIcon(old) };
        r
    }

    /// Replaces the tooltip. Windows shows at most 127 characters.
    pub fn set_tip(&mut self, tip: &str) -> io::Result<()> {
        self.tip = tip.to_string();
        let mut d = self.data();
        d.uFlags = NIF_TIP | NIF_SHOWTIP;
        fill(&mut d.szTip, tip);
        self.shell(NIM_MODIFY, &d)
    }

    /// Shows a notification next to the icon (a toast on Windows 10 and 11). Title up to 63 characters, text up to 255.
    pub fn notify(&self, title: &str, text: &str, severity: Severity) -> io::Result<()> {
        let mut d = self.data();
        d.uFlags = NIF_INFO;
        fill(&mut d.szInfoTitle, title);
        fill(&mut d.szInfo, text);
        d.dwInfoFlags = NIIF_RESPECT_QUIET_TIME
            | match severity {
                Severity::Info => NIIF_INFO,
                Severity::Warning => NIIF_WARNING,
                Severity::Error => NIIF_ERROR,
            };
        self.shell(NIM_MODIFY, &d)
    }

    /// Sends [`Event::Timer`] every `ms` milliseconds.
    pub fn set_timer(&self, ms: u32) -> io::Result<()> {
        // SAFETY: `self.hwnd` is this thread's live window; no callback, so WM_TIMER is posted instead.
        if unsafe { SetTimer(self.hwnd, TIMER_ID, ms, None) } == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }

    /// Runs the message loop until something happens.
    pub fn next_event(&mut self) -> Event {
        loop {
            if let Some(e) = EVENTS.with(|q| q.borrow_mut().pop_front()) {
                if e == Event::TaskbarCreated {
                    let _ = self.add();
                }
                return e;
            }
            // SAFETY: MSG is plain data.
            let mut msg: MSG = unsafe { std::mem::zeroed() };
            // SAFETY: `msg` is a valid out-pointer; a null window means every message of this thread.
            let r = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
            if r == 0 || r == -1 {
                return Event::Quit;
            }
            // SAFETY: `msg` was just filled by GetMessageW.
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    /// Shows a popup menu at (`x`, `y`), or at the mouse pointer when both are 0, and returns the chosen id.
    pub fn popup_menu(&self, entries: &[MenuEntry], x: i32, y: i32) -> Option<u32> {
        let (mut x, mut y) = (x, y);
        if x == 0 && y == 0 {
            let mut p = POINT { x: 0, y: 0 };
            // SAFETY: `p` is a valid out-pointer.
            if unsafe { GetCursorPos(&mut p) } != 0 {
                (x, y) = (p.x, p.y);
            }
        }
        // SAFETY: no arguments.
        let menu = unsafe { CreatePopupMenu() };
        if menu.is_null() {
            return None;
        }
        for e in entries {
            match e {
                MenuEntry::Separator => {
                    // SAFETY: `menu` is live; a separator takes no text.
                    unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null()) };
                }
                MenuEntry::Item { id, label, enabled, checked } => {
                    let text = wide(label);
                    let flags = MF_STRING | if *enabled { 0 } else { MF_GRAYED } | if *checked { MF_CHECKED } else { 0 };
                    // SAFETY: `menu` is live and `text` is NUL-terminated; the menu copies it.
                    unsafe { AppendMenuW(menu, flags, *id as usize, text.as_ptr()) };
                }
            }
        }
        // SAFETY: `menu` and `self.hwnd` are live. The window must be in the foreground or the menu does not close
        // when the user clicks elsewhere; the WM_NULL afterwards is the documented companion of that workaround.
        let chosen = unsafe {
            SetForegroundWindow(self.hwnd);
            let c = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, x, y, 0, self.hwnd, std::ptr::null());
            PostMessageW(self.hwnd, WM_NULL, 0, 0);
            DestroyMenu(menu);
            c
        };
        u32::try_from(chosen).ok().filter(|&c| c != 0)
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        let d = self.data();
        DROPPING.with(|c| c.set(true));
        // SAFETY: removes the icon this object added, then frees the icon and window it created.
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &d);
            DestroyIcon(self.icon);
            DestroyWindow(self.hwnd);
        }
        DROPPING.with(|c| c.set(false));
    }
}

/// An icon from `size` × `size` RGBA pixels (top row first), alpha included.
fn make_icon(rgba: &[u8], size: u32) -> io::Result<HICON> {
    let px = (size as usize) * (size as usize);
    if size == 0 || size > 256 || rgba.len() != px * 4 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "icon buffer is not size × size RGBA"));
    }
    let bgra: Vec<u8> = rgba.as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
    // 1-bit AND mask, rows padded to 16 bits. All zero: the alpha channel of the colour bitmap decides.
    let mask = vec![0u8; size.div_ceil(16) as usize * 2 * size as usize];
    // SAFETY: `bgra` holds size × size 32-bit pixels and `mask` a 1-bit mask of the same dimensions, as CreateIcon
    // reads them; a null instance is allowed for icons not loaded from resources.
    let icon = unsafe { CreateIcon(std::ptr::null_mut(), size as i32, size as i32, 1, 32, mask.as_ptr(), bgra.as_ptr()) };
    if icon.is_null() { Err(io::Error::last_os_error()) } else { Ok(icon) }
}

/// Holds a named mutex for the life of the process, so only one copy runs per sign-in session.
#[derive(Debug)]
pub struct SingleInstance(HANDLE);

impl Drop for SingleInstance {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateMutexW and is closed once.
        unsafe { CloseHandle(self.0) };
    }
}

/// `None` when another process of this session already holds `name` (e.g. `Local\DiskVanguardTray`).
pub fn single_instance(name: &str) -> Option<SingleInstance> {
    let w = wide(name);
    // SAFETY: default security, not initially owned, NUL-terminated name.
    let h = unsafe { CreateMutexW(std::ptr::null(), 0, w.as_ptr()) };
    // SAFETY: reads this thread's last error, set by CreateMutexW.
    let exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if h.is_null() {
        // Could not create it at all; better to run than to refuse.
        return Some(SingleInstance(h));
    }
    if exists {
        // SAFETY: `h` is a handle this function opened.
        unsafe { CloseHandle(h) };
        return None;
    }
    Some(SingleInstance(h))
}

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

fn get_string(root: HKEY, key: &str, name: &str) -> Option<String> {
    let (k, n) = (wide(key), wide(name));
    let mut len = 0u32;
    // SAFETY: strings are NUL-terminated; a null data pointer asks only for the size in `len`.
    let r = unsafe { RegGetValueW(root, k.as_ptr(), n.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), std::ptr::null_mut(), &mut len) };
    if r != 0 {
        return None;
    }
    let mut buf = vec![0u16; (len as usize).div_ceil(2) + 1];
    let mut bytes = (buf.len() * 2) as u32;
    // SAFETY: `buf` has room for `bytes` bytes, which is what `bytes` tells the function.
    let r = unsafe { RegGetValueW(root, k.as_ptr(), n.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut bytes) };
    if r != 0 {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..end]))
}

/// The command a `Run` value starts at sign-in: the current user's (`all_users` false) or every user's (true).
pub fn run_value(all_users: bool, name: &str) -> Option<String> {
    get_string(if all_users { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER }, RUN_KEY, name)
}

/// Sets (`Some`) or removes (`None`) the current user's `Run` value `name`. Removing a missing value is not an error.
pub fn set_run_value(name: &str, command: Option<&str>) -> io::Result<()> {
    let (k, n) = (wide(RUN_KEY), wide(name));
    let r = match command {
        Some(c) => {
            let data = wide(c);
            // SAFETY: strings are NUL-terminated; `data` is a REG_SZ of exactly the byte length passed.
            unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr(), REG_SZ, data.as_ptr().cast(), (data.len() * 2) as u32) }
        }
        None => {
            // SAFETY: strings are NUL-terminated.
            let r = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr()) };
            // ERROR_FILE_NOT_FOUND: nothing to remove.
            if r == 2 { 0 } else { r }
        }
    };
    if r == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(r as i32)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_truncates_and_terminates() {
        let mut b = [0xFFFFu16; 4];
        fill(&mut b, "abcdef");
        assert_eq!(b, [97, 98, 99, 0]);
        // An emoji is a surrogate pair; it is never cut in half.
        let mut b = [0xFFFFu16; 3];
        fill(&mut b, "a😀");
        assert_eq!(b[..2], [97, 0]);
    }

    /// Uses hidden windows only; no icon is added to the notification area.
    #[test]
    fn a_failed_try_does_not_quit_the_next_tray() {
        // The window exists by the time the bad icon buffer fails, as when the taskbar is not ready.
        assert!(Tray::new("test", &[0; 15], 2).is_err());
        let mut tray = Tray::window("test").unwrap();
        tray.set_timer(10).unwrap();
        assert_eq!(tray.next_event(), Event::Timer);
        // Closing the window from outside still quits.
        // SAFETY: posts a message without pointers to this thread's live window.
        unsafe { PostMessageW(tray.hwnd, windows_sys::Win32::UI::WindowsAndMessaging::WM_CLOSE, 0, 0) };
        assert!((0..100).any(|_| tray.next_event() == Event::Quit));
    }

    #[test]
    fn icon_rejects_bad_buffers() {
        assert!(make_icon(&[0; 15], 2).is_err());
        let h = make_icon(&[200; 16 * 16 * 4], 16).unwrap();
        // SAFETY: `h` was just created and is not used afterwards.
        unsafe { DestroyIcon(h) };
    }

    #[test]
    fn reads_a_missing_run_value_as_none() {
        assert_eq!(run_value(false, "Disk Vanguard test value that does not exist"), None);
    }
}
