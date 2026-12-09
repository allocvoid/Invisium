//! NV12 to RGB: the CPU conversion against known values, the in-place image update and the
//! GPU video image (skipped with a reason when the machine has no adapter).

use invisium_gfx::video::{nv12_to_rgba, yuv_to_rgb, Nv12, YuvMatrix, YuvRange};

const MATRICES: [YuvMatrix; 3] = [YuvMatrix::Bt601, YuvMatrix::Bt709, YuvMatrix::Bt2020];
const RANGES: [YuvRange; 2] = [YuvRange::Limited, YuvRange::Full];

/// A `w x h` picture filled with one Y, U, V value, rows padded by `pad` bytes.
fn flat(w: u32, h: u32, yuv: [u8; 3], pad: usize) -> (Vec<u8>, usize, Vec<u8>, usize) {
    let ys = w as usize + pad;
    let uvs = (w as usize).div_ceil(2) * 2 + pad;
    let y = vec![yuv[0]; ys * h as usize];
    let mut uv = vec![0u8; uvs * (h as usize).div_ceil(2)];
    for pair in uv.chunks_exact_mut(2) {
        pair.copy_from_slice(&[yuv[1], yuv[2]]);
    }
    (y, ys, uv, uvs)
}

fn convert(yuv: [u8; 3], m: YuvMatrix, r: YuvRange) -> [u8; 4] {
    let (y, ys, uv, uvs) = flat(2, 2, yuv, 0);
    let out = nv12_to_rgba(&Nv12 { width: 2, height: 2, y: &y, y_stride: ys, uv: &uv, uv_stride: uvs }, m, r).unwrap();
    assert!(out.chunks_exact(4).all(|p| p == &out[..4]), "a flat picture converts to one colour");
    [out[0], out[1], out[2], out[3]]
}

fn near(got: [u8; 4], want: [u8; 3], tol: u8, what: &str) {
    for c in 0..3 {
        assert!(got[c].abs_diff(want[c]) <= tol, "{what}: got {got:?}, want {want:?}");
    }
    assert_eq!(got[3], 255, "{what}: opaque");
}

/// The forward transform (RGB 0..1 to stored bytes), written independently of the library.
fn encode(rgb: [f64; 3], m: YuvMatrix, r: YuvRange) -> [u8; 3] {
    let (kr, kb) = match m {
        YuvMatrix::Bt601 => (0.299, 0.114),
        YuvMatrix::Bt709 => (0.2126, 0.0722),
        YuvMatrix::Bt2020 => (0.2627, 0.0593),
    };
    let y = kr * rgb[0] + (1.0 - kr - kb) * rgb[1] + kb * rgb[2];
    let cb = (rgb[2] - y) / (2.0 * (1.0 - kb));
    let cr = (rgb[0] - y) / (2.0 * (1.0 - kr));
    let q = |v: f64| v.round().clamp(0.0, 255.0) as u8;
    match r {
        YuvRange::Limited => [q(16.0 + 219.0 * y), q(128.0 + 224.0 * cb), q(128.0 + 224.0 * cr)],
        YuvRange::Full => [q(255.0 * y), q(128.0 + 255.0 * cb), q(128.0 + 255.0 * cr)],
    }
}

#[test]
fn black_and_white_in_both_ranges() {
    for m in MATRICES {
        near(convert([16, 128, 128], m, YuvRange::Limited), [0, 0, 0], 0, "limited black");
        near(convert([235, 128, 128], m, YuvRange::Limited), [255, 255, 255], 0, "limited white");
        near(convert([0, 128, 128], m, YuvRange::Full), [0, 0, 0], 0, "full black");
        near(convert([255, 128, 128], m, YuvRange::Full), [255, 255, 255], 0, "full white");
        // Studio footroom / headroom clamps instead of wrapping.
        near(convert([0, 128, 128], m, YuvRange::Limited), [0, 0, 0], 0, "below black");
        near(convert([255, 128, 128], m, YuvRange::Limited), [255, 255, 255], 0, "above white");
        // Mid grey: limited 126 is (126-16)/219 = 0.5023 -> 128.
        near(convert([126, 128, 128], m, YuvRange::Limited), [128, 128, 128], 1, "limited grey");
        near(convert([128, 128, 128], m, YuvRange::Full), [128, 128, 128], 0, "full grey");
    }
}

