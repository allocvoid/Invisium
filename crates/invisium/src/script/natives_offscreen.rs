//! `OffscreenCanvas`: a canvas that belongs to no element (and so to no document).
//!
//! Its 2D context is the same software rasteriser as an element's, in the same `CanvasSlot`
//! (with its origin-clean flag), so every 2D call, every picture rule and the use of the
//! canvas as a picture source go through the same code as for a `<canvas>`. The slots live in
//! the script host (`HostState::canvas_extra`); a canvas is named by an id in a range no
//! element can have ([`OFF_BASE`] ..= [`OFF_END`]), so the context's gradients and patterns
//! are packed like an element's. WebGL is not offered here (`getContext('webgl')` is null):
//! the WebGL path presents into an element's picture.
//!
//! Bounds: at most [`MAX_OFFSCREEN`] offscreen canvases live at once; their contexts count
//! with the elements' against `MAX_CANVASES`; each context has the 2D context's own limits
//! (8192 pixels a side, 256 MiB of bitmap, 512 MiB in all); `convertToBlob` encodes at most
//! `MAX_ENCODE_BYTES` of pixels; `transferToImageBitmap` counts against the bitmap budget.

use super::super::natives::{arg, def, Cx, NRes, Native};
use super::{dom_error, png, px_bytes, typed, Px, A, MAX_BLANK_BYTES, MAX_ENCODE_BYTES, REF_U8};
use crate::dom::NodeId;
use crate::page::canvas::{CanvasCtx, CanvasSlot};
use crate::page::images::Pic;
use invisium_canvas as c2d;
use invisium_js::{Runtime, Value};
use std::collections::HashMap;
use std::rc::Rc;

/// First and last id of an offscreen canvas. Canvas ids are packed into 24 bits with their
/// objects' handles (`pack`), and elements never get an id in this range (`canvasContext`
/// refuses one there).
pub(crate) const OFF_BASE: NodeId = 0xFF_0000;
pub(crate) const OFF_END: NodeId = 0xFF_FFFF;
/// Most offscreen canvases alive at once.
pub(crate) const MAX_OFFSCREEN: usize = 4096;

pub(crate) fn is_offscreen(id: NodeId) -> bool {
    (OFF_BASE..=OFF_END).contains(&id)
}

#[derive(Default)]
pub(crate) struct Offscreen {
    slots: HashMap<NodeId, Off>,
    next: NodeId,
}

struct Off {
    /// The size asked for (the bitmap is 0 x 0 when that is over the limits).
    size: (u32, u32),
    slot: Option<CanvasSlot>,
}

impl Offscreen {
    pub(crate) fn slot(&self, id: NodeId) -> Option<&CanvasSlot> {
        self.slots.get(&id)?.slot.as_ref()
    }
    pub(crate) fn slot_mut(&mut self, id: NodeId) -> Option<&mut CanvasSlot> {
        self.slots.get_mut(&id)?.slot.as_mut()
    }
    /// Offscreen canvases alive (for tests).
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.slots.len()
    }
    /// Offscreen canvases with a context.
    pub(crate) fn contexts(&self) -> usize {
        self.slots.values().filter(|o| o.slot.is_some()).count()
    }
    /// The offscreen canvases that have a context (`canvas_reclaim.rs`).
    pub(crate) fn with_context(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.slots.iter().filter(|(_, o)| o.slot.is_some()).map(|(id, _)| *id)
    }
    /// Drop the context of canvas `id` (its bitmap is reclaimed).
    pub(crate) fn drop_context(&mut self, id: NodeId) {
        if let Some(o) = self.slots.get_mut(&id) {
            o.slot = None;
        }
    }
    /// Give canvas `id` a new, blank 2D context of its size. False if there is no such canvas.
    pub(crate) fn make_context(&mut self, id: NodeId) -> bool {
        let Some(o) = self.slots.get_mut(&id) else { return false };
        let c = c2d::Canvas2d::new(o.size.0, o.size.1);
        let size = c.size();
        o.slot = Some(CanvasSlot::new(CanvasCtx::D2(Box::new(c)), size, false));
        true
    }
}

/// A size argument, already checked by the script side (a whole number from 0 to 2^53).
fn dim(rt: &mut Runtime, v: Value) -> u32 {
    let n = rt.to_number(v);
    if n.is_finite() && n > 0.0 {
        n.min(u32::MAX as f64) as u32
    } else {
        0
    }
}

fn off_id(rt: &mut Runtime, v: Value) -> Option<NodeId> {
    let n = rt.to_number(v);
    (n.fract() == 0.0 && n >= OFF_BASE as f64 && n <= OFF_END as f64).then_some(n as NodeId)
}

/// The offscreen canvas a script object names (its `_off`), if it is one.
pub(super) fn id_of(rt: &mut Runtime, v: Value) -> Option<NodeId> {
    match rt.get(v, "_off") {
        Ok(n @ Value::Number(_)) => off_id(rt, n),
        _ => None,
    }
}

