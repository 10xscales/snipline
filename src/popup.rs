//! The card that appears after a snip (thumbnail, Edit / Pin / Folder), and short status messages.
use crate::gfx;
use crate::icons::icon;
use crate::output::Image;
use crate::ui::{self, Kind, Surface};
use crate::util::*;
use std::cell::Cell;
use std::path::PathBuf;
use std::sync::Arc;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;

const W: f32 = 344.0;
const PAD: f32 = 12.0;
const ID_EDIT: u32 = 1;
const ID_PIN: u32 = 2;
const ID_FOLDER: u32 = 3;
const ID_CLOSE: u32 = 4;
const ID_THUMB: u32 = 5;
const TIMER_HIDE: usize = 1;

enum Content {
    Capture { img: Arc<Image>, path: Option<PathBuf>, copied: bool, origin: POINT },
    Message { title: String, body: String },
}

struct Popup {
    s: Surface,
    content: Content,
    thumb: Option<ID2D1Bitmap>,
}

thread_local! {
    static HWND_CELL: Cell<isize> = const { Cell::new(0) };
}

fn thumb_h(img: &Image) -> f32 {
    ((W - PAD * 2.0) * img.h as f32 / img.w as f32).clamp(64.0, 184.0)
}

fn height(c: &Content) -> f32 {
    match c {
        Content::Capture { img, .. } => PAD + thumb_h(img) + 12.0 + 40.0 + 10.0 + 34.0 + PAD,
        Content::Message { body, .. } => if body.is_empty() { 52.0 } else { 70.0 },
    }
}

fn window() -> HWND {
    let h = HWND(HWND_CELL.with(|c| c.get()) as *mut _);
    if !h.is_invalid() {
        return h;
    }
    register_class(w!("SniplinePopup"), Some(proc), IDC_ARROW);
    let st = Box::new(Popup { s: Surface::new(), content: Content::Message { title: String::new(), body: String::new() }, thumb: None });
    unsafe {
        let h = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("SniplinePopup"),
            w!("Snipline"),
            WS_POPUP,
            0,
            0,
            10,
            10,
            None,
            None,
            Some(hinstance()),
            Some(Box::into_raw(st) as *const _),
        )
        .unwrap_or_default();
        if let Some(p) = state::<Popup>(h) {
            p.s.hwnd = h;
        }
        dwm_set(h, windows::Win32::Graphics::Dwm::DWMWA_WINDOW_CORNER_PREFERENCE, windows::Win32::Graphics::Dwm::DWMWCP_ROUND);
        dwm_set(h, windows::Win32::Graphics::Dwm::DWMWA_BORDER_COLOR, colorref(LINE));
        dwm_set(h, windows::Win32::Graphics::Dwm::DWMWA_USE_IMMERSIVE_DARK_MODE, BOOL(1));
        HWND_CELL.with(|c| c.set(h.0 as isize));
        h
    }
}

