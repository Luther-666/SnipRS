use std::fs;
use std::io::Cursor;
use std::path::Path;

use windows::Graphics::Imaging::{
    BitmapAlphaMode, BitmapDecoder, BitmapPixelFormat, BitmapTransform, ColorManagementMode,
    ExifOrientationMode,
};
use windows::Security::Cryptography::CryptographicBuffer;
use windows::Storage::Streams::InMemoryRandomAccessStream;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};

use crate::error::{SnipError, SnipResult};

/// Top-down 32-bit BGRA image buffer matching Win32 DIBSection native layout.
/// Each pixel is stored as `[B, G, R, A]` with `0..=255` channels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageBuf {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl ImageBuf {
    pub fn new_filled(width: u32, height: u32, b: u8, g: u8, r: u8, a: u8) -> SnipResult<Self> {
        let len = checked_byte_len(width, height)?;
        let mut bgra = Vec::with_capacity(len);
        for _ in 0..(len / 4) {
            bgra.extend_from_slice(&[b, g, r, a]);
        }
        Ok(Self {
            width,
            height,
            bgra,
        })
    }

    pub fn from_bgra(width: u32, height: u32, bgra: Vec<u8>) -> SnipResult<Self> {
        let expected = checked_byte_len(width, height)?;
        if bgra.len() != expected {
            return Err(SnipError::InvalidArg(format!(
                "buffer size mismatch: got {}, expected {expected}",
                bgra.len()
            )));
        }
        Ok(Self {
            width,
            height,
            bgra,
        })
    }

    #[inline]
    pub fn pixel_rgba(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        Some([
            self.bgra[idx + 2],
            self.bgra[idx + 1],
            self.bgra[idx],
            self.bgra[idx + 3],
        ])
    }

    #[cfg(test)]
    #[inline]
    pub fn set_pixel_bgra(&mut self, x: u32, y: u32, b: u8, g: u8, r: u8, a: u8) {
        if x < self.width && y < self.height {
            let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
            self.bgra[idx] = b;
            self.bgra[idx + 1] = g;
            self.bgra[idx + 2] = r;
            self.bgra[idx + 3] = a;
        }
    }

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
        let da = u32::from(self.bgra[idx + 3]);

        self.bgra[idx] = ((u32::from(b) * sa + db * inv + 127) / 255) as u8;
        self.bgra[idx + 1] = ((u32::from(g) * sa + dg * inv + 127) / 255) as u8;
        self.bgra[idx + 2] = ((u32::from(r) * sa + dr * inv + 127) / 255) as u8;
        self.bgra[idx + 3] = (sa + (da * inv + 127) / 255).min(255) as u8;
    }

    /// Crop a sub-rectangle, clamping safely to image bounds.
    pub fn crop(&self, x: i32, y: i32, w: i32, h: i32) -> SnipResult<Self> {
        let x0 = x.clamp(0, self.width as i32) as u32;
        let y0 = y.clamp(0, self.height as i32) as u32;
        let x1 = (x.saturating_add(w)).clamp(0, self.width as i32) as u32;
        let y1 = (y.saturating_add(h)).clamp(0, self.height as i32) as u32;
        if x1 <= x0 || y1 <= y0 {
            return Err(SnipError::EmptyCapture);
        }
        let cw = x1 - x0;
        let ch = y1 - y0;
        let mut out = vec![0u8; checked_byte_len(cw, ch)?];
        let src_stride = (self.width as usize) * 4;
        let dst_stride = (cw as usize) * 4;
        let x_off = (x0 as usize) * 4;
        for row in 0..(ch as usize) {
            let src_start = (y0 as usize + row) * src_stride + x_off;
            let dst_start = row * dst_stride;
            out[dst_start..dst_start + dst_stride]
                .copy_from_slice(&self.bgra[src_start..src_start + dst_stride]);
        }
        Ok(Self {
            width: cw,
            height: ch,
            bgra: out,
        })
    }

    /// Crop using a freeform polygon lasso; pixels outside become transparent (alpha = 0).
    pub fn crop_polygon(&self, points: &[(i32, i32)]) -> SnipResult<Self> {
        if points.len() < 3 {
            return Err(SnipError::EmptyCapture);
        }
        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;
        for &(px, py) in points {
            min_x = min_x.min(px);
            min_y = min_y.min(py);
            max_x = max_x.max(px);
            max_y = max_y.max(py);
        }
        let x0 = min_x.clamp(0, self.width as i32);
        let y0 = min_y.clamp(0, self.height as i32);
        let x1 = (max_x + 1).clamp(0, self.width as i32);
        let y1 = (max_y + 1).clamp(0, self.height as i32);
        if x1 <= x0 || y1 <= y0 {
            return Err(SnipError::EmptyCapture);
        }
        let cw = (x1 - x0) as u32;
        let ch = (y1 - y0) as u32;
        let mut out = vec![0u8; checked_byte_len(cw, ch)?];

        let mut intersections: Vec<f32> = Vec::with_capacity(16);
        let n = points.len();
        for row in 0..ch {
            let sy = y0 + row as i32;
            let yf = sy as f32 + 0.5;
            intersections.clear();
            for i in 0..n {
                let (x_a, y_a) = points[i];
                let (x_b, y_b) = points[(i + 1) % n];
                let ya = y_a as f32;
                let yb = y_b as f32;
                if (ya <= yf && yb > yf) || (yb <= yf && ya > yf) {
                    let t = (yf - ya) / (yb - ya);
                    intersections.push(x_a as f32 + t * (x_b - x_a) as f32);
                }
            }
            intersections.sort_by(|a, b| a.total_cmp(b));
            let mut k = 0;
            while k + 1 < intersections.len() {
                let sx_start = (intersections[k].floor() as i32).max(x0);
                let sx_end = (intersections[k + 1].ceil() as i32).min(x1);
                for sx in sx_start..sx_end {
                    let src_idx = ((sy as usize) * (self.width as usize) + (sx as usize)) * 4;
                    let dst_idx = ((row as usize) * (cw as usize) + (sx - x0) as usize) * 4;
                    out[dst_idx..dst_idx + 4].copy_from_slice(&self.bgra[src_idx..src_idx + 4]);
                }
                k += 2;
            }
        }
        Ok(Self {
            width: cw,
            height: ch,
            bgra: out,
        })
    }

    /// Create a darkened copy of the image for instant zero-lag overlay rendering.
    /// `brightness_256` in `0..=256` (e.g. `110` ≈ 43% brightness).
    pub fn make_dimmed(&self, brightness_256: u32) -> Self {
        let f = brightness_256.min(256);
        let mut bgra = self.bgra.clone();
        for chunk in bgra.as_chunks_mut::<4>().0 {
            chunk[0] = ((u32::from(chunk[0]) * f) >> 8) as u8;
            chunk[1] = ((u32::from(chunk[1]) * f) >> 8) as u8;
            chunk[2] = ((u32::from(chunk[2]) * f) >> 8) as u8;
            chunk[3] = 255;
        }
        Self {
            width: self.width,
            height: self.height,
            bgra,
        }
    }

    /// Apply mosaic / pixelation redaction inside the given rectangle.
    pub fn pixelate_rect(&mut self, x: i32, y: i32, w: i32, h: i32, block_size: u32) {
        let block = block_size.max(4);
        let x0 = x.clamp(0, self.width as i32) as u32;
        let y0 = y.clamp(0, self.height as i32) as u32;
        let x1 = x.saturating_add(w).clamp(0, self.width as i32) as u32;
        let y1 = y.saturating_add(h).clamp(0, self.height as i32) as u32;
        if x1 <= x0 || y1 <= y0 {
            return;
        }

        let mut by = y0;
        while by < y1 {
            let by_end = (by + block).min(y1);
            let mut bx = x0;
            while bx < x1 {
                let bx_end = (bx + block).min(x1);
                let mut sb: u64 = 0;
                let mut sg: u64 = 0;
                let mut sr: u64 = 0;
                let mut sa: u64 = 0;
                let mut count: u64 = 0;
                for py in by..by_end {
                    for px in bx..bx_end {
                        let idx = ((py as usize) * (self.width as usize) + (px as usize)) * 4;
                        sb += u64::from(self.bgra[idx]);
                        sg += u64::from(self.bgra[idx + 1]);
                        sr += u64::from(self.bgra[idx + 2]);
                        sa += u64::from(self.bgra[idx + 3]);
                        count += 1;
                    }
                }
                if let Some(ab) = sb.checked_div(count) {
                    let ab = ab as u8;
                    let ag = sg.checked_div(count).unwrap_or(0) as u8;
                    let ar = sr.checked_div(count).unwrap_or(0) as u8;
                    let aa = sa.checked_div(count).unwrap_or(255) as u8;
                    for py in by..by_end {
                        for px in bx..bx_end {
                            let idx = ((py as usize) * (self.width as usize) + (px as usize)) * 4;
                            self.bgra[idx] = ab;
                            self.bgra[idx + 1] = ag;
                            self.bgra[idx + 2] = ar;
                            self.bgra[idx + 3] = aa;
                        }
                    }
                }
                bx = bx_end;
            }
            by = by_end;
        }
    }

    /// Apply a fast 3-pass separable box blur (Gaussian approximation) inside `[x0..x1, y0..y1]`.
    /// Runs in O(W_rect * H_rect) independent of radius using clamped sliding sums per B/G/R/A
    /// channel. Pixels outside the region are never modified; empty/OOB rects are safe no-ops.
    pub fn blur_region(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, radius: u32) {
        if radius == 0 || self.width == 0 || self.height == 0 {
            return;
        }
        let rx0 = x0.clamp(0, self.width as i32) as usize;
        let ry0 = y0.clamp(0, self.height as i32) as usize;
        let rx1 = x1.clamp(0, self.width as i32) as usize;
        let ry1 = y1.clamp(0, self.height as i32) as usize;
        if rx1 <= rx0 || ry1 <= ry0 {
            return;
        }
        let rw = rx1 - rx0;
        let rh = ry1 - ry0;
        if rw == 1 && rh == 1 {
            return;
        }

        let r = (radius as usize).min(256);
        let win = (2 * r + 1) as u32;
        let half = win / 2;

        let region_bytes = rw * rh * 4;
        let mut buf_a = vec![0u8; region_bytes];
        let mut buf_b = vec![0u8; region_bytes];

        let img_stride = (self.width as usize) * 4;
        let reg_stride = rw * 4;
        let x_off = rx0 * 4;
        for row in 0..rh {
            let src_start = (ry0 + row) * img_stride + x_off;
            let dst_start = row * reg_stride;
            buf_a[dst_start..dst_start + reg_stride]
                .copy_from_slice(&self.bgra[src_start..src_start + reg_stride]);
        }

        let mut col_sums = vec![[0u32; 4]; rw];
        let mult0 = (r + 1) as u32;
        let last_x = rw - 1;
        let last_y = rh - 1;

        for _pass in 0..3 {
            // Horizontal pass: buf_a -> buf_b
            for y in 0..rh {
                let row_off = y * reg_stride;
                let src_row = &buf_a[row_off..row_off + reg_stride];
                let dst_row = &mut buf_b[row_off..row_off + reg_stride];

                let mut sb = u32::from(src_row[0]) * mult0;
                let mut sg = u32::from(src_row[1]) * mult0;
                let mut sr = u32::from(src_row[2]) * mult0;
                let mut sa = u32::from(src_row[3]) * mult0;
                for k in 1..=r {
                    let ko = k.min(last_x) * 4;
                    sb += u32::from(src_row[ko]);
                    sg += u32::from(src_row[ko + 1]);
                    sr += u32::from(src_row[ko + 2]);
                    sa += u32::from(src_row[ko + 3]);
                }

                for x in 0..rw {
                    let doff = x * 4;
                    dst_row[doff] = ((sb + half) / win) as u8;
                    dst_row[doff + 1] = ((sg + half) / win) as u8;
                    dst_row[doff + 2] = ((sr + half) / win) as u8;
                    dst_row[doff + 3] = ((sa + half) / win) as u8;

                    if x + 1 < rw {
                        let out_o = x.saturating_sub(r) * 4;
                        let in_o = (x + r + 1).min(last_x) * 4;
                        sb = sb + u32::from(src_row[in_o]) - u32::from(src_row[out_o]);
                        sg = sg + u32::from(src_row[in_o + 1]) - u32::from(src_row[out_o + 1]);
                        sr = sr + u32::from(src_row[in_o + 2]) - u32::from(src_row[out_o + 2]);
                        sa = sa + u32::from(src_row[in_o + 3]) - u32::from(src_row[out_o + 3]);
                    }
                }
            }

            // Vertical pass (row-streaming for L1 cache locality): buf_b -> buf_a
            let row0 = &buf_b[0..reg_stride];
            for (x, sum) in col_sums.iter_mut().enumerate() {
                let off = x * 4;
                sum[0] = u32::from(row0[off]) * mult0;
                sum[1] = u32::from(row0[off + 1]) * mult0;
                sum[2] = u32::from(row0[off + 2]) * mult0;
                sum[3] = u32::from(row0[off + 3]) * mult0;
            }
            for k in 1..=r {
                let ky = k.min(last_y);
                let src_row = &buf_b[ky * reg_stride..(ky + 1) * reg_stride];
                for (x, sum) in col_sums.iter_mut().enumerate() {
                    let off = x * 4;
                    sum[0] += u32::from(src_row[off]);
                    sum[1] += u32::from(src_row[off + 1]);
                    sum[2] += u32::from(src_row[off + 2]);
                    sum[3] += u32::from(src_row[off + 3]);
                }
            }

            for y in 0..rh {
                let dst_row = &mut buf_a[y * reg_stride..(y + 1) * reg_stride];
                for (x, sum) in col_sums.iter().enumerate() {
                    let off = x * 4;
                    dst_row[off] = ((sum[0] + half) / win) as u8;
                    dst_row[off + 1] = ((sum[1] + half) / win) as u8;
                    dst_row[off + 2] = ((sum[2] + half) / win) as u8;
                    dst_row[off + 3] = ((sum[3] + half) / win) as u8;
                }

                if y + 1 < rh {
                    let out_y = y.saturating_sub(r);
                    let in_y = (y + r + 1).min(last_y);
                    let out_row = &buf_b[out_y * reg_stride..(out_y + 1) * reg_stride];
                    let in_row = &buf_b[in_y * reg_stride..(in_y + 1) * reg_stride];
                    for (x, sum) in col_sums.iter_mut().enumerate() {
                        let off = x * 4;
                        sum[0] = sum[0] + u32::from(in_row[off]) - u32::from(out_row[off]);
                        sum[1] = sum[1] + u32::from(in_row[off + 1]) - u32::from(out_row[off + 1]);
                        sum[2] = sum[2] + u32::from(in_row[off + 2]) - u32::from(out_row[off + 2]);
                        sum[3] = sum[3] + u32::from(in_row[off + 3]) - u32::from(out_row[off + 3]);
                    }
                }
            }
        }

        for row in 0..rh {
            let src_start = row * reg_stride;
            let dst_start = (ry0 + row) * img_stride + x_off;
            self.bgra[dst_start..dst_start + reg_stride]
                .copy_from_slice(&buf_a[src_start..src_start + reg_stride]);
        }
    }

    /// Encode image to PNG (RGBA8, lossless, fast compression for low-CPU laptops).
    pub fn encode_png(&self) -> SnipResult<Vec<u8>> {
        if self.width == 0 || self.height == 0 {
            return Err(SnipError::EmptyCapture);
        }
        let mut out = Vec::with_capacity((self.bgra.len() / 3).max(4096));
        {
            let mut encoder = png::Encoder::new(&mut out, self.width, self.height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_compression(png::Compression::Fast);
            let mut writer = encoder
                .write_header()
                .map_err(|e| SnipError::Encode(e.to_string()))?;

            let mut rgba = vec![0u8; self.bgra.len()];
            for (src, dst) in self
                .bgra
                .as_chunks::<4>()
                .0
                .iter()
                .zip(rgba.as_chunks_mut::<4>().0.iter_mut())
            {
                dst[0] = src[2];
                dst[1] = src[1];
                dst[2] = src[0];
                dst[3] = src[3];
            }
            writer
                .write_image_data(&rgba)
                .map_err(|e| SnipError::Encode(e.to_string()))?;
        }
        Ok(out)
    }

    /// Encode image to JPEG (RGB8, alpha composited onto white).
    pub fn encode_jpeg(&self, quality: u8) -> SnipResult<Vec<u8>> {
        if self.width == 0 || self.height == 0 {
            return Err(SnipError::EmptyCapture);
        }
        if self.width > u32::from(u16::MAX) || self.height > u32::from(u16::MAX) {
            return Err(SnipError::Encode(
                "image dimensions exceed JPEG 65535 limit".to_owned(),
            ));
        }
        let mut rgb = Vec::with_capacity((self.width as usize) * (self.height as usize) * 3);
        for px in self.bgra.as_chunks::<4>().0 {
            let a = u32::from(px[3]);
            let inv = 255 - a;
            let r = ((u32::from(px[2]) * a + 255 * inv + 127) / 255) as u8;
            let g = ((u32::from(px[1]) * a + 255 * inv + 127) / 255) as u8;
            let b = ((u32::from(px[0]) * a + 255 * inv + 127) / 255) as u8;
            rgb.extend_from_slice(&[r, g, b]);
        }
        let mut out = Vec::with_capacity((rgb.len() / 6).max(4096));
        let encoder = jpeg_encoder::Encoder::new(&mut out, quality.clamp(1, 100));
        encoder
            .encode(
                &rgb,
                self.width as u16,
                self.height as u16,
                jpeg_encoder::ColorType::Rgb,
            )
            .map_err(|e| SnipError::Encode(e.to_string()))?;
        Ok(out)
    }

    /// Encode image to 32-bit uncompressed BMP.
    pub fn encode_bmp(&self) -> SnipResult<Vec<u8>> {
        if self.width == 0 || self.height == 0 {
            return Err(SnipError::EmptyCapture);
        }
        let dib = self.to_cf_dib()?;
        let file_size = 14u32
            .checked_add(dib.len() as u32)
            .ok_or_else(|| SnipError::Encode("BMP size overflow".to_owned()))?;
        let mut out = Vec::with_capacity(file_size as usize);
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&file_size.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(14u32 + 40u32).to_le_bytes());
        out.extend_from_slice(&dib);
        Ok(out)
    }

    /// Build a Win32 `CF_DIB` payload (BITMAPINFOHEADER + bottom-up 32-bit BGRA).
    pub fn to_cf_dib(&self) -> SnipResult<Vec<u8>> {
        if self.width == 0 || self.height == 0 {
            return Err(SnipError::EmptyCapture);
        }
        let pixel_bytes = self.bgra.len();
        let mut dib = Vec::with_capacity(40 + pixel_bytes);
        dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
        dib.extend_from_slice(&(self.width as i32).to_le_bytes()); // biWidth
        dib.extend_from_slice(&(self.height as i32).to_le_bytes()); // biHeight (+ = bottom-up)
        dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
        dib.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
        dib.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
        dib.extend_from_slice(&(pixel_bytes as u32).to_le_bytes()); // biSizeImage
        dib.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
        dib.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
        dib.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
        dib.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

        let stride = (self.width as usize) * 4;
        for row in (0..self.height as usize).rev() {
            let start = row * stride;
            dib.extend_from_slice(&self.bgra[start..start + stride]);
        }
        Ok(dib)
    }

    pub fn save_to_path(&self, path: &Path) -> SnipResult<()> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_else(|| "png".to_owned());
        let bytes = match ext.as_str() {
            "jpg" | "jpeg" => self.encode_jpeg(92)?,
            "bmp" => self.encode_bmp()?,
            _ => self.encode_png()?,
        };
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, bytes)?;
        Ok(())
    }

    pub fn load_from_path(path: &Path) -> SnipResult<Self> {
        let bytes = fs::read(path)?;
        if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
            Self::decode_png(&bytes)
        } else if bytes.starts_with(b"BM") {
            Self::decode_bmp(&bytes)
        } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF])
            || path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("jpeg"))
        {
            Self::decode_jpeg(&bytes)
        } else {
            Err(SnipError::Decode(
                "Unsupported image format (supported: PNG, JPEG, BMP)".to_owned(),
            ))
        }
    }

    /// Lazily decode JPEG bytes via the Windows OS WinRT `BitmapDecoder` on a short-lived MTA
    /// helper thread so callers on STA or MTA threads never hit `RPC_E_CHANGED_MODE`, while
    /// keeping cold `--tray` startup memory untouched.
    pub fn decode_jpeg(bytes: &[u8]) -> SnipResult<Self> {
        if bytes.is_empty() {
            return Err(SnipError::Decode("empty JPEG buffer".to_owned()));
        }
        let owned = bytes.to_vec();
        let handle = std::thread::Builder::new()
            .name("sniprs-jpeg-dec".to_owned())
            .spawn(move || decode_jpeg_winrt(&owned))
            .map_err(|e| SnipError::Decode(format!("failed to spawn JPEG decode thread: {e}")))?;
        match handle.join() {
            Ok(result) => result,
            Err(_) => Err(SnipError::Decode("JPEG decode thread panicked".to_owned())),
        }
    }

    pub fn decode_png(bytes: &[u8]) -> SnipResult<Self> {
        let mut decoder = png::Decoder::new(Cursor::new(bytes));
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = decoder
            .read_info()
            .map_err(|e| SnipError::Decode(e.to_string()))?;
        let buf_len = reader
            .output_buffer_size()
            .ok_or_else(|| SnipError::Decode("invalid PNG buffer size".to_owned()))?;
        let mut raw = vec![0u8; buf_len];
        let info = reader
            .next_frame(&mut raw)
            .map_err(|e| SnipError::Decode(e.to_string()))?;
        let data = &raw[..info.buffer_size()];
        let w = info.width;
        let h = info.height;
        let mut bgra = Vec::with_capacity(checked_byte_len(w, h)?);
        match info.color_type {
            png::ColorType::Rgba => {
                for px in data.as_chunks::<4>().0 {
                    bgra.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
                }
            }
            png::ColorType::Rgb => {
                for px in data.as_chunks::<3>().0 {
                    bgra.extend_from_slice(&[px[2], px[1], px[0], 255]);
                }
            }
            png::ColorType::GrayscaleAlpha => {
                for px in data.as_chunks::<2>().0 {
                    bgra.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
                }
            }
            png::ColorType::Grayscale => {
                for &g in data {
                    bgra.extend_from_slice(&[g, g, g, 255]);
                }
            }
            other => {
                return Err(SnipError::Decode(format!(
                    "unsupported PNG color type: {other:?}"
                )));
            }
        }
        Self::from_bgra(w, h, bgra)
    }

    pub fn decode_bmp(bytes: &[u8]) -> SnipResult<Self> {
        if bytes.len() < 54 || &bytes[0..2] != b"BM" {
            return Err(SnipError::Decode("invalid BMP header".to_owned()));
        }
        let data_offset = u32::from_le_bytes([bytes[10], bytes[11], bytes[12], bytes[13]]) as usize;
        let width_i = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
        let height_i = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]);
        let bpp = u16::from_le_bytes([bytes[28], bytes[29]]);
        let compression = u32::from_le_bytes([bytes[30], bytes[31], bytes[32], bytes[33]]);
        if width_i <= 0 || height_i == 0 || (bpp != 24 && bpp != 32) || compression != 0 {
            return Err(SnipError::Decode(
                "only uncompressed 24-bit or 32-bit BMP files are supported".to_owned(),
            ));
        }
        let w = width_i as u32;
        let top_down = height_i < 0;
        let h = height_i.unsigned_abs();
        let row_bytes = ((w as usize) * usize::from(bpp / 8)).div_ceil(4) * 4;
        let needed = data_offset
            .checked_add(row_bytes.saturating_mul(h as usize))
            .ok_or_else(|| SnipError::Decode("BMP size overflow".to_owned()))?;
        if bytes.len() < needed {
            return Err(SnipError::Decode("truncated BMP pixel data".to_owned()));
        }

        let mut bgra = vec![0u8; checked_byte_len(w, h)?];
        let dst_stride = (w as usize) * 4;
        for row in 0..(h as usize) {
            let src_row = if top_down { row } else { h as usize - 1 - row };
            let src_start = data_offset + src_row * row_bytes;
            let dst_start = row * dst_stride;
            if bpp == 32 {
                bgra[dst_start..dst_start + dst_stride]
                    .copy_from_slice(&bytes[src_start..src_start + dst_stride]);
            } else {
                for col in 0..(w as usize) {
                    let s = src_start + col * 3;
                    let d = dst_start + col * 4;
                    bgra[d] = bytes[s];
                    bgra[d + 1] = bytes[s + 1];
                    bgra[d + 2] = bytes[s + 2];
                    bgra[d + 3] = 255;
                }
            }
        }
        Ok(Self {
            width: w,
            height: h,
            bgra,
        })
    }
}

