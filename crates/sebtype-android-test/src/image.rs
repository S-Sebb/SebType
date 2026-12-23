use std::fs::File;
use std::io::{BufReader, BufWriter, Cursor};
use std::path::Path;

use crate::adb::{Error, Result};
use crate::ui::Bounds;

/// In-memory 8-bit RGBA image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl RgbaImage {
    pub fn new_solid(width: u32, height: u32, r: u8, g: u8, b: u8, a: u8) -> Self {
        let mut data = Vec::with_capacity((width as usize) * (height as usize) * 4);
        for _ in 0..(width as usize * height as usize) {
            data.extend_from_slice(&[r, g, b, a]);
        }
        Self {
            width,
            height,
            data,
        }
    }

    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        [
            self.data[idx],
            self.data[idx + 1],
            self.data[idx + 2],
            self.data[idx + 3],
        ]
    }

    /// Crops to `(x, y, w, h)`, clamping cleanly to image bounds.
    pub fn crop(&self, x: u32, y: u32, w: u32, h: u32) -> Self {
        let x0 = x.min(self.width);
        let y0 = y.min(self.height);
        let x1 = x0.saturating_add(w).min(self.width);
        let y1 = y0.saturating_add(h).min(self.height);
        let out_w = (x1 - x0).max(1).min(self.width.max(1));
        let out_h = (y1 - y0).max(1).min(self.height.max(1));
        if x1 <= x0 || y1 <= y0 {
            return Self::new_solid(1, 1, 0, 0, 0, 255);
        }
        let mut data = Vec::with_capacity((out_w as usize) * (out_h as usize) * 4);
        let row_bytes = (out_w as usize) * 4;
        for row in y0..y1 {
            let start = ((row as usize) * (self.width as usize) + (x0 as usize)) * 4;
            data.extend_from_slice(&self.data[start..start + row_bytes]);
        }
        Self {
            width: out_w,
            height: out_h,
            data,
        }
    }

    /// Resizes using separable Lanczos-3 resampling (matching Pillow's `Image.LANCZOS`).
    pub fn resize_lanczos(&self, target_w: u32, target_h: u32) -> Self {
        let new_w = target_w.max(1);
        let new_h = target_h.max(1);
        if self.width == new_w && self.height == new_h {
            return self.clone();
        }
        // Horizontal pass: self.width x self.height -> new_w x self.height (in f32)
        let horiz = resample_horizontal(self, new_w);
        // Vertical pass: new_w x self.height -> new_w x new_h (to u8)
        resample_vertical(&horiz, new_w, self.height, new_h)
    }
}

fn lanczos3(x: f64) -> f64 {
    let ax = x.abs();
    if ax < 1e-9 {
        1.0
    } else if ax >= 3.0 {
        0.0
    } else {
        let px = std::f64::consts::PI * ax;
        let px3 = px / 3.0;
        (px.sin() / px) * (px3.sin() / px3)
    }
}

fn resample_horizontal(src: &RgbaImage, dst_w: u32) -> Vec<f32> {
    let src_w = src.width as usize;
    let src_h = src.height as usize;
    let out_w = dst_w as usize;
    let ratio = (src_w as f64) / (out_w as f64);
    let filter_scale = ratio.max(1.0);
    let support = 3.0 * filter_scale;

    // Precompute per-column kernel taps
    let mut taps: Vec<(usize, Vec<f64>)> = Vec::with_capacity(out_w);
    for x in 0..out_w {
        let center = (x as f64 + 0.5) * ratio - 0.5;
        let left = (center - support).floor().max(0.0) as usize;
        let right = (center + support).ceil().min((src_w - 1) as f64) as usize;
        let mut weights = Vec::with_capacity(right - left + 1);
        let mut sum = 0.0;
        for sx in left..=right {
            let w = lanczos3((sx as f64 - center) / filter_scale);
            weights.push(w);
            sum += w;
        }
        if sum.abs() > 1e-12 {
            for w in &mut weights {
                *w /= sum;
            }
        }
        taps.push((left, weights));
    }

    let mut out = vec![0.0f32; out_w * src_h * 4];
    for y in 0..src_h {
        let src_row = y * src_w * 4;
        let dst_row = y * out_w * 4;
        for (x, (left, weights)) in taps.iter().enumerate() {
            let mut acc = [0.0f64; 4];
            for (k, &w) in weights.iter().enumerate() {
                let idx = src_row + (left + k) * 4;
                acc[0] += src.data[idx] as f64 * w;
                acc[1] += src.data[idx + 1] as f64 * w;
                acc[2] += src.data[idx + 2] as f64 * w;
                acc[3] += src.data[idx + 3] as f64 * w;
            }
            let d = dst_row + x * 4;
            out[d] = acc[0] as f32;
            out[d + 1] = acc[1] as f32;
            out[d + 2] = acc[2] as f32;
            out[d + 3] = acc[3] as f32;
        }
    }
    out
}

