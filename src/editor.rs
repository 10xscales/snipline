//! Native Direct2D editor: draw, mark up, redact, crop, read text, pin, copy and save.
use crate::gfx::{self, Paint};
use crate::icons::icon;
use crate::output::{self, Image};
use crate::settings;
use crate::ui::Surface;
use crate::util::*;
use std::path::PathBuf;
use std::sync::Arc;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows_numerics::Matrix3x2;

const TOP: f32 = 52.0;
const BOTTOM: f32 = 30.0;
const BTN: f32 = 36.0;

#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Select,
    Pen,
    Marker,
    Arrow,
    Line,
    Rect,
    Ellipse,
    Text,
    Step,
    Pixel,
    Redact,
    Eraser,
    Crop,
}

const TOOLS: [(Tool, &str, &str, char); 13] = [
    (Tool::Select, "select", "Select and move", 'V'),
    (Tool::Pen, "pen", "Pen", 'P'),
    (Tool::Marker, "marker", "Highlighter", 'H'),
    (Tool::Arrow, "arrow", "Arrow", 'A'),
    (Tool::Line, "line", "Line", 'L'),
    (Tool::Rect, "square", "Rectangle", 'R'),
    (Tool::Ellipse, "circle", "Ellipse", 'O'),
    (Tool::Text, "text", "Text", 'T'),
    (Tool::Step, "step", "Numbered step", 'N'),
    (Tool::Pixel, "pixel", "Pixelate", 'B'),
    (Tool::Redact, "redact", "Black-out redaction", 'X'),
    (Tool::Eraser, "eraser", "Eraser", 'E'),
    (Tool::Crop, "crop", "Crop", 'C'),
];

const COLORS: [u32; 8] = [0xF26D6D, 0xE0A458, 0xFFD54A, 0x7FB685, 0x4AA3FF, 0xCFE6F2, 0xFFFFFF, 0x0B1B26];
const SIZES: [f32; 3] = [3.0, 6.0, 11.0];

// Action ids (tools use 100 + index).
const A_PALETTE: u32 = 1;
const A_UNDO: u32 = 2;
const A_REDO: u32 = 3;
const A_FIT: u32 = 4;
const A_OCR: u32 = 5;
const A_PIN: u32 = 6;
const A_COPY: u32 = 7;
const A_SAVE: u32 = 8;
const A_SAVEAS: u32 = 9;
const A_COLOR: u32 = 200;
const A_SIZE: u32 = 220;
const A_TOOL: u32 = 100;

#[derive(Clone)]
enum Shape {
    Free(Vec<Pt>),
    Arrow(Pt, Pt),
    Line(Pt, Pt),
    Rect(Pt, Pt),
    Ellipse(Pt, Pt),
    Text(Pt, String),
    Step(Pt, u32),
    Pixel(Pt, Pt),
    Redact(Pt, Pt),
}

#[derive(Clone)]
struct Ann {
    shape: Shape,
    color: u32,
    width: f32,
    marker: bool,
}

#[derive(Clone)]
struct Snap {
    anns: Vec<Ann>,
    crop: D2D_RECT_F,
}

enum Drag {
    None,
    Draw(Ann, Pt),
    Move { idx: usize, last: Pt },
    Erase,
    Crop { handle: u8, start: D2D_RECT_F, from: Pt },
    Pan(Pt),
}

struct Editor {
    s: Surface,
    img: Arc<Image>,
    path: Option<PathBuf>,
    bmp: Option<ID2D1Bitmap>,
    pix: Option<ID2D1Bitmap>,
    pix_px: Option<Vec<u8>>,
    anns: Vec<Ann>,
    undo: Vec<Snap>,
    redo: Vec<Snap>,
    crop: D2D_RECT_F,
    tool: Tool,
    color: u32,
    size: usize,
    palette: bool,
    zoom: f32,
    pan: Pt,
    fit: bool,
    drag: Drag,
    editing: Option<usize>,
    selected: Option<usize>,
    status: String,
    status_at: std::time::Instant,
    mouse: Pt,
    space: bool,
    dirty: bool,
}

pub fn open(img: Arc<Image>, path: Option<PathBuf>) {
    use std::sync::Once;
    static REG: Once = Once::new();
    REG.call_once(|| register_class(w!("SniplineEditor"), Some(proc), IDC_ARROW));
    let (color, size) = settings::get(|s| (s.pen_color, s.pen_size as usize));
    let crop = rf(0.0, 0.0, img.w as f32, img.h as f32);
    let (iw, ih) = (img.w as f32, img.h as f32);
    let title = format!("Snipline — {}", path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "Snip".into()));
    let st = Box::new(Editor {
        s: Surface::new(),
        img,
        path,
        bmp: None,
        pix: None,
        pix_px: None,
        anns: Vec::new(),
        undo: Vec::new(),
        redo: Vec::new(),
        crop,
        tool: Tool::Pen,
        color,
        size: size.min(2),
        palette: false,
        zoom: 1.0,
        pan: Pt::default(),
        fit: true,
        drag: Drag::None,
        editing: None,
        selected: None,
        status: String::new(),
        status_at: std::time::Instant::now(),
        mouse: Pt::default(),
        space: false,
        dirty: false,
    });
    unsafe {
        let mut cp = POINT::default();
        let _ = GetCursorPos(&mut cp);
        let m = crate::capture::monitor_at(&crate::capture::monitors(), cp.x, cp.y);
        let s = m.scale;
        let (ww, wh) = (((m.work.right - m.work.left) as f32 / s) * 0.88, ((m.work.bottom - m.work.top) as f32 / s) * 0.88);
        let cw = (iw / s + 96.0).clamp(920.0, ww.max(920.0));
        let ch = (ih / s + TOP + BOTTOM + 96.0).clamp(580.0, wh.max(580.0));
        let style = WS_OVERLAPPEDWINDOW;
        let mut r = RECT { left: 0, top: 0, right: (cw * s) as i32, bottom: (ch * s) as i32 };
        let _ = AdjustWindowRectExForDpi(&mut r, style, false, WINDOW_EX_STYLE(0), (s * 96.0) as u32);
        let (w, h) = ((r.right - r.left).min(m.work.right - m.work.left), (r.bottom - r.top).min(m.work.bottom - m.work.top));
        let x = (m.work.left + m.work.right - w) / 2;
        let y = (m.work.top + m.work.bottom - h) / 2;
        let Ok(hwnd) = CreateWindowExW(WINDOW_EX_STYLE(0), w!("SniplineEditor"), &HSTRING::from(title), style, x, y, w, h, None, None, Some(hinstance()), Some(Box::into_raw(st) as *const _)) else {
            return;
        };
        if let Some(st) = state::<Editor>(hwnd) {
            st.s.hwnd = hwnd;
        }
        style_frame(hwnd, SIDEBAR);
        let _ = ShowWindow(hwnd, SW_SHOW);
        force_foreground(hwnd);
    }
}

