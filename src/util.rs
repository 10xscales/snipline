//! Small shared helpers: strings, window classes, DWM styling, paths, cross-thread tasks.
use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, Ordering};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const WM_APP_TRIGGER: u32 = WM_APP + 1;
pub const WM_APP_SHOW_HOME: u32 = WM_APP + 2;
pub const WM_APP_TASK: u32 = WM_APP + 4;
pub const WM_APP_QUIT: u32 = WM_APP + 5;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

// Brand palette, "Ice chrome" (brand/official-pack/snipline/tokens.json).
pub const WINDOW: u32 = 0x0E1012;
pub const SIDEBAR: u32 = 0x181B1E;
pub const RAISED: u32 = 0x22262A;
pub const LINE: u32 = 0x32373C;
pub const TEXT: u32 = 0xEEEAE1;
pub const MUTED: u32 = 0xA8ABAE;
pub const ACCENT: u32 = 0xCFE6F2;
pub const ACCENT_HOVER: u32 = 0xE6F4FB;
pub const ACCENT_PRESSED: u32 = 0xB8D4E3;
pub const ON_ACCENT: u32 = 0x0B1B26;
pub const C_SUCCESS: u32 = 0x7FB685;
pub const C_ERROR: u32 = 0xF26D6D;

static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);

pub fn set_main(hwnd: HWND) {
    MAIN_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
}
pub fn main_hwnd() -> HWND {
    HWND(MAIN_HWND.load(Ordering::SeqCst) as *mut _)
}

/// Run a closure on the UI thread (from any thread).
pub fn post_task(f: impl FnOnce() + Send + 'static) {
    let boxed: Box<Box<dyn FnOnce() + Send>> = Box::new(Box::new(f));
    let raw = Box::into_raw(boxed);
    unsafe {
        if PostMessageW(Some(main_hwnd()), WM_APP_TASK, WPARAM(0), LPARAM(raw as isize)).is_err() {
            drop(Box::from_raw(raw));
        }
    }
}
pub unsafe fn run_task(lp: LPARAM) {
    let f: Box<Box<dyn FnOnce() + Send>> = Box::from_raw(lp.0 as *mut Box<dyn FnOnce() + Send>);
    f();
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
pub fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

pub fn hinstance() -> HINSTANCE {
    unsafe { GetModuleHandleW(None).map(|m| m.into()).unwrap_or_default() }
}

pub fn app_icon() -> HICON {
    unsafe { LoadIconW(Some(hinstance()), PCWSTR(1 as *const u16)).unwrap_or_default() }
}

pub fn register_class(name: PCWSTR, proc: WNDPROC, cursor: PCWSTR) {
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: proc,
            hInstance: hinstance(),
            hCursor: LoadCursorW(None, cursor).unwrap_or_default(),
            hIcon: app_icon(),
            hIconSm: app_icon(),
            lpszClassName: name,
            ..Default::default()
        };
        RegisterClassExW(&wc);
    }
}

/// Per-window state stored in GWLP_USERDATA.
pub unsafe fn state<'a, T>(hwnd: HWND) -> Option<&'a mut T> {
    (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut T).as_mut()
}
pub unsafe fn attach_state(hwnd: HWND, lp: LPARAM) {
    let cs = &*(lp.0 as *const CREATESTRUCTW);
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
}
pub unsafe fn detach_state<T>(hwnd: HWND) {
    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut T;
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
    if !p.is_null() {
        drop(Box::from_raw(p));
    }
}

pub fn dwm_set<T>(hwnd: HWND, attr: DWMWINDOWATTRIBUTE, v: T) {
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, attr, &v as *const T as *const _, std::mem::size_of::<T>() as u32);
    }
}
pub fn colorref(rgb: u32) -> u32 {
    ((rgb & 0xFF) << 16) | (rgb & 0xFF00) | ((rgb >> 16) & 0xFF)
}
/// Dark Windows 11 frame whose caption blends into the window body.
pub fn style_frame(hwnd: HWND, caption: u32) {
    dwm_set(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, BOOL(1));
    dwm_set(hwnd, DWMWA_CAPTION_COLOR, colorref(caption));
    dwm_set(hwnd, DWMWA_BORDER_COLOR, colorref(LINE));
    dwm_set(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND);
}
pub fn cloak(hwnd: HWND, on: bool) {
    dwm_set(hwnd, DWMWA_CLOAK, BOOL(on as i32));
}

pub fn dpi_scale(hwnd: HWND) -> f32 {
    let d = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd) };
    if d == 0 { 1.0 } else { d as f32 / 96.0 }
}

pub fn lparam_xy(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32)
}

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Pt {
    pub x: f32,
    pub y: f32,
}
pub fn pt(x: f32, y: f32) -> Pt {
    Pt { x, y }
}
pub fn rf(l: f32, t: f32, r: f32, b: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: l, top: t, right: r, bottom: b }
}
pub fn rwh(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    rf(x, y, x + w, y + h)
}
pub fn inside(r: &D2D_RECT_F, x: f32, y: f32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}
pub fn norm(a: Pt, b: Pt) -> D2D_RECT_F {
    rf(a.x.min(b.x), a.y.min(b.y), a.x.max(b.x), a.y.max(b.y))
}
pub fn inflate(r: D2D_RECT_F, d: f32) -> D2D_RECT_F {
    rf(r.left - d, r.top - d, r.right + d, r.bottom + d)
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let dir = base.join("Solvenex").join("Snipline");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Append one line to timing.log (kept under 64 KB).
pub fn log_line(msg: &str) {
    use std::io::Write;
    let path = data_dir().join("timing.log");
    if std::fs::metadata(&path).map(|m| m.len() > 64 * 1024).unwrap_or(false) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{msg}");
    }
}

/// Bring a window to the front even when another app owns the foreground.
pub fn force_foreground(hwnd: HWND) {
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    unsafe {
        if SetForegroundWindow(hwnd).as_bool() {
            return;
        }
        let fg = GetForegroundWindow();
        let fg_thread = GetWindowThreadProcessId(fg, None);
        let me = GetCurrentThreadId();
        if fg_thread != 0 && fg_thread != me {
            let _ = AttachThreadInput(me, fg_thread, true);
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            let _ = AttachThreadInput(me, fg_thread, false);
        }
        let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(hwnd));
    }
}

pub fn open_path(path: &str) {
    unsafe {
        windows::Win32::UI::Shell::ShellExecuteW(None, w!("open"), &HSTRING::from(path), None, None, SW_SHOWNORMAL);
    }
}
