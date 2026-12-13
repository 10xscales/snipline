//! Home window: new snip, the "replace Snipping Tool" switch, and settings.
use crate::gfx::{self, Paint};
use crate::output;
use crate::settings;
use crate::ui::{self, Kind, Surface};
use crate::util::*;
use std::cell::Cell;
use std::sync::atomic::Ordering;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;

const W: f32 = 820.0;
const H: f32 = 568.0;
const RH: f32 = 58.0;
const ID_SNIP: u32 = 1;
const ID_DELAY: u32 = 2;
const ID_FOLDER: u32 = 3;
const ID_REPLACE: u32 = 4;
const ID_RESTORE: u32 = 5;
const ID_PRTSC: u32 = 6;
const ID_TOGGLE: u32 = 10;
const ID_CHANGE: u32 = 20;
const ID_QUIT: u32 = 30;
const ID_INSTALL: u32 = 31;

const TOGGLES: [(&str, &str); 5] = [
    ("Copy to clipboard", "Every snip is ready to paste."),
    ("Save snips automatically", "PNG files in your snips folder."),
    ("Open the editor after each snip", "Instead of the small preview card."),
    ("Show the magnifier", "Pixel zoom and color while selecting."),
    ("Start with Windows", "Keeps Ctrl+Shift+S ready after sign-in."),
];

struct Home {
    s: Surface,
    logo: Option<ID2D1Bitmap>,
}

thread_local! {
    static HWND_CELL: Cell<isize> = const { Cell::new(0) };
}

pub fn show() {
    let existing = HWND(HWND_CELL.with(|c| c.get()) as *mut _);
    unsafe {
        if !existing.is_invalid() && IsWindow(Some(existing)).as_bool() {
            let _ = ShowWindow(existing, SW_RESTORE);
            force_foreground(existing);
            return;
        }
        use std::sync::Once;
        static REG: Once = Once::new();
        REG.call_once(|| register_class(w!("SniplineHome"), Some(proc), IDC_ARROW));
        let mut cp = POINT::default();
        let _ = GetCursorPos(&mut cp);
        let m = crate::capture::monitor_at(&crate::capture::monitors(), cp.x, cp.y);
        let dpi = (m.scale * 96.0) as u32;
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut r = RECT { left: 0, top: 0, right: (W * m.scale) as i32, bottom: (H * m.scale) as i32 };
        let _ = AdjustWindowRectExForDpi(&mut r, style, false, WINDOW_EX_STYLE(0), dpi);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let x = (m.work.left + m.work.right - w) / 2;
        let y = (m.work.top + m.work.bottom - h) / 2;
        let st = Box::new(Home { s: Surface::new(), logo: None });
        let Ok(hwnd) = CreateWindowExW(WINDOW_EX_STYLE(0), w!("SniplineHome"), w!("Snipline"), style, x, y, w, h, None, None, Some(hinstance()), Some(Box::into_raw(st) as *const _)) else {
            return;
        };
        if let Some(st) = state::<Home>(hwnd) {
            st.s.hwnd = hwnd;
        }
        style_frame(hwnd, WINDOW);
        HWND_CELL.with(|c| c.set(hwnd.0 as isize));
        let _ = ShowWindow(hwnd, SW_SHOW);
        force_foreground(hwnd);
    }
    settings::update(|s| s.welcomed = true);
}

fn load_logo(rt: &ID2D1RenderTarget, px: i32) -> Option<ID2D1Bitmap> {
    unsafe {
        let icon = LoadImageW(Some(hinstance()), PCWSTR(1 as *const u16), IMAGE_ICON, px, px, LR_DEFAULTCOLOR).ok()?;
        let hicon = HICON(icon.0);
        gfx::g(|g| {
            let src = g.wic.CreateBitmapFromHICON(hicon).ok()?;
            let conv = g.wic.CreateFormatConverter().ok()?;
            conv.Initialize(&src, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeMedianCut).ok()?;
            let bmp = rt.CreateBitmapFromWicBitmap(&conv, None).ok();
            let _ = DestroyIcon(hicon);
            bmp
        })
    }
}

