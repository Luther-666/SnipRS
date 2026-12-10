use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;

use windows::Win32::Foundation::{COLORREF, HWND, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, CreateCompatibleDC, CreateDIBSection, CreateFontW, DEFAULT_CHARSET,
    DEFAULT_PITCH, DIB_RGB_COLORS, DT_CALCRECT, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOCLIP,
    DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_TOP, DT_VCENTER, DeleteDC, DeleteObject, DrawTextW,
    FF_SWISS, FW_BOLD, FW_NORMAL, FW_SEMIBOLD, GdiFlush, HBITMAP, HDC, HFONT, HGDIOBJ,
    OUT_DEFAULT_PRECIS, SRCCOPY, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, HICON, ICONINFO};
use windows::core::w;

use crate::error::{SnipError, SnipResult};
use crate::image_buf::ImageBuf;
use crate::raster::{Color, PointF, RectI};

#[derive(Clone, Copy, Debug)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug)]
pub enum FontKind {
    Normal,
    Bold,
    Small,
    LargeBold,
}

/// Direct mutable view into a Win32 DIBSection's top-down BGRA pixel memory.
/// Enables zero-copy CPU rasterization directly onto the presentation surface.
pub struct SurfaceCanvas<'a> {
    pub width: u32,
    pub height: u32,
    pub bgra: &'a mut [u8],
}

impl SurfaceCanvas<'_> {
    #[inline]
    pub fn blend_pixel_rgba(&mut self, x: i32, y: i32, r: u8, g: u8, b: u8, a: u8) {
        if a == 0 || x < 0 || y < 0 {
            return;
        }
        let ux = x as u32;
        let uy = y as u32;
        if ux >= self.width || uy >= self.height {
            return;
        }
        let idx = ((uy as usize) * (self.width as usize) + (ux as usize)) * 4;
        if a == 255 {
            self.bgra[idx] = b;
            self.bgra[idx + 1] = g;
            self.bgra[idx + 2] = r;
            self.bgra[idx + 3] = 255;
            return;
        }
        let sa = u32::from(a);
        let inv = 255 - sa;
        let db = u32::from(self.bgra[idx]);
        let dg = u32::from(self.bgra[idx + 1]);
        let dr = u32::from(self.bgra[idx + 2]);
        self.bgra[idx] = ((u32::from(b) * sa + db * inv + 127) / 255) as u8;
        self.bgra[idx + 1] = ((u32::from(g) * sa + dg * inv + 127) / 255) as u8;
        self.bgra[idx + 2] = ((u32::from(r) * sa + dr * inv + 127) / 255) as u8;
        self.bgra[idx + 3] = 255;
    }

    /// Copy a sub-rectangle from a same-sized `ImageBuf` directly into this DIBSection.
    pub fn copy_rect_from_same_size(&mut self, src: &ImageBuf, rect: RectI) {
        if src.width != self.width || src.height != self.height {
            return;
        }
        let x0 = rect.left.clamp(0, self.width as i32) as usize;
        let y0 = rect.top.clamp(0, self.height as i32) as usize;
        let x1 = rect.right.clamp(0, self.width as i32) as usize;
        let y1 = rect.bottom.clamp(0, self.height as i32) as usize;
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let stride = (self.width as usize) * 4;
        let row_bytes = (x1 - x0) * 4;
        let x_off = x0 * 4;
        for row in y0..y1 {
            let off = row * stride + x_off;
            self.bgra[off..off + row_bytes].copy_from_slice(&src.bgra[off..off + row_bytes]);
        }
    }

    pub fn copy_full_from(&mut self, src: &ImageBuf) {
        if src.bgra.len() == self.bgra.len() {
            self.bgra.copy_from_slice(&src.bgra);
        }
    }
}

/// Double-buffered Win32 GDI DIBSection surface with cached ClearType Segoe UI fonts.
/// Supports zero-copy direct CPU drawing and sub-rect `BitBlt` presentation.
pub struct FrameSurface {
    mem_dc: HDC,
    bitmap: HBITMAP,
    old_bitmap: HGDIOBJ,
    bits: *mut u8,
    width: u32,
    height: u32,
    font_normal: HFONT,
    font_bold: HFONT,
    font_small: HFONT,
    font_large: HFONT,
}

