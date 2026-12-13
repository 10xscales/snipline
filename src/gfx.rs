//! Direct2D / DirectWrite / WIC: factories, a painter with one reusable brush, text and geometry helpers.
use crate::util::*;
use std::cell::RefCell;
use std::collections::HashMap;
use windows::core::*;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows_numerics::{Matrix3x2, Vector2};

pub struct Gfx {
    pub d2d: ID2D1Factory,
    pub dw: IDWriteFactory,
    pub wic: IWICImagingFactory,
    pub round: ID2D1StrokeStyle,
    pub dash: ID2D1StrokeStyle,
    formats: RefCell<HashMap<(u32, u32, u8, bool), IDWriteTextFormat>>,
}

thread_local! {
    static GFX: RefCell<Option<std::rc::Rc<Gfx>>> = const { RefCell::new(None) };
}

pub fn g<R>(f: impl FnOnce(&Gfx) -> R) -> R {
    let gfx = GFX.with(|c| c.borrow_mut().get_or_insert_with(|| std::rc::Rc::new(unsafe { Gfx::new() })).clone());
    f(&gfx)
}

/// Drop the factories (and with them the cached GPU device) while nothing is on screen.
pub fn reset() {
    GFX.with(|c| *c.borrow_mut() = None);
}

impl Gfx {
    unsafe fn new() -> Gfx {
        let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).expect("Direct2D");
        let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).expect("DirectWrite");
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).expect("WIC");
        let props = |dash| D2D1_STROKE_STYLE_PROPERTIES {
            startCap: D2D1_CAP_STYLE_ROUND,
            endCap: D2D1_CAP_STYLE_ROUND,
            dashCap: D2D1_CAP_STYLE_FLAT,
            lineJoin: D2D1_LINE_JOIN_ROUND,
            miterLimit: 10.0,
            dashStyle: dash,
            dashOffset: 0.0,
        };
        let round = d2d.CreateStrokeStyle(&props(D2D1_DASH_STYLE_SOLID), None).unwrap();
        let dash = d2d.CreateStrokeStyle(&props(D2D1_DASH_STYLE_CUSTOM), Some(&[4.0, 3.0])).unwrap();
        Gfx { d2d, dw, wic, round, dash, formats: RefCell::new(HashMap::new()) }
    }

    pub fn format(&self, size: f32, weight: u32, align: u8, mono: bool) -> IDWriteTextFormat {
        let key = ((size * 10.0) as u32, weight, align, mono);
        if let Some(f) = self.formats.borrow().get(&key) {
            return f.clone();
        }
        let family = if mono { w!("Cascadia Mono") } else if size >= 20.0 { w!("Segoe UI Variable Display") } else { w!("Segoe UI Variable Text") };
        let f = unsafe {
            let f = self
                .dw
                .CreateTextFormat(family, None, DWRITE_FONT_WEIGHT(weight as i32), DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("en-us"))
                .unwrap();
            let _ = f.SetTextAlignment(match align {
                1 => DWRITE_TEXT_ALIGNMENT_CENTER,
                2 => DWRITE_TEXT_ALIGNMENT_TRAILING,
                _ => DWRITE_TEXT_ALIGNMENT_LEADING,
            });
            let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            f
        };
        self.formats.borrow_mut().insert(key, f.clone());
        f
    }
}

pub fn col(hex: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((hex >> 16) & 0xFF) as f32 / 255.0,
        g: ((hex >> 8) & 0xFF) as f32 / 255.0,
        b: (hex & 0xFF) as f32 / 255.0,
        a,
    }
}
pub fn v2(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}
pub fn vp(p: Pt) -> Vector2 {
    Vector2 { X: p.x, Y: p.y }
}

pub fn hwnd_target(hwnd: HWND, w: u32, h: u32, dpi: f32) -> Result<ID2D1HwndRenderTarget> {
    g(|g| unsafe {
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: dpi,
            dpiY: dpi,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let hp = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd,
            pixelSize: D2D_SIZE_U { width: w.max(1), height: h.max(1) },
            presentOptions: D2D1_PRESENT_OPTIONS_IMMEDIATELY,
        };
        g.d2d.CreateHwndRenderTarget(&props, &hp)
    })
}

/// BGRA pixels (premultiplied, or alpha ignored) to a bitmap on `rt`.
pub fn bitmap(rt: &ID2D1RenderTarget, w: u32, h: u32, px: &[u8], ignore_alpha: bool) -> Result<ID2D1Bitmap> {
    unsafe {
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: if ignore_alpha { D2D1_ALPHA_MODE_IGNORE } else { D2D1_ALPHA_MODE_PREMULTIPLIED },
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        rt.CreateBitmap(D2D_SIZE_U { width: w, height: h }, Some(px.as_ptr() as *const _), w * 4, &props)
    }
}

