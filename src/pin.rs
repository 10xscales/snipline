//! Pin a snip on top of everything: drag to move, scroll to zoom, double-click or Esc to close.
use crate::gfx::{self, Paint};
use crate::output::{self, Image};
use crate::util::*;
use std::sync::Arc;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

struct Pin {
    img: Arc<Image>,
    rt: Option<ID2D1HwndRenderTarget>,
    bmp: Option<ID2D1Bitmap>,
    zoom: f32,
}

pub fn open(img: Arc<Image>, origin: Option<POINT>) {
    use std::sync::Once;
    static REG: Once = Once::new();
    REG.call_once(|| register_class(w!("SniplinePin"), Some(proc), IDC_SIZEALL));
    let (w, h) = (img.w as i32, img.h as i32);
    let pos = origin.unwrap_or_else(|| {
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
        }
        POINT { x: p.x - w / 2, y: p.y - h / 2 }
    });
    let st = Box::new(Pin { img, rt: None, bmp: None, zoom: 1.0 });
    unsafe {
        if let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("SniplinePin"),
            w!("Pinned snip"),
            WS_POPUP,
            pos.x,
            pos.y,
            w.max(24),
            h.max(24),
            None,
            None,
            Some(hinstance()),
            Some(Box::into_raw(st) as *const _),
        ) {
            dwm_set(hwnd, windows::Win32::Graphics::Dwm::DWMWA_WINDOW_CORNER_PREFERENCE, windows::Win32::Graphics::Dwm::DWMWCP_ROUNDSMALL);
            dwm_set(hwnd, windows::Win32::Graphics::Dwm::DWMWA_BORDER_COLOR, colorref(ACCENT));
            let _ = ShowWindow(hwnd, SW_SHOW);
            force_foreground(hwnd);
        }
    }
}

fn paint(hwnd: HWND, st: &mut Pin) {
    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut rc);
    }
    if st.rt.is_none() {
        st.rt = gfx::hwnd_target(hwnd, rc.right as u32, rc.bottom as u32, 96.0).ok();
        st.bmp = None;
    }
    let Some(rt) = st.rt.clone() else { return };
    if st.bmp.is_none() {
        st.bmp = gfx::bitmap(&rt, st.img.w, st.img.h, &st.img.px, false).ok();
    }
    let p = Paint::new(&rt);
    unsafe { rt.BeginDraw() };
    p.clear(WINDOW);
    if let Some(bmp) = &st.bmp {
        gfx::draw_hq(&rt, bmp, rf(0.0, 0.0, rc.right as f32, rc.bottom as f32), None, 1.0);
    }
    if unsafe { rt.EndDraw(None, None) }.is_err() {
        st.rt = None;
    }
}

fn set_zoom(hwnd: HWND, st: &mut Pin, z: f32) {
    st.zoom = z.clamp(0.1, 4.0);
    let mut r = RECT::default();
    unsafe {
        let _ = GetWindowRect(hwnd, &mut r);
        let (cx, cy) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
        let w = ((st.img.w as f32 * st.zoom) as i32).max(24);
        let h = ((st.img.h as f32 * st.zoom) as i32).max(24);
        let _ = SetWindowPos(hwnd, None, cx - w / 2, cy - h / 2, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        attach_state(hwnd, lp);
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let Some(st) = state::<Pin>(hwnd) else { return DefWindowProcW(hwnd, msg, wp, lp) };
    match msg {
        WM_NCHITTEST => LRESULT(HTCAPTION as isize),
        WM_NCLBUTTONDBLCLK => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_KEYDOWN if VIRTUAL_KEY(wp.0 as u16) == VK_ESCAPE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_KEYDOWN if wp.0 as u8 == b'C' && GetKeyState(VK_CONTROL.0 as i32) < 0 => {
            output::copy_image(st.img.clone());
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp.0 >> 16) & 0xFFFF) as i16 as f32 / 120.0;
            set_zoom(hwnd, st, st.zoom * 1.1f32.powf(delta));
            LRESULT(0)
        }
        WM_NCRBUTTONUP => {
            if let Ok(m) = CreatePopupMenu() {
                let _ = AppendMenuW(m, MF_STRING, 1, w!("Copy\tCtrl+C"));
                let _ = AppendMenuW(m, MF_STRING, 2, w!("Edit"));
                let _ = AppendMenuW(m, MF_STRING, 3, w!("Actual size"));
                let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
                let _ = AppendMenuW(m, MF_STRING, 4, w!("Close\tEsc"));
                let (x, y) = lparam_xy(lp);
                let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, x, y, None, hwnd, None);
                let _ = DestroyMenu(m);
                match cmd.0 {
                    1 => {
                        output::copy_image(st.img.clone());
                    }
                    2 => {
                        let img = st.img.clone();
                        let _ = DestroyWindow(hwnd);
                        crate::editor::open(img, None);
                    }
                    3 => set_zoom(hwnd, st, 1.0),
                    4 => {
                        let _ = DestroyWindow(hwnd);
                    }
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_SIZE => {
            if let Some(rt) = &st.rt {
                let (x, y) = lparam_xy(lp);
                let _ = rt.Resize(&D2D_SIZE_U { width: x.max(1) as u32, height: y.max(1) as u32 });
            }
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            paint(hwnd, st);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_DPICHANGED => LRESULT(0),
        WM_NCDESTROY => {
            detach_state::<Pin>(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
