//! Text recognition with the OCR engine built into Windows (offline, user's languages).
use crate::output::Image;
use crate::util::post_task;
use std::sync::Arc;
use windows::Graphics::Imaging::*;
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::System::Com::*;

fn recognize(img: &Image) -> Result<String, String> {
    let e = |x: windows::core::Error| x.message().to_string();
    // Small text reads far better when upscaled; OCR wants at least ~40 px of height.
    let k = if img.h < 120 { 3 } else if img.h < 400 { 2 } else { 1 };
    let max = OcrEngine::MaxImageDimension().unwrap_or(10000);
    let k = if img.w * k > max || img.h * k > max { 1 } else { k };
    let (w, h) = (img.w * k, img.h * k);
    let mut px = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        let row = ((y / k) * img.w * 4) as usize;
        for x in 0..w {
            let i = row + ((x / k) * 4) as usize;
            let a = img.px[i + 3];
            if a == 0 {
                px.extend_from_slice(&[255, 255, 255, 255]);
            } else {
                px.extend_from_slice(&[img.px[i], img.px[i + 1], img.px[i + 2], 255]);
            }
        }
    }
    let writer = DataWriter::new().map_err(e)?;
    writer.WriteBytes(&px).map_err(e)?;
    let buffer = writer.DetachBuffer().map_err(e)?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(&buffer, BitmapPixelFormat::Bgra8, w as i32, h as i32).map_err(e)?;
    let engine = engine().ok_or_else(|| "No text recognition installed. Settings > Time & language > Language & region > your language > Language options > add Optical character recognition.".to_string())?;
    let result = engine.RecognizeAsync(&bitmap).map_err(e)?.join().map_err(e)?;
    let lines = result.Lines().map_err(e)?;
    let mut out = Vec::new();
    for i in 0..lines.Size().map_err(e)? {
        out.push(lines.GetAt(i).map_err(e)?.Text().map_err(e)?.to_string());
    }
    Ok(out.join("\r\n"))
}

/// The user's languages first, then English, then whatever recognizer Windows has.
fn engine() -> Option<OcrEngine> {
    if let Ok(e) = OcrEngine::TryCreateFromUserProfileLanguages() {
        return Some(e);
    }
    let langs = OcrEngine::AvailableRecognizerLanguages().ok()?;
    let mut list = Vec::new();
    for i in 0..langs.Size().ok()? {
        list.push(langs.GetAt(i).ok()?);
    }
    list.sort_by_key(|l| !l.LanguageTag().map(|t| t.to_string().starts_with("en")).unwrap_or(false));
    list.iter().find_map(|l| OcrEngine::TryCreateFromLanguage(l).ok())
}

pub fn extract(img: Arc<Image>, done: impl FnOnce(Result<String, String>) + Send + 'static) {
    std::thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let r = recognize(&img);
        post_task(move || done(r));
    });
}
