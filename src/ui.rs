//! Tiny immediate-mode UI on Direct2D: a Surface per window, buttons and toggles that record hit areas.
use crate::gfx::{self, Paint};
use crate::icons::icon;
use crate::util::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub struct Surface {
    pub hwnd: HWND,
    rt: Option<ID2D1HwndRenderTarget>,
    pub scale: f32,
    pub hits: Vec<(D2D_RECT_F, u32)>,
    pub hover: u32,
    pub pressed: u32,
    tracking: bool,
}

impl Surface {
    pub fn new() -> Surface {
        Surface { hwnd: HWND::default(), rt: None, scale: 1.0, hits: Vec::new(), hover: 0, pressed: 0, tracking: false }
    }

    pub fn size_px(&self) -> (u32, u32) {
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut rc);
        }
        ((rc.right - rc.left).max(1) as u32, (rc.bottom - rc.top).max(1) as u32)
    }
    pub fn size(&self) -> (f32, f32) {
        let (w, h) = self.size_px();
        (w as f32 / self.scale, h as f32 / self.scale)
    }

    pub fn rt(&mut self) -> Option<ID2D1RenderTarget> {
        let scale = dpi_scale(self.hwnd);
        if (scale - self.scale).abs() > 0.001 {
            self.scale = scale;
            self.rt = None;
        }
        if self.rt.is_none() {
            let (w, h) = self.size_px();
            self.rt = gfx::hwnd_target(self.hwnd, w, h, 96.0 * self.scale).ok();
        }
        self.rt.as_ref().map(|r| (**r).clone())
    }

    /// Start a frame; returns the painter. Pair with `end`.
    pub fn begin(&mut self) -> Option<Paint> {
        let rt = self.rt()?;
        self.hits.clear();
        unsafe {
            rt.BeginDraw();
            rt.SetTransform(&windows_numerics::Matrix3x2::identity());
        }
        Some(Paint::new(&rt))
    }

    pub fn end(&mut self, p: Paint) {
        unsafe {
            if let Err(e) = p.rt.EndDraw(None, None) {
                if e.code() == D2DERR_RECREATE_TARGET {
                    self.rt = None;
                }
            }
        }
    }

    /// Call from WM_SIZE.
    pub fn resize(&mut self) {
        if let Some(rt) = &self.rt {
            let (w, h) = self.size_px();
            if unsafe { rt.Resize(&D2D_SIZE_U { width: w, height: h }) }.is_err() {
                self.rt = None;
            }
        }
    }
    pub fn drop_target(&mut self) {
        self.rt = None;
    }

    pub fn dip(&self, lp: LPARAM) -> Pt {
        let (x, y) = lparam_xy(lp);
        pt(x as f32 / self.scale, y as f32 / self.scale)
    }

    pub fn hit(&self, p: Pt) -> u32 {
        self.hits.iter().rev().find(|(r, _)| inside(r, p.x, p.y)).map(|(_, id)| *id).unwrap_or(0)
    }

    pub fn add(&mut self, r: D2D_RECT_F, id: u32) {
        self.hits.push((r, id));
    }

    /// Update hover on WM_MOUSEMOVE; returns true when a repaint is needed.
    pub fn mouse_move(&mut self, p: Pt) -> bool {
        if !self.tracking {
            let mut tme = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: self.hwnd, dwHoverTime: 0 };
            unsafe {
                let _ = TrackMouseEvent(&mut tme);
            }
            self.tracking = true;
        }
        let h = self.hit(p);
        if h != self.hover {
            self.hover = h;
            return true;
        }
        false
    }
    pub fn mouse_leave(&mut self) -> bool {
        self.tracking = false;
        let changed = self.hover != 0;
        self.hover = 0;
        changed
    }

    pub fn invalidate(&self) {
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(self.hwnd), None, false);
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Primary,
    Secondary,
    Ghost,
}

pub fn button(p: &Paint, s: &mut Surface, id: u32, r: D2D_RECT_F, label: &str, ic: Option<&str>, kind: Kind) {
    let hover = s.hover == id;
    let pressed = s.pressed == id && hover;
    let (bg, fg, border) = match kind {
        Kind::Primary => (if pressed { ACCENT_PRESSED } else if hover { ACCENT_HOVER } else { ACCENT }, ON_ACCENT, 0),
        Kind::Secondary => (if pressed { SIDEBAR } else if hover { 0x2A2F33 } else { RAISED }, TEXT, LINE),
        Kind::Ghost => (if hover { RAISED } else { 0 }, TEXT, 0),
    };
    if kind != Kind::Ghost || hover {
        p.rfill(r, 8.0, bg, 1.0);
    }
    if border != 0 {
        p.rstroke(inflate(r, -0.5), 8.0, border, 1.0, 1.0);
    }
    let h = r.bottom - r.top;
    let size = if h >= 44.0 { 15.0 } else { 13.0 };
    match ic {
        Some(name) if !label.is_empty() => {
            let tw = gfx::text_width(label, size, 600, false);
            let total = 18.0 + 8.0 + tw;
            let x = (r.left + r.right) / 2.0 - total / 2.0;
            icon(p, name, x + 9.0, (r.top + r.bottom) / 2.0, 18.0, fg, 1.0);
            p.text(label, rf(x + 26.0, r.top, r.right, r.bottom), size, 600, 0, fg, 1.0);
        }
        Some(name) => icon(p, name, (r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0, 20.0, fg, 1.0),
        None => p.text(label, r, size, 600, 1, fg, 1.0),
    }
    s.add(r, id);
}

/// Windows 11 style switch, 40×20, right-aligned at (x_right, cy).
pub fn toggle(p: &Paint, s: &mut Surface, id: u32, x_right: f32, cy: f32, on: bool) {
    let r = rf(x_right - 40.0, cy - 10.0, x_right, cy + 10.0);
    let hover = s.hover == id;
    if on {
        p.rfill(r, 10.0, if hover { ACCENT_HOVER } else { ACCENT }, 1.0);
        p.ellipse_fill(pt(r.right - 10.0, cy), 6.0, 6.0, ON_ACCENT, 1.0);
    } else {
        p.rfill(r, 10.0, if hover { 0x2A2F33 } else { SIDEBAR }, 1.0);
        p.rstroke(inflate(r, -0.5), 10.0, MUTED, 1.0, 1.0);
        p.ellipse_fill(pt(r.left + 10.0, cy), 5.0, 5.0, MUTED, 1.0);
    }
}

pub fn keychip(p: &Paint, text: &str, right: f32, cy: f32, dark: bool) -> f32 {
    let w = gfx::text_width(text, 11.5, 400, true) + 14.0;
    let r = rf(right - w, cy - 11.0, right, cy + 11.0);
    p.rfill(r, 6.0, if dark { 0x0B1B26 } else { SIDEBAR }, if dark { 0.12 } else { 1.0 });
    p.rstroke(inflate(r, -0.5), 6.0, if dark { ON_ACCENT } else { LINE }, if dark { 0.25 } else { 1.0 }, 1.0);
    p.mono(text, r, 11.5, 1, if dark { ON_ACCENT } else { MUTED }, 1.0);
    w
}