fn mtx(zoom: f32, ox: f32, oy: f32) -> Matrix3x2 {
    Matrix3x2 { M11: zoom, M12: 0.0, M21: 0.0, M22: zoom, M31: ox, M32: oy }
}

impl Editor {
    fn canvas(&self) -> D2D_RECT_F {
        let (w, h) = self.s.size();
        rf(0.0, TOP, w, h - BOTTOM)
    }
    fn region(&self) -> D2D_RECT_F {
        if self.tool == Tool::Crop {
            rf(0.0, 0.0, self.img.w as f32, self.img.h as f32)
        } else {
            self.crop
        }
    }
    /// Screen = offset + image * zoom.
    fn view(&self) -> (f32, Pt) {
        let c = self.canvas();
        let r = self.region();
        let (rw, rh) = (r.right - r.left, r.bottom - r.top);
        let zoom = if self.fit {
            ((c.right - c.left - 48.0) / rw).min((c.bottom - c.top - 48.0) / rh).min(1.0 / self.s.scale).max(0.01)
        } else {
            self.zoom
        };
        let cx = (c.left + c.right) / 2.0 + if self.fit { 0.0 } else { self.pan.x };
        let cy = (c.top + c.bottom) / 2.0 + if self.fit { 0.0 } else { self.pan.y };
        (zoom, pt(cx - (r.left + rw / 2.0) * zoom, cy - (r.top + rh / 2.0) * zoom))
    }
    fn to_img(&self, p: Pt) -> Pt {
        let (z, o) = self.view();
        pt((p.x - o.x) / z, (p.y - o.y) / z)
    }
    fn checkpoint(&mut self) {
        self.undo.push(Snap { anns: self.anns.clone(), crop: self.crop });
        if self.undo.len() > 200 {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.dirty = true;
    }
    fn set_status(&mut self, s: &str) {
        self.status = s.to_string();
        self.status_at = std::time::Instant::now();
        unsafe {
            SetTimer(Some(self.s.hwnd), 1, 3200, None);
        }
    }
    fn width(&self) -> f32 {
        let base = SIZES[self.size];
        let k = ((self.img.w.max(self.img.h)) as f32 / 1600.0).clamp(1.0, 2.5);
        base * k
    }
    fn ensure_pix(&mut self) {
        if self.pix_px.is_some() {
            return;
        }
        let (w, h) = (self.img.w as usize, self.img.h as usize);
        let b = ((w.max(h)) / 90).max(8);
        let mut out = self.img.px.clone();
        for by in (0..h).step_by(b) {
            for bx in (0..w).step_by(b) {
                let (ex, ey) = ((bx + b).min(w), (by + b).min(h));
                let mut acc = [0u32; 4];
                for y in by..ey {
                    for x in bx..ex {
                        let i = (y * w + x) * 4;
                        for c in 0..4 {
                            acc[c] += self.img.px[i + c] as u32;
                        }
                    }
                }
                let n = ((ex - bx) * (ey - by)) as u32;
                let avg = [(acc[0] / n) as u8, (acc[1] / n) as u8, (acc[2] / n) as u8, (acc[3] / n) as u8];
                for y in by..ey {
                    for x in bx..ex {
                        let i = (y * w + x) * 4;
                        out[i..i + 4].copy_from_slice(&avg);
                    }
                }
            }
        }
        self.pix_px = Some(out);
    }
    fn uses_pixel(&self) -> bool {
        self.anns.iter().any(|a| matches!(a.shape, Shape::Pixel(..))) || matches!(&self.drag, Drag::Draw(a, _) if matches!(a.shape, Shape::Pixel(..)))
    }
}

fn shape_bounds(a: &Ann) -> D2D_RECT_F {
    let pad = a.width / 2.0;
    let r = match &a.shape {
        Shape::Free(pts) => {
            let (mut l, mut t, mut r, mut b) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
            for p in pts {
                l = l.min(p.x);
                t = t.min(p.y);
                r = r.max(p.x);
                b = b.max(p.y);
            }
            rf(l, t, r, b)
        }
        Shape::Arrow(p, q) | Shape::Line(p, q) | Shape::Rect(p, q) | Shape::Ellipse(p, q) | Shape::Pixel(p, q) | Shape::Redact(p, q) => norm(*p, *q),
        Shape::Text(p, s) => {
            let (w, h) = text_size(s, font_size(a));
            rf(p.x, p.y, p.x + w.max(4.0), p.y + h)
        }
        Shape::Step(p, _) => {
            let r = step_radius(a);
            rf(p.x - r, p.y - r, p.x + r, p.y + r)
        }
    };
    inflate(r, pad)
}

fn seg_dist(p: Pt, a: Pt, b: Pt) -> f32 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len = dx * dx + dy * dy;
    let t = if len == 0.0 { 0.0 } else { (((p.x - a.x) * dx + (p.y - a.y) * dy) / len).clamp(0.0, 1.0) };
    let (cx, cy) = (a.x + t * dx, a.y + t * dy);
    ((p.x - cx).powi(2) + (p.y - cy).powi(2)).sqrt()
}

fn hit_ann(a: &Ann, p: Pt, tol: f32) -> bool {
    let w = a.width / 2.0 + tol;
    match &a.shape {
        Shape::Free(pts) => pts.windows(2).any(|s| seg_dist(p, s[0], s[1]) <= w) || (pts.len() == 1 && seg_dist(p, pts[0], pts[0]) <= w),
        Shape::Arrow(x, y) | Shape::Line(x, y) => seg_dist(p, *x, *y) <= w,
        _ => inside(&inflate(shape_bounds(a), tol), p.x, p.y),
    }
}

fn translate(a: &mut Ann, dx: f32, dy: f32) {
    let m = |p: &mut Pt| {
        p.x += dx;
        p.y += dy;
    };
    match &mut a.shape {
        Shape::Free(pts) => pts.iter_mut().for_each(m),
        Shape::Arrow(p, q) | Shape::Line(p, q) | Shape::Rect(p, q) | Shape::Ellipse(p, q) | Shape::Pixel(p, q) | Shape::Redact(p, q) => {
            m(p);
            m(q);
        }
        Shape::Text(p, _) | Shape::Step(p, _) => m(p),
    }
}

