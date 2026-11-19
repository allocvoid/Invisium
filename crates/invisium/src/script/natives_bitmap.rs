//! `ImageBitmap`: a picture's pixels held by the engine for a script.
//!
//! The pixels live in the page (`Page::img`, counted against the tab's bitmap budget) under
//! an id; the script object only carries that id. A bitmap made from a picture the page may
//! not read stays unreadable: drawing it taints a 2D canvas and WebGL refuses it, whatever
//! object names the id. The script side gives the pixels back on `close()` or when the object
//! is collected (a `FinalizationRegistry`).

use super::super::natives::{arg, def, Cx, NRes, Native};
use super::{dom_error, Px, PxBuf, A};
use crate::page::images::Pic;
use invisium_js::{Runtime, Value};
use std::rc::Rc;

/// The source an `ImageBitmap` id names: its pixels, or a detached source once closed.
pub(super) fn source(cx: &Cx, id: f64) -> A {
    let pic = (id.fract() == 0.0 && id >= 1.0 && id <= u32::MAX as f64).then(|| cx.st.borrow().page.img.bitmap(id as u32)).flatten();
    match pic {
        Some(p) => A::Pixels(Px { w: p.w, h: p.h, clean: p.clean, natural: None, buf: PxBuf::Shared(p) }),
        None => A::Broken("The image source is detached."),
    }
}

/// A `long` argument (WebIDL conversion: not finite is 0; truncated; saturated).
fn long(rt: &mut Runtime, v: Value) -> i64 {
    let n = rt.to_number(v);
    if n.is_finite() {
        n.trunc().clamp(i32::MIN as f64, i32::MAX as f64) as i64
    } else {
        0
    }
}

/// Largest side of a bitmap (a script-given size is refused above it before anything is
/// multiplied).
const MAX_SIDE: i64 = 65_536;
/// Most pixel bytes one `bitmapDecode` makes (its scanlines may hold about as much again).
const MAX_DECODE_BYTES: usize = 128 << 20;

/// The part `(x, y, w, h)` of a picture (`w`, `h` > 0); what lies outside it is transparent.
/// `None` if a size does not fit or `src` is shorter than `sw` x `sh` (all arithmetic checked).
fn crop(src: &[u8], sw: u32, sh: u32, x: i64, y: i64, w: u32, h: u32) -> Option<Vec<u8>> {
    let len = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    if (src.len() as u64) < super::px_bytes(sw, sh) {
        return None;
    }
    let mut out = vec![0u8; len];
    let (x0, x1) = (x.max(0), x.checked_add(w as i64)?.min(sw as i64));
    let (y0, y1) = (y.max(0), y.checked_add(h as i64)?.min(sh as i64));
    if x1 <= x0 || y1 <= y0 {
        return Some(out);
    }
    let n = usize::try_from(x1 - x0).ok()?.checked_mul(4)?;
    for yy in y0..y1 {
        let s = usize::try_from(yy.checked_mul(sw as i64)?.checked_add(x0)?.checked_mul(4)?).ok()?;
        let d = usize::try_from((yy - y).checked_mul(w as i64)?.checked_add(x0 - x)?.checked_mul(4)?).ok()?;
        out.get_mut(d..d.checked_add(n)?)?.copy_from_slice(src.get(s..s.checked_add(n)?)?);
    }
    Some(out)
}

/// `bitmapCreate(source, cropped, sx, sy, sw, sh)` → `[id, width, height]`: a new bitmap of an
/// image, canvas, `ImageData` or bitmap (or of the part of it given). Throws as
/// `createImageBitmap` rejects: `InvalidStateError` for a source with nothing to draw or when
/// the tab's bitmaps hold too much, `RangeError` for an empty part, `TypeError` for anything
/// that is no picture.
fn n_bitmap_create(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let px = match super::take(rt, cx, crate::dom::NO_NODE, arg(args, 0)) {
        A::Pixels(p) => p.at_natural_size(),
        A::NotReady => return Err(dom_error(rt, cx, "InvalidStateError", "The source image has not been decoded yet.")),
        A::Broken(m) => return Err(dom_error(rt, cx, "InvalidStateError", m)),
        _ => return Err(super::super::natives::err(rt, "TypeError", "The provided value is not of type '(Blob or HTMLCanvasElement or HTMLImageElement or ImageBitmap or ImageData or OffscreenCanvas)'.")),
    };
    finish(rt, cx, px, args)
}