struct WinRtMtaGuard(bool);

impl WinRtMtaGuard {
    fn init() -> Self {
        // SAFETY: Initializes an MTA WinRT apartment on a short-lived helper thread;
        // `RoUninitialize` is paired in `Drop` only if initialization succeeded.
        let ok = unsafe { RoInitialize(RO_INIT_MULTITHREADED).is_ok() };
        Self(ok)
    }
}

impl Drop for WinRtMtaGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Paired with successful `RoInitialize` on this thread.
            unsafe {
                RoUninitialize();
            }
        }
    }
}

fn decode_jpeg_winrt(bytes: &[u8]) -> SnipResult<ImageBuf> {
    let _winrt = WinRtMtaGuard::init();

    let stream = InMemoryRandomAccessStream::new()
        .map_err(|e| SnipError::Decode(format!("InMemoryRandomAccessStream::new: {e}")))?;
    let ibuf = CryptographicBuffer::CreateFromByteArray(bytes)
        .map_err(|e| SnipError::Decode(format!("CryptographicBuffer::CreateFromByteArray: {e}")))?;
    let write_op = stream
        .WriteAsync(&ibuf)
        .map_err(|e| SnipError::Decode(format!("InMemoryRandomAccessStream::WriteAsync: {e}")))?;
    let _ = write_op
        .get()
        .map_err(|e| SnipError::Decode(format!("InMemoryRandomAccessStream::WriteAsync: {e}")))?;
    stream
        .Seek(0)
        .map_err(|e| SnipError::Decode(format!("InMemoryRandomAccessStream::Seek: {e}")))?;

    let decoder_op = BitmapDecoder::CreateAsync(&stream)
        .map_err(|e| SnipError::Decode(format!("BitmapDecoder::CreateAsync: {e}")))?;
    let decoder = decoder_op
        .get()
        .map_err(|e| SnipError::Decode(format!("BitmapDecoder::CreateAsync: {e}")))?;

    let w = decoder
        .OrientedPixelWidth()
        .map_err(|e| SnipError::Decode(format!("BitmapDecoder::OrientedPixelWidth: {e}")))?;
    let h = decoder
        .OrientedPixelHeight()
        .map_err(|e| SnipError::Decode(format!("BitmapDecoder::OrientedPixelHeight: {e}")))?;
    if w == 0 || h == 0 {
        return Err(SnipError::Decode(
            "decoded JPEG has zero dimensions".to_owned(),
        ));
    }

    let transform = BitmapTransform::new()
        .map_err(|e| SnipError::Decode(format!("BitmapTransform::new: {e}")))?;
    let pixel_op = decoder
        .GetPixelDataTransformedAsync(
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Premultiplied,
            &transform,
            ExifOrientationMode::RespectExifOrientation,
            ColorManagementMode::ColorManageToSRgb,
        )
        .map_err(|e| {
            SnipError::Decode(format!("BitmapDecoder::GetPixelDataTransformedAsync: {e}"))
        })?;
    let pixel_data = pixel_op
        .get()
        .map_err(|e| SnipError::Decode(format!("PixelDataProvider::get: {e}")))?;
    let raw = pixel_data
        .DetachPixelData()
        .map_err(|e| SnipError::Decode(format!("PixelDataProvider::DetachPixelData: {e}")))?;

    let mut bgra = raw.to_vec();
    for px in bgra.as_chunks_mut::<4>().0 {
        px[3] = 255;
    }
    ImageBuf::from_bgra(w, h, bgra)
}