fn font_size(a: &Ann) -> f32 {
    a.width * 4.0 + 10.0
}
fn step_radius(a: &Ann) -> f32 {
    a.width * 1.6 + 11.0
}

fn text_format(size: f32) -> Option<IDWriteTextFormat> {
    gfx::g(|g| unsafe {
        g.dw.CreateTextFormat(w!("Segoe UI Variable Display"), None, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("en-us")).ok()
    })
}

fn text_layout(s: &str, size: f32) -> Option<IDWriteTextLayout> {
    let f = text_format(size)?;
    gfx::g(|g| unsafe { g.dw.CreateTextLayout(&utf16(if s.is_empty() { " " } else { s }), &f, 8000.0, 8000.0).ok() })
}

fn text_size(s: &str, size: f32) -> (f32, f32) {
    let Some(l) = text_layout(s, size) else { return (0.0, size) };
    let mut m = DWRITE_TEXT_METRICS::default();
    unsafe {
        let _ = l.GetMetrics(&mut m);
    }
    (m.widthIncludingTrailingWhitespace, m.height)
}

fn luminance(c: u32) -> u32 {
    let (r, g, b) = ((c >> 16) & 255, (c >> 8) & 255, c & 255);
    (r * 299 + g * 587 + b * 114) / 1000
}

fn is_light(c: u32) -> bool {
    let (r, g, b) = ((c >> 16) & 255, (c >> 8) & 255, c & 255);
    (r * 299 + g * 587 + b * 114) / 1000 > 150
}

fn arrow_parts(a: Pt, b: Pt, w: f32) -> (Pt, Vec<Pt>) {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len = (dx * dx + dy * dy).sqrt().max(0.001);
    let (ux, uy) = (dx / len, dy / len);
    let hl = (w * 3.6 + 8.0).min(len * 0.6);
    let hw = hl * 0.55;
    let base = pt(b.x - ux * hl, b.y - uy * hl);
    let shaft_end = pt(b.x - ux * hl * 0.7, b.y - uy * hl * 0.7);
    (shaft_end, vec![b, pt(base.x - uy * hw, base.y + ux * hw), pt(base.x + uy * hw, base.y - ux * hw)])
}

