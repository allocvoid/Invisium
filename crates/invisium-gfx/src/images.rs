//! Pure-CPU raster image decoding (PNG, JPEG, GIF first frame, WebP, BMP, ICO).

use std::io::Cursor;

pub use crate::decode_gate::{DecodeGate, Permit, DECODE_BUDGET_BYTES};
use image::ImageDecoder;

/// A decoded image as straight-alpha RGBA8, ready for `Renderer::create_image`.
#[derive(Clone, Debug)]
pub struct Decoded {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub orig_width: u32,
    pub orig_height: u32,
}

fn reader(bytes: &[u8]) -> Option<image::ImageReader<Cursor<&[u8]>>> {
    let r = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    r.format()?;
    Some(r)
}

/// Dimensions from the header only (cheap).
pub fn probe(bytes: &[u8]) -> Option<(u32, u32)> {
    reader(bytes)?.into_dimensions().ok()
}

/// Decode and downscale so the result fits in `max_w x max_h` (aspect preserved, never
/// upscaled). Rejects images whose decoded size would exceed `max_pixels` before allocating.
///
/// Every decode passes the process-wide byte budget (`DecodeGate::global()`): it reserves its
/// worst-case peak before decoding and may wait for room, so call it off the UI thread.
pub fn decode(bytes: &[u8], max_w: u32, max_h: u32, max_pixels: u64) -> Result<Decoded, String> {
    decode_in(DecodeGate::global(), bytes, max_w, max_h, max_pixels)
}

/// The largest decoder output of the enabled formats: 16-bit RGBA (PNG), 8 bytes a pixel.
const MAX_NATIVE_BPP: u64 = 8;
/// Decoder state beyond the pixels (row buffers, tables).
const DECODER_SLACK: u64 = 1 << 20;

/// `decode` against a given gate (tests use their own).
pub fn decode_in(gate: &DecodeGate, bytes: &[u8], max_w: u32, max_h: u32, max_pixels: u64) -> Result<Decoded, String> {
    if max_w == 0 || max_h == 0 {
        return Err("target size is zero".into());
    }
    let (w, h) = probe(bytes).ok_or_else(|| "unrecognised or corrupt image header".to_string())?;
    if w == 0 || h == 0 {
        return Err("image has zero size".into());
    }
    if w as u64 * h as u64 > max_pixels {
        return Err(format!("image {w}x{h} exceeds the pixel limit"));
    }
    let mut r = reader(bytes).ok_or_else(|| "unrecognised image".to_string())?;
    let format = r.format();
    let px = w as u64 * h as u64;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(w);
    limits.max_image_height = Some(h);
    // The decoder's own allocations: at most the widest native output (we keep only 8-bit).
    let max_alloc = px.saturating_mul(MAX_NATIVE_BPP).saturating_add(DECODER_SLACK);
    limits.max_alloc = Some(max_alloc);
    r.limits(limits);
    let decoder = r.into_decoder().map_err(|e| format!("decode failed: {e}"))?;
    let native_bpp = decoder.color_type().bytes_per_pixel() as u64;
    let rgba8 = decoder.color_type() == image::ColorType::Rgba8;
    let (tw, th) = fit(w, h, max_w, max_h);
    let scaled = (tw, th) != (w, h);
    // Worst-case peak, before any pixel is allocated: the decoder's output plus its working
    // buffers (a GIF canvas, WebP / JPEG planes; never past `max_alloc`), plus the 8-bit
    // result: a smaller copy when downscaled (read straight from the decoder's output), a
    // full-size copy only when the output is not RGBA8 already.
    let working = match format {
        Some(image::ImageFormat::Png) | Some(image::ImageFormat::Bmp) => 0,
        _ => px.saturating_mul(4),
    };
    let decoder_peak = px.saturating_mul(native_bpp).saturating_add(working).saturating_add(DECODER_SLACK).min(max_alloc);
    let result_bytes = if scaled {
        tw as u64 * th as u64 * 4
    } else if rgba8 {
        0
    } else {
        px * 4
    };
    let _permit = gate.acquire(decoder_peak.saturating_add(result_bytes));
    let img = image::DynamicImage::from_decoder(decoder).map_err(|e| format!("decode failed: {e}"))?;
    if (img.width(), img.height()) != (w, h) {
        return Err("decoded size differs from the header".into());
    }
    let out = if scaled {
        downscale_image(&img, tw, th)
    } else {
        // no copy when the decoder already gave RGBA8
        img.into_rgba8().into_raw()
    };
    Ok(Decoded { width: tw, height: th, rgba: out, orig_width: w, orig_height: h })
}