fn present(content: Content, ms: u32) {
    let h = window();
    unsafe {
        let Some(st) = state::<Popup>(h) else { return };
        let mut cp = POINT::default();
        let _ = GetCursorPos(&mut cp);
        let m = crate::capture::monitor_at(&crate::capture::monitors(), cp.x, cp.y);
        let s = m.scale;
        let (w, ht) = ((W * s) as i32, (height(&content) * s) as i32);
        let margin = (16.0 * s) as i32;
        st.content = content;
        st.thumb = None;
        st.s.hover = 0;
        let _ = SetWindowPos(h, Some(HWND_TOPMOST), m.work.right - w - margin, m.work.bottom - ht - margin, w, ht, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        st.s.resize();
        let _ = InvalidateRect(Some(h), None, false);
        let _ = UpdateWindow(h);
        SetTimer(Some(h), TIMER_HIDE, ms, None);
    }
}

pub fn is_visible() -> bool {
    let h = HWND(HWND_CELL.with(|c| c.get()) as *mut _);
    !h.is_invalid() && unsafe { IsWindowVisible(h).as_bool() }
}

pub fn show_capture(img: Arc<Image>, path: Option<PathBuf>, copied: bool, origin: POINT) {
    present(Content::Capture { img, path, copied, origin }, 6000);
}

pub fn message(title: &str, body: &str) {
    present(Content::Message { title: title.into(), body: body.into() }, if body.is_empty() { 8000 } else { 3500 });
}

fn hide(h: HWND) {
    unsafe {
        let _ = KillTimer(Some(h), TIMER_HIDE);
        let _ = ShowWindow(h, SW_HIDE);
        if let Some(st) = state::<Popup>(h) {
            st.thumb = None;
            st.s.drop_target();
            // Release the image while hidden.
            st.content = Content::Message { title: String::new(), body: String::new() };
        }
    }
}

fn paint(st: &mut Popup) {
    let Some(p) = st.s.begin() else { return };
    let (w, h) = st.s.size();
    p.clear(SIDEBAR);
    match &st.content {
        Content::Message { title, body } => {
            icon(&p, "check", 26.0, h / 2.0, 20.0, ACCENT, 1.0);
            if body.is_empty() {
                p.text(title, rf(48.0, 0.0, w - 12.0, h), 14.0, 600, 0, TEXT, 1.0);
            } else {
                p.text(title, rf(48.0, 12.0, w - 12.0, 36.0), 14.0, 600, 0, TEXT, 1.0);
                p.text(body, rf(48.0, 34.0, w - 12.0, 58.0), 12.5, 400, 0, MUTED, 1.0);
            }
        }
        Content::Capture { img, path, copied, .. } => {
            let th = thumb_h(img);
            let area = rwh(PAD, PAD, w - PAD * 2.0, th);
            p.rfill(area, 8.0, WINDOW, 1.0);
            if st.thumb.is_none() {
                st.thumb = gfx::bitmap(&p.rt, img.w, img.h, &img.px, false).ok();
            }
            if let Some(bmp) = &st.thumb {
                let k = ((area.right - area.left) / img.w as f32).min(th / img.h as f32);
                let (dw, dh) = (img.w as f32 * k, img.h as f32 * k);
                let dst = rwh((area.left + area.right - dw) / 2.0, area.top + (th - dh) / 2.0, dw, dh);
                gfx::draw_hq(&p.rt, bmp, dst, None, 1.0);
            }
            if st.s.hover == ID_THUMB {
                p.rstroke(area, 8.0, ACCENT, 1.0, 1.5);
            }
            st.s.add(area, ID_THUMB);
            let close = rwh(area.right - 32.0, area.top + 6.0, 26.0, 26.0);
            p.ellipse_fill(pt((close.left + close.right) / 2.0, (close.top + close.bottom) / 2.0), 13.0, 13.0, if st.s.hover == ID_CLOSE { RAISED } else { SIDEBAR }, 0.92);
            icon(&p, "close", (close.left + close.right) / 2.0, (close.top + close.bottom) / 2.0, 14.0, TEXT, 1.0);
            st.s.add(close, ID_CLOSE);
            let y = area.bottom + 12.0;
            let title = match (copied, path.is_some()) {
                (true, true) => "Copied and saved",
                (true, false) => "Copied to clipboard",
                (false, true) => "Snip saved",
                _ => "Snip ready",
            };
            p.text(title, rf(PAD + 2.0, y, w - PAD, y + 20.0), 14.0, 600, 0, TEXT, 1.0);
            let sub = match path {
                Some(pth) => format!("{} × {}  ·  {}", img.w, img.h, pth.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()),
                None => format!("{} × {}", img.w, img.h),
            };
            p.text(&sub, rf(PAD + 2.0, y + 20.0, w - PAD, y + 40.0), 12.0, 400, 0, MUTED, 1.0);
            let by = y + 50.0;
            let bw = (w - PAD * 2.0 - 16.0) / 3.0;
            let has_path = path.is_some();
            let buttons = [(ID_EDIT, "Edit", "edit", Kind::Primary), (ID_PIN, "Pin", "pin", Kind::Secondary), (ID_FOLDER, "Folder", "folder", Kind::Secondary)];
            for (i, (id, label, ic, kind)) in buttons.iter().enumerate() {
                if *id == ID_FOLDER && !has_path {
                    continue;
                }
                let r = rwh(PAD + i as f32 * (bw + 8.0), by, bw, 34.0);
                ui::button(&p, &mut st.s, *id, r, label, Some(ic), *kind);
            }
        }
    }
    st.s.end(p);
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        attach_state(hwnd, lp);
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let Some(st) = state::<Popup>(hwnd) else { return DefWindowProcW(hwnd, msg, wp, lp) };
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            paint(st);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let _ = KillTimer(Some(hwnd), TIMER_HIDE);
            if st.s.mouse_move(st.s.dip(lp)) {
                st.s.invalidate();
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            st.s.mouse_leave();
            st.s.invalidate();
            SetTimer(Some(hwnd), TIMER_HIDE, 2500, None);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            st.s.pressed = st.s.hit(st.s.dip(lp));
            st.s.invalidate();
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let id = st.s.hit(st.s.dip(lp));
            let pressed = std::mem::take(&mut st.s.pressed);
            if id != pressed {
                st.s.invalidate();
                return LRESULT(0);
            }
            if let Content::Capture { img, path, origin, .. } = &st.content {
                let (img, path, origin) = (img.clone(), path.clone(), *origin);
                match id {
                    ID_EDIT | ID_THUMB => {
                        hide(hwnd);
                        crate::editor::open(img, path);
                    }
                    ID_PIN => {
                        hide(hwnd);
                        crate::pin::open(img, Some(origin));
                    }
                    ID_FOLDER => {
                        if let Some(p) = path {
                            let arg = format!("/select,\"{}\"", p.to_string_lossy());
                            windows::Win32::UI::Shell::ShellExecuteW(None, w!("open"), w!("explorer.exe"), &HSTRING::from(arg), None, SW_SHOWNORMAL);
                        }
                        hide(hwnd);
                    }
                    ID_CLOSE => hide(hwnd),
                    _ => {}
                }
            } else {
                hide(hwnd);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            hide(hwnd);
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_SIZE => {
            st.s.resize();
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_NCDESTROY => {
            detach_state::<Popup>(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
