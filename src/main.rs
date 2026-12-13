#![windows_subsystem = "windows"]
//! Snipline 2: a native Windows 11 screen snipping tool by SolveNex.
mod capture;
mod editor;
mod gfx;
mod home;
mod hook;
mod icons;
mod install;
mod ocr;
mod output;
mod overlay;
mod pin;
mod popup;
mod settings;
mod ui;
mod util;

use output::Image;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Arc;
use std::time::Instant;
use util::*;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub static HOTKEY_OK: AtomicBool = AtomicBool::new(false);
static INSTANCE_MUTEX: AtomicIsize = AtomicIsize::new(0);

/// Let another copy (the freshly installed one) become the running instance.
pub fn release_instance() {
    let h = HANDLE(INSTANCE_MUTEX.swap(0, Ordering::SeqCst) as *mut _);
    if !h.is_invalid() {
        unsafe {
            let _ = windows::Win32::System::Threading::ReleaseMutex(h);
            let _ = CloseHandle(h);
        }
    }
}
const HOTKEY_SNIP: i32 = 1;

thread_local! {
    static LAST: RefCell<Option<(Arc<Image>, Option<std::path::PathBuf>)>> = const { RefCell::new(None) };
}

pub fn last_capture() -> Option<(Arc<Image>, Option<std::path::PathBuf>)> {
    LAST.with(|l| l.borrow().clone())
}

/// Called by the overlay once a region is chosen.
pub fn captured(img: Image, text_mode: bool, origin: POINT) {
    let img = Arc::new(img);
    if text_mode {
        popup::message("Reading text…", "");
        if std::env::var_os("SNIPLINE_DEBUG").is_some() {
            let _ = output::save_png(&data_dir().join("last-ocr.png"), &img);
        }
        ocr::extract(img, |r| match { log_line(&format!("ocr: {:?}", r.as_ref().map(|t| t.len()))); r } {
            Ok(t) if !t.trim().is_empty() => {
                output::copy_text(&t);
                let lines = t.lines().count();
                popup::message("Text copied", &format!("{lines} line{} ready to paste.", if lines == 1 { "" } else { "s" }));
            }
            Ok(_) => popup::message("No text found", "Try a larger area or zoom in first."),
            Err(e) => popup::message("Couldn't read text", &e),
        });
        return;
    }
    let (copy, save, edit) = settings::get(|s| (s.copy_to_clipboard, s.auto_save, s.open_editor));
    let copied = copy && output::copy_image(img.clone());
    let path = if save {
        let p = output::new_capture_path();
        output::save_async(p.clone(), img.clone(), |r| {
            if let Err(e) = r {
                popup::message("Couldn't save the snip", &e);
            }
        });
        Some(p)
    } else {
        None
    };
    LAST.with(|l| *l.borrow_mut() = Some((img.clone(), path.clone())));
    if edit {
        editor::open(img, path);
    } else {
        popup::show_capture(img, path, copied, origin);
    }
}

pub fn snip(source: &str) {
    if overlay::is_visible() {
        return;
    }
    overlay::start(Instant::now(), source);
}

pub fn open_snips_folder() {
    let d = output::save_dir();
    let _ = std::fs::create_dir_all(&d);
    open_path(&d.to_string_lossy());
}

pub fn quit() {
    output::render_all();
    hook::configure(false, false);
    unsafe { PostQuitMessage(0) };
}

/// Lets Win32 menus follow the dark system theme (uxtheme ordinals 135/136).
fn dark_menus() {
    unsafe {
        if let Ok(ux) = LoadLibraryW(w!("uxtheme.dll")) {
            if let Some(f) = GetProcAddress(ux, PCSTR(135 as *const u8)) {
                let set_mode: extern "system" fn(i32) -> i32 = std::mem::transmute(f);
                set_mode(1);
            }
            if let Some(f) = GetProcAddress(ux, PCSTR(136 as *const u8)) {
                let flush: extern "system" fn() = std::mem::transmute(f);
                flush();
            }
        }
    }
}