/// Draw with high-quality cubic filtering when the target supports it (Windows 8+).
pub fn draw_hq(rt: &ID2D1RenderTarget, bmp: &ID2D1Bitmap, dst: D2D_RECT_F, src: Option<D2D_RECT_F>, opacity: f32) {
    unsafe {
        if let Ok(dc) = rt.cast::<ID2D1DeviceContext>() {
            dc.DrawBitmap(bmp, Some(&dst), opacity, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, src.as_ref().map(|r| r as *const _), None);
        } else {
            rt.DrawBitmap(bmp, Some(&dst), opacity, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, src.as_ref().map(|r| r as *const _));
        }
    }
}

pub fn path(pts: &[Pt], closed: bool) -> Option<ID2D1PathGeometry> {
    if pts.len() < 2 {
        return None;
    }
    g(|g| unsafe {
        let geo = g.d2d.CreatePathGeometry().ok()?;
        let s = geo.Open().ok()?;
        s.BeginFigure(vp(pts[0]), if closed { D2D1_FIGURE_BEGIN_FILLED } else { D2D1_FIGURE_BEGIN_HOLLOW });
        for p in &pts[1..] {
            s.AddLine(vp(*p));
        }
        s.EndFigure(if closed { D2D1_FIGURE_END_CLOSED } else { D2D1_FIGURE_END_OPEN });
        s.Close().ok()?;
        Some(geo)
    })
}

/// Smooth freehand stroke through midpoints with quadratic curves.
pub fn smooth_path(pts: &[Pt]) -> Option<ID2D1PathGeometry> {
    if pts.len() < 3 {
        return path(pts, false);
    }
    g(|g| unsafe {
        let geo = g.d2d.CreatePathGeometry().ok()?;
        let s = geo.Open().ok()?;
        s.BeginFigure(vp(pts[0]), D2D1_FIGURE_BEGIN_HOLLOW);
        for i in 1..pts.len() - 1 {
            let m = pt((pts[i].x + pts[i + 1].x) / 2.0, (pts[i].y + pts[i + 1].y) / 2.0);
            s.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT { point1: vp(pts[i]), point2: vp(m) });
        }
        s.AddLine(vp(*pts.last().unwrap()));
        s.EndFigure(D2D1_FIGURE_END_OPEN);
        s.Close().ok()?;
        Some(geo)
    })
}

pub fn text_width(s: &str, size: f32, weight: u32, mono: bool) -> f32 {
    g(|g| unsafe {
        let f = g.format(size, weight, 0, mono);
        let Ok(layout) = g.dw.CreateTextLayout(&utf16(s), &f, 10000.0, 1000.0) else { return 0.0 };
        let mut m = DWRITE_TEXT_METRICS::default();
        let _ = layout.GetMetrics(&mut m);
        m.widthIncludingTrailingWhitespace
    })
}

pub struct Paint {
    pub rt: ID2D1RenderTarget,
    pub br: ID2D1SolidColorBrush,
}