impl FrameSurface {
    pub fn new() -> SnipResult<Self> {
        // SAFETY: Creates a memory DC and four standard Segoe UI GDI fonts, all freed in Drop.
        unsafe {
            let mem_dc = CreateCompatibleDC(None);
            if mem_dc.is_invalid() {
                return Err(SnipError::Win32("CreateCompatibleDC", 0));
            }
            let font_normal = make_font(-14, FW_NORMAL.0 as i32);
            let font_bold = make_font(-14, FW_SEMIBOLD.0 as i32);
            let font_small = make_font(-12, FW_NORMAL.0 as i32);
            let font_large = make_font(-26, FW_SEMIBOLD.0 as i32);
            Ok(Self {
                mem_dc,
                bitmap: HBITMAP::default(),
                old_bitmap: HGDIOBJ::default(),
                bits: ptr::null_mut(),
                width: 0,
                height: 0,
                font_normal,
                font_bold,
                font_small,
                font_large,
            })
        }
    }

    pub fn ensure_size(&mut self, width: u32, height: u32) -> SnipResult<()> {
        let w = width.max(1);
        let h = height.max(1);
        if self.width == w && self.height == h && !self.bitmap.is_invalid() {
            return Ok(());
        }
        self.release_bitmap();

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32), // top-down BGRA
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            bmiColors: [Default::default()],
        };

        let mut bits: *mut c_void = ptr::null_mut();
        // SAFETY: `self.mem_dc` is valid; new bitmap is selected and stored in `self`.
        unsafe {
            let hbm = CreateDIBSection(self.mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
                .map_err(|e| {
                    SnipError::Win32("CreateDIBSection(FrameSurface)", e.code().0 as u32)
                })?;
            if hbm.is_invalid() || bits.is_null() {
                return Err(SnipError::Win32("CreateDIBSection(null)", 0));
            }
            let old = SelectObject(self.mem_dc, HGDIOBJ(hbm.0));
            self.bitmap = hbm;
            self.old_bitmap = old;
            self.bits = bits.cast::<u8>();
            self.width = w;
            self.height = h;
        }
        Ok(())
    }

    /// Free the backing bitmap (used when minimizing to tray to drop RAM to ~2-3 MB private).
    pub fn release_bitmap(&mut self) {
        if !self.bitmap.is_invalid() {
            // SAFETY: Restores previous bitmap before deleting owned DIBSection.
            unsafe {
                if !self.old_bitmap.is_invalid() {
                    SelectObject(self.mem_dc, self.old_bitmap);
                    self.old_bitmap = HGDIOBJ::default();
                }
                let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
            }
            self.bitmap = HBITMAP::default();
            self.bits = ptr::null_mut();
            self.width = 0;
            self.height = 0;
        }
    }

    /// Borrow the DIBSection pixel memory directly for zero-copy CPU rasterization.
    pub fn canvas_mut(&mut self) -> Option<SurfaceCanvas<'_>> {
        if self.bitmap.is_invalid() || self.bits.is_null() || self.width == 0 || self.height == 0 {
            return None;
        }
        let len = (self.width as usize) * (self.height as usize) * 4;
        // SAFETY: Flush pending GDI calls on this DC before CPU writes; `bits` owns `len` bytes.
        unsafe {
            let _ = GdiFlush();
            Some(SurfaceCanvas {
                width: self.width,
                height: self.height,
                bgra: std::slice::from_raw_parts_mut(self.bits, len),
            })
        }
    }

    pub fn draw_text(
        &self,
        text: &str,
        rect: RectI,
        color: Color,
        font: FontKind,
        align: TextAlign,
    ) {
        if self.bitmap.is_invalid() || text.is_empty() {
            return;
        }
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let mut rc = RECT {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        };
        let hfont = match font {
            FontKind::Normal => self.font_normal,
            FontKind::Bold => self.font_bold,
            FontKind::Small => self.font_small,
            FontKind::LargeBold => self.font_large,
        };
        let align_flag = match align {
            TextAlign::Left => DT_LEFT,
            TextAlign::Center => DT_CENTER,
            TextAlign::Right => DT_RIGHT,
        };
        let flags = align_flag | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS;
        let cref =
            COLORREF(u32::from(color.r) | (u32::from(color.g) << 8) | (u32::from(color.b) << 16));

        // SAFETY: `self.mem_dc` and `hfont` are valid GDI handles owned by `self`.
        unsafe {
            let old_font = SelectObject(self.mem_dc, HGDIOBJ(hfont.0));
            SetBkMode(self.mem_dc, TRANSPARENT);
            SetTextColor(self.mem_dc, cref);
            DrawTextW(self.mem_dc, &mut wide, &mut rc, flags);
            SelectObject(self.mem_dc, old_font);
        }
    }

    pub fn measure_text_width(&self, text: &str, font: FontKind) -> i32 {
        if text.is_empty() {
            return 0;
        }
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let mut rc = RECT::default();
        let hfont = match font {
            FontKind::Normal => self.font_normal,
            FontKind::Bold => self.font_bold,
            FontKind::Small => self.font_small,
            FontKind::LargeBold => self.font_large,
        };
        // SAFETY: `self.mem_dc` and `hfont` are valid GDI handles owned by `self`.
        unsafe {
            let old_font = SelectObject(self.mem_dc, HGDIOBJ(hfont.0));
            DrawTextW(
                self.mem_dc,
                &mut wide,
                &mut rc,
                DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
            );
            SelectObject(self.mem_dc, old_font);
        }
        rc.right - rc.left
    }

    /// Blit only the requested rectangle (`ps.rcPaint`) to the target window HDC.
    pub fn present_rect(&self, target_hdc: HDC, rc: RECT) {
        if self.bitmap.is_invalid() || self.width == 0 || self.height == 0 {
            return;
        }
        let x0 = rc.left.clamp(0, self.width as i32);
        let y0 = rc.top.clamp(0, self.height as i32);
        let x1 = rc.right.clamp(0, self.width as i32);
        let y1 = rc.bottom.clamp(0, self.height as i32);
        let w = x1 - x0;
        let h = y1 - y0;
        if w <= 0 || h <= 0 {
            return;
        }
        // SAFETY: `self.mem_dc` contains our double-buffered DIBSection of size `width x height`.
        unsafe {
            let _ = BitBlt(target_hdc, x0, y0, w, h, self.mem_dc, x0, y0, SRCCOPY);
        }
    }
}