/// The pixels of offscreen canvas `id` as a picture source: its bitmap, or a transparent one
/// before it has a context. A canvas of zero size cannot be drawn (`InvalidStateError`).
pub(super) fn source(cx: &Cx, id: NodeId) -> A {
    let mut st = cx.st.borrow_mut();
    super::super::canvas_reclaim::touch(&mut st, id);
    let Some(off) = st.canvas_extra.off.slots.get(&id) else {
        return A::Broken("The image argument is an OffscreenCanvas that is detached.");
    };
    let zero = A::Broken("The image argument is an OffscreenCanvas element with a width or height of 0.");
    match &off.slot {
        Some(CanvasSlot { ctx: CanvasCtx::D2(c), clean, .. }) => {
            let (w, h) = c.size();
            if w == 0 || h == 0 {
                return zero;
            }
            let mut px = Vec::new();
            c.read_rgba(&mut px);
            A::Pixels(Px { w, h, buf: super::PxBuf::Own(px), clean: *clean, natural: None })
        }
        Some(_) => A::NotReady,
        None => {
            let (w, h) = off.size;
            if w == 0 || h == 0 {
                return zero;
            }
            if px_bytes(w, h) > MAX_BLANK_BYTES {
                return A::NotReady;
            }
            A::Pixels(Px { w, h, buf: super::PxBuf::Own(vec![0; w as usize * h as usize * 4]), clean: true, natural: None })
        }
    }
}

/// `offNew(width, height)` → id of a new offscreen canvas.
fn n_off_new(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let size = (dim(rt, arg(args, 0)), dim(rt, arg(args, 1)));
    let mut st = cx.st.borrow_mut();
    let off = &mut st.canvas_extra.off;
    if off.slots.len() >= MAX_OFFSCREEN {
        drop(st);
        return Err(dom_error(rt, cx, "NotSupportedError", "Too many OffscreenCanvas objects."));
    }
    loop {
        off.next = if off.next < OFF_BASE || off.next >= OFF_END { OFF_BASE } else { off.next + 1 };
        if !off.slots.contains_key(&off.next) {
            break;
        }
    }
    let id = off.next;
    off.slots.insert(id, Off { size, slot: None });
    Ok(Value::Number(id as f64))
}

/// `offResize(id, width, height)`: `width` or `height` was assigned; the context starts over
/// with a blank bitmap of the new size.
fn n_off_resize(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let Some(id) = off_id(rt, arg(args, 0)) else { return Ok(Value::Undefined) };
    let size = (dim(rt, arg(args, 1)), dim(rt, arg(args, 2)));
    let mut st = cx.st.borrow_mut();
    if let Some(off) = st.canvas_extra.off.slots.get_mut(&id) {
        off.size = size;
        if let Some(slot) = off.slot.as_mut() {
            if let CanvasCtx::D2(c) = &mut slot.ctx {
                c.resize(size.0, size.1);
                slot.size = c.size();
            }
        }
    }
    Ok(Value::Undefined)
}

/// `offContext(id, type)` → 1 for a 2D context (made on first use), else null. A canvas keeps
/// the kind it was first asked for; WebGL is not offered on an offscreen canvas.
fn n_off_context(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let Some(id) = off_id(rt, arg(args, 0)) else { return Ok(Value::Null) };
    if rt.to_string_lossy(arg(args, 1)) != "2d" {
        return Ok(Value::Null);
    }
    let mut st = cx.st.borrow_mut();
    let Some(o) = st.canvas_extra.off.slots.get(&id) else { return Ok(Value::Null) };
    let has = o.slot.is_some();
    super::super::canvas_reclaim::touch(&mut st, id);
    if has {
        return Ok(Value::Number(1.0));
    }
    // at the cap, the least recently used canvas outside the document gives up its context
    if !super::super::canvas_reclaim::room(&mut st) {
        return Ok(Value::Null);
    }
    st.canvas_extra.off.make_context(id);
    Ok(Value::Number(1.0))
}

/// The bitmap of offscreen canvas `id` and whether it is clean: (w, h, pixels, clean, has a
/// context). `None` if there is no such canvas or a blank bitmap would be too large.
fn pixels(cx: &Cx, id: NodeId) -> Option<(u32, u32, Vec<u8>, bool, bool)> {
    let mut st = cx.st.borrow_mut();
    super::super::canvas_reclaim::touch(&mut st, id);
    let off = st.canvas_extra.off.slots.get(&id)?;
    match &off.slot {
        Some(CanvasSlot { ctx: CanvasCtx::D2(c), clean, .. }) => {
            let (w, h) = c.size();
            if px_bytes(w, h) > MAX_ENCODE_BYTES {
                return None;
            }
            let mut px = Vec::new();
            c.read_rgba(&mut px);
            Some((w, h, px, *clean, true))
        }
        Some(_) => None,
        None => {
            let (w, h) = off.size;
            if px_bytes(w, h) > MAX_ENCODE_BYTES {
                return None;
            }
            Some((w, h, vec![0; w as usize * h as usize * 4], true, false))
        }
    }
}