fn resample_vertical(horiz: &[f32], width: u32, src_h: u32, dst_h: u32) -> RgbaImage {
    let w = width as usize;
    let sh = src_h as usize;
    let dh = dst_h as usize;
    let ratio = (sh as f64) / (dh as f64);
    let filter_scale = ratio.max(1.0);
    let support = 3.0 * filter_scale;

    let mut data = vec![0u8; w * dh * 4];
    for y in 0..dh {
        let center = (y as f64 + 0.5) * ratio - 0.5;
        let top = (center - support).floor().max(0.0) as usize;
        let bottom = (center + support).ceil().min((sh - 1) as f64) as usize;
        let mut weights = Vec::with_capacity(bottom - top + 1);
        let mut sum = 0.0;
        for sy in top..=bottom {
            let wt = lanczos3((sy as f64 - center) / filter_scale);
            weights.push(wt);
            sum += wt;
        }
        if sum.abs() > 1e-12 {
            for wt in &mut weights {
                *wt /= sum;
            }
        }
        let dst_row = y * w * 4;
        for x in 0..w {
            let mut acc = [0.0f64; 4];
            for (k, &wt) in weights.iter().enumerate() {
                let idx = ((top + k) * w + x) * 4;
                acc[0] += horiz[idx] as f64 * wt;
                acc[1] += horiz[idx + 1] as f64 * wt;
                acc[2] += horiz[idx + 2] as f64 * wt;
                acc[3] += horiz[idx + 3] as f64 * wt;
            }
            let d = dst_row + x * 4;
            for c in 0..4 {
                data[d + c] = acc[c].round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    RgbaImage {
        width,
        height: dst_h,
        data,
    }
}

/// Decodes a PNG from bytes into 8-bit RGBA.
pub fn decode_png(bytes: &[u8]) -> Result<RgbaImage> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| Error::fail(format!("PNG decode error: {e}")))?;
    let buf_size = reader
        .output_buffer_size()
        .ok_or_else(|| Error::fail("PNG image dimensions overflow buffer size"))?;
    let mut buf = vec![0u8; buf_size];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| Error::fail(format!("PNG frame error: {e}")))?;
    let raw = &buf[..info.buffer_size()];

    let px_count = (info.width as usize) * (info.height as usize);
    let data = match info.color_type {
        png::ColorType::Rgba => raw.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity(px_count * 4);
            for chunk in raw.as_chunks::<3>().0 {
                out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity(px_count * 4);
            for &g in raw {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity(px_count * 4);
            for chunk in raw.as_chunks::<2>().0 {
                out.extend_from_slice(&[chunk[0], chunk[0], chunk[0], chunk[1]]);
            }
            out
        }
        other => {
            return Err(Error::fail(format!(
                "unsupported expanded PNG color type: {other:?}"
            )));
        }
    };

    Ok(RgbaImage {
        width: info.width,
        height: info.height,
        data,
    })
}

pub fn read_png(path: &Path) -> Result<RgbaImage> {
    let f = File::open(path)?;
    let mut reader = BufReader::new(f);
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut reader, &mut bytes)?;
    decode_png(&bytes)
}

pub fn encode_png(img: &RgbaImage) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, img.width, img.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| Error::fail(format!("PNG encode header error: {e}")))?;
        writer
            .write_image_data(&img.data)
            .map_err(|e| Error::fail(format!("PNG encode data error: {e}")))?;
    }
    Ok(out)
}

pub fn write_png(path: &Path, img: &RgbaImage) -> Result<()> {
    let f = File::create(path)?;
    let w = BufWriter::new(f);
    let mut encoder = png::Encoder::new(w, img.width, img.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|e| Error::fail(format!("PNG write header error: {e}")))?;
    writer
        .write_image_data(&img.data)
        .map_err(|e| Error::fail(format!("PNG write data error: {e}")))?;
    Ok(())
}

/// Encodes a solid-color 8-bit RGB PNG (used e.g. for clipboard image fixtures).
pub fn encode_solid_rgb_png(width: u32, height: u32, r: u8, g: u8, b: u8) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut rgb = Vec::with_capacity((width as usize) * (height as usize) * 3);
    for _ in 0..(width as usize * height as usize) {
        rgb.extend_from_slice(&[r, g, b]);
    }
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| Error::fail(format!("PNG encode header error: {e}")))?;
        writer
            .write_image_data(&rgb)
            .map_err(|e| Error::fail(format!("PNG encode data error: {e}")))?;
    }
    Ok(out)
}