fn card(p: &Paint, r: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F) {
    p.rfill(r, 14.0, SIDEBAR, 1.0);
    p.rstroke(inflate(r, -0.5), 14.0, LINE, 1.0, 1.0);
}

fn paint(st: &mut Home) {
    let Some(p) = st.s.begin() else { return };
    let (w, h) = st.s.size();
    p.clear(WINDOW);
    let set = settings::get(|s| s.clone());
    let hotkey_ok = crate::HOTKEY_OK.load(Ordering::SeqCst);

    // Left column.
    let lx = 28.0;
    let lw = 370.0;
    if st.logo.is_none() {
        st.logo = load_logo(&p.rt, (48.0 * st.s.scale) as i32);
    }
    if let Some(logo) = &st.logo {
        gfx::draw_hq(&p.rt, logo, rwh(lx, 22.0, 48.0, 48.0), None, 1.0);
    }
    p.text("Snipline", rf(lx + 62.0, 20.0, lx + lw, 48.0), 24.0, 600, 0, TEXT, 1.0);
    p.text("Capture. Copy. Done.", rf(lx + 62.0, 48.0, lx + lw, 70.0), 13.0, 400, 0, MUTED, 1.0);

    let mut y = 96.0;
    let snip = rwh(lx, y, lw, 56.0);
    ui::button(&p, &mut st.s, ID_SNIP, snip, "", None, Kind::Primary);
    crate::icons::icon(&p, "camera", snip.left + 30.0, snip.top + 28.0, 22.0, ON_ACCENT, 1.0);
    p.text("New snip", rf(snip.left + 52.0, snip.top, snip.right, snip.bottom), 16.0, 600, 0, ON_ACCENT, 1.0);
    ui::keychip(&p, "Ctrl+Shift+S", snip.right - 16.0, snip.top + 28.0, true);
    y += 56.0 + 10.0;
    if !hotkey_ok {
        let r = rwh(lx, y, lw, 54.0);
        p.rfill(r, 10.0, C_ERROR, 0.12);
        p.rstroke(inflate(r, -0.5), 10.0, C_ERROR, 0.6, 1.0);
        p.text("Ctrl+Shift+S is taken by another app.", rf(r.left + 14.0, r.top + 6.0, r.right - 10.0, r.top + 28.0), 13.0, 600, 0, TEXT, 1.0);
        p.text("Often an older Snipline. Quit it, then reopen Snipline.", rf(r.left + 14.0, r.top + 26.0, r.right - 10.0, r.bottom - 6.0), 12.0, 400, 0, MUTED, 1.0);
        y += 54.0 + 10.0;
    }
    let half = (lw - 10.0) / 2.0;
    ui::button(&p, &mut st.s, ID_DELAY, rwh(lx, y, half, 40.0), "Snip in 5 s", Some("timer"), Kind::Secondary);
    ui::button(&p, &mut st.s, ID_FOLDER, rwh(lx + half + 10.0, y, half, 40.0), "Snips folder", Some("folder"), Kind::Secondary);
    y += 40.0 + 20.0;

    // Replace the Windows Snipping Tool shortcut.
    let on = set.replace_win_shift_s;
    let c = rwh(lx, y, lw, h - y - 66.0);
    card(&p, c);
    let cx = c.left + 18.0;
    let cw = c.right - c.left - 36.0;
    p.text("Windows shortcut", rf(cx, c.top + 14.0, cx + cw, c.top + 38.0), 15.0, 600, 0, TEXT, 1.0);
    if on {
        let chip = rwh(c.right - 18.0 - 44.0, c.top + 16.0, 44.0, 22.0);
        p.rfill(chip, 11.0, C_SUCCESS, 0.18);
        p.text("On", chip, 12.0, 600, 1, C_SUCCESS, 1.0);
    }
    let body = if on { ["Win + Shift + S opens Snipline instead of", "the Windows Snipping Tool while Snipline runs."] } else { ["Make Win + Shift + S open Snipline instead of", "the Windows Snipping Tool. Undo it any time."] };
    p.text(body[0], rf(cx, c.top + 42.0, cx + cw, c.top + 62.0), 12.5, 400, 0, MUTED, 1.0);
    p.text(body[1], rf(cx, c.top + 60.0, cx + cw, c.top + 80.0), 12.5, 400, 0, MUTED, 1.0);
    let br = rwh(cx, c.top + 92.0, cw, 44.0);
    if on {
        ui::button(&p, &mut st.s, ID_RESTORE, br, "Restore Windows Snipping Tool", None, Kind::Secondary);
    } else {
        ui::button(&p, &mut st.s, ID_REPLACE, br, "Use Snipline for Win + Shift + S", Some("check"), Kind::Primary);
    }
    let ry = br.bottom + 14.0;
    if ry + 34.0 < c.bottom {
        p.fill(rwh(cx, ry, cw, 1.0), LINE, 1.0);
        p.text("Print Screen key opens Snipline too", rf(cx, ry + 6.0, cx + cw - 50.0, ry + 40.0), 13.0, 400, 0, TEXT, 1.0);
        ui::toggle(&p, &mut st.s, ID_PRTSC, cx + cw, ry + 23.0, set.replace_print_screen);
        st.s.add(rwh(cx, ry + 6.0, cw, 34.0), ID_PRTSC);
    }

    // Right column: settings.
    let rx = 422.0;
    let rw = w - rx - 28.0;
    p.text("Settings", rf(rx, 20.0, rx + rw, 48.0), 15.0, 600, 0, TEXT, 1.0);
    let sc = rwh(rx, 58.0, rw, 5.0 * RH + 8.0);
    card(&p, sc);
    let vals = [set.copy_to_clipboard, set.auto_save, set.open_editor, set.magnifier, set.start_with_windows];
    for (i, ((title, sub), v)) in TOGGLES.iter().zip(vals).enumerate() {
        let ry = sc.top + 4.0 + i as f32 * RH;
        let row = rwh(rx + 4.0, ry, rw - 8.0, RH);
        let id = ID_TOGGLE + i as u32;
        if st.s.hover == id {
            p.rfill(row, 10.0, RAISED, 0.6);
        }
        p.text(title, rf(rx + 18.0, ry + 7.0, rx + rw - 70.0, ry + 29.0), 13.5, 400, 0, TEXT, 1.0);
        p.text(sub, rf(rx + 18.0, ry + 27.0, rx + rw - 70.0, ry + 47.0), 12.0, 400, 0, MUTED, 1.0);
        ui::toggle(&p, &mut st.s, id, rx + rw - 18.0, ry + RH / 2.0, v);
        st.s.add(row, id);
        if i < 4 {
            p.fill(rwh(rx + 18.0, ry + RH, rw - 36.0, 1.0), LINE, 0.6);
        }
    }
    let fy = sc.bottom + 16.0;
    let fc = rwh(rx, fy, rw, 74.0);
    card(&p, fc);
    p.text("Snips folder", rf(rx + 18.0, fy + 10.0, rx + rw - 110.0, fy + 32.0), 13.5, 400, 0, TEXT, 1.0);
    let dir = output::save_dir().to_string_lossy().to_string();
    p.clip(rf(rx + 18.0, fy + 32.0, rx + rw - 110.0, fy + 62.0));
    p.text(&dir, rf(rx + 18.0, fy + 32.0, rx + rw + 400.0, fy + 58.0), 12.0, 400, 0, MUTED, 1.0);
    p.unclip();
    ui::button(&p, &mut st.s, ID_CHANGE, rwh(rx + rw - 96.0, fy + 20.0, 80.0, 34.0), "Change", None, Kind::Secondary);

    // Footer.
    p.fill(rwh(0.0, h - 52.0, w, 1.0), LINE, 0.7);
    p.text(&format!("Snipline {APP_VERSION}  ·  by SolveNex  ·  Free"), rf(28.0, h - 52.0, w / 2.0, h), 12.0, 400, 0, MUTED, 1.0);
    if crate::install::is_installed_copy() {
        p.text("Esc closes this. Snipline keeps running; open it from Start to come back.", rf(w / 2.0 - 120.0, h - 52.0, w - 150.0, h), 12.0, 400, 2, MUTED, 0.8);
    } else {
        p.text("Not installed yet. Installing needs no admin rights.", rf(w / 2.0 - 160.0, h - 52.0, w - 300.0, h), 12.0, 400, 2, MUTED, 0.9);
        ui::button(&p, &mut st.s, ID_INSTALL, rwh(w - 284.0, h - 44.0, 140.0, 36.0), "Install Snipline", None, Kind::Primary);
    }
    ui::button(&p, &mut st.s, ID_QUIT, rwh(w - 136.0, h - 44.0, 108.0, 36.0), "Quit Snipline", None, Kind::Ghost);
    st.s.end(p);
}