/// `bitmapDecode(bytes, cropped, sx, sy, sw, sh)` → as `bitmapCreate`, for the bytes of a Blob
/// decoded here (where there is no document to load a picture with: a worker). PNG only;
/// anything else, damaged, or over the bitmap budget throws `InvalidStateError`.
fn n_bitmap_decode(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let bytes = rt.buffer_bytes(arg(args, 0)).unwrap_or_default();
    // what the tab's bitmaps still have room for, and never more than one decode may make
    let room = cx.st.borrow().page.img.bitmap_room().min(MAX_DECODE_BYTES);
    let Some((w, h, px)) = super::png_decode::decode(&bytes, room as u64) else {
        return Err(dom_error(rt, cx, "InvalidStateError", "The source image could not be decoded."));
    };
    finish(rt, cx, Px { w, h, buf: PxBuf::Own(px), clean: true, natural: None }, args)
}

/// The bitmap of `px` (or of the part `args[2..6]` when `args[1]` is true).
fn finish(rt: &mut Runtime, cx: &Cx, px: Px, args: &[Value]) -> NRes {
    let (mut x, mut y, mut w, mut h) = (0i64, 0i64, px.w as i64, px.h as i64);
    if rt.to_boolean(arg(args, 1)) {
        x = long(rt, arg(args, 2));
        y = long(rt, arg(args, 3));
        w = long(rt, arg(args, 4));
        h = long(rt, arg(args, 5));
        if w == 0 || h == 0 {
            return Err(super::super::natives::err(rt, "RangeError", "The crop rect width or height is 0."));
        }
        if w < 0 {
            x += w;
            w = -w;
        }
        if h < 0 {
            y += h;
            h = -h;
        }
    }
    if w == 0 || h == 0 {
        return Err(dom_error(rt, cx, "InvalidStateError", "The source image width or height is 0."));
    }
    // a side over the limit (a script may ask for 2^31) is refused before any size is multiplied
    let fits = w <= MAX_SIDE && h <= MAX_SIDE && super::px_bytes(w as u32, h as u32) <= crate::page::images::BITMAP_BUDGET as u64;
    if !fits {
        return Err(dom_error(rt, cx, "InvalidStateError", "The ImageBitmap could not be allocated."));
    }
    let (w, h) = (w as u32, h as u32);
    let bytes = if (x, y, w, h) == (0, 0, px.w, px.h) {
        match px.buf {
            PxBuf::Own(v) => v,
            PxBuf::Shared(ref p) => p.px.clone(),
        }
    } else {
        match crop(px.bytes(), px.w, px.h, x, y, w, h) {
            Some(b) => b,
            None => return Err(dom_error(rt, cx, "InvalidStateError", "The ImageBitmap could not be allocated.")),
        }
    };
    let id = cx.st.borrow_mut().page.img.add_bitmap(Pic { w, h, px: bytes, clean: px.clean });
    let Some(id) = id else {
        return Err(dom_error(rt, cx, "InvalidStateError", "The ImageBitmap could not be allocated."));
    };
    Ok(rt.array(&[Value::Number(id as f64), Value::Number(w as f64), Value::Number(h as f64)]))
}

/// `bitmapClose(id)`: `close()`, or the bitmap object was collected.
fn n_bitmap_close(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let id = rt.to_number(arg(args, 0));
    if id.fract() == 0.0 && id >= 1.0 && id <= u32::MAX as f64 {
        cx.st.borrow_mut().page.img.close_bitmap(id as u32);
    }
    Ok(Value::Undefined)
}

/// `bitmapClean(id)`: is the live bitmap `id` origin-clean (false for one that is not live)?
fn n_bitmap_clean(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let id = rt.to_number(arg(args, 0));
    let live = (id.fract() == 0.0 && id >= 1.0 && id <= u32::MAX as f64).then(|| cx.st.borrow().page.img.bitmap(id as u32)).flatten();
    Ok(Value::Bool(live.is_some_and(|p| p.clean)))
}

pub(super) fn install(rt: &mut Runtime, n: Value, cx: &Rc<Cx>) {
    let table: &[(&str, u32, Native)] = &[
        ("bitmapCreate", 6, n_bitmap_create),
        ("bitmapClose", 1, n_bitmap_close),
        ("bitmapDecode", 6, n_bitmap_decode),
        ("bitmapClean", 1, n_bitmap_clean),
    ];
    for &(name, arity, f) in table {
        def(rt, n, cx, name, arity, f);
    }
}