#[test]
fn published_primaries() {
    // Textbook studio-range values of 100% red, green and blue.
    near(convert([81, 90, 240], YuvMatrix::Bt601, YuvRange::Limited), [255, 0, 0], 2, "601 red");
    near(convert([145, 54, 34], YuvMatrix::Bt601, YuvRange::Limited), [0, 255, 0], 2, "601 green");
    near(convert([41, 240, 110], YuvMatrix::Bt601, YuvRange::Limited), [0, 0, 255], 2, "601 blue");
    near(convert([63, 102, 240], YuvMatrix::Bt709, YuvRange::Limited), [255, 0, 0], 2, "709 red");
    near(convert([173, 42, 26], YuvMatrix::Bt709, YuvRange::Limited), [0, 255, 0], 2, "709 green");
    near(convert([32, 240, 118], YuvMatrix::Bt709, YuvRange::Limited), [0, 0, 255], 2, "709 blue");
    // The same red read with the wrong matrix is visibly off: the matrix is really applied.
    let wrong = convert([81, 90, 240], YuvMatrix::Bt709, YuvRange::Limited);
    assert!(wrong[1] > 20 || wrong[0] < 235, "601 red through 709 should differ: {wrong:?}");
}

#[test]
fn primaries_and_secondaries_round_trip_every_matrix_and_range() {
    let colours = [
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, 0.0, 1.0],
        [1.0, 1.0, 0.0],
        [0.0, 1.0, 1.0],
        [1.0, 0.0, 1.0],
        [0.25, 0.5, 0.75],
    ];
    for m in MATRICES {
        for r in RANGES {
            for c in colours {
                let want = c.map(|v| (v * 255.0f64).round() as u8);
                near(convert(encode(c, m, r), m, r), want, 3, &format!("{m:?} {r:?} {c:?}"));
            }
        }
    }
}

#[test]
fn the_shared_matrix_matches_the_cpu_result() {
    // Neutral chroma leaves only the luma column and offset.
    for m in MATRICES {
        let k = yuv_to_rgb(m, YuvRange::Full);
        for row in k {
            let grey = row[0] + row[1] * (128.0 / 255.0) + row[2] * (128.0 / 255.0) + row[3];
            assert!((grey - 1.0).abs() < 1e-5, "{m:?}: {row:?}");
        }
    }
}

#[test]
fn chroma_is_shared_by_two_by_two_blocks_and_strides_are_honoured() {
    // 4x2 picture, rows padded: left block red, right block blue (BT.709, limited).
    let (w, h, pad) = (4u32, 2u32, 3usize);
    let ys = w as usize + pad;
    let uvs = w as usize + pad;
    let mut y = vec![0xEEu8; ys * h as usize];
    let mut uv = vec![0xEEu8; uvs];
    for row in 0..2 {
        y[row * ys..row * ys + 4].copy_from_slice(&[63, 63, 32, 32]);
    }
    uv[..4].copy_from_slice(&[102, 240, 240, 118]);
    let f = Nv12 { width: w, height: h, y: &y, y_stride: ys, uv: &uv, uv_stride: uvs };
    let out = nv12_to_rgba(&f, YuvMatrix::Bt709, YuvRange::Limited).unwrap();
    assert_eq!(out.len(), 4 * 2 * 4);
    for row in 0..2 {
        for col in 0..4 {
            let o = (row * 4 + col) * 4;
            let want = if col < 2 { [255, 0, 0] } else { [0, 0, 255] };
            near([out[o], out[o + 1], out[o + 2], out[o + 3]], want, 2, &format!("({col},{row})"));
        }
    }
}

#[test]
fn odd_sizes_use_the_rounded_up_chroma_plane() {
    let (y, ys, uv, uvs) = flat(3, 3, [235, 128, 128], 0);
    assert_eq!((ys, uvs, uv.len()), (3, 4, 8));
    let out = nv12_to_rgba(&Nv12 { width: 3, height: 3, y: &y, y_stride: ys, uv: &uv, uv_stride: uvs }, YuvMatrix::Bt601, YuvRange::Limited).unwrap();
    assert_eq!(out.len(), 3 * 3 * 4);
    assert!(out.iter().all(|&b| b == 255));
}