fn click(hwnd: HWND, st: &mut Home, id: u32) {
    match id {
        ID_SNIP => {
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            // Give the compositor a moment to remove this window before freezing the screen.
            std::thread::spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(150));
                post_task(|| crate::snip("home"));
            });
            let _ = st;
        }
        ID_DELAY => {
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            crate::overlay::delayed(5);
        }
        ID_FOLDER => crate::open_snips_folder(),
        ID_REPLACE | ID_RESTORE => {
            let on = id == ID_REPLACE;
            settings::update(|s| s.replace_win_shift_s = on);
            let (a, b) = settings::get(|s| (s.replace_win_shift_s, s.replace_print_screen));
            crate::hook::configure(a, b);
        }
        ID_PRTSC => {
            settings::update(|s| s.replace_print_screen = !s.replace_print_screen);
            let (a, b) = settings::get(|s| (s.replace_win_shift_s, s.replace_print_screen));
            crate::hook::configure(a, b);
        }
        x if (ID_TOGGLE..ID_TOGGLE + 5).contains(&x) => {
            settings::update(|s| match x - ID_TOGGLE {
                0 => s.copy_to_clipboard = !s.copy_to_clipboard,
                1 => s.auto_save = !s.auto_save,
                2 => s.open_editor = !s.open_editor,
                3 => s.magnifier = !s.magnifier,
                _ => s.start_with_windows = !s.start_with_windows,
            });
            if x - ID_TOGGLE == 4 && crate::install::is_installed_copy() {
                settings::apply_startup(settings::get(|s| s.start_with_windows));
            }
        }
        ID_CHANGE => {
            if let Some(dir) = output::pick_folder(hwnd) {
                settings::update(|s| s.save_dir = Some(dir.to_string_lossy().to_string()));
            }
        }
        ID_INSTALL => match crate::install::install() {
            Ok(()) => {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                crate::install::hand_over();
            }
            Err(e) => unsafe {
                MessageBoxW(Some(hwnd), &HSTRING::from(e), w!("Snipline"), MB_OK | MB_ICONERROR);
            },
        },
        ID_QUIT => {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            crate::quit();
        }
        _ => {}
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        attach_state(hwnd, lp);
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let Some(st) = state::<Home>(hwnd) else { return DefWindowProcW(hwnd, msg, wp, lp) };
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            paint(st);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if st.s.mouse_move(st.s.dip(lp)) {
                st.s.invalidate();
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if st.s.mouse_leave() {
                st.s.invalidate();
            }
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
            if id != 0 && id == pressed {
                click(hwnd, st, id);
            }
            if IsWindow(Some(hwnd)).as_bool() {
                st.s.invalidate();
            }
            LRESULT(0)
        }
        WM_SETCURSOR if (lp.0 & 0xFFFF) as u32 == HTCLIENT => {
            let id = st.s.hover;
            let _ = SetCursor(LoadCursorW(None, if id != 0 { IDC_HAND } else { IDC_ARROW }).ok());
            LRESULT(1)
        }
        WM_KEYDOWN if VIRTUAL_KEY(wp.0 as u16) == VK_ESCAPE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_ACTIVATE => {
            st.s.invalidate();
            LRESULT(0)
        }
        WM_SIZE => {
            st.s.resize();
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let r = &*(lp.0 as *const RECT);
            st.s.drop_target();
            st.logo = None;
            let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_DESTROY => {
            HWND_CELL.with(|c| c.set(0));
            LRESULT(0)
        }
        WM_NCDESTROY => {
            detach_state::<Home>(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
