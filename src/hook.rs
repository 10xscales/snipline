//! Optional low-level keyboard hook that takes Win+Shift+S and Print Screen away from the
//! Windows Snipping Tool while Snipline runs. It lives on its own thread so capture work
//! on the UI thread never delays keystrokes, and it only posts a message: no work inside the hook.
use crate::util::*;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

static WIN_SHIFT_S: AtomicBool = AtomicBool::new(false);
static PRINT_SCREEN: AtomicBool = AtomicBool::new(false);
static SWALLOWING_S: AtomicBool = AtomicBool::new(false);
static THREAD: AtomicU32 = AtomicU32::new(0);
const TAG: usize = 0x534E_4950; // "SNIP": marks our own injected key

pub fn configure(win_shift_s: bool, print_screen: bool) {
    WIN_SHIFT_S.store(win_shift_s, Ordering::SeqCst);
    PRINT_SCREEN.store(print_screen, Ordering::SeqCst);
    let running = THREAD.load(Ordering::SeqCst) != 0;
    let want = win_shift_s || print_screen;
    if want && !running {
        std::thread::spawn(run);
    } else if !want && running {
        let id = THREAD.swap(0, Ordering::SeqCst);
        unsafe {
            let _ = PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

fn run() {
    unsafe {
        THREAD.store(GetCurrentThreadId(), Ordering::SeqCst);
        let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(proc), Some(hinstance()), 0);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if let Ok(h) = hook {
            let _ = UnhookWindowsHookEx(h);
        }
    }
}

fn down(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(vk.0 as i32) < 0 }
}

/// A harmless unassigned key so releasing Win does not open the Start menu.
unsafe fn mask_win_release() {
    let key = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0xE8), wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: TAG } },
    };
    let inputs = [key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)];
    SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
}

unsafe extern "system" fn proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let k = &*(lp.0 as *const KBDLLHOOKSTRUCT);
        if k.dwExtraInfo != TAG {
            let is_down = wp.0 as u32 == WM_KEYDOWN || wp.0 as u32 == WM_SYSKEYDOWN;
            let vk = k.vkCode;
            if vk == b'S' as u32 && WIN_SHIFT_S.load(Ordering::Relaxed) {
                if is_down {
                    let win = down(VK_LWIN) || down(VK_RWIN);
                    if win && down(VK_SHIFT) && !down(VK_CONTROL) && !down(VK_MENU) {
                        if !SWALLOWING_S.swap(true, Ordering::Relaxed) {
                            let _ = PostMessageW(Some(main_hwnd()), WM_APP_TRIGGER, WPARAM(1), LPARAM(0));
                            mask_win_release();
                        }
                        return LRESULT(1);
                    }
                } else if SWALLOWING_S.swap(false, Ordering::Relaxed) {
                    return LRESULT(1);
                }
            }
            if vk == VK_SNAPSHOT.0 as u32 && PRINT_SCREEN.load(Ordering::Relaxed) && !down(VK_MENU) && !down(VK_CONTROL) {
                if is_down {
                    let _ = PostMessageW(Some(main_hwnd()), WM_APP_TRIGGER, WPARAM(2), LPARAM(0));
                }
                return LRESULT(1);
            }
        }
    }
    CallNextHookEx(None, code, wp, lp)
}
