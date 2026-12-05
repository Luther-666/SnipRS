use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Security::Cryptography::CryptographicBuffer;

use crate::error::{SnipError, SnipResult};
use crate::image_buf::ImageBuf;

/// Extract text from an `ImageBuf` using Windows' built-in OS OCR engine (`Windows.Media.Ocr`).
///
/// Unlike Microsoft's modern Snipping Tool (which ships ~283 MB of duplicated `oneocr.dll`
/// and `oneocr.onemodel` binaries), this calls the OS-resident WinRT OCR engine lazily only
/// when requested—adding **0 MB** on disk and **0 MB** of startup RAM.
pub fn recognize_text(img: &ImageBuf) -> SnipResult<String> {
    if img.width == 0 || img.height == 0 {
        return Err(SnipError::EmptyCapture);
    }
    let max_dim = OcrEngine::MaxImageDimension()
        .map_err(|e| SnipError::WinRt("OcrEngine::MaxImageDimension", e.to_string()))?;
    if img.width > max_dim || img.height > max_dim {
        return Err(SnipError::InvalidArg(format!(
            "image exceeds Windows OCR max dimension ({max_dim}px)"
        )));
    }

    let engine = OcrEngine::TryCreateFromUserProfileLanguages().map_err(|e| {
        SnipError::WinRt(
            "OcrEngine::TryCreateFromUserProfileLanguages",
            format!("{e} (install a Windows OCR language pack if unavailable)"),
        )
    })?;

    // Premultiply alpha for SoftwareBitmap::CreateCopyWithAlphaFromBuffer
    let mut premul = Vec::with_capacity(img.bgra.len());
    for px in img.bgra.as_chunks::<4>().0 {
        let a = u32::from(px[3]);
        if a == 255 {
            premul.extend_from_slice(px);
        } else {
            premul.push(((u32::from(px[0]) * a + 127) / 255) as u8);
            premul.push(((u32::from(px[1]) * a + 127) / 255) as u8);
            premul.push(((u32::from(px[2]) * a + 127) / 255) as u8);
            premul.push(px[3]);
        }
    }

    let ibuf = CryptographicBuffer::CreateFromByteArray(&premul)
        .map_err(|e| SnipError::WinRt("CryptographicBuffer::CreateFromByteArray", e.to_string()))?;

    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &ibuf,
        BitmapPixelFormat::Bgra8,
        img.width as i32,
        img.height as i32,
        BitmapAlphaMode::Premultiplied,
    )
    .map_err(|e| {
        SnipError::WinRt(
            "SoftwareBitmap::CreateCopyWithAlphaFromBuffer",
            e.to_string(),
        )
    })?;

    let op = engine
        .RecognizeAsync(&bitmap)
        .map_err(|e| SnipError::WinRt("OcrEngine::RecognizeAsync", e.to_string()))?;
    let result = op
        .get()
        .map_err(|e| SnipError::WinRt("OcrResult::get", e.to_string()))?;

    let lines = result
        .Lines()
        .map_err(|e| SnipError::WinRt("OcrResult::Lines", e.to_string()))?;
    let mut out = Vec::new();
    for line in lines {
        if let Ok(text) = line.Text() {
            out.push(text.to_string_lossy());
        }
    }
    Ok(out.join("\r\n"))
}
