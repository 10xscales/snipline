//! The selection overlay. One window spans the virtual desktop and is created (with its Direct2D
//! target warmed up) at startup, so a hotkey costs one BitBlt, one texture upload and one present.
use crate::capture::{self, Monitor, Screen};
use crate::gfx::{self, Paint};
use crate::icons::icon;
use crate::output::Image;
use crate::settings;
use crate::util::*;
use std::cell::Cell;
use std::time::Instant;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    Rect,
    Window,
    Screen,
    Free,
    Text,
}
const MODES: [(Mode, &str, &str); 5] = [
    (Mode::Rect, "rect", "Rectangle"),
    (Mode::Window, "window", "Window"),
    (Mode::Screen, "screen", "Full screen"),
    (Mode::Free, "free", "Free-form"),
    (Mode::Text, "ocr", "Copy text from area"),
];
const DELAYS: [u32; 3] = [3, 5, 10];

#[derive(Clone, Copy, PartialEq)]
enum Btn {
    Mode(Mode),
    Delay,
    DelayPick(u32),
    Close,
}

pub enum Selection {
    Rect(RECT),
    Free(Vec<Pt>),
}

struct Overlay {
    hwnd: HWND,
    rt: Option<ID2D1HwndRenderTarget>,
    paint: Option<Paint>,
    bmp: Option<ID2D1Bitmap>,
    bmp_size: (u32, u32),
    screen: Option<Screen>,
    w: i32,
    h: i32,
    visible: bool,
    mode: Mode,
    mouse: Pt,
    down: Option<Pt>,
    cur: Pt,
    free: Vec<Pt>,
    space: Option<Pt>,
    windows: Vec<RECT>,
    monitors: Vec<Monitor>,
    tb_mon: Monitor,
    hits: Vec<(D2D_RECT_F, Btn)>,
    hover: Option<Btn>,
    menu: bool,
    activated: bool,
}

thread_local! {
    static HWND_CELL: Cell<isize> = const { Cell::new(0) };
    static COUNTDOWN: Cell<(isize, u32)> = const { Cell::new((0, 0)) };
    // Last rectangle snipped, in screen pixels, for R (repeat last area).
    static LAST_RECT: Cell<Option<RECT>> = const { Cell::new(None) };
}

fn hwnd() -> HWND {
    HWND(HWND_CELL.with(|c| c.get()) as *mut _)
}

fn with<R>(f: impl FnOnce(&mut Overlay) -> R) -> Option<R> {
    unsafe { state::<Overlay>(hwnd()).map(f) }
}

pub fn init() {
    register_class(w!("SniplineOverlay"), Some(proc), IDC_CROSS);
    register_class(w!("SniplineCountdown"), Some(countdown_proc), IDC_ARROW);
    let (x, y, w, h) = capture::virtual_rect();
    let st = Box::new(Overlay {
        hwnd: HWND::default(),
        rt: None,
        paint: None,
        bmp: None,
        bmp_size: (0, 0),
        screen: None,
        w,
        h,
        visible: false,
        mode: Mode::Rect,
        mouse: Pt::default(),
        down: None,
        cur: Pt::default(),
        free: Vec::new(),
        space: None,
        windows: Vec::new(),
        monitors: Vec::new(),
        tb_mon: capture::monitor_at(&capture::monitors(), 0, 0),
        hits: Vec::new(),
        hover: None,
        menu: false,
        activated: false,
    });
    unsafe {
        let h = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("SniplineOverlay"),
            w!("Snipline capture"),
            WS_POPUP,
            x,
            y,
            w,
            h,
            None,
            None,
            Some(hinstance()),
            Some(Box::into_raw(st) as *const _),
        )
        .expect("overlay window");
        HWND_CELL.with(|c| c.set(h.0 as isize));
        dwm_set(h, windows::Win32::Graphics::Dwm::DWMWA_TRANSITIONS_FORCEDISABLED, BOOL(1));
        // The GPU surface is created on first use so an idle Snipline holds no graphics memory.
        // Creating the very first one loads the graphics driver (300+ ms on some PCs), so do that
        // once, quietly, shortly after launch and let it go again.
        with(|o| o.hwnd = h);
        SetTimer(Some(h), TIMER_WARM, 1500, None);
    }
}

// GPU surface and screen copy are kept while snipping, then released when idle.
const TIMER_RELEASE: usize = 7;
const TIMER_WARM: usize = 8;
const RELEASE_MS: u32 = 20_000;

fn release(o: &mut Overlay) {
    o.rt = None;
    o.paint = None;
    o.bmp = None;
    o.bmp_size = (0, 0);
    o.screen = None;
}