/// Downscale straight from the decoder's output, so no full-size RGBA8 copy is ever made.
fn downscale_image(img: &image::DynamicImage, tw: u32, th: u32) -> Vec<u8> {
    use image::DynamicImage as D;
    let (w, h) = (img.width(), img.height());
    let c16 = |v: u16| ((v as u32 + 128) / 257) as u8;
    match img {
        D::ImageRgba8(b) => downscale(b.as_raw(), w, h, tw, th),
        D::ImageRgb8(b) => {
            let s = b.as_raw();
            downscale_with(w, h, tw, th, |i| [s[i * 3], s[i * 3 + 1], s[i * 3 + 2], 255])
        }
        D::ImageLuma8(b) => {
            let s = b.as_raw();
            downscale_with(w, h, tw, th, |i| [s[i], s[i], s[i], 255])
        }
        D::ImageLumaA8(b) => {
            let s = b.as_raw();
            downscale_with(w, h, tw, th, |i| [s[i * 2], s[i * 2], s[i * 2], s[i * 2 + 1]])
        }
        D::ImageRgba16(b) => {
            let s = b.as_raw();
            downscale_with(w, h, tw, th, |i| [c16(s[i * 4]), c16(s[i * 4 + 1]), c16(s[i * 4 + 2]), c16(s[i * 4 + 3])])
        }
        D::ImageRgb16(b) => {
            let s = b.as_raw();
            downscale_with(w, h, tw, th, |i| [c16(s[i * 3]), c16(s[i * 3 + 1]), c16(s[i * 3 + 2]), 255])
        }
        D::ImageLuma16(b) => {
            let s = b.as_raw();
            downscale_with(w, h, tw, th, |i| {
                let l = c16(s[i]);
                [l, l, l, 255]
            })
        }
        D::ImageLumaA16(b) => {
            let s = b.as_raw();
            downscale_with(w, h, tw, th, |i| {
                let l = c16(s[i * 2]);
                [l, l, l, c16(s[i * 2 + 1])]
            })
        }
        // (no enabled decoder produces these; convert the usual way)
        other => {
            let src = other.to_rgba8().into_raw();
            downscale(&src, w, h, tw, th)
        }
    }
}

fn fit(w: u32, h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    if w <= max_w && h <= max_h {
        return (w, h);
    }
    let s = (max_w as f64 / w as f64).min(max_h as f64 / h as f64);
    let tw = ((w as f64 * s).round() as u32).clamp(1, max_w);
    let th = ((h as f64 * s).round() as u32).clamp(1, max_h);
    (tw, th)
}

/// Box filter over premultiplied colour, so transparent pixels do not darken edges.
fn downscale(src: &[u8], w: u32, h: u32, tw: u32, th: u32) -> Vec<u8> {
    downscale_with(w, h, tw, th, |i| [src[i * 4], src[i * 4 + 1], src[i * 4 + 2], src[i * 4 + 3]])
}

/// The box filter over any pixel source: `px(i)` gives pixel `i` (row-major) as RGBA8.
fn downscale_with(w: u32, h: u32, tw: u32, th: u32, px: impl Fn(usize) -> [u8; 4]) -> Vec<u8> {
    let mut out = vec![0u8; tw as usize * th as usize * 4];
    let span = |i: u32, n: u32, t: u32| {
        let a = (i as u64 * n as u64 / t as u64) as u32;
        let b = (((i as u64 + 1) * n as u64 / t as u64) as u32).max(a + 1).min(n);
        (a, b)
    };
    for ty in 0..th {
        let (y0, y1) = span(ty, h, th);
        for tx in 0..tw {
            let (x0, x1) = span(tx, w, tw);
            let mut acc = [0u64; 4];
            for y in y0..y1 {
                let row = y as usize * w as usize;
                for x in x0..x1 {
                    let p = px(row + x as usize);
                    let a = p[3] as u64;
                    acc[0] += p[0] as u64 * a;
                    acc[1] += p[1] as u64 * a;
                    acc[2] += p[2] as u64 * a;
                    acc[3] += a;
                }
            }
            let n = (y1 - y0) as u64 * (x1 - x0) as u64;
            let o = (ty as usize * tw as usize + tx as usize) * 4;
            if acc[3] > 0 {
                for c in 0..3 {
                    out[o + c] = ((acc[c] + acc[3] / 2) / acc[3]).min(255) as u8;
                }
            }
            out[o + 3] = ((acc[3] + n / 2) / n) as u8;
        }
    }
    out
}