fn draw_ann(p: &Paint, a: &Ann, pix: Option<&ID2D1Bitmap>, img_rect: D2D_RECT_F, caret: bool) {
    let alpha = if a.marker { 0.42 } else { 1.0 };
    match &a.shape {
        Shape::Free(pts) => {
            if pts.len() == 1 {
                p.ellipse_fill(pts[0], a.width / 2.0, a.width / 2.0, a.color, alpha);
            } else if let Some(g) = gfx::smooth_path(pts) {
                p.geo(&g, a.color, alpha, a.width);
            }
        }
        Shape::Arrow(x, y) => {
            let (end, head) = arrow_parts(*x, *y, a.width);
            p.line(*x, end, a.color, 1.0, a.width);
            p.poly_fill(&head, a.color, 1.0);
            p.poly(&head, true, a.color, 1.0, a.width * 0.5);
        }
        Shape::Line(x, y) => p.line(*x, *y, a.color, 1.0, a.width),
        Shape::Rect(x, y) => {
            let r = norm(*x, *y);
            p.poly(&[pt(r.left, r.top), pt(r.right, r.top), pt(r.right, r.bottom), pt(r.left, r.bottom)], true, a.color, 1.0, a.width);
        }
        Shape::Ellipse(x, y) => {
            let r = norm(*x, *y);
            p.ellipse(pt((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0), (r.right - r.left) / 2.0, (r.bottom - r.top) / 2.0, a.color, 1.0, a.width);
        }
        Shape::Text(o, s) => {
            let size = font_size(a);
            if let Some(l) = text_layout(s, size) {
                unsafe {
                    let (shadow, sa) = if luminance(a.color) < 60 { (0xFFFFFF, 0.55) } else { (0x000000, 0.55) };
                    p.br.SetColor(&gfx::col(shadow, sa));
                    p.rt.DrawTextLayout(gfx::v2(o.x + size * 0.05, o.y + size * 0.05), &l, &p.br, D2D1_DRAW_TEXT_OPTIONS_NONE);
                    p.br.SetColor(&gfx::col(a.color, 1.0));
                    p.rt.DrawTextLayout(gfx::v2(o.x, o.y), &l, &p.br, D2D1_DRAW_TEXT_OPTIONS_NONE);
                    if caret {
                        let n = utf16(s).len() as u32;
                        let (mut cx, mut cy) = (0f32, 0f32);
                        let mut hm = DWRITE_HIT_TEST_METRICS::default();
                        let _ = l.HitTestTextPosition(n, false, &mut cx, &mut cy, &mut hm);
                        let cx = if s.is_empty() { 0.0 } else { cx };
                        p.line(pt(o.x + cx + 1.0, o.y + cy), pt(o.x + cx + 1.0, o.y + cy + hm.height), a.color, 1.0, (size / 14.0).max(1.5));
                        let (w, h) = text_size(s, size);
                        p.stroke_dash(rf(o.x - 4.0, o.y - 2.0, o.x + w.max(size * 0.6) + 6.0, o.y + h + 2.0), ACCENT, 0.9, (size / 24.0).max(1.0));
                    }
                }
            }
        }
        Shape::Step(c, n) => {
            let r = step_radius(a);
            p.ellipse_fill(*c, r, r, a.color, 1.0);
            p.ellipse(*c, r, r, if is_light(a.color) { 0x0B1B26 } else { 0xFFFFFF }, 0.35, (r / 10.0).max(1.0));
            p.text(&n.to_string(), rf(c.x - r, c.y - r, c.x + r, c.y + r * 0.92), r * 1.15, 700, 1, if is_light(a.color) { 0x0B1B26 } else { 0xFFFFFF }, 1.0);
        }
        Shape::Pixel(x, y) => {
            let r = norm(*x, *y);
            if let Some(bmp) = pix {
                p.clip(r);
                unsafe { p.rt.DrawBitmap(bmp, Some(&img_rect), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None) };
                p.unclip();
            }
        }
        Shape::Redact(x, y) => p.fill(norm(*x, *y), 0x0A0A0A, 1.0),
    }
}

fn render_scene(p: &Paint, ed: &Editor, bmp: &ID2D1Bitmap, pix: Option<&ID2D1Bitmap>, z: f32) {
    let img_rect = rf(0.0, 0.0, ed.img.w as f32, ed.img.h as f32);
    if z >= 2.0 {
        unsafe { p.rt.DrawBitmap(bmp, Some(&img_rect), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None) };
    } else {
        gfx::draw_hq(&p.rt, bmp, img_rect, None, 1.0);
    }
    for (i, a) in ed.anns.iter().enumerate() {
        draw_ann(p, a, pix, img_rect, ed.editing == Some(i));
    }
    if let Drag::Draw(a, _) = &ed.drag {
        draw_ann(p, a, pix, img_rect, false);
        if let Shape::Pixel(x, y) = &a.shape {
            p.stroke_dash(norm(*x, *y), ACCENT, 1.0, 1.5 / z);
        }
    }
}

/// Flatten the image, marks and crop into a new image.
fn export(ed: &mut Editor) -> Option<Image> {
    let c = ed.crop;
    let (w, h) = ((c.right - c.left).round() as u32, (c.bottom - c.top).round() as u32);
    let (wic, rt) = gfx::wic_target(w.max(1), h.max(1))?;
    let bmp = gfx::bitmap(&rt, ed.img.w, ed.img.h, &ed.img.px, false).ok()?;
    let pix = if ed.uses_pixel() {
        ed.ensure_pix();
        gfx::bitmap(&rt, ed.img.w, ed.img.h, ed.pix_px.as_ref().unwrap(), false).ok()
    } else {
        None
    };
    let p = Paint::new(&rt);
    let editing = ed.editing.take();
    unsafe {
        rt.BeginDraw();
        rt.Clear(Some(&gfx::col(0, 0.0)));
        rt.SetTransform(&mtx(1.0, -c.left, -c.top));
        rt.DrawBitmap(&bmp, Some(&rf(0.0, 0.0, ed.img.w as f32, ed.img.h as f32)), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
    }
    let img_rect = rf(0.0, 0.0, ed.img.w as f32, ed.img.h as f32);
    for a in &ed.anns {
        draw_ann(&p, a, pix.as_ref(), img_rect, false);
    }
    ed.editing = editing;
    unsafe { rt.EndDraw(None, None).ok()? };
    let px = gfx::wic_pixels(&wic, w, h)?;
    Some(Image { w, h, px })
}

fn paint(ed: &mut Editor) {
    let Some(p) = ed.s.begin() else { return };
    let (w, h) = ed.s.size();
    p.clear(WINDOW);
    if ed.bmp.is_none() {
        ed.bmp = gfx::bitmap(&p.rt, ed.img.w, ed.img.h, &ed.img.px, false).ok();
    }
    if ed.uses_pixel() && ed.pix.is_none() {
        ed.ensure_pix();
        ed.pix = gfx::bitmap(&p.rt, ed.img.w, ed.img.h, ed.pix_px.as_ref().unwrap(), false).ok();
    }
    let canvas = ed.canvas();
    let (z, o) = ed.view();
    if let Some(bmp) = ed.bmp.clone() {
        let region = ed.region();
        // Checkerboard under transparent areas.
        let shown = rf(o.x + region.left * z, o.y + region.top * z, o.x + region.right * z, o.y + region.bottom * z);
        p.clip(canvas);
        p.shadow(shown, 2.0);
        p.fill(shown, 0xFFFFFF, 1.0);
        p.set_transform(&mtx(z, o.x, o.y));
        p.clip(region);
        render_scene(&p, ed, &bmp, ed.pix.as_ref(), z);
        p.unclip();
        if ed.tool == Tool::Crop {
            let c = ed.crop;
            let full = rf(0.0, 0.0, ed.img.w as f32, ed.img.h as f32);
            p.fill(rf(full.left, full.top, full.right, c.top), 0, 0.55);
            p.fill(rf(full.left, c.bottom, full.right, full.bottom), 0, 0.55);
            p.fill(rf(full.left, c.top, c.left, c.bottom), 0, 0.55);
            p.fill(rf(c.right, c.top, full.right, c.bottom), 0, 0.55);
            p.stroke(c, ACCENT, 1.0, 1.5 / z);
            for (hx, hy) in crop_handles(c) {
                let s = 5.0 / z;
                p.fill(rf(hx - s, hy - s, hx + s, hy + s), ACCENT, 1.0);
                p.stroke(rf(hx - s, hy - s, hx + s, hy + s), ON_ACCENT, 0.7, 1.0 / z);
            }
        }
        if let Some(i) = ed.selected {
            if let Some(a) = ed.anns.get(i) {
                p.stroke_dash(inflate(shape_bounds(a), 4.0 / z), ACCENT, 1.0, 1.25 / z);
            }
        }
        p.set_transform(&Matrix3x2::identity());
        p.unclip();
    }

    // Toolbar.
    p.fill(rf(0.0, 0.0, w, TOP), SIDEBAR, 1.0);
    p.fill(rf(0.0, TOP - 1.0, w, TOP), LINE, 1.0);
    let y = (TOP - BTN) / 2.0;
    let mut x = 10.0;
    let mut tip = String::new();
    for (i, (tool, ic, label, key)) in TOOLS.iter().enumerate() {
        let id = A_TOOL + i as u32;
        let r = rwh(x, y, BTN, BTN);
        let active = ed.tool == *tool;
        if active {
            p.rfill(r, 8.0, ACCENT, 1.0);
        } else if ed.s.hover == id {
            p.rfill(r, 8.0, RAISED, 1.0);
        }
        if ed.s.hover == id {
            tip = format!("{label}   {key}");
        }
        icon(&p, ic, x + BTN / 2.0, y + BTN / 2.0, 20.0, if active { ON_ACCENT } else { TEXT }, 1.0);
        ed.s.add(r, id);
        x += BTN + 2.0;
        if i == 0 || i == 10 {
            p.fill(rwh(x + 4.0, y + 8.0, 1.0, BTN - 16.0), LINE, 1.0);
            x += 10.0;
        }
    }
    x += 8.0;
    let cr = rwh(x, y, BTN, BTN);
    if ed.s.hover == A_PALETTE || ed.palette {
        p.rfill(cr, 8.0, RAISED, 1.0);
    }
    let dot = 5.0 + ed.size as f32 * 2.5;
    p.ellipse_fill(pt(x + BTN / 2.0, y + BTN / 2.0), dot, dot, ed.color, 1.0);
    p.ellipse(pt(x + BTN / 2.0, y + BTN / 2.0), dot + 3.0, dot + 3.0, LINE, 1.0, 1.5);
    if ed.s.hover == A_PALETTE {
        tip = "Color and size".into();
    }
    ed.s.add(cr, A_PALETTE);
    let palette_x = x;

    let actions: [(u32, &str, &str); 8] = [
        (A_SAVEAS, "saveas", "Save as   Ctrl+Alt+S"),
        (A_SAVE, "save", "Save   Ctrl+S"),
        (A_COPY, "copy", "Copy   Ctrl+C"),
        (A_PIN, "pin", "Pin on top of everything"),
        (A_OCR, "ocr", "Copy text in this snip   Ctrl+Shift+C"),
        (A_REDO, "redo", "Redo   Ctrl+Y"),
        (A_UNDO, "undo", "Undo   Ctrl+Z"),
        (A_FIT, "fit", "Fit to window   Ctrl+0"),
    ];
    let mut rx = w - 10.0;
    for (i, (id, ic, label)) in actions.iter().enumerate() {
        rx -= BTN;
        let r = rwh(rx, y, BTN, BTN);
        let enabled = match *id {
            A_UNDO => !ed.undo.is_empty(),
            A_REDO => !ed.redo.is_empty(),
            _ => true,
        };
        if *id == A_COPY {
            p.rfill(r, 8.0, if ed.s.hover == *id { ACCENT_HOVER } else { ACCENT }, 1.0);
        } else if ed.s.hover == *id && enabled {
            p.rfill(r, 8.0, RAISED, 1.0);
        }
        icon(&p, ic, rx + BTN / 2.0, y + BTN / 2.0, 20.0, if *id == A_COPY { ON_ACCENT } else { TEXT }, if enabled { 1.0 } else { 0.35 });
        if ed.s.hover == *id {
            tip = label.to_string();
        }
        ed.s.add(r, *id);
        rx -= 2.0;
        if i == 2 || i == 4 {
            p.fill(rwh(rx - 5.0, y + 8.0, 1.0, BTN - 16.0), LINE, 1.0);
            rx -= 10.0;
        }
    }

    if ed.palette {
        let pr = rwh(palette_x - 8.0, TOP + 6.0, 8.0 * 32.0 + 16.0, 92.0);
        p.shadow(pr, 12.0);
        p.rfill(pr, 12.0, SIDEBAR, 1.0);
        p.rstroke(inflate(pr, -0.5), 12.0, LINE, 1.0, 1.0);
        for (i, c) in COLORS.iter().enumerate() {
            let cx = pr.left + 8.0 + 16.0 + i as f32 * 32.0;
            let cy = pr.top + 26.0;
            let id = A_COLOR + i as u32;
            if ed.color == *c {
                p.ellipse(pt(cx, cy), 13.0, 13.0, ACCENT, 1.0, 2.0);
            } else if ed.s.hover == id {
                p.ellipse(pt(cx, cy), 13.0, 13.0, MUTED, 1.0, 1.0);
            }
            p.ellipse_fill(pt(cx, cy), 9.5, 9.5, *c, 1.0);
            p.ellipse(pt(cx, cy), 9.5, 9.5, 0xFFFFFF, 0.18, 1.0);
            ed.s.add(rwh(cx - 15.0, cy - 15.0, 30.0, 30.0), id);
        }
        p.text("Size", rf(pr.left + 16.0, pr.top + 50.0, pr.left + 70.0, pr.bottom - 8.0), 12.0, 400, 0, MUTED, 1.0);
        for i in 0..3 {
            let r = rwh(pr.left + 70.0 + i as f32 * 48.0, pr.top + 52.0, 42.0, 30.0);
            let id = A_SIZE + i as u32;
            if ed.size == i {
                p.rfill(r, 8.0, RAISED, 1.0);
                p.rstroke(inflate(r, -0.5), 8.0, ACCENT, 0.8, 1.0);
            } else if ed.s.hover == id {
                p.rfill(r, 8.0, RAISED, 1.0);
            }
            let d = 2.0 + i as f32 * 2.5;
            p.ellipse_fill(pt((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0), d, d, TEXT, 1.0);
            ed.s.add(r, id);
        }
    }

    // Status bar.
    p.fill(rf(0.0, h - BOTTOM, w, h), SIDEBAR, 1.0);
    p.fill(rf(0.0, h - BOTTOM, w, h - BOTTOM + 1.0), LINE, 1.0);
    let msg = if !tip.is_empty() {
        tip
    } else if !ed.status.is_empty() {
        ed.status.clone()
    } else {
        match ed.tool {
            Tool::Select => "Click a mark to select it, drag to move, Delete to remove.".into(),
            Tool::Text => "Click to type. Enter for a new line, Esc to finish.".into(),
            Tool::Crop => "Drag the edges or draw a new area. Esc when done.".into(),
            Tool::Eraser => "Click or drag over marks to erase them.".into(),
            Tool::Pixel => "Drag over anything private. Pixelation is permanent in copies and saves.".into(),
            _ => "Hold Shift for straight lines and perfect shapes. Ctrl+scroll zooms.".into(),
        }
    };
    p.text(&msg, rf(12.0, h - BOTTOM, w - 220.0, h), 12.0, 400, 0, if ed.status.is_empty() { MUTED } else { TEXT }, 1.0);
    let c = ed.crop;
    p.mono(&format!("{} × {}   {}%", (c.right - c.left) as i32, (c.bottom - c.top) as i32, (z * ed.s.scale * 100.0).round() as i32), rf(w - 220.0, h - BOTTOM, w - 12.0, h), 11.5, 2, MUTED, 1.0);
    ed.s.end(p);
}

fn crop_handles(c: D2D_RECT_F) -> [(f32, f32); 8] {
    let (mx, my) = ((c.left + c.right) / 2.0, (c.top + c.bottom) / 2.0);
    [(c.left, c.top), (mx, c.top), (c.right, c.top), (c.right, my), (c.right, c.bottom), (mx, c.bottom), (c.left, c.bottom), (c.left, my)]
}

fn constrain(a: Pt, b: Pt, square: bool) -> Pt {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    if square {
        let d = dx.abs().max(dy.abs());
        return pt(a.x + d * dx.signum(), a.y + d * dy.signum());
    }
    let ang = dy.atan2(dx);
    let snap = (ang / std::f32::consts::FRAC_PI_4).round() * std::f32::consts::FRAC_PI_4;
    let len = (dx * dx + dy * dy).sqrt();
    pt(a.x + len * snap.cos(), a.y + len * snap.sin())
}

fn commit_text(ed: &mut Editor) {
    if let Some(i) = ed.editing.take() {
        if let Some(Ann { shape: Shape::Text(_, s), .. }) = ed.anns.get(i) {
            if s.trim().is_empty() {
                ed.anns.remove(i);
            }
        }
    }
}

fn do_undo(ed: &mut Editor, redo: bool) {
    commit_text(ed);
    let (from, to) = if redo { (&mut ed.redo, &mut ed.undo) } else { (&mut ed.undo, &mut ed.redo) };
    if let Some(s) = from.pop() {
        to.push(Snap { anns: std::mem::take(&mut ed.anns), crop: ed.crop });
        ed.anns = s.anns;
        ed.crop = s.crop;
        ed.selected = None;
        ed.dirty = true;
    }
}

fn act(hwnd: HWND, ed: &mut Editor, id: u32) {
    match id {
        A_PALETTE => ed.palette = !ed.palette,
        A_UNDO => do_undo(ed, false),
        A_REDO => do_undo(ed, true),
        A_FIT => ed.fit = true,
        A_COPY => {
            commit_text(ed);
            if let Some(img) = export(ed) {
                if output::copy_image(Arc::new(img)) {
                    ed.dirty = false;
                    ed.set_status("Copied to clipboard.");
                }
            }
        }
        A_SAVE | A_SAVEAS => {
            commit_text(ed);
            let target = if id == A_SAVE { ed.path.clone().or_else(|| Some(output::new_capture_path())) } else { output::save_as_dialog(hwnd) };
            if let (Some(path), Some(img)) = (target, export(ed)) {
                match output::save_png(&path, &img) {
                    Ok(()) => {
                        ed.set_status(&format!("Saved to {}", path.to_string_lossy()));
                        ed.path = Some(path.clone());
                        ed.dirty = false;
                        unsafe {
                            let _ = SetWindowTextW(hwnd, &HSTRING::from(format!("Snipline — {}", path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default())));
                        }
                    }
                    Err(e) => ed.set_status(&format!("Couldn't save: {e}")),
                }
            }
        }
        A_PIN => {
            commit_text(ed);
            if let Some(img) = export(ed) {
                crate::pin::open(Arc::new(img), None);
            }
        }
        A_OCR => {
            commit_text(ed);
            if let Some(img) = export(ed) {
                ed.set_status("Reading text…");
                let target = hwnd.0 as isize;
                crate::ocr::extract(Arc::new(img), move |r| {
                    let hwnd = HWND(target as *mut _);
                    let msg = match r {
                        Ok(t) if !t.trim().is_empty() => {
                            output::copy_text(&t);
                            let n = t.lines().count();
                            format!("Copied {n} line{} of text.", if n == 1 { "" } else { "s" })
                        }
                        Ok(_) => "No text found in this snip.".to_string(),
                        Err(e) => e,
                    };
                    unsafe {
                        if IsWindow(Some(hwnd)).as_bool() {
                            if let Some(ed) = state::<Editor>(hwnd) {
                                ed.set_status(&msg);
                                ed.s.invalidate();
                            }
                        } else {
                            crate::popup::message(&msg, "");
                        }
                    }
                });
            }
        }
        x if (A_TOOL..A_TOOL + TOOLS.len() as u32).contains(&x) => {
            commit_text(ed);
            ed.tool = TOOLS[(x - A_TOOL) as usize].0;
            ed.selected = None;
            ed.palette = false;
        }
        x if (A_COLOR..A_COLOR + 8).contains(&x) => {
            ed.color = COLORS[(x - A_COLOR) as usize];
            settings::update(|s| s.pen_color = ed.color);
            recolor_selected(ed);
        }
        x if (A_SIZE..A_SIZE + 3).contains(&x) => {
            ed.size = (x - A_SIZE) as usize;
            settings::update(|s| s.pen_size = ed.size as u8);
            recolor_selected(ed);
        }
        _ => {}
    }
}

fn recolor_selected(ed: &mut Editor) {
    let target = ed.selected.or(ed.editing);
    if let Some(i) = target {
        let (c, wd) = (ed.color, ed.width());
        ed.checkpoint();
        if let Some(a) = ed.anns.get_mut(i) {
            if !matches!(a.shape, Shape::Pixel(..) | Shape::Redact(..)) {
                a.color = c;
                a.width = if a.marker { wd * 3.5 } else { wd };
            }
        }
    }
}

fn mouse_down(ed: &mut Editor, sp: Pt, middle: bool) {
    if middle || ed.space {
        ed.drag = Drag::Pan(sp);
        return;
    }
    let ip = ed.to_img(sp);
    let (z, _) = ed.view();
    let tol = 6.0 / z;
    let (color, width) = (ed.color, ed.width());
    let new = |shape: Shape, marker: bool| Ann { shape, color, width: if marker { width * 3.5 } else { width }, marker };
    match ed.tool {
        Tool::Select => {
            ed.selected = ed.anns.iter().rposition(|a| hit_ann(a, ip, tol));
            if let Some(idx) = ed.selected {
                ed.checkpoint();
                ed.drag = Drag::Move { idx, last: ip };
            }
        }
        Tool::Pen => ed.drag = Drag::Draw(new(Shape::Free(vec![ip]), false), ip),
        Tool::Marker => ed.drag = Drag::Draw(new(Shape::Free(vec![ip]), true), ip),
        Tool::Arrow => ed.drag = Drag::Draw(new(Shape::Arrow(ip, ip), false), ip),
        Tool::Line => ed.drag = Drag::Draw(new(Shape::Line(ip, ip), false), ip),
        Tool::Rect => ed.drag = Drag::Draw(new(Shape::Rect(ip, ip), false), ip),
        Tool::Ellipse => ed.drag = Drag::Draw(new(Shape::Ellipse(ip, ip), false), ip),
        Tool::Pixel => ed.drag = Drag::Draw(new(Shape::Pixel(ip, ip), false), ip),
        Tool::Redact => ed.drag = Drag::Draw(new(Shape::Redact(ip, ip), false), ip),
        Tool::Text => {
            let was_editing = ed.editing;
            commit_text(ed);
            if let Some(i) = ed.anns.iter().rposition(|a| matches!(a.shape, Shape::Text(..)) && hit_ann(a, ip, tol)) {
                ed.editing = Some(i);
            } else if was_editing.is_none() {
                ed.checkpoint();
                let size = font_size(&new(Shape::Text(ip, String::new()), false));
                ed.anns.push(new(Shape::Text(pt(ip.x, ip.y - size * 0.6), String::new()), false));
                ed.editing = Some(ed.anns.len() - 1);
            }
        }
        Tool::Step => {
            ed.checkpoint();
            let n = ed.anns.iter().filter(|a| matches!(a.shape, Shape::Step(..))).count() as u32 + 1;
            ed.anns.push(new(Shape::Step(ip, n), false));
        }
        Tool::Eraser => {
            if let Some(i) = ed.anns.iter().rposition(|a| hit_ann(a, ip, tol)) {
                ed.checkpoint();
                ed.anns.remove(i);
            }
            ed.drag = Drag::Erase;
        }
        Tool::Crop => {
            let c = ed.crop;
            let hs = 9.0 / z;
            let handle = crop_handles(c).iter().position(|(hx, hy)| (ip.x - hx).abs() <= hs && (ip.y - hy).abs() <= hs).map(|i| i as u8 + 1);
            let full = c.left <= 0.0 && c.top <= 0.0 && c.right >= ed.img.w as f32 && c.bottom >= ed.img.h as f32;
            let handle = handle.unwrap_or(if inside(&c, ip.x, ip.y) && !full { 9 } else { 0 });
            ed.checkpoint();
            ed.drag = Drag::Crop { handle, start: c, from: ip };
        }
    }
}

fn mouse_move(ed: &mut Editor, sp: Pt, shift: bool) {
    ed.mouse = sp;
    let ip = ed.to_img(sp);
    let (iw, ih) = (ed.img.w as f32, ed.img.h as f32);
    let (z, _) = ed.view();
    match &mut ed.drag {
        Drag::Pan(last) => {
            let (dx, dy) = (sp.x - last.x, sp.y - last.y);
            if ed.fit {
                ed.zoom = z;
                ed.pan = Pt::default();
                ed.fit = false;
            }
            ed.pan.x += dx;
            ed.pan.y += dy;
            *last = sp;
        }
        Drag::Draw(a, start) => {
            let st = *start;
            match &mut a.shape {
                Shape::Free(pts) => {
                    let q = if shift { constrain(pts[0], ip, false) } else { ip };
                    if shift {
                        pts.truncate(1);
                        pts.push(q);
                    } else if pts.last().map(|l| (l.x - q.x).abs() + (l.y - q.y).abs() > 0.8 / z).unwrap_or(true) {
                        pts.push(q);
                    }
                }
                Shape::Arrow(_, b) | Shape::Line(_, b) => *b = if shift { constrain(st, ip, false) } else { ip },
                Shape::Rect(_, b) | Shape::Ellipse(_, b) | Shape::Pixel(_, b) | Shape::Redact(_, b) => *b = if shift { constrain(st, ip, true) } else { ip },
                _ => {}
            }
        }
        Drag::Move { idx, last } => {
            let (dx, dy) = (ip.x - last.x, ip.y - last.y);
            *last = ip;
            let i = *idx;
            if let Some(a) = ed.anns.get_mut(i) {
                translate(a, dx, dy);
            }
        }
        Drag::Erase => {
            let tol = 6.0 / z;
            if let Some(i) = ed.anns.iter().rposition(|a| hit_ann(a, ip, tol)) {
                ed.undo.push(Snap { anns: ed.anns.clone(), crop: ed.crop });
                ed.anns.remove(i);
                ed.dirty = true;
            }
        }
        Drag::Crop { handle, start, from } => {
            let (dx, dy) = (ip.x - from.x, ip.y - from.y);
            let s = *start;
            let mut c = s;
            match *handle {
                0 => c = norm(*from, ip),
                9 => {
                    let w = s.right - s.left;
                    let h = s.bottom - s.top;
                    let l = (s.left + dx).clamp(0.0, iw - w);
                    let t = (s.top + dy).clamp(0.0, ih - h);
                    c = rf(l, t, l + w, t + h);
                }
                hnd => {
                    if [1, 7, 8].contains(&hnd) {
                        c.left = s.left + dx;
                    }
                    if [3, 4, 5].contains(&hnd) {
                        c.right = s.right + dx;
                    }
                    if [1, 2, 3].contains(&hnd) {
                        c.top = s.top + dy;
                    }
                    if [5, 6, 7].contains(&hnd) {
                        c.bottom = s.bottom + dy;
                    }
                    c = norm(pt(c.left, c.top), pt(c.right, c.bottom));
                }
            }
            let c = rf(c.left.max(0.0).round(), c.top.max(0.0).round(), c.right.min(iw).round(), c.bottom.min(ih).round());
            if c.right - c.left >= 4.0 && c.bottom - c.top >= 4.0 {
                ed.crop = c;
            }
        }
        Drag::None => {}
    }
}

fn mouse_up(ed: &mut Editor) {
    match std::mem::replace(&mut ed.drag, Drag::None) {
        Drag::Draw(a, start) => {
            let keep = match &a.shape {
                Shape::Free(_) => true,
                Shape::Arrow(_, b) | Shape::Line(_, b) => (b.x - start.x).abs() + (b.y - start.y).abs() > 3.0,
                Shape::Rect(_, b) | Shape::Ellipse(_, b) | Shape::Pixel(_, b) | Shape::Redact(_, b) => (b.x - start.x).abs() > 2.0 && (b.y - start.y).abs() > 2.0,
                _ => true,
            };
            if keep {
                ed.checkpoint();
                ed.anns.push(a);
            }
        }
        Drag::Move { .. } => {}
        _ => {}
    }
}

fn key(hwnd: HWND, ed: &mut Editor, vk: VIRTUAL_KEY) -> bool {
    let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) < 0 };
    let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 };
    let alt = unsafe { GetKeyState(VK_MENU.0 as i32) < 0 };
    if ed.editing.is_some() && !ctrl {
        if vk == VK_ESCAPE {
            commit_text(ed);
            return true;
        }
        return false; // Characters arrive through WM_CHAR.
    }
    let c = vk.0 as u8;
    match (ctrl, vk) {
        (true, _) if c == b'Z' => do_undo(ed, shift),
        (true, _) if c == b'Y' => do_undo(ed, true),
        (true, _) if c == b'C' && shift => act(hwnd, ed, A_OCR),
        (true, _) if c == b'C' => act(hwnd, ed, A_COPY),
        (true, _) if c == b'S' && alt => act(hwnd, ed, A_SAVEAS),
        (true, _) if c == b'S' => act(hwnd, ed, A_SAVE),
        (true, _) if c == b'W' => unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        },
        (true, _) if c == b'0' => ed.fit = true,
        (true, _) if c == b'1' => {
            ed.fit = false;
            ed.zoom = 1.0 / ed.s.scale;
            ed.pan = Pt::default();
        }
        (true, VK_OEM_PLUS) | (true, VK_ADD) => zoom_by(ed, 1.25, None),
        (true, VK_OEM_MINUS) | (true, VK_SUBTRACT) => zoom_by(ed, 0.8, None),
        (false, VK_F12) => act(hwnd, ed, A_SAVEAS),
        (false, VK_DELETE) | (false, VK_BACK) => {
            if let Some(i) = ed.selected.take() {
                ed.checkpoint();
                ed.anns.remove(i);
            }
        }
        (false, VK_ESCAPE) => {
            if ed.palette {
                ed.palette = false;
            } else if ed.tool == Tool::Crop {
                ed.tool = Tool::Select;
            } else {
                ed.selected = None;
            }
        }
        (false, VK_SPACE) => ed.space = true,
        (false, _) => {
            if let Some(i) = TOOLS.iter().position(|t| t.3 as u8 == c) {
                act(hwnd, ed, A_TOOL + i as u32);
            } else {
                return false;
            }
        }
        _ => return false,
    }
    true
}

