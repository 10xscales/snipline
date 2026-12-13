//! Screen grab of the whole virtual desktop into a reusable DIB (no per-capture allocation),
//! plus monitor and top-level window rectangles for hover detection.
use windows::core::BOOL;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub struct Screen {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
}

impl Screen {
    pub fn pixels(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.bits, (self.w * self.h * 4) as usize) }
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

pub fn virtual_rect() -> (i32, i32, i32, i32) {
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

/// Copy the current desktop into `cache`, reallocating only when the layout changes.
pub fn grab(cache: &mut Option<Screen>) -> bool {
    let (x, y, w, h) = virtual_rect();
    unsafe {
        let screen_dc = GetDC(None);
        if cache.as_ref().map(|s| s.w != w || s.h != h).unwrap_or(true) {
            *cache = None;
            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let Ok(bmp) = CreateDIBSection(Some(screen_dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                ReleaseDC(None, screen_dc);
                return false;
            };
            let dc = CreateCompatibleDC(Some(screen_dc));
            let old = SelectObject(dc, bmp.into());
            *cache = Some(Screen { x, y, w, h, dc, bmp, old, bits: bits as *mut u8 });
        }
        let s = cache.as_mut().unwrap();
        s.x = x;
        s.y = y;
        let ok = BitBlt(s.dc, 0, 0, w, h, Some(screen_dc), x, y, SRCCOPY).is_ok();
        let _ = GdiFlush();
        ReleaseDC(None, screen_dc);
        ok
    }
}

#[derive(Clone, Copy)]
pub struct Monitor {
    pub rect: RECT,
    pub work: RECT,
    pub scale: f32,
}

pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn cb(m: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        let list = &mut *(lp.0 as *mut Vec<Monitor>);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(m, &mut mi).as_bool() {
            let (mut dx, mut dy) = (96u32, 96u32);
            let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            list.push(Monitor { rect: mi.rcMonitor, work: mi.rcWork, scale: dx as f32 / 96.0 });
        }
        BOOL(1)
    }
    let mut list: Vec<Monitor> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut list as *mut _ as isize));
    }
    list
}

pub fn monitor_at(list: &[Monitor], x: i32, y: i32) -> Monitor {
    list.iter()
        .copied()
        .find(|m| x >= m.rect.left && x < m.rect.right && y >= m.rect.top && y < m.rect.bottom)
        .or_else(|| list.first().copied())
        .unwrap_or(Monitor { rect: RECT { left: 0, top: 0, right: 1920, bottom: 1080 }, work: RECT { left: 0, top: 0, right: 1920, bottom: 1040 }, scale: 1.0 })
}

/// Visible top-level windows in z-order (topmost first), using the visible frame bounds.
pub fn windows(skip: HWND) -> Vec<RECT> {
    struct Ctx {
        skip: HWND,
        list: Vec<RECT>,
    }
    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
        let ctx = &mut *(lp.0 as *mut Ctx);
        if hwnd == ctx.skip || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return BOOL(1);
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4);
        if cloaked != 0 {
            return BOOL(1);
        }
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TRANSPARENT.0 != 0 {
            return BOOL(1);
        }
        let mut r = RECT::default();
        if DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32).is_err() {
            let _ = GetWindowRect(hwnd, &mut r);
        }
        if r.right - r.left > 8 && r.bottom - r.top > 8 {
            ctx.list.push(r);
        }
        BOOL(1)
    }
    let mut ctx = Ctx { skip, list: Vec::new() };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut _ as isize));
    }
    ctx.list
}