impl Drop for FrameSurface {
    fn drop(&mut self) {
        self.release_bitmap();
        // SAFETY: Delete all owned GDI fonts and memory DC.
        unsafe {
            for f in [
                self.font_normal,
                self.font_bold,
                self.font_small,
                self.font_large,
            ] {
                if !f.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(f.0));
                }
            }
            if !self.mem_dc.is_invalid() {
                let _ = DeleteDC(self.mem_dc);
            }
        }
    }
}

unsafe fn make_font(height: i32, weight: i32) -> HFONT {
    // SAFETY: Standard Win32 CreateFontW with literal wide face name.
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            u32::from(DEFAULT_CHARSET.0),
            u32::from(OUT_DEFAULT_PRECIS.0),
            u32::from(CLIP_DEFAULT_PRECIS.0),
            u32::from(CLEARTYPE_QUALITY.0),
            u32::from(DEFAULT_PITCH.0 | FF_SWISS.0),
            w!("Segoe UI"),
        )
    }
}

unsafe fn make_aa_font(height: i32, weight: i32) -> HFONT {
    // SAFETY: Standard Win32 CreateFontW with literal wide face name and grayscale AA quality.
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            u32::from(DEFAULT_CHARSET.0),
            u32::from(OUT_DEFAULT_PRECIS.0),
            u32::from(CLIP_DEFAULT_PRECIS.0),
            u32::from(ANTIALIASED_QUALITY.0),
            u32::from(DEFAULT_PITCH.0 | FF_SWISS.0),
            w!("Segoe UI"),
        )
    }
}

struct TempDc(HDC);

impl Drop for TempDc {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Paired with CreateCompatibleDC in offscreen text helpers.
            unsafe {
                let _ = DeleteDC(self.0);
            }
        }
    }
}