#[test]
fn short_or_inconsistent_planes_are_refused_without_panicking() {
    let (y, ys, uv, uvs) = flat(4, 4, [100, 128, 128], 0);
    let ok = Nv12 { width: 4, height: 4, y: &y, y_stride: ys, uv: &uv, uv_stride: uvs };
    assert!(nv12_to_rgba(&ok, YuvMatrix::Bt709, YuvRange::Full).is_some());
    let bad = [
        Nv12 { width: 0, ..ok },
        Nv12 { height: 0, ..ok },
        Nv12 { y: &y[..15], ..ok },
        Nv12 { uv: &uv[..7], ..ok },
        Nv12 { y_stride: 3, ..ok },
        Nv12 { uv_stride: 3, ..ok },
        Nv12 { y_stride: usize::MAX, ..ok },
        Nv12 { uv_stride: usize::MAX / 2, ..ok },
        Nv12 { width: u32::MAX, height: u32::MAX, ..ok },
        Nv12 { height: 5, ..ok },
    ];
    for f in bad {
        assert!(!f.is_valid(), "{f:?}");
        assert!(nv12_to_rgba(&f, YuvMatrix::Bt709, YuvRange::Full).is_none());
    }
}

// ── GPU: in-place updates and the two-plane video image ──

use invisium_gfx::draw::{DrawList, GlyphBitmap, GlyphSource, ImageId, Item, Layer, Rect, Rgba, NO_RADII};
use invisium_gfx::{GpuOptions, Renderer};
use std::sync::Mutex;

static GPU: Mutex<()> = Mutex::new(());

struct NoGlyphs;
impl GlyphSource for NoGlyphs {
    fn rasterize(&self, _: u16, _: u16, _: f32, _: u8) -> Option<GlyphBitmap> {
        None
    }
}

fn renderer(w: u32, h: u32) -> Option<Renderer> {
    match pollster::block_on(Renderer::new_headless(w, h, GpuOptions::default())) {
        Ok(r) => Some(r),
        Err(e) if e.contains("no GPU adapter") => {
            eprintln!("SKIP: {e}");
            None
        }
        Err(e) => panic!("renderer creation failed: {e}"),
    }
}

/// Draw `img` stretched over `w x h` on white and read the frame back.
fn draw_image(r: &mut Renderer, img: ImageId, w: f32, h: f32) -> Vec<u8> {
    let mut list = DrawList::default();
    list.items.push(Item::Image { rect: Rect::new(0.0, 0.0, w, h), image: img, radii: NO_RADII, opacity: 1.0, uv: [0.0, 0.0, 1.0, 1.0], repeat: false });
    let layer = Layer { list: &list, glyphs: &[], viewport: Rect::new(0.0, 0.0, w, h), scroll: (0.0, 0.0), scale: 1.0 };
    r.render(&[layer], &NoGlyphs, Rgba::WHITE).expect("render");
    r.read_rgba().expect("read")
}

fn at(buf: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * w + x) * 4) as usize;
    [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
}

fn solid(w: u32, h: u32, c: [u8; 4]) -> Vec<u8> {
    c.repeat((w * h) as usize)
}

#[test]
fn update_image_writes_into_the_same_texture() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let Some(mut r) = renderer(40, 40) else { return };
    let img = r.create_image(4, 4, &solid(4, 4, [255, 0, 0, 255]));
    near(at(&draw_image(&mut r, img, 40.0, 40.0), 40, 20, 20), [255, 0, 0], 1, "before");
    let before = r.stats();
    assert!(r.update_image(img, 4, 4, &solid(4, 4, [0, 0, 255, 255])));
    let after = r.stats();
    assert_eq!((before.images, before.image_bytes), (after.images, after.image_bytes), "no new texture");
    near(at(&draw_image(&mut r, img, 40.0, 40.0), 40, 20, 20), [0, 0, 255], 1, "after");
    // Straight alpha is premultiplied like `create_image`: half-transparent black over white.
    assert!(r.update_image(img, 4, 4, &solid(4, 4, [0, 0, 0, 128])));
    near(at(&draw_image(&mut r, img, 40.0, 40.0), 40, 20, 20), [127, 127, 127], 2, "half alpha");
    // Refused: another size, a short buffer, an unknown or dropped id. Nothing changes.
    assert!(!r.update_image(img, 2, 8, &solid(2, 8, [0, 255, 0, 255])));
    assert!(!r.update_image(img, 4, 4, &[0; 15]));
    assert!(!r.update_image(img + 1000, 4, 4, &solid(4, 4, [0, 255, 0, 255])));
    near(at(&draw_image(&mut r, img, 40.0, 40.0), 40, 20, 20), [127, 127, 127], 2, "unchanged");
    r.drop_image(img);
    assert!(!r.update_image(img, 4, 4, &solid(4, 4, [0, 255, 0, 255])));
}