fn ensure_target(o: &mut Overlay) {
    if o.rt.is_none() {
        if let Ok(rt) = gfx::hwnd_target(o.hwnd, o.w as u32, o.h as u32, 96.0) {
            o.paint = Some(Paint::new(&rt));
            o.rt = Some(rt);
            o.bmp = None;
        }
    }
}

pub fn is_visible() -> bool {
    with(|o| o.visible).unwrap_or(false)
}

/// Hotkey entry point: freeze the screen and show the overlay.
pub fn start(t0: Instant, source: &str) {
    let h = hwnd();
    let r = with(|o| {
        if o.visible {
            return None;
        }
        unsafe {
            let _ = KillTimer(Some(o.hwnd), TIMER_RELEASE);
        }
        if !capture::grab(&mut o.screen) {
            return None;
        }
        let t_grab = t0.elapsed();
        let s = o.screen.as_ref().unwrap();
        let (sx, sy, sw, sh) = (s.x, s.y, s.w, s.h);
        o.windows = capture::windows(o.hwnd);
        o.monitors = capture::monitors();
        let mut cp = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut cp);
        }
        o.tb_mon = capture::monitor_at(&o.monitors, cp.x, cp.y);
        for m in o.monitors.iter_mut().chain(std::iter::once(&mut o.tb_mon)) {
            for r in [&mut m.rect, &mut m.work] {
                r.left -= sx;
                r.right -= sx;
                r.top -= sy;
                r.bottom -= sy;
            }
        }
        for r in o.windows.iter_mut() {
            r.left -= sx;
            r.right -= sx;
            r.top -= sy;
            r.bottom -= sy;
        }
        if (sw, sh) != (o.w, o.h) {
            o.w = sw;
            o.h = sh;
            if let Some(rt) = &o.rt {
                if unsafe { rt.Resize(&D2D_SIZE_U { width: sw as u32, height: sh as u32 }) }.is_err() {
                    o.rt = None;
                }
            }
        }
        unsafe {
            let _ = SetWindowPos(o.hwnd, Some(HWND_TOPMOST), sx, sy, sw, sh, SWP_NOACTIVATE);
        }
        let t_a = t0.elapsed();
        ensure_target(o);
        let t_b = t0.elapsed();
        upload(o);
        let t_c = t0.elapsed();
        o.mode = match settings::get(|s| s.mode) {
            1 => Mode::Window,
            2 => Mode::Screen,
            3 => Mode::Free,
            _ => Mode::Rect,
        };
        o.mouse = pt((cp.x - sx) as f32, (cp.y - sy) as f32);
        o.down = None;
        o.free.clear();
        o.space = None;
        o.menu = false;
        o.hover = None;
        o.activated = false;
        o.visible = true;
        Some((t_grab, t_a, t_b, t_c))
    })
    .flatten();
    let Some((t_grab, t_a, t_b, t_c)) = r else { return };
    unsafe {
        cloak(h, true);
        let _ = ShowWindow(h, SW_SHOW);
        let t_d = t0.elapsed();
        with(render);
        let t_e = t0.elapsed();
        cloak(h, false);
        if std::env::var_os("SNIPLINE_DEBUG").is_some() {
            let ms = |d: std::time::Duration| d.as_secs_f64() * 1000.0;
            log_line(&format!("  prep {:.1} target {:.1} upload {:.1} show {:.1} render {:.1}", ms(t_a), ms(t_b), ms(t_c), ms(t_d), ms(t_e)));
        }
        force_foreground(h);
        let _ = SetFocus(Some(h));
    }
    log_line(&format!(
        "{source}: grab {:.1} ms, visible {:.1} ms",
        t_grab.as_secs_f64() * 1000.0,
        t0.elapsed().as_secs_f64() * 1000.0
    ));
}

fn upload(o: &mut Overlay) {
    let (Some(rt), Some(s)) = (&o.rt, &o.screen) else { return };
    let size = (s.w as u32, s.h as u32);
    if let (Some(bmp), true) = (&o.bmp, o.bmp_size == size) {
        if unsafe { bmp.CopyFromMemory(None, s.pixels().as_ptr() as *const _, size.0 * 4) }.is_ok() {
            return;
        }
    }
    o.bmp = gfx::bitmap(rt, size.0, size.1, s.pixels(), true).ok();
    o.bmp_size = size;
}