impl Paint {
    pub fn new(rt: &ID2D1RenderTarget) -> Paint {
        let br = unsafe { rt.CreateSolidColorBrush(&col(0, 1.0), None).unwrap() };
        Paint { rt: rt.clone(), br }
    }
    fn c(&self, c: u32, a: f32) -> &ID2D1SolidColorBrush {
        unsafe { self.br.SetColor(&col(c, a)) };
        &self.br
    }
    pub fn clear(&self, c: u32) {
        unsafe { self.rt.Clear(Some(&col(c, 1.0))) }
    }
    pub fn fill(&self, r: D2D_RECT_F, c: u32, a: f32) {
        unsafe { self.rt.FillRectangle(&r, self.c(c, a)) }
    }
    pub fn stroke(&self, r: D2D_RECT_F, c: u32, a: f32, w: f32) {
        unsafe { self.rt.DrawRectangle(&r, self.c(c, a), w, None) }
    }
    pub fn stroke_dash(&self, r: D2D_RECT_F, c: u32, a: f32, w: f32) {
        g(|g| unsafe { self.rt.DrawRectangle(&r, self.c(c, a), w, &g.dash) })
    }
    pub fn rfill(&self, r: D2D_RECT_F, rad: f32, c: u32, a: f32) {
        unsafe { self.rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: rad, radiusY: rad }, self.c(c, a)) }
    }
    pub fn rstroke(&self, r: D2D_RECT_F, rad: f32, c: u32, a: f32, w: f32) {
        unsafe { self.rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: rad, radiusY: rad }, self.c(c, a), w, None) }
    }
    pub fn line(&self, a: Pt, b: Pt, c: u32, al: f32, w: f32) {
        g(|g| unsafe { self.rt.DrawLine(vp(a), vp(b), self.c(c, al), w, &g.round) })
    }
    pub fn ellipse_fill(&self, ctr: Pt, rx: f32, ry: f32, c: u32, a: f32) {
        unsafe { self.rt.FillEllipse(&D2D1_ELLIPSE { point: vp(ctr), radiusX: rx, radiusY: ry }, self.c(c, a)) }
    }
    pub fn ellipse(&self, ctr: Pt, rx: f32, ry: f32, c: u32, a: f32, w: f32) {
        unsafe { self.rt.DrawEllipse(&D2D1_ELLIPSE { point: vp(ctr), radiusX: rx, radiusY: ry }, self.c(c, a), w, None) }
    }
    pub fn geo(&self, geo: &ID2D1PathGeometry, c: u32, a: f32, w: f32) {
        g(|g| unsafe { self.rt.DrawGeometry(geo, self.c(c, a), w, &g.round) })
    }
    pub fn geo_fill(&self, geo: &ID2D1PathGeometry, c: u32, a: f32) {
        unsafe { self.rt.FillGeometry(geo, self.c(c, a), None) }
    }
    pub fn poly(&self, pts: &[Pt], closed: bool, c: u32, a: f32, w: f32) {
        if let Some(geo) = path(pts, closed) {
            self.geo(&geo, c, a, w);
        }
    }
    pub fn poly_fill(&self, pts: &[Pt], c: u32, a: f32) {
        if let Some(geo) = path(pts, true) {
            self.geo_fill(&geo, c, a);
        }
    }
    /// Single-line text in `r`, vertically centered. align: 0 left, 1 center, 2 right.
    pub fn text(&self, s: &str, r: D2D_RECT_F, size: f32, weight: u32, align: u8, c: u32, a: f32) {
        self.text_ex(s, r, size, weight, align, false, c, a)
    }
    pub fn mono(&self, s: &str, r: D2D_RECT_F, size: f32, align: u8, c: u32, a: f32) {
        self.text_ex(s, r, size, 400, align, true, c, a)
    }
    fn text_ex(&self, s: &str, r: D2D_RECT_F, size: f32, weight: u32, align: u8, mono: bool, c: u32, a: f32) {
        g(|g| unsafe {
            let f = g.format(size, weight, align, mono);
            self.rt.DrawText(&utf16(s), &f, &r, self.c(c, a), D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
        })
    }
    pub fn set_transform(&self, m: &Matrix3x2) {
        unsafe { self.rt.SetTransform(m) }
    }
    pub fn clip(&self, r: D2D_RECT_F) {
        unsafe { self.rt.PushAxisAlignedClip(&r, D2D1_ANTIALIAS_MODE_ALIASED) }
    }
    pub fn unclip(&self) {
        unsafe { self.rt.PopAxisAlignedClip() }
    }
    pub fn shadow(&self, r: D2D_RECT_F, rad: f32) {
        for i in 1..=6 {
            let d = i as f32 * 1.5;
            self.rfill(rf(r.left - d, r.top - d + 2.0, r.right + d, r.bottom + d + 2.0), rad + d, 0, 0.045);
        }
    }
}

/// Raw read-back of a WIC bitmap (PBGRA) into a byte vector.
pub fn wic_pixels(bmp: &IWICBitmap, w: u32, h: u32) -> Option<Vec<u8>> {
    unsafe {
        let lock = bmp.Lock(&WICRect { X: 0, Y: 0, Width: w as i32, Height: h as i32 }, WICBitmapLockRead.0 as u32).ok()?;
        let stride = lock.GetStride().ok()? as usize;
        let mut size = 0u32;
        let mut ptr = std::ptr::null_mut();
        lock.GetDataPointer(&mut size, &mut ptr).ok()?;
        let src = std::slice::from_raw_parts(ptr, size as usize);
        let mut out = vec![0u8; (w * h * 4) as usize];
        for y in 0..h as usize {
            let row = w as usize * 4;
            out[y * row..(y + 1) * row].copy_from_slice(&src[y * stride..y * stride + row]);
        }
        Some(out)
    }
}

/// Offscreen software target backed by a WIC bitmap (for export).
pub fn wic_target(w: u32, h: u32) -> Option<(IWICBitmap, ID2D1RenderTarget)> {
    g(|g| unsafe {
        let bmp = g.wic.CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad).ok()?;
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let rt = g.d2d.CreateWicBitmapRenderTarget(&bmp, &props).ok()?;
        Some((bmp, rt))
    })
}