/// An 8x4 NV12 picture: the left half one colour, the right half another.
fn halves(left: [u8; 3], right: [u8; 3], pad: usize) -> (Vec<u8>, usize, Vec<u8>, usize) {
    let (ys, uvs) = (8 + pad, 8 + pad);
    let mut y = vec![0u8; ys * 4];
    let mut uv = vec![0u8; uvs * 2];
    for row in 0..4 {
        for col in 0..8 {
            y[row * ys + col] = if col < 4 { left[0] } else { right[0] };
        }
    }
    for row in 0..2 {
        for c in 0..4 {
            let s = if c < 2 { left } else { right };
            uv[row * uvs + c * 2] = s[1];
            uv[row * uvs + c * 2 + 1] = s[2];
        }
    }
    (y, ys, uv, uvs)
}

#[test]
fn video_image_converts_on_the_gpu_like_the_cpu() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let Some(mut r) = renderer(80, 40) else { return };
    let img = r.create_video_image(8, 4);
    // Nothing to show before the first picture: the white background stays.
    near(at(&draw_image(&mut r, img, 80.0, 40.0), 80, 20, 20), [255, 255, 255], 0, "empty");

    let cases = [
        (encode([1.0, 0.0, 0.0], YuvMatrix::Bt709, YuvRange::Limited), encode([0.0, 0.0, 1.0], YuvMatrix::Bt709, YuvRange::Limited), YuvMatrix::Bt709, YuvRange::Limited),
        (encode([0.0, 1.0, 0.0], YuvMatrix::Bt601, YuvRange::Full), encode([0.25, 0.5, 0.75], YuvMatrix::Bt601, YuvRange::Full), YuvMatrix::Bt601, YuvRange::Full),
        (encode([1.0, 1.0, 0.0], YuvMatrix::Bt2020, YuvRange::Limited), [16, 128, 128], YuvMatrix::Bt2020, YuvRange::Limited),
    ];
    for (left, right, m, range) in cases {
        let (y, ys, uv, uvs) = halves(left, right, 5);
        let f = Nv12 { width: 8, height: 4, y: &y, y_stride: ys, uv: &uv, uv_stride: uvs };
        assert!(r.update_video_image(img, &f, m, range), "{m:?} {range:?}");
        let cpu = nv12_to_rgba(&f, m, range).unwrap();
        let frame = draw_image(&mut r, img, 80.0, 40.0);
        // Centres of a left and a right texel block (10 px per texel), away from the seam.
        for (fx, tx) in [(15u32, 1usize), (65, 6)] {
            let want = [cpu[tx * 4], cpu[tx * 4 + 1], cpu[tx * 4 + 2]];
            near(at(&frame, 80, fx, 25), want, 3, &format!("{m:?} {range:?} x={fx}"));
        }
    }

    // Refused: another size, short planes, a plain image id. The last picture stays.
    let (y, ys, uv, uvs) = halves([81, 90, 240], [81, 90, 240], 0);
    let small = Nv12 { width: 4, height: 4, y: &y, y_stride: ys, uv: &uv, uv_stride: uvs };
    assert!(!r.update_video_image(img, &small, YuvMatrix::Bt601, YuvRange::Limited));
    let short = Nv12 { width: 8, height: 4, y: &y[..20], y_stride: ys, uv: &uv, uv_stride: uvs };
    assert!(!r.update_video_image(img, &short, YuvMatrix::Bt601, YuvRange::Limited));
    let plain = r.create_image(8, 4, &solid(8, 4, [0, 0, 0, 255]));
    let full = Nv12 { width: 8, height: 4, y: &y, y_stride: ys, uv: &uv, uv_stride: uvs };
    assert!(!r.update_video_image(plain, &full, YuvMatrix::Bt601, YuvRange::Limited));
    near(at(&draw_image(&mut r, img, 80.0, 40.0), 80, 65, 25), [0, 0, 0], 3, "last picture kept");

    // Dropping frees the planes; the id is then refused.
    r.drop_image(img);
    assert!(!r.update_video_image(img, &full, YuvMatrix::Bt601, YuvRange::Limited));
    near(at(&draw_image(&mut r, img, 80.0, 40.0), 80, 20, 20), [255, 255, 255], 0, "dropped");
    // Sizes the device cannot hold give an id that draws nothing.
    let none = r.create_video_image(0, 4);
    assert!(!r.update_video_image(none, &full, YuvMatrix::Bt601, YuvRange::Limited));
}