pub fn checked_byte_len(width: u32, height: u32) -> SnipResult<usize> {
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| SnipError::InvalidArg("image dimensions overflow".to_owned()))
}

pub fn format_hex(r: u8, g: u8, b: u8) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

pub fn format_rgb(r: u8, g: u8, b: u8) -> String {
    format!("rgb({r}, {g}, {b})")
}

pub fn format_hsl(r: u8, g: u8, b: u8) -> String {
    let rf = f32::from(r) / 255.0;
    let gf = f32::from(g) / 255.0;
    let bf = f32::from(b) / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let delta = max - min;
    let l = (max + min) * 0.5;
    let s = if delta == 0.0 {
        0.0
    } else {
        delta / (1.0 - (2.0 * l - 1.0).abs())
    };
    let h = if delta == 0.0 {
        0.0
    } else if (max - rf).abs() < f32::EPSILON {
        60.0 * (((gf - bf) / delta).rem_euclid(6.0))
    } else if (max - gf).abs() < f32::EPSILON {
        60.0 * (((bf - rf) / delta) + 2.0)
    } else {
        60.0 * (((rf - gf) / delta) + 4.0)
    };
    format!(
        "hsl({}, {}%, {}%)",
        h.round() as i32,
        (s * 100.0).round() as i32,
        (l * 100.0).round() as i32
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_and_pixel_access() {
        let mut img = ImageBuf::new_filled(10, 10, 10, 20, 30, 255).unwrap();
        img.set_pixel_bgra(5, 6, 1, 2, 3, 255);
        let cropped = img.crop(4, 5, 3, 3).unwrap();
        assert_eq!((cropped.width, cropped.height), (3, 3));
        assert_eq!(cropped.pixel_rgba(1, 1), Some([3, 2, 1, 255]));
    }

    #[test]
    fn crop_polygon_masks_outside_pixels_transparent() {
        let img = ImageBuf::new_filled(20, 20, 50, 100, 150, 255).unwrap();
        let tri = [(2, 2), (18, 2), (10, 18)];
        let masked = img.crop_polygon(&tri).unwrap();
        assert_eq!(masked.width, 17);
        assert_eq!(masked.height, 17);
        // Center of triangle should be opaque
        assert_eq!(masked.pixel_rgba(8, 4), Some([150, 100, 50, 255]));
        // Bottom-left corner of bounding box is outside triangle => alpha 0
        assert_eq!(masked.pixel_rgba(0, 16), Some([0, 0, 0, 0]));
    }

    #[test]
    fn png_and_bmp_roundtrip() {
        let mut img = ImageBuf::new_filled(8, 6, 40, 80, 120, 255).unwrap();
        img.set_pixel_bgra(3, 2, 200, 150, 100, 255);

        let png_bytes = img.encode_png().unwrap();
        let decoded_png = ImageBuf::decode_png(&png_bytes).unwrap();
        assert_eq!(decoded_png, img);

        let bmp_bytes = img.encode_bmp().unwrap();
        let decoded_bmp = ImageBuf::decode_bmp(&bmp_bytes).unwrap();
        assert_eq!(decoded_bmp, img);

        let jpg_bytes = img.encode_jpeg(85).unwrap();
        assert!(jpg_bytes.starts_with(&[0xFF, 0xD8]));
    }

    #[test]
    fn color_formatters_match_expected() {
        assert_eq!(format_hex(255, 0, 128), "#FF0080");
        assert_eq!(format_rgb(10, 20, 30), "rgb(10, 20, 30)");
        assert_eq!(format_hsl(255, 0, 0), "hsl(0, 100%, 50%)");
    }

    #[test]
    fn blur_region_smooths_sharp_edge_and_preserves_outside() {
        let mut img = ImageBuf::new_filled(32, 32, 0, 0, 0, 255).unwrap();
        // Paint a sharp vertical step inside the center: left half black, right half white.
        for y in 0..32 {
            for x in 16..32 {
                img.set_pixel_bgra(x, y, 255, 255, 255, 255);
            }
        }
        let original = img.clone();

        img.blur_region(8, 8, 24, 24, 4);

        // Edge inside blurred region must transition smoothly (neither pure 0 nor pure 255).
        let left_of_edge = img.pixel_rgba(15, 16).unwrap();
        let right_of_edge = img.pixel_rgba(16, 16).unwrap();
        assert!(
            left_of_edge[0] > 30 && left_of_edge[0] < 225,
            "expected smooth blur at (15,16), got {:?}",
            left_of_edge
        );
        assert!(
            right_of_edge[0] > 30 && right_of_edge[0] < 225,
            "expected smooth blur at (16,16), got {:?}",
            right_of_edge
        );
        assert!(
            left_of_edge[0] < right_of_edge[0],
            "expected monotonic transition across step"
        );

        // Every pixel outside [8..24, 8..24] must remain byte-for-byte identical.
        for y in 0..32 {
            for x in 0..32 {
                if !(8..24).contains(&x) || !(8..24).contains(&y) {
                    assert_eq!(
                        img.pixel_rgba(x, y),
                        original.pixel_rgba(x, y),
                        "outside pixel ({x},{y}) was modified"
                    );
                }
            }
        }
    }

    #[test]
    fn blur_region_handles_empty_and_out_of_bounds_rects() {
        let mut img = ImageBuf::new_filled(12, 12, 10, 20, 30, 255).unwrap();
        img.set_pixel_bgra(5, 5, 200, 150, 100, 255);
        let original = img.clone();

        // 0x0, inverted, zero-radius, completely out-of-bounds, and 1x1 must be safe no-ops.
        img.blur_region(4, 4, 4, 4, 5);
        img.blur_region(8, 8, 2, 2, 5);
        img.blur_region(0, 0, 12, 12, 0);
        img.blur_region(-50, -50, -5, -5, 6);
        img.blur_region(50, 50, 100, 100, 6);
        img.blur_region(5, 5, 6, 6, 8);
        assert_eq!(img, original);

        // Partially out-of-bounds rect must clamp cleanly and blur without panicking.
        img.blur_region(-10, -10, 8, 8, 3);
        let center = img.pixel_rgba(5, 5).unwrap();
        assert!(
            center[0] < 100,
            "expected clamped OOB blur to soften spike at (5,5), got {:?}",
            center
        );
        // Pixels outside clamped [0..8, 0..8] remain untouched.
        assert_eq!(img.pixel_rgba(9, 9), original.pixel_rgba(9, 9));
    }

    #[test]
    fn jpeg_roundtrip_decode_matches_dimensions_and_pixels() {
        let mut img = ImageBuf::new_filled(24, 16, 40, 120, 220, 255).unwrap();
        for y in 4..12 {
            for x in 6..18 {
                img.set_pixel_bgra(x, y, 210, 60, 30, 255);
            }
        }
        let jpg_bytes = img.encode_jpeg(95).unwrap();
        assert!(jpg_bytes.starts_with(&[0xFF, 0xD8, 0xFF]));

        let decoded = ImageBuf::decode_jpeg(&jpg_bytes).unwrap();
        assert_eq!((decoded.width, decoded.height), (24, 16));

        // Background corner should closely match (R=220, G=120, B=40, A=255)
        let bg = decoded.pixel_rgba(1, 1).unwrap();
        assert_eq!(bg[3], 255);
        assert!((i32::from(bg[0]) - 220).abs() <= 15, "bg={bg:?}");
        assert!((i32::from(bg[1]) - 120).abs() <= 15, "bg={bg:?}");
        assert!((i32::from(bg[2]) - 40).abs() <= 15, "bg={bg:?}");

        // Interior patch should closely match (R=30, G=60, B=210, A=255)
        let fg = decoded.pixel_rgba(12, 8).unwrap();
        assert_eq!(fg[3], 255);
        assert!((i32::from(fg[0]) - 30).abs() <= 15, "fg={fg:?}");
        assert!((i32::from(fg[1]) - 60).abs() <= 15, "fg={fg:?}");
        assert!((i32::from(fg[2]) - 210).abs() <= 15, "fg={fg:?}");

        // Also test load_from_path with a unique temporary .jpg file and clean up.
        let mut tmp_path = std::env::temp_dir();
        tmp_path.push(format!("sniprs_test_jpeg_{}.jpg", std::process::id()));
        img.save_to_path(&tmp_path).unwrap();
        let loaded = ImageBuf::load_from_path(&tmp_path).unwrap();
        let _ = fs::remove_file(&tmp_path);
        assert_eq!((loaded.width, loaded.height), (24, 16));
    }
}
