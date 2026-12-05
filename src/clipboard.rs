use std::ptr;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{CF_DIB, CF_UNICODETEXT};
use windows::core::w;

use crate::error::{SnipError, SnipResult};
use crate::image_buf::ImageBuf;

struct ClipboardGuard;

impl ClipboardGuard {
    fn open(owner: HWND) -> SnipResult<Self> {
        // Retry briefly in case another app momentarily holds the clipboard lock
        for _ in 0..8 {
            // SAFETY: Standard Win32 clipboard lock acquisition.
            if unsafe { OpenClipboard(owner) }.is_ok() {
                return Ok(Self);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        Err(SnipError::Win32("OpenClipboard", 0))
    }
}

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        // SAFETY: Always paired with a successful OpenClipboard.
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

fn alloc_global_bytes(data: &[u8]) -> SnipResult<HGLOBAL> {
    // SAFETY: Allocates moveable global memory, copies `data`, and unlocks before returning.
    unsafe {
        let hmem = GlobalAlloc(GMEM_MOVEABLE, data.len())
            .map_err(|e| SnipError::Win32("GlobalAlloc", e.code().0 as u32))?;
        let locked = GlobalLock(hmem);
        if locked.is_null() {
            let _ = GlobalFree(hmem);
            return Err(SnipError::Win32("GlobalLock", 0));
        }
        ptr::copy_nonoverlapping(data.as_ptr(), locked.cast::<u8>(), data.len());
        let _ = GlobalUnlock(hmem);
        Ok(hmem)
    }
}

/// Copy an image to the Windows clipboard in BOTH:
/// 1. `CF_DIB` (universal compatibility with Paint, Word, Discord, browsers, etc.)
/// 2. Registered `"PNG"` format (preserves transparency for Freeform snips!)
pub fn copy_image(img: &ImageBuf) -> SnipResult<()> {
    let dib = img.to_cf_dib()?;
    let png_bytes = img.encode_png()?;

    let _guard = ClipboardGuard::open(HWND::default())?;
    // SAFETY: Clipboard is exclusively held by `_guard`.
    unsafe {
        EmptyClipboard().map_err(|e| SnipError::Win32("EmptyClipboard", e.code().0 as u32))?;

        let h_dib = alloc_global_bytes(&dib)?;
        if let Err(e) = SetClipboardData(u32::from(CF_DIB.0), HANDLE(h_dib.0)) {
            let _ = GlobalFree(h_dib);
            return Err(SnipError::Win32(
                "SetClipboardData(CF_DIB)",
                e.code().0 as u32,
            ));
        }

        let png_fmt = RegisterClipboardFormatW(w!("PNG"));
        if png_fmt != 0
            && let Ok(h_png) = alloc_global_bytes(&png_bytes)
            && SetClipboardData(png_fmt, HANDLE(h_png.0)).is_err()
        {
            let _ = GlobalFree(h_png);
        }
    }
    Ok(())
}

/// Copy UTF-8 text to the Windows clipboard as `CF_UNICODETEXT`.
pub fn copy_text(text: &str) -> SnipResult<()> {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    let byte_slice: &[u8] =
        // SAFETY: `wide` is a valid contiguous slice of `u16`; reading its raw bytes is sound.
        unsafe { std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * 2) };

    let _guard = ClipboardGuard::open(HWND::default())?;
    // SAFETY: Clipboard is exclusively held by `_guard`.
    unsafe {
        EmptyClipboard().map_err(|e| SnipError::Win32("EmptyClipboard", e.code().0 as u32))?;
        let h_txt = alloc_global_bytes(byte_slice)?;
        if let Err(e) = SetClipboardData(u32::from(CF_UNICODETEXT.0), HANDLE(h_txt.0)) {
            let _ = GlobalFree(h_txt);
            return Err(SnipError::Win32(
                "SetClipboardData(CF_UNICODETEXT)",
                e.code().0 as u32,
            ));
        }
    }
    Ok(())
}