fn hide(o: &mut Overlay) {
    o.visible = false;
    o.down = None;
    unsafe {
        let _ = ReleaseCapture();
        cloak(o.hwnd, true);
        let _ = ShowWindow(o.hwnd, SW_HIDE);
        cloak(o.hwnd, false);
        SetTimer(Some(o.hwnd), TIMER_RELEASE, RELEASE_MS, None);
    }
}

fn tb_scale(o: &Overlay) -> f32 {
    o.tb_mon.scale.max(1.0)
}

fn sel_rect(o: &Overlay) -> Option<D2D_RECT_F> {
    let d = o.down?;
    let r = norm(d, o.cur);
    Some(rf(r.left.floor(), r.top.floor(), r.right.ceil(), r.bottom.ceil()))
}

fn rect_f(r: RECT) -> D2D_RECT_F {
    rf(r.left as f32, r.top as f32, r.right as f32, r.bottom as f32)
}

fn hover_target(o: &Overlay) -> Option<D2D_RECT_F> {
    if o.down.is_some() || o.hits.iter().any(|(r, _)| inside(r, o.mouse.x, o.mouse.y)) {
        return None;
    }
    let (x, y) = (o.mouse.x as i32, o.mouse.y as i32);
    match o.mode {
        Mode::Rect | Mode::Window | Mode::Text => o
            .windows
            .iter()
            .find(|r| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
            .map(|r| clip_screen(o, rect_f(*r))),
        Mode::Screen => o
            .monitors
            .iter()
            .find(|m| x >= m.rect.left && x < m.rect.right && y >= m.rect.top && y < m.rect.bottom)
            .map(|m| rect_f(m.rect)),
        Mode::Free => None,
    }
}

fn clip_screen(o: &Overlay, r: D2D_RECT_F) -> D2D_RECT_F {
    rf(r.left.max(0.0), r.top.max(0.0), r.right.min(o.w as f32), r.bottom.min(o.h as f32))
}

fn render(o: &mut Overlay) {
    ensure_target(o);
    if o.bmp.is_none() {
        upload(o);
    }
    let (Some(p), Some(bmp)) = (&o.paint, &o.bmp) else { return };
    let p = Paint { rt: p.rt.clone(), br: p.br.clone() };
    let bmp = bmp.clone();
    let (w, h) = (o.w as f32, o.h as f32);
    let s = tb_scale(o);
    unsafe {
        p.rt.BeginDraw();
        p.rt.SetTransform(&windows_numerics::Matrix3x2::identity());
        p.rt.DrawBitmap(&bmp, Some(&rf(0.0, 0.0, w, h)), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
    }
    let dim = 0.42;
    let clear = if o.mode == Mode::Free { None } else { sel_rect(o).or_else(|| hover_target(o)) };
    match clear {
        Some(r) => {
            p.fill(rf(0.0, 0.0, w, r.top), 0, dim);
            p.fill(rf(0.0, r.bottom, w, h), 0, dim);
            p.fill(rf(0.0, r.top, r.left, r.bottom), 0, dim);
            p.fill(rf(r.right, r.top, w, r.bottom), 0, dim);
            let dragging = o.down.is_some();
            p.stroke(inflate(r, 0.5), 0, 0.35, 3.0);
            p.stroke(inflate(r, 0.5), ACCENT, 1.0, if dragging { 1.5 } else { 2.0 * s });
            if dragging {
                for (cx, cy) in [(r.left, r.top), (r.right, r.top), (r.left, r.bottom), (r.right, r.bottom)] {
                    p.ellipse_fill(pt(cx, cy), 4.0 * s, 4.0 * s, ACCENT, 1.0);
                    p.ellipse(pt(cx, cy), 4.0 * s, 4.0 * s, ON_ACCENT, 0.6, 1.0);
                }
            }
            size_label(&p, o, r, s);
        }
        None => p.fill(rf(0.0, 0.0, w, h), 0, dim),
    }
    if o.mode == Mode::Free && o.free.len() > 1 {
        if let Some(geo) = gfx::path(&o.free, true) {
            unsafe {
                if let Ok(brush) = p.rt.CreateBitmapBrush(&bmp, None, None) {
                    p.rt.FillGeometry(&geo, &brush, None);
                }
            }
            p.geo(&geo, 0, 0.35, 3.0);
            p.geo(&geo, ACCENT, 1.0, 1.5);
        }
    }
    if settings::get(|s| s.magnifier) && o.hover.is_none() && !o.menu {
        magnifier(&p, o, &bmp, s);
    }
    toolbar(&p, o, s);
    unsafe {
        if let Err(e) = p.rt.EndDraw(None, None) {
            if e.code() == D2DERR_RECREATE_TARGET {
                o.rt = None;
                o.paint = None;
                o.bmp = None;
            }
        }
    }
}

fn size_label(p: &Paint, o: &Overlay, r: D2D_RECT_F, s: f32) {
    let txt = format!("{} × {}", (r.right - r.left) as i32, (r.bottom - r.top) as i32);
    let tw = gfx::text_width(&txt, 12.0 * s, 400, true) + 16.0 * s;
    let th = 24.0 * s;
    let mut x = r.left;
    let mut y = r.bottom + 8.0 * s;
    if y + th > o.h as f32 - 4.0 {
        y = (r.bottom - th - 8.0 * s).max(4.0);
        x += 8.0 * s;
    }
    x = x.clamp(4.0, (o.w as f32 - tw - 4.0).max(4.0));
    let b = rwh(x, y, tw, th);
    p.rfill(b, 6.0 * s, SIDEBAR, 0.94);
    p.rstroke(b, 6.0 * s, LINE, 1.0, 1.0);
    p.mono(&txt, b, 12.0 * s, 1, TEXT, 1.0);
}

fn magnifier(p: &Paint, o: &Overlay, bmp: &ID2D1Bitmap, s: f32) {
    let Some(screen) = &o.screen else { return };
    let (mx, my) = (o.mouse.x.floor(), o.mouse.y.floor());
    if mx < 0.0 || my < 0.0 || mx >= o.w as f32 || my >= o.h as f32 {
        return;
    }
    let cells = 13.0;
    let box_ = 117.0 * s;
    let cell = box_ / cells;
    let strip = 26.0 * s;
    let mut x = mx + 22.0 * s;
    let mut y = my + 22.0 * s;
    if x + box_ > o.w as f32 - 4.0 {
        x = mx - 22.0 * s - box_;
    }
    if y + box_ + strip > o.h as f32 - 4.0 {
        y = my - 22.0 * s - box_ - strip;
    }
    let frame = rwh(x, y, box_, box_ + strip);
    p.shadow(frame, 10.0 * s);
    p.rfill(frame, 10.0 * s, SIDEBAR, 1.0);
    let lens = rwh(x, y, box_, box_);
    let half = (cells / 2.0).floor();
    let src = rf(mx - half, my - half, mx - half + cells, my - half + cells);
    p.clip(rf(x + 1.0, y + 1.0, x + box_ - 1.0, y + box_));
    p.fill(lens, 0, 1.0);
    unsafe { p.rt.DrawBitmap(bmp, Some(&lens), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, Some(&src)) };
    p.unclip();
    let c = rwh(x + half * cell, y + half * cell, cell, cell);
    p.stroke(c, 0, 0.8, 2.0);
    p.stroke(c, 0xFFFFFF, 1.0, 1.0);
    let i = ((my as i32 * screen.w + mx as i32) * 4) as usize;
    let px = &screen.pixels()[i..i + 4];
    let hex = format!("#{:02X}{:02X}{:02X}", px[2], px[1], px[0]);
    let sw = rwh(x + 8.0 * s, y + box_ + 7.0 * s, 12.0 * s, 12.0 * s);
    p.rfill(sw, 3.0 * s, ((px[2] as u32) << 16) | ((px[1] as u32) << 8) | px[0] as u32, 1.0);
    p.rstroke(sw, 3.0 * s, LINE, 1.0, 1.0);
    p.mono(&hex, rwh(x + 26.0 * s, y + box_, box_ - 30.0 * s, strip), 11.0 * s, 0, TEXT, 1.0);
    p.mono("C", rwh(x, y + box_, box_ - 8.0 * s, strip), 10.0 * s, 2, MUTED, 0.8);
    p.rstroke(frame, 10.0 * s, LINE, 1.0, 1.0);
}

fn toolbar(p: &Paint, o: &mut Overlay, s: f32) {
    let btn = 40.0 * s;
    let pad = 6.0 * s;
    let gap = 2.0 * s;
    let sep = 13.0 * s;
    let delay_w = 40.0 * s;
    let width = pad * 2.0 + btn * 5.0 + gap * 4.0 + sep + delay_w + sep + btn;
    let mon = o.tb_mon.rect;
    let x0 = ((mon.left + mon.right) as f32 - width) / 2.0;
    let y0 = mon.top as f32 + 14.0 * s;
    let bar = rwh(x0, y0, width, btn + pad * 2.0);
    p.shadow(bar, 12.0 * s);
    p.rfill(bar, 12.0 * s, SIDEBAR, 0.97);
    p.rstroke(bar, 12.0 * s, LINE, 1.0, 1.0);
    o.hits.clear();
    let mut x = x0 + pad;
    let y = y0 + pad;
    let mut tip: Option<String> = None;
    for (i, (mode, name, label)) in MODES.iter().enumerate() {
        let r = rwh(x, y, btn, btn);
        let active = o.mode == *mode;
        let hover = o.hover == Some(Btn::Mode(*mode));
        if active {
            p.rfill(r, 8.0 * s, ACCENT, 1.0);
        } else if hover {
            p.rfill(r, 8.0 * s, RAISED, 1.0);
        }
        icon(p, name, x + btn / 2.0, y + btn / 2.0, 20.0 * s, if active { ON_ACCENT } else { TEXT }, 1.0);
        if hover {
            tip = Some(format!("{label}   {}", i + 1));
        }
        o.hits.push((r, Btn::Mode(*mode)));
        x += btn + gap;
    }
    x += sep - gap;
    p.fill(rwh(x - sep / 2.0, y + 10.0 * s, 1.0, btn - 20.0 * s), LINE, 1.0);
    let dr = rwh(x, y, delay_w, btn);
    if o.hover == Some(Btn::Delay) || o.menu {
        p.rfill(dr, 8.0 * s, RAISED, 1.0);
        tip = Some("Snip after a delay".into());
    }
    icon(p, "timer", x + delay_w / 2.0, y + btn / 2.0, 20.0 * s, TEXT, 1.0);
    o.hits.push((dr, Btn::Delay));
    x += delay_w + sep;
    p.fill(rwh(x - sep / 2.0, y + 10.0 * s, 1.0, btn - 20.0 * s), LINE, 1.0);
    let cr = rwh(x, y, btn, btn);
    if o.hover == Some(Btn::Close) {
        p.rfill(cr, 8.0 * s, RAISED, 1.0);
        tip = Some("Close   Esc".into());
    }
    icon(p, "close", x + btn / 2.0, y + btn / 2.0, 18.0 * s, TEXT, 1.0);
    o.hits.push((cr, Btn::Close));

    let below = bar.bottom + 8.0 * s;
    if o.menu {
        let mw = 132.0 * s;
        let ih = 34.0 * s;
        let m = rwh(dr.left + delay_w / 2.0 - mw / 2.0, below, mw, ih * 3.0 + 8.0 * s);
        p.shadow(m, 10.0 * s);
        p.rfill(m, 10.0 * s, SIDEBAR, 0.98);
        p.rstroke(m, 10.0 * s, LINE, 1.0, 1.0);
        for (i, d) in DELAYS.iter().enumerate() {
            let r = rwh(m.left + 4.0 * s, m.top + 4.0 * s + i as f32 * ih, mw - 8.0 * s, ih);
            if o.hover == Some(Btn::DelayPick(*d)) {
                p.rfill(r, 6.0 * s, RAISED, 1.0);
            }
            p.text(&format!("In {d} seconds"), rf(r.left + 12.0 * s, r.top, r.right, r.bottom), 13.0 * s, 400, 0, TEXT, 1.0);
            o.hits.push((r, Btn::DelayPick(*d)));
        }
        return;
    }
    let hint = tip.unwrap_or_else(|| {
        match o.mode {
            Mode::Rect if LAST_RECT.with(|c| c.get()).is_some() => "Drag to snip, or click a window  ·  R repeats the last area",
            Mode::Rect => "Drag to snip, or click a window",
            Mode::Window => "Click a window",
            Mode::Screen => "Click a screen  ·  A for all screens",
            Mode::Free => "Draw around what you want",
            Mode::Text => "Drag over text to copy it",
        }
        .to_string()
    });
    if o.down.is_none() {
        let tw = gfx::text_width(&hint, 12.0 * s, 400, false) + 22.0 * s;
        let r = rwh(x0 + width / 2.0 - tw / 2.0, below, tw, 26.0 * s);
        p.rfill(r, 13.0 * s, SIDEBAR, 0.9);
        p.text(&hint, r, 12.0 * s, 400, 1, MUTED, 1.0);
    }
}

fn btn_at(o: &Overlay, x: f32, y: f32) -> Option<Btn> {
    o.hits.iter().rev().find(|(r, _)| inside(r, x, y)).map(|(_, b)| *b)
}

fn set_mode(o: &mut Overlay, m: Mode) {
    o.mode = m;
    o.down = None;
    o.free.clear();
    // Copy-text is a one-off choice; the next snip starts in the last picture mode.
    let idx = MODES.iter().position(|x| x.0 == m).unwrap_or(0) as u8;
    if idx < 4 {
        settings::update(|s| s.mode = idx);
    }
}

fn finish(o: &mut Overlay, sel: Selection) {
    let mode = o.mode;
    let Some(screen) = &o.screen else { return };
    let bounds = match &sel {
        Selection::Rect(r) => *r,
        Selection::Free(pts) => {
            let (mut l, mut t, mut r, mut b) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
            for p in pts {
                l = l.min(p.x);
                t = t.min(p.y);
                r = r.max(p.x);
                b = b.max(p.y);
            }
            RECT { left: l.floor() as i32, top: t.floor() as i32, right: r.ceil() as i32, bottom: b.ceil() as i32 }
        }
    };
    let l = bounds.left.clamp(0, screen.w);
    let t = bounds.top.clamp(0, screen.h);
    let r = bounds.right.clamp(0, screen.w);
    let b = bounds.bottom.clamp(0, screen.h);
    if r - l < 2 || b - t < 2 {
        return;
    }
    let mut img = Image::crop(screen.pixels(), screen.w as u32, l as u32, t as u32, (r - l) as u32, (b - t) as u32);
    if let Selection::Free(pts) = &sel {
        mask(&mut img, pts, l as f32, t as f32);
    }
    let origin = POINT { x: screen.x + l, y: screen.y + t };
    if matches!(sel, Selection::Rect(_)) {
        LAST_RECT.with(|c| c.set(Some(RECT { left: origin.x, top: origin.y, right: screen.x + r, bottom: screen.y + b })));
    }
    hide(o);
    crate::captured(img, mode == Mode::Text, origin);
}

/// Clear pixels outside a free-form outline (even-odd scanline fill).
fn mask(img: &mut Image, pts: &[Pt], ox: f32, oy: f32) {
    let n = pts.len();
    let mut xs: Vec<f32> = Vec::new();
    for y in 0..img.h as usize {
        let sy = y as f32 + 0.5 + oy;
        xs.clear();
        for i in 0..n {
            let (a, b) = (pts[i], pts[(i + 1) % n]);
            if (a.y <= sy) != (b.y <= sy) {
                xs.push(a.x + (sy - a.y) / (b.y - a.y) * (b.x - a.x) - ox);
            }
        }
        xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let row = &mut img.px[y * img.w as usize * 4..(y + 1) * img.w as usize * 4];
        let mut inside = false;
        let mut k = 0;
        for x in 0..img.w as usize {
            let cx = x as f32 + 0.5;
            while k < xs.len() && xs[k] <= cx {
                inside = !inside;
                k += 1;
            }
            if !inside {
                row[x * 4..x * 4 + 4].copy_from_slice(&[0, 0, 0, 0]);
            }
        }
    }
}

fn click_commit(o: &mut Overlay) {
    match o.mode {
        Mode::Free => {
            if o.free.len() > 2 {
                let pts = std::mem::take(&mut o.free);
                finish(o, Selection::Free(pts));
            }
        }
        _ => {
            let r = sel_rect(o).filter(|r| r.right - r.left >= 3.0 && r.bottom - r.top >= 3.0).filter(|_| o.mode != Mode::Window && o.mode != Mode::Screen);
            let target = r.or_else(|| {
                o.down = None;
                hover_target(o)
            });
            if let Some(r) = target {
                finish(o, Selection::Rect(RECT { left: r.left as i32, top: r.top as i32, right: r.right as i32, bottom: r.bottom as i32 }));
            }
        }
    }
    o.down = None;
}

fn start_delay(o: &mut Overlay, secs: u32) {
    hide(o);
    let (sx, sy) = o.screen.as_ref().map(|s| (s.x, s.y)).unwrap_or((0, 0));
    let mut r = o.tb_mon.rect;
    r.left += sx;
    r.right += sx;
    r.top += sy;
    r.bottom += sy;
    countdown(r, o.tb_mon.scale, secs);
}

/// Delayed snip: count down on the monitor under the cursor, then snip.
pub fn delayed(secs: u32) {
    let mut cp = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut cp);
    }
    let m = capture::monitor_at(&capture::monitors(), cp.x, cp.y);
    countdown(m.rect, m.scale, secs);
}