struct TempFont(HFONT);

impl Drop for TempFont {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Paired with CreateFontW in offscreen text helpers.
            unsafe {
                let _ = DeleteObject(HGDIOBJ(self.0.0));
            }
        }
    }
}

struct TempSelectedBitmap {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
}

impl Drop for TempSelectedBitmap {
    fn drop(&mut self) {
        // SAFETY: Restores previous bitmap before deleting owned temporary DIBSection.
        unsafe {
            if !self.dc.is_invalid() && !self.old.is_invalid() {
                SelectObject(self.dc, self.old);
            }
            if !self.bitmap.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
            }
        }
    }
}

fn measure_lines_with_dc(dc: HDC, text: &str) -> (i32, i32, i32) {
    let mut sample: Vec<u16> = "Ag".encode_utf16().collect();
    let mut sample_rc = RECT::default();
    // SAFETY: `dc` has a valid selected font; `sample` is non-empty UTF-16.
    unsafe {
        DrawTextW(
            dc,
            &mut sample,
            &mut sample_rc,
            DT_CALCRECT | DT_LEFT | DT_TOP | DT_SINGLELINE | DT_NOPREFIX,
        );
    }
    let line_h = (sample_rc.bottom - sample_rc.top).max(1);
    let mut max_w = 0i32;
    let mut line_count = 0i32;
    for raw_line in text.split('\n') {
        line_count += 1;
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        let mut wide: Vec<u16> = line.encode_utf16().collect();
        let mut rc = RECT::default();
        // SAFETY: `dc` has a valid selected font; `wide` is valid UTF-16.
        unsafe {
            DrawTextW(
                dc,
                &mut wide,
                &mut rc,
                DT_CALCRECT | DT_LEFT | DT_TOP | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
        max_w = max_w.max(rc.right - rc.left);
    }
    (max_w, line_h.saturating_mul(line_count), line_h)
}

/// Measure pixel `(width, height)` of multi-line (`\n`-delimited) `Segoe UI` text.
pub fn measure_multiline_text(text: &str, font_size: f32, bold: bool) -> (i32, i32) {
    if text.is_empty() {
        return (0, 0);
    }
    let px = if font_size.is_finite() {
        font_size.round().clamp(8.0, 200.0) as i32
    } else {
        16
    };
    let weight = if bold {
        FW_BOLD.0 as i32
    } else {
        FW_NORMAL.0 as i32
    };
    // SAFETY: Creates a short-lived memory DC and font, both freed via RAII guards.
    let dc = TempDc(unsafe { CreateCompatibleDC(None) });
    if dc.0.is_invalid() {
        return (0, 0);
    }
    // SAFETY: Standard Win32 CreateFontW call; freed by TempFont after deselection.
    let font = TempFont(unsafe { make_aa_font(-px, weight) });
    if font.0.is_invalid() {
        return (0, 0);
    }
    // SAFETY: Selects `font` into `dc`, measures text, and restores `old_font` before drop.
    let (w, h, _) = unsafe {
        let old_font = SelectObject(dc.0, HGDIOBJ(font.0.0));
        let dims = measure_lines_with_dc(dc.0, text);
        SelectObject(dc.0, old_font);
        dims
    };
    (w, h)
}

/// Rasterize multi-line `Segoe UI` text directly onto `img` using an offscreen 32bpp DIBSection
/// with `ANTIALIASED_QUALITY` grayscale alpha extraction and an optional 1px dark drop shadow.
pub fn rasterize_text_to_image(
    img: &mut ImageBuf,
    pos: PointF,
    text: &str,
    font_size: f32,
    bold: bool,
    color: Color,
    shadow: bool,
) {
    if text.is_empty()
        || color.a == 0
        || img.width == 0
        || img.height == 0
        || !pos.x.is_finite()
        || !pos.y.is_finite()
    {
        return;
    }
    let px = if font_size.is_finite() {
        font_size.round().clamp(8.0, 200.0) as i32
    } else {
        16
    };
    let weight = if bold {
        FW_BOLD.0 as i32
    } else {
        FW_NORMAL.0 as i32
    };

    // SAFETY: Creates a short-lived memory DC and font, both freed via RAII guards.
    let dc = TempDc(unsafe { CreateCompatibleDC(None) });
    if dc.0.is_invalid() {
        return;
    }
    // SAFETY: Standard Win32 CreateFontW call; freed by TempFont after deselection.
    let font = TempFont(unsafe { make_aa_font(-px, weight) });
    if font.0.is_invalid() {
        return;
    }

    // SAFETY: Selects `font` into `dc` and restores `old_font` before exiting scope.
    unsafe {
        let old_font = SelectObject(dc.0, HGDIOBJ(font.0.0));
        let (tw, th, line_h) = measure_lines_with_dc(dc.0, text);
        if tw <= 0 || th <= 0 {
            SelectObject(dc.0, old_font);
            return;
        }

        let pad: i32 = 2;
        let dib_w = tw.saturating_add(pad * 2).clamp(1, 8192);
        let dib_h = th.saturating_add(pad * 2).clamp(1, 8192);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: dib_w,
                biHeight: -dib_h, // top-down 32bpp BGRA
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            bmiColors: [Default::default()],
        };

        let mut bits: *mut c_void = ptr::null_mut();
        let Ok(hbm) = CreateDIBSection(dc.0, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            SelectObject(dc.0, old_font);
            return;
        };
        if hbm.is_invalid() || bits.is_null() {
            if !hbm.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(hbm.0));
            }
            SelectObject(dc.0, old_font);
            return;
        }

        let old_bm = SelectObject(dc.0, HGDIOBJ(hbm.0));
        let _bm_guard = TempSelectedBitmap {
            dc: dc.0,
            bitmap: hbm,
            old: old_bm,
        };

        let byte_len = (dib_w as usize) * (dib_h as usize) * 4;
        std::slice::from_raw_parts_mut(bits.cast::<u8>(), byte_len).fill(0);

        SetBkMode(dc.0, TRANSPARENT);
        SetTextColor(dc.0, COLORREF(0x00FF_FFFF)); // pure white glyphs on black bg

        for (idx, raw_line) in text.split('\n').enumerate() {
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            if line.is_empty() {
                continue;
            }
            let y_top = pad.saturating_add((idx as i32).saturating_mul(line_h));
            if y_top >= dib_h {
                break;
            }
            let mut wide: Vec<u16> = line.encode_utf16().collect();
            let mut rc = RECT {
                left: pad,
                top: y_top,
                right: dib_w,
                bottom: y_top.saturating_add(line_h),
            };
            DrawTextW(
                dc.0,
                &mut wide,
                &mut rc,
                DT_LEFT | DT_TOP | DT_SINGLELINE | DT_NOPREFIX | DT_NOCLIP,
            );
        }

        let _ = GdiFlush();
        let src = std::slice::from_raw_parts(bits.cast::<u8>(), byte_len);

        let base_x = (pos.x.round() as i32).saturating_sub(pad);
        let base_y = (pos.y.round() as i32).saturating_sub(pad);
        let fg_alpha_u32 = u32::from(color.a);

        if shadow {
            for dy in 0..dib_h {
                let row_off = (dy as usize) * (dib_w as usize) * 4;
                let iy = base_y.saturating_add(dy).saturating_add(1);
                if iy < 0 || iy >= img.height as i32 {
                    continue;
                }
                for dx in 0..dib_w {
                    let off = row_off + (dx as usize) * 4;
                    let cov = (u32::from(src[off])
                        + u32::from(src[off + 1])
                        + u32::from(src[off + 2])
                        + 1)
                        / 3;
                    if cov > 0 {
                        let sa = ((cov * 140 * fg_alpha_u32 + 32512) / 65025) as u8;
                        img.blend_pixel_rgba(
                            base_x.saturating_add(dx).saturating_add(1),
                            iy,
                            0,
                            0,
                            0,
                            sa,
                        );
                    }
                }
            }
        }

        for dy in 0..dib_h {
            let row_off = (dy as usize) * (dib_w as usize) * 4;
            let iy = base_y.saturating_add(dy);
            if iy < 0 || iy >= img.height as i32 {
                continue;
            }
            for dx in 0..dib_w {
                let off = row_off + (dx as usize) * 4;
                let cov =
                    (u32::from(src[off]) + u32::from(src[off + 1]) + u32::from(src[off + 2]) + 1)
                        / 3;
                if cov > 0 {
                    let a = ((cov * fg_alpha_u32 + 127) / 255) as u8;
                    img.blend_pixel_rgba(
                        base_x.saturating_add(dx),
                        iy,
                        color.r,
                        color.g,
                        color.b,
                        a,
                    );
                }
            }
        }

        drop(_bm_guard);
        SelectObject(dc.0, old_font);
    }
}

