//! Per-user install built into the exe: no admin, no separate setup program.
//! %LOCALAPPDATA%\Programs\Snipline\Snipline.exe, a Start menu shortcut, an Apps & features entry.
use crate::settings;
use crate::util::*;
use std::path::PathBuf;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const UNINSTALL_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\SolveNex.Snipline");

pub fn install_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_default();
    base.join("Programs").join("Snipline")
}
pub fn installed_exe() -> PathBuf {
    install_dir().join("Snipline.exe")
}

pub fn is_installed_copy() -> bool {
    let me = std::env::current_exe().ok().and_then(|p| p.canonicalize().ok());
    let target = installed_exe().canonicalize().ok();
    me.is_some() && me == target
}

fn start_menu_link() -> PathBuf {
    unsafe {
        if let Ok(p) = SHGetKnownFolderPath(&FOLDERID_Programs, KNOWN_FOLDER_FLAG(0), None) {
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as *const _));
            return PathBuf::from(s).join("Snipline.lnk");
        }
    }
    PathBuf::new()
}

fn reg_str(key: HKEY, name: &str, value: &str) {
    let v = wide(value);
    unsafe {
        let _ = RegSetValueExW(key, &HSTRING::from(name), Some(0), REG_SZ, Some(std::slice::from_raw_parts(v.as_ptr() as *const u8, v.len() * 2)));
    }
}
fn reg_dword(key: HKEY, name: &str, value: u32) {
    unsafe {
        let _ = RegSetValueExW(key, &HSTRING::from(name), Some(0), REG_DWORD, Some(&value.to_le_bytes()));
    }
}

fn make_shortcut(target: &PathBuf) -> Result<()> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(target.to_string_lossy().as_ref()))?;
        link.SetDescription(w!("Snipline, by SolveNex. Capture. Copy. Done."))?;
        link.SetIconLocation(&HSTRING::from(target.to_string_lossy().as_ref()), 0)?;
        let file: IPersistFile = link.cast()?;
        file.Save(&HSTRING::from(start_menu_link().to_string_lossy().as_ref()), true)
    }
}

/// Copy this exe into place, register it, then hand over to the installed copy.
pub fn install() -> std::result::Result<(), String> {
    let src = std::env::current_exe().map_err(|e| e.to_string())?;
    let dst = installed_exe();
    std::fs::create_dir_all(install_dir()).map_err(|e| e.to_string())?;
    stop_running();
    // The old exe can stay locked for a moment after its process exits.
    let mut copied = std::fs::copy(&src, &dst);
    for _ in 0..10 {
        if copied.is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        copied = std::fs::copy(&src, &dst);
    }
    copied.map_err(|e| format!("Couldn't copy Snipline: {e}"))?;
    make_shortcut(&dst).map_err(|e| format!("Couldn't create the Start menu shortcut: {}", e.message()))?;
    unsafe {
        let mut key = HKEY::default();
        if RegCreateKeyW(HKEY_CURRENT_USER, UNINSTALL_KEY, &mut key).is_ok() {
            let exe = dst.to_string_lossy().to_string();
            reg_str(key, "DisplayName", "Snipline");
            reg_str(key, "DisplayVersion", APP_VERSION);
            reg_str(key, "Publisher", "SolveNex");
            reg_str(key, "DisplayIcon", &exe);
            reg_str(key, "InstallLocation", &install_dir().to_string_lossy());
            reg_str(key, "UninstallString", &format!("\"{exe}\" --uninstall"));
            reg_dword(key, "NoModify", 1);
            reg_dword(key, "NoRepair", 1);
            reg_dword(key, "EstimatedSize", (std::fs::metadata(&dst).map(|m| m.len()).unwrap_or(0) / 1024) as u32);
            let _ = RegCloseKey(key);
        }
    }
    Ok(())
}

/// Updating: ask a running Snipline to quit and wait (up to 3 s) for it to go.
fn stop_running() {
    unsafe {
        let Ok(h) = FindWindowW(w!("SniplineMain"), None) else { return };
        let _ = PostMessageW(Some(h), WM_APP_QUIT, WPARAM(0), LPARAM(0));
        for _ in 0..30 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            if FindWindowW(w!("SniplineMain"), None).is_err() {
                break;
            }
        }
    }
}

/// After install: let the installed copy take over (Run key, single instance).
pub fn hand_over() {
    crate::release_instance();
    let dst = installed_exe();
    settings::apply_startup_path(settings::get(|s| s.start_with_windows), &dst);
    let _ = std::process::Command::new(&dst).arg("--installed").spawn();
    crate::quit();
}

/// `Snipline.exe --uninstall` (from Settings > Apps).
pub fn uninstall() {
    unsafe {
        let r = MessageBoxW(None, w!("Remove Snipline from this PC?\n\nYour saved snips are kept."), w!("Uninstall Snipline"), MB_YESNO | MB_ICONQUESTION);
        if r != IDYES {
            return;
        }
        // Ask a running Snipline to quit.
        if let Ok(h) = FindWindowW(w!("SniplineMain"), None) {
            let _ = PostMessageW(Some(h), WM_APP_QUIT, WPARAM(0), LPARAM(0));
            std::thread::sleep(std::time::Duration::from_millis(600));
        }
        crate::hook::configure(false, false);
        settings::apply_startup(false);
        let _ = std::fs::remove_file(start_menu_link());
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, UNINSTALL_KEY);
        // A running exe can't delete itself: remove the folder just after we exit.
        let dir = install_dir();
        let cmd = format!("/c ping 127.0.0.1 -n 3 > nul & rmdir /s /q \"{}\"", dir.to_string_lossy());
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("cmd.exe").raw_arg(cmd).creation_flags(0x0800_0000).spawn();
        MessageBoxW(None, w!("Snipline was removed. Your snips are still in your Pictures folder."), w!("Snipline"), MB_OK | MB_ICONINFORMATION);
    }
}