/// `offEncode(id)` → the bitmap as PNG bytes (`convertToBlob`; PNG is the only type encoded,
/// as for `toBlob`). Throws `SecurityError` for a canvas that is not origin-clean,
/// `IndexSizeError` for one of zero size and `EncodingError` for one too large to encode.
fn n_off_encode(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let Some(id) = off_id(rt, arg(args, 0)) else {
        return Err(dom_error(rt, cx, "InvalidStateError", "The OffscreenCanvas is detached."));
    };
    let (asked, clean) = {
        let st = cx.st.borrow();
        let Some(off) = st.canvas_extra.off.slots.get(&id) else {
            drop(st);
            return Err(dom_error(rt, cx, "InvalidStateError", "The OffscreenCanvas is detached."));
        };
        (off.size, off.slot.as_ref().is_none_or(|s| s.clean))
    };
    if !clean {
        return Err(dom_error(rt, cx, "SecurityError", "Tainted OffscreenCanvas may not be exported."));
    }
    if asked.0 == 0 || asked.1 == 0 {
        return Err(dom_error(rt, cx, "IndexSizeError", "The canvas has no pixels."));
    }
    match pixels(cx, id) {
        Some((w, h, px, _, _)) if w > 0 && h > 0 && px.len() as u64 == px_bytes(w, h) => {
            let bytes = png::encode(w, h, &px);
            Ok(typed(rt, cx, REF_U8, &bytes))
        }
        _ => Err(dom_error(rt, cx, "EncodingError", "The canvas is too large to encode.")),
    }
}

/// `offTransfer(id)` → `[bitmap id, width, height]`: `transferToImageBitmap`. The bitmap
/// moves into a new `ImageBitmap` (counted against the bitmap budget, and keeping the
/// canvas's origin-clean flag) and the canvas starts again transparent, with its drawing state
/// kept. `InvalidStateError` without a context or when the bitmap budget is full.
fn n_off_transfer(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let Some(id) = off_id(rt, arg(args, 0)) else {
        return Err(dom_error(rt, cx, "InvalidStateError", "The OffscreenCanvas is detached."));
    };
    let got = {
        let mut st = cx.st.borrow_mut();
        super::super::canvas_reclaim::touch(&mut st, id);
        match st.canvas_extra.off.slot_mut(id) {
            Some(CanvasSlot { ctx: CanvasCtx::D2(c), clean, .. }) => {
                let (w, h) = c.size();
                let mut px = Vec::new();
                c.read_rgba(&mut px);
                Some((w, h, px, *clean))
            }
            _ => None,
        }
    };
    let Some((w, h, px, clean)) = got else {
        return Err(dom_error(rt, cx, "InvalidStateError", "The OffscreenCanvas has no rendering context."));
    };
    if w == 0 || h == 0 {
        return Err(dom_error(rt, cx, "InvalidStateError", "The OffscreenCanvas has a width or height of 0."));
    }
    let mut st = cx.st.borrow_mut();
    let Some(bmp) = st.page.img.add_bitmap(Pic { w, h, px, clean }) else {
        drop(st);
        return Err(dom_error(rt, cx, "InvalidStateError", "The ImageBitmap could not be allocated."));
    };
    if let Some(CanvasSlot { ctx: CanvasCtx::D2(c), .. }) = st.canvas_extra.off.slot_mut(id) {
        c.clear_bitmap();
    }
    drop(st);
    Ok(rt.array(&[Value::Number(bmp as f64), Value::Number(w as f64), Value::Number(h as f64)]))
}

/// `offRelease(id)`: the canvas object was collected.
fn n_off_release(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    if let Some(id) = off_id(rt, arg(args, 0)) {
        let mut st = cx.st.borrow_mut();
        let slot = st.canvas_extra.off.slots.remove(&id);
        st.canvas_extra.uses.forget(id);
        drop(st);
        drop(slot);
    }
    Ok(Value::Undefined)
}

pub(super) fn install(rt: &mut Runtime, n: Value, cx: &Rc<Cx>) {
    let table: &[(&str, u32, Native)] = &[
        ("offNew", 2, n_off_new),
        ("offResize", 3, n_off_resize),
        ("offContext", 2, n_off_context),
        ("offEncode", 1, n_off_encode),
        ("offTransfer", 1, n_off_transfer),
        ("offRelease", 1, n_off_release),
    ];
    for &(name, arity, f) in table {
        def(rt, n, cx, name, arity, f);
    }
}