/// Enable Windows 10/11 dark title bar chrome for a native Win32 window.
pub fn enable_dark_titlebar(hwnd: HWND) {
    let dark: i32 = 1;
    // SAFETY: Documented DWM attribute 20 (DWMWA_USE_IMMERSIVE_DARK_MODE) with 4-byte BOOL.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark as *const i32).cast::<c_void>(),
            size_of::<i32>() as u32,
        );
    }
}

/// Generate a crisp 32x32 native Win32 `HICON` programmatically (zero external icon assets).
pub fn create_app_icon() -> Option<HICON> {
    let size = 32u32;
    let mut img = ImageBuf::new_filled(size, size, 0, 0, 0, 0).ok()?;
    let mut canvas = SurfaceCanvas {
        width: size,
        height: size,
        bgra: &mut img.bgra,
    };
    crate::raster::fill_rounded_rect_canvas(
        &mut canvas,
        RectI {
            left: 1,
            top: 1,
            right: 31,
            bottom: 31,
        },
        7.0,
        Color::rgb(24, 34, 52),
        Some(Color::rgb(56, 189, 248)),
    );
    let cyan = Color::rgb(56, 189, 248);
    let accent = Color::rgb(250, 204, 21);
    for r in [
        RectI {
            left: 7,
            top: 7,
            right: 14,
            bottom: 9,
        },
        RectI {
            left: 7,
            top: 7,
            right: 9,
            bottom: 14,
        },
        RectI {
            left: 18,
            top: 7,
            right: 25,
            bottom: 9,
        },
        RectI {
            left: 23,
            top: 7,
            right: 25,
            bottom: 14,
        },
        RectI {
            left: 7,
            top: 23,
            right: 14,
            bottom: 25,
        },
        RectI {
            left: 7,
            top: 18,
            right: 9,
            bottom: 25,
        },
        RectI {
            left: 18,
            top: 23,
            right: 25,
            bottom: 25,
        },
        RectI {
            left: 23,
            top: 18,
            right: 25,
            bottom: 25,
        },
    ] {
        crate::raster::fill_rect_canvas(&mut canvas, r, cyan);
    }
    crate::raster::fill_rounded_rect_canvas(
        &mut canvas,
        RectI {
            left: 13,
            top: 13,
            right: 19,
            bottom: 19,
        },
        3.0,
        accent,
        None,
    );

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size as i32,
            biHeight: -(size as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        bmiColors: [Default::default()],
    };

    // SAFETY: Creates color + mask DIBSections, builds HICON, and releases temporary bitmaps.
    unsafe {
        let mut color_bits: *mut c_void = ptr::null_mut();
        let hbm_color =
            CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut color_bits, None, 0).ok()?;
        if color_bits.is_null() {
            let _ = DeleteObject(HGDIOBJ(hbm_color.0));
            return None;
        }
        ptr::copy_nonoverlapping(img.bgra.as_ptr(), color_bits.cast::<u8>(), img.bgra.len());

        let mut mask_bits: *mut c_void = ptr::null_mut();
        let Some(hbm_mask) =
            CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut mask_bits, None, 0).ok()
        else {
            let _ = DeleteObject(HGDIOBJ(hbm_color.0));
            return None;
        };

        let ii = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let icon = CreateIconIndirect(&ii).ok();
        let _ = DeleteObject(HGDIOBJ(hbm_color.0));
        let _ = DeleteObject(HGDIOBJ(hbm_mask.0));
        icon
    }
}