fn zoom_by(ed: &mut Editor, k: f32, around: Option<Pt>) {
    let (z, o) = ed.view();
    let c = ed.canvas();
    let anchor = around.unwrap_or(pt((c.left + c.right) / 2.0, (c.top + c.bottom) / 2.0));
    let ip = pt((anchor.x - o.x) / z, (anchor.y - o.y) / z);
    let nz = (z * k).clamp(0.05, 32.0);
    ed.fit = false;
    ed.zoom = nz;
    ed.pan = Pt::default();
    let (_, base) = ed.view();
    ed.pan = pt(anchor.x - ip.x * nz - base.x, anchor.y - ip.y * nz - base.y);
}

fn cursor(ed: &Editor) -> PCWSTR {
    if ed.s.hover != 0 || ed.mouse.y < TOP {
        return IDC_ARROW;
    }
    if ed.space || matches!(ed.drag, Drag::Pan(_)) {
        return IDC_SIZEALL;
    }
    match ed.tool {
        Tool::Select => {
            let ip = ed.to_img(ed.mouse);
            let (z, _) = ed.view();
            if ed.anns.iter().any(|a| hit_ann(a, ip, 6.0 / z)) { IDC_SIZEALL } else { IDC_ARROW }
        }
        Tool::Text => IDC_IBEAM,
        Tool::Eraser | Tool::Step => IDC_HAND,
        _ => IDC_CROSS,
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        attach_state(hwnd, lp);
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let Some(ed) = state::<Editor>(hwnd) else { return DefWindowProcW(hwnd, msg, wp, lp) };
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            paint(ed);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_LBUTTONDOWN | WM_MBUTTONDOWN => {
            let sp = ed.s.dip(lp);
            let _ = SetFocus(Some(hwnd));
            let id = ed.s.hit(sp);
            if id != 0 {
                ed.s.pressed = id;
            } else if ed.palette {
                ed.palette = false;
            } else if sp.y >= TOP {
                SetCapture(hwnd);
                mouse_down(ed, sp, msg == WM_MBUTTONDOWN);
            }
            ed.s.invalidate();
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let sp = ed.s.dip(lp);
            let shift = (wp.0 & 0x0004) != 0;
            ed.s.mouse_move(sp);
            mouse_move(ed, sp, shift);
            ed.s.invalidate();
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            ed.s.mouse_leave();
            ed.s.invalidate();
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_MBUTTONUP => {
            let _ = ReleaseCapture();
            let sp = ed.s.dip(lp);
            let pressed = std::mem::take(&mut ed.s.pressed);
            if pressed != 0 {
                if ed.s.hit(sp) == pressed {
                    act(hwnd, ed, pressed);
                }
            } else {
                mouse_up(ed);
            }
            ed.s.invalidate();
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp.0 >> 16) & 0xFFFF) as i16 as f32 / 120.0;
            let ctrl = (wp.0 & 0x0008) != 0;
            let mut p = POINT { x: lparam_xy(lp).0, y: lparam_xy(lp).1 };
            let _ = ScreenToClient(hwnd, &mut p);
            let sp = pt(p.x as f32 / ed.s.scale, p.y as f32 / ed.s.scale);
            if ctrl {
                zoom_by(ed, 1.15f32.powf(delta), Some(sp));
            } else if !ed.fit {
                let shift = (wp.0 & 0x0004) != 0;
                if shift {
                    ed.pan.x += delta * 60.0;
                } else {
                    ed.pan.y += delta * 60.0;
                }
            } else {
                zoom_by(ed, 1.15f32.powf(delta), Some(sp));
            }
            ed.s.invalidate();
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if key(hwnd, ed, VIRTUAL_KEY(wp.0 as u16)) {
                ed.s.invalidate();
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, msg, wp, lp)
            }
        }
        WM_KEYUP => {
            if VIRTUAL_KEY(wp.0 as u16) == VK_SPACE {
                ed.space = false;
            }
            LRESULT(0)
        }
        WM_CHAR => {
            if let Some(i) = ed.editing {
                let ch = wp.0 as u32;
                if let Some(Ann { shape: Shape::Text(_, s), .. }) = ed.anns.get_mut(i) {
                    match ch {
                        8 => {
                            s.pop();
                        }
                        13 => s.push('\n'),
                        27 => {}
                        c if c >= 32 => {
                            if let Some(c) = char::from_u32(c) {
                                s.push(c);
                            }
                        }
                        _ => {}
                    }
                    ed.dirty = true;
                }
                ed.s.invalidate();
            }
            LRESULT(0)
        }
        WM_SETCURSOR if (lp.0 & 0xFFFF) as u32 == HTCLIENT => {
            let _ = SetCursor(LoadCursorW(None, cursor(ed)).ok());
            LRESULT(1)
        }
        WM_TIMER => {
            let _ = KillTimer(Some(hwnd), 1);
            ed.status.clear();
            ed.s.invalidate();
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            let mm = &mut *(lp.0 as *mut MINMAXINFO);
            let s = dpi_scale(hwnd);
            mm.ptMinTrackSize = POINT { x: (920.0 * s) as i32, y: (520.0 * s) as i32 };
            LRESULT(0)
        }
        WM_SIZE => {
            ed.s.resize();
            ed.s.invalidate();
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let r = &*(lp.0 as *const RECT);
            ed.s.drop_target();
            ed.bmp = None;
            ed.pix = None;
            let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            LRESULT(0)
        }
        WM_CLOSE => {
            commit_text(ed);
            if ed.dirty && !ed.anns.is_empty() {
                let r = MessageBoxW(Some(hwnd), w!("Save your changes to this snip?"), w!("Snipline"), MB_YESNOCANCEL | MB_ICONQUESTION);
                if r == IDCANCEL {
                    return LRESULT(0);
                }
                if r == IDYES {
                    act(hwnd, ed, A_SAVE);
                }
            }
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_NCDESTROY => {
            detach_state::<Editor>(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
