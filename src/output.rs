//! Captured images, clipboard (DIB now, PNG on demand) and PNG files.
use crate::settings;
use crate::util::*;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::{CF_DIB, CF_UNICODETEXT};

/// BGRA, premultiplied alpha (captures are opaque except free-form cut-outs).
pub struct Image {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
}

impl Image {
    pub fn crop(src: &[u8], src_w: u32, x: u32, y: u32, w: u32, h: u32) -> Image {
        let mut px = vec![0u8; (w * h * 4) as usize];
        let row = (w * 4) as usize;
        for r in 0..h as usize {
            let s = ((y as usize + r) * src_w as usize + x as usize) * 4;
            px[r * row..(r + 1) * row].copy_from_slice(&src[s..s + row]);
        }
        // Screen DIBs leave alpha undefined.
        for p in px.chunks_exact_mut(4) {
            p[3] = 255;
        }
        Image { w, h, px }
    }
}

// The image behind the delayed-render PNG clipboard format.
static CLIP_IMAGE: Mutex<Option<Arc<Image>>> = Mutex::new(None);

pub fn png_format() -> u32 {
    unsafe { RegisterClipboardFormatW(w!("PNG")) }
}

unsafe fn open_clipboard() -> bool {
    for _ in 0..10 {
        if OpenClipboard(Some(main_hwnd())).is_ok() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    false
}

unsafe fn global(bytes: &[u8]) -> Option<HANDLE> {
    let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).ok()?;
    let p = GlobalLock(h) as *mut u8;
    if p.is_null() {
        return None;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
    let _ = GlobalUnlock(h);
    Some(HANDLE(h.0))
}

fn dib_bytes(img: &Image) -> Vec<u8> {
    let header = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: img.w as i32,
        biHeight: img.h as i32,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        biSizeImage: img.w * img.h * 4,
        ..Default::default()
    };
    let hb = unsafe { std::slice::from_raw_parts(&header as *const _ as *const u8, std::mem::size_of::<BITMAPINFOHEADER>()) };
    let mut out = Vec::with_capacity(hb.len() + img.px.len());
    out.extend_from_slice(hb);
    let row = (img.w * 4) as usize;
    for y in (0..img.h as usize).rev() {
        let line = &img.px[y * row..(y + 1) * row];
        for p in line.chunks_exact(4) {
            // Composite transparent cut-outs onto white for apps that ignore alpha.
            let a = p[3] as u32;
            let inv = 255 - a;
            out.extend_from_slice(&[(p[0] as u32 + inv) as u8, (p[1] as u32 + inv) as u8, (p[2] as u32 + inv) as u8, 255]);
        }
    }
    out
}

pub fn copy_image(img: Arc<Image>) -> bool {
    unsafe {
        if !open_clipboard() {
            return false;
        }
        let _ = EmptyClipboard();
        let ok = global(&dib_bytes(&img)).map(|h| SetClipboardData(CF_DIB.0 as u32, Some(h)).is_ok()).unwrap_or(false);
        // PNG keeps transparency; encoded only if an app asks for it.
        *CLIP_IMAGE.lock().unwrap() = Some(img);
        let _ = SetClipboardData(png_format(), None);
        let _ = CloseClipboard();
        ok
    }
}

/// WM_RENDERFORMAT: an app is pasting the PNG flavor.
pub fn render_png() {
    let img = CLIP_IMAGE.lock().unwrap().clone();
    if let Some(img) = img {
        if let Some(bytes) = encode_png(&img) {
            unsafe {
                if let Some(h) = global(&bytes) {
                    let _ = SetClipboardData(png_format(), Some(h));
                }
            }
        }
    }
}
/// WM_RENDERALLFORMATS: we are quitting while still owning the clipboard.
pub fn render_all() {
    unsafe {
        if OpenClipboard(Some(main_hwnd())).is_ok() {
            if GetClipboardOwner().ok() == Some(main_hwnd()) {
                render_png();
            }
            let _ = CloseClipboard();
        }
    }
}