unsafe extern "system" fn main_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_HOTKEY if wp.0 as i32 == HOTKEY_SNIP => {
            snip("Ctrl+Shift+S");
            LRESULT(0)
        }
        WM_APP_TRIGGER => {
            snip(if wp.0 == 1 { "Win+Shift+S" } else { "Print Screen" });
            LRESULT(0)
        }
        WM_APP_SHOW_HOME => {
            home::show();
            LRESULT(0)
        }
        WM_APP_QUIT => {
            quit();
            LRESULT(0)
        }
        WM_APP_TASK => {
            run_task(lp);
            LRESULT(0)
        }
        WM_RENDERFORMAT => {
            output::render_png();
            LRESULT(0)
        }
        WM_RENDERALLFORMATS => {
            output::render_all();
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn main() {
    let background = std::env::args().any(|a| a == "--background");
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if std::env::args().any(|a| a == "--uninstall") {
            install::uninstall();
            return;
        }
        // Double-clicking the downloaded exe installs (or updates) Snipline and opens the installed
        // copy. `--install` does the same quietly, leaving it in the background. `--portable` skips it.
        let quiet = std::env::args().any(|a| a == "--install");
        let portable = std::env::args().any(|a| a == "--portable");
        if quiet || (!portable && !background && !install::is_installed_copy()) {
            match install::install() {
                Ok(()) => {
                    let dst = install::installed_exe();
                    settings::apply_startup_path(settings::get(|s| s.start_with_windows), &dst);
                    let mut cmd = std::process::Command::new(&dst);
                    if quiet {
                        cmd.arg("--background");
                    }
                    let _ = cmd.spawn();
                }
                Err(e) => {
                    MessageBoxW(None, &HSTRING::from(e), w!("Snipline"), MB_ICONERROR);
                }
            }
            return;
        }
        // The installer hands over right after releasing its instance; give it a moment.
        let mut mutex = CreateMutexW(None, true, w!("Local\\SolveNex.Snipline.2"));
        if GetLastError() == ERROR_ALREADY_EXISTS && std::env::args().any(|a| a == "--installed") {
            if let Ok(m) = mutex {
                let _ = CloseHandle(m);
            }
            std::thread::sleep(std::time::Duration::from_millis(800));
            mutex = CreateMutexW(None, true, w!("Local\\SolveNex.Snipline.2"));
        }
        if let Ok(m) = &mutex {
            INSTANCE_MUTEX.store(m.0 as isize, Ordering::SeqCst);
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Ok(other) = FindWindowW(w!("SniplineMain"), None) {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                let _ = PostMessageW(Some(other), WM_APP_SHOW_HOME, WPARAM(0), LPARAM(0));
            }
            return;
        }
        dark_menus();
        register_class(w!("SniplineMain"), Some(main_proc), IDC_ARROW);
        let main = CreateWindowExW(WS_EX_TOOLWINDOW, w!("SniplineMain"), w!("Snipline"), WS_POPUP, 0, 0, 0, 0, None, None, Some(hinstance()), None)
            .expect("main window");
        set_main(main);

        HOTKEY_OK.store(RegisterHotKey(Some(main), HOTKEY_SNIP, MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT, b'S' as u32).is_ok(), Ordering::SeqCst);
        overlay::init();
        let (wss, prt, startup, welcomed) = settings::get(|s| (s.replace_win_shift_s, s.replace_print_screen, s.start_with_windows, s.welcomed));
        hook::configure(wss, prt);
        if install::is_installed_copy() {
            settings::apply_startup(startup);
        }
        // No tray icon by design: Snipline runs quietly in the background. Opening it again
        // (Start menu) shows the home window, which has Settings and Quit.
        if !background || !welcomed || !HOTKEY_OK.load(Ordering::SeqCst) {
            home::show();
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = UnregisterHotKey(Some(main), HOTKEY_SNIP);
    }
}
