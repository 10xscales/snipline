//! Settings in %LOCALAPPDATA%\Solvenex\Snipline\snipline2.json, plus the Start-with-Windows Run key.
use crate::util::*;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use windows::core::*;
use windows::Win32::System::Registry::*;

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Settings {
    pub copy_to_clipboard: bool,
    pub auto_save: bool,
    pub open_editor: bool,
    pub magnifier: bool,
    pub replace_win_shift_s: bool,
    pub replace_print_screen: bool,
    pub start_with_windows: bool,
    pub save_dir: Option<String>,
    pub mode: u8,
    pub pen_color: u32,
    pub pen_size: u8,
    pub welcomed: bool,
    /// Bumped when a default changes for people who already have a settings file.
    #[serde(default)] // a file without this field is rev 0, not the current rev
    pub defaults_rev: u8,
}

const DEFAULTS_REV: u8 = 1;

impl Default for Settings {
    fn default() -> Self {
        Settings {
            copy_to_clipboard: true,
            auto_save: true,
            open_editor: false,
            magnifier: true,
            replace_win_shift_s: true,
            replace_print_screen: false,
            start_with_windows: true,
            save_dir: None,
            mode: 0,
            pen_color: 0xF26D6D,
            pen_size: 1,
            welcomed: false,
            defaults_rev: DEFAULTS_REV,
        }
    }
}

thread_local! {
    static SETTINGS: RefCell<Settings> = RefCell::new(load());
}

fn file() -> std::path::PathBuf {
    data_dir().join("snipline2.json")
}

fn load() -> Settings {
    let text = std::fs::read_to_string(file()).ok();
    // Tolerate a UTF-8 BOM (Notepad and PowerShell add one) instead of silently falling back to defaults.
    let mut s: Settings = text
        .as_deref()
        .and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).ok())
        .unwrap_or_default();
    if s.defaults_rev < 1 {
        // Rev 1 (2026-12-12): Snipline answers Win + Shift + S by default.
        s.replace_win_shift_s = true;
    }
    s.defaults_rev = DEFAULTS_REV;
    s
}

pub fn get<R>(f: impl FnOnce(&Settings) -> R) -> R {
    SETTINGS.with(|s| f(&s.borrow()))
}

pub fn update(f: impl FnOnce(&mut Settings)) {
    SETTINGS.with(|s| {
        f(&mut s.borrow_mut());
        if let Ok(json) = serde_json::to_string_pretty(&*s.borrow()) {
            let tmp = file().with_extension("tmp");
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(&tmp, file());
            }
        }
    });
}

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

pub fn apply_startup(on: bool) {
    let exe = std::env::current_exe().unwrap_or_default();
    apply_startup_path(on, &exe);
}

pub fn apply_startup_path(on: bool, exe: &std::path::Path) {
    unsafe {
        if on {
            let exe = exe.to_string_lossy().to_string();
            let value = wide(&format!("\"{exe}\" --background"));
            let _ = RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, w!("SolveNex Snipline"), REG_SZ.0, Some(value.as_ptr() as *const _), (value.len() * 2) as u32);
        } else {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, w!("SolveNex Snipline"));
        }
    }
}