pub fn copy_text(s: &str) -> bool {
    unsafe {
        if !open_clipboard() {
            return false;
        }
        let _ = EmptyClipboard();
        let w = wide(s);
        let bytes = std::slice::from_raw_parts(w.as_ptr() as *const u8, w.len() * 2);
        let ok = global(bytes).map(|h| SetClipboardData(CF_UNICODETEXT.0 as u32, Some(h)).is_ok()).unwrap_or(false);
        let _ = CloseClipboard();
        ok
    }
}

pub fn encode_png(img: &Image) -> Option<Vec<u8>> {
    let mut rgba = Vec::with_capacity(img.px.len());
    for p in img.px.chunks_exact(4) {
        let a = p[3];
        if a == 255 || a == 0 {
            rgba.extend_from_slice(&[p[2], p[1], p[0], a]);
        } else {
            let un = |c: u8| ((c as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8;
            rgba.extend_from_slice(&[un(p[2]), un(p[1]), un(p[0]), a]);
        }
    }
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, img.w, img.h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut wr = enc.write_header().ok()?;
        wr.write_image_data(&rgba).ok()?;
    }
    Some(out)
}

pub fn save_png(path: &Path, img: &Image) -> std::result::Result<(), String> {
    let bytes = encode_png(img).ok_or("PNG encoding failed")?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, bytes).map_err(|e| e.to_string())
}

pub fn pictures_dir() -> PathBuf {
    unsafe {
        use windows::Win32::UI::Shell::*;
        if let Ok(p) = SHGetKnownFolderPath(&FOLDERID_Pictures, KNOWN_FOLDER_FLAG(0), None) {
            let s = p.to_string().unwrap_or_default();
            windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
            if !s.is_empty() {
                return PathBuf::from(s);
            }
        }
    }
    std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Pictures")).unwrap_or_default()
}

pub fn save_dir() -> PathBuf {
    settings::get(|s| s.save_dir.clone()).map(PathBuf::from).unwrap_or_else(|| pictures_dir().join("Snipline"))
}

pub fn new_capture_path() -> PathBuf {
    unique_path(&save_dir(), "png")
}

fn unique_path(dir: &Path, ext: &str) -> PathBuf {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    let base = format!("Snipline {:04}-{:02}-{:02} {:02}.{:02}.{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
    let mut p = dir.join(format!("{base}.{ext}"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{base} ({n}).{ext}"));
        n += 1;
    }
    p
}

/// Encode and write on a worker thread; `done` runs on the UI thread.
pub fn save_async(path: PathBuf, img: Arc<Image>, done: impl FnOnce(std::result::Result<PathBuf, String>) + Send + 'static) {
    std::thread::spawn(move || {
        let r = save_png(&path, &img).map(|_| path);
        post_task(move || done(r));
    });
}

pub fn save_as_dialog(owner: HWND) -> Option<PathBuf> {
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::*;
    unsafe {
        let dlg: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let spec = [COMDLG_FILTERSPEC { pszName: w!("PNG image"), pszSpec: w!("*.png") }];
        dlg.SetFileTypes(&spec).ok()?;
        dlg.SetDefaultExtension(w!("png")).ok()?;
        let name = new_capture_path().file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let _ = dlg.SetFileName(&HSTRING::from(name));
        if let Ok(folder) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(save_dir().to_string_lossy().as_ref()), None) {
            let _ = dlg.SetFolder(&folder);
        }
        dlg.Show(Some(owner)).ok()?;
        let item = dlg.GetResult().ok()?;
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

pub fn pick_folder(owner: HWND) -> Option<PathBuf> {
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::*;
    unsafe {
        let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        dlg.SetOptions(dlg.GetOptions().ok()? | FOS_PICKFOLDERS).ok()?;
        dlg.Show(Some(owner)).ok()?;
        let item = dlg.GetResult().ok()?;
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}