/// Computes `(new_width, new_height)` capped so neither side exceeds `max_dim`, multiplied by `extra_scale`.
pub fn scaled_dimensions(
    width: u32,
    height: u32,
    max_dim: u32,
    extra_scale: f64,
    round_dims: bool,
) -> (u32, u32) {
    let w = width.max(1) as f64;
    let h = height.max(1) as f64;
    let cap = max_dim as f64;
    let scale = 1.0_f64.min(cap / w).min(cap / h) * extra_scale;
    if round_dims {
        (
            ((w * scale).round() as u32).max(1),
            ((h * scale).round() as u32).max(1),
        )
    } else {
        (((w * scale) as u32).max(1), ((h * scale) as u32).max(1))
    }
}

/// Crops from `max(0, top)` to the bottom of the image and resizes with Lanczos-3.
pub fn crop_from_top_and_scale(
    img: &RgbaImage,
    top: i32,
    max_dim: u32,
    extra_scale: f64,
    round_dims: bool,
) -> RgbaImage {
    let y0 = top.max(0) as u32;
    let cropped = if y0 > 0 {
        img.crop(0, y0, img.width, img.height.saturating_sub(y0))
    } else {
        img.clone()
    };
    let (nw, nh) = scaled_dimensions(
        cropped.width,
        cropped.height,
        max_dim,
        extra_scale,
        round_dims,
    );
    cropped.resize_lanczos(nw, nh)
}

/// Computes the share of sampled pixels (stride 12) in a raw Android `screencap` buffer (or inside
/// `box_rect`) whose L1 RGB distance to any target colour is at most 12 (covering RGB_565 rounding).
///
/// Validates both 12-byte (legacy) and 16-byte (Android 10+ with colorspace) headers and ensures
/// an RGBA/RGBX 32-bit pixel format (`1` or `2`) with an exact, untruncated pixel payload.
pub fn raw_screencap_colour_share(
    raw: &[u8],
    box_rect: Option<Bounds>,
    colours: &[[u8; 3]],
) -> Result<f64> {
    if raw.len() < 12 {
        return Err(Error::fail(format!(
            "raw screencap too short ({} bytes, need at least 12-byte header)",
            raw.len()
        )));
    }
    let w = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) as usize;
    let h = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]) as usize;
    let format = u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]);
    // Android PIXEL_FORMAT_RGBA_8888 (1) and PIXEL_FORMAT_RGBX_8888 (2) are both 4-byte RGBx.
    if format != 1 && format != 2 {
        return Err(Error::fail(format!(
            "unsupported raw screencap pixel format: {format} (expected RGBA_8888=1 or RGBX_8888=2)"
        )));
    }
    let pixel_bytes = w
        .checked_mul(h)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| Error::fail(format!("screencap dimensions overflow: {w}x{h}")))?;
    if w == 0 || h == 0 {
        return Err(Error::fail(format!(
            "invalid raw screencap dimensions: {w}x{h}"
        )));
    }
    let header_len = match raw.len().checked_sub(pixel_bytes) {
        Some(12) => 12,
        Some(16) => 16,
        _ => {
            return Err(Error::fail(format!(
                "raw screencap size mismatch: {} bytes for {w}x{h} (expected {} or {})",
                raw.len(),
                pixel_bytes + 12,
                pixel_bytes + 16
            )));
        }
    };
    let pixels = &raw[header_len..];
    let (x1, y1, x2, y2) = match box_rect {
        Some(b) => (
            b.left.max(0) as usize,
            b.top.max(0) as usize,
            (b.right.max(0) as usize).min(w),
            (b.bottom.max(0) as usize).min(h),
        ),
        None => (0, 0, w, h),
    };
    let mut near = 0usize;
    let mut total = 0usize;
    let mut y = y1;
    while y < y2 {
        let mut x = x1;
        while x < x2 {
            let idx = (y * w + x) * 4;
            let r = pixels[idx] as i32;
            let g = pixels[idx + 1] as i32;
            let b = pixels[idx + 2] as i32;
            total += 1;
            if colours.iter().any(|&[pr, pg, pb]| {
                (r - pr as i32).abs() + (g - pg as i32).abs() + (b - pb as i32).abs() <= 12
            }) {
                near += 1;
            }
            x += 12;
        }
        y += 12;
    }
    if total == 0 {
        return Err(Error::fail(format!(
            "empty sampling box ({x1},{y1})..({x2},{y2}) on {w}x{h} screencap"
        )));
    }
    Ok(near as f64 / total as f64)
}