fn countdown(mon: RECT, scale: f32, secs: u32) {
    unsafe {
        let s = scale.max(1.0);
        let (w, h) = ((120.0 * s) as i32, (120.0 * s) as i32);
        let x = (mon.left + mon.right) / 2 - w / 2;
        let y = (mon.top + mon.bottom) / 2 - h / 2;
        if let Ok(cw) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
            w!("SniplineCountdown"),
            w!("Snipline countdown"),
            WS_POPUP,
            x,
            y,
            w,
            h,
            None,
            None,
            Some(hinstance()),
            None,
        ) {
            let _ = SetLayeredWindowAttributes(cw, COLORREF(0), 235, LWA_ALPHA);
            dwm_set(cw, windows::Win32::Graphics::Dwm::DWMWA_WINDOW_CORNER_PREFERENCE, windows::Win32::Graphics::Dwm::DWMWCP_ROUND);
            COUNTDOWN.with(|c| c.set((cw.0 as isize, secs)));
            let _ = ShowWindow(cw, SW_SHOWNOACTIVATE);
            let _ = InvalidateRect(Some(cw), None, true);
            SetTimer(Some(cw), 1, 1000, None);
        }
    }
}

unsafe extern "system" fn countdown_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER => {
            let (h, left) = COUNTDOWN.with(|c| c.get());
            if left <= 1 {
                let _ = KillTimer(Some(hwnd), 1);
                let _ = DestroyWindow(hwnd);
                COUNTDOWN.with(|c| c.set((0, 0)));
                // Let the compositor remove the countdown before freezing the screen.
                post_task(|| start(Instant::now(), "delay"));
            } else {
                COUNTDOWN.with(|c| c.set((h, left - 1)));
                let _ = InvalidateRect(Some(hwnd), None, true);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            if let Ok(rt) = gfx::hwnd_target(hwnd, rc.right as u32, rc.bottom as u32, 96.0 * dpi_scale(hwnd)) {
                let p = Paint::new(&rt);
                let s = 1.0;
                let (w, h) = (rc.right as f32 / dpi_scale(hwnd), rc.bottom as f32 / dpi_scale(hwnd));
                rt.BeginDraw();
                p.clear(SIDEBAR);
                let left = COUNTDOWN.with(|c| c.get()).1;
                p.text(&left.to_string(), rf(0.0, 0.0, w, h - 18.0 * s), 52.0, 600, 1, ACCENT, 1.0);
                p.text("Get ready", rf(0.0, h - 40.0, w, h - 12.0), 12.0, 400, 1, MUTED, 1.0);
                let _ = rt.EndDraw(None, None);
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn redraw(o: &mut Overlay) {
    render(o);
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        attach_state(hwnd, lp);
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let Some(o) = state::<Overlay>(hwnd) else { return DefWindowProcW(hwnd, msg, wp, lp) };
    match msg {
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lp);
            let p = pt(x as f32, y as f32);
            if let (Some(anchor), Some(d)) = (o.space, o.down) {
                let (dx, dy) = (p.x - anchor.x, p.y - anchor.y);
                o.down = Some(pt(d.x + dx, d.y + dy));
                o.cur = pt(o.cur.x + dx, o.cur.y + dy);
                o.space = Some(p);
            } else if o.down.is_some() {
                o.cur = p;
                if o.mode == Mode::Free && o.free.last().map(|l| (l.x - p.x).abs() + (l.y - p.y).abs() >= 1.5).unwrap_or(true) {
                    o.free.push(p);
                }
            }
            o.mouse = p;
            o.hover = if o.down.is_none() { btn_at(o, p.x, p.y) } else { None };
            redraw(o);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_xy(lp);
            let p = pt(x as f32, y as f32);
            if let Some(b) = btn_at(o, p.x, p.y) {
                match b {
                    Btn::Mode(m) => {
                        o.menu = false;
                        set_mode(o, m);
                    }
                    Btn::Delay => o.menu = !o.menu,
                    Btn::DelayPick(d) => {
                        o.menu = false;
                        start_delay(o, d);
                        return LRESULT(0);
                    }
                    Btn::Close => {
                        hide(o);
                        return LRESULT(0);
                    }
                }
                redraw(o);
                return LRESULT(0);
            }
            o.menu = false;
            o.down = Some(p);
            o.cur = p;
            o.free.clear();
            if o.mode == Mode::Free {
                o.free.push(p);
            }
            SetCapture(hwnd);
            redraw(o);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let _ = ReleaseCapture();
            if o.down.is_some() {
                let (x, y) = lparam_xy(lp);
                o.cur = pt(x as f32, y as f32);
                click_commit(o);
                if o.visible {
                    redraw(o);
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            if o.down.is_some() || o.menu {
                o.down = None;
                o.free.clear();
                o.menu = false;
                let _ = ReleaseCapture();
                redraw(o);
            } else {
                hide(o);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = VIRTUAL_KEY(wp.0 as u16);
            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
            match vk {
                VK_ESCAPE => {
                    if o.down.is_some() || o.menu {
                        o.down = None;
                        o.free.clear();
                        o.menu = false;
                        let _ = ReleaseCapture();
                        redraw(o);
                    } else {
                        hide(o);
                    }
                }
                VK_SPACE => {
                    if o.down.is_some() && o.space.is_none() {
                        o.space = Some(o.mouse);
                    }
                }
                VK_RETURN => {
                    o.down = None;
                    click_commit(o);
                }
                VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN => {
                    let d = if shift { 10 } else { 1 };
                    let mut cp = POINT::default();
                    let _ = GetCursorPos(&mut cp);
                    match vk {
                        VK_LEFT => cp.x -= d,
                        VK_RIGHT => cp.x += d,
                        VK_UP => cp.y -= d,
                        _ => cp.y += d,
                    }
                    let _ = SetCursorPos(cp.x, cp.y);
                }
                _ => {
                    let c = wp.0 as u8;
                    match c {
                        b'1'..=b'5' => {
                            set_mode(o, MODES[(c - b'1') as usize].0);
                            redraw(o);
                        }
                        b'A' => {
                            let (w, h) = (o.w, o.h);
                            finish(o, Selection::Rect(RECT { left: 0, top: 0, right: w, bottom: h }));
                        }
                        b'R' => {
                            if let (Some(last), Some(s)) = (LAST_RECT.with(|c| c.get()), &o.screen) {
                                let (sx, sy) = (s.x, s.y);
                                finish(o, Selection::Rect(RECT { left: last.left - sx, top: last.top - sy, right: last.right - sx, bottom: last.bottom - sy }));
                            }
                        }
                        b'C' => {
                            if let Some(s) = &o.screen {
                                let (mx, my) = (o.mouse.x as i32, o.mouse.y as i32);
                                if mx >= 0 && my >= 0 && mx < s.w && my < s.h {
                                    let i = ((my * s.w + mx) * 4) as usize;
                                    let px = &s.pixels()[i..i + 4];
                                    let hex = format!("#{:02X}{:02X}{:02X}", px[2], px[1], px[0]);
                                    hide(o);
                                    crate::output::copy_text(&hex);
                                    crate::popup::message(&format!("Copied color {hex}"), "Paste it anywhere.");
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            LRESULT(0)
        }
        WM_KEYUP => {
            if VIRTUAL_KEY(wp.0 as u16) == VK_SPACE {
                o.space = None;
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let over = o.hits.iter().any(|(r, _)| inside(r, o.mouse.x, o.mouse.y));
            let _ = SetCursor(LoadCursorW(None, if over { IDC_ARROW } else { IDC_CROSS }).ok());
            LRESULT(1)
        }
        WM_ACTIVATE => {
            if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
                if o.visible && o.activated {
                    hide(o);
                }
            } else {
                o.activated = true;
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            if o.visible {
                render(o);
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_TIMER if wp.0 == TIMER_WARM => {
            let _ = KillTimer(Some(hwnd), TIMER_WARM);
            if !o.visible && o.rt.is_none() {
                let t = Instant::now();
                ensure_target(o);
                if let Some(rt) = &o.rt {
                    rt.BeginDraw();
                    rt.Clear(None);
                    let _ = rt.EndDraw(None, None);
                }
                release(o);
                if std::env::var_os("SNIPLINE_DEBUG").is_some() {
                    log_line(&format!("warm-up {:.1} ms", t.elapsed().as_secs_f64() * 1000.0));
                }
            }
            LRESULT(0)
        }
        WM_TIMER if wp.0 == TIMER_RELEASE => {
            let _ = KillTimer(Some(hwnd), TIMER_RELEASE);
            if !o.visible {
                release(o);
                let open = [w!("SniplineEditor"), w!("SniplineHome"), w!("SniplinePin")]
                    .iter()
                    .any(|c| FindWindowW(*c, None).is_ok());
                if !open && !crate::popup::is_visible() {
                    gfx::reset();
                } else {
                    SetTimer(Some(hwnd), TIMER_RELEASE, RELEASE_MS, None);
                }
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_DPICHANGED | WM_GETDPISCALEDSIZE => LRESULT(0),
        WM_DISPLAYCHANGE => {
            o.rt = None;
            o.paint = None;
            o.bmp = None;
            LRESULT(0)
        }
        WM_NCDESTROY => {
            detach_state::<Overlay>(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
