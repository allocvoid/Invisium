//! Room for another canvas context when a page holds `MAX_CANVASES` of them.
//!
//! The standard has `getContext('2d')` answer null only when the canvas already has a context
//! of another kind; a count cap is the engine's own bound. Elements are never freed here (their
//! script objects live as long as the page), so a page that makes a fresh canvas for every
//! tile or label and drops it fills the cap, and then got null, which pages do not expect.
//!
//! So at the cap the 2D context of the least recently USED canvas that is not shown (outside
//! the document, or an `OffscreenCanvas`) is dropped and its bitmap freed. A use is any call
//! into the context and any read of the canvas as a picture (`drawImage`, patterns, textures,
//! `toDataURL` / `toBlob`, `createImageBitmap`, `convertToBlob`, `transferToImageBitmap`).
//! Canvases used in the current task are taken only when no other one is left (a page that
//! makes hundreds of throwaway canvases in one task must still get contexts).
//!
//! A context whose bitmap was dropped is not dead: the next call into it gives the canvas a
//! new, blank 2D context of its size (the drawing is lost; methods work and return real
//! values). Gradients, patterns and paths of the dropped context belong to an earlier
//! generation of the canvas (`gen_bits`, packed into their objects) and are ignored by the new
//! one. The generation is kept in 4 bits: an object 16 reclaims old would be taken again.
//! A canvas in the document (also one in a shadow tree of it) is never reclaimed, and WebGL
//! contexts have their own cap.

use super::HostState;
use crate::dom::NodeId;
use crate::page::canvas::{CanvasCtx, CanvasSlot, MAX_CANVASES};
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct Uses {
    serial: u64,
    /// canvas -> (use serial, the task's clock when it was used)
    last: HashMap<NodeId, (u64, u64)>,
    /// canvas -> how many times its context was reclaimed
    gens: HashMap<NodeId, u32>,
    /// The last bitmap of each reclaimed canvas (`keep`), oldest first in `kept_order`.
    kept: HashMap<NodeId, Kept>,
    kept_order: std::collections::VecDeque<NodeId>,
    kept_bytes: usize,
}

struct Kept {
    w: u32,
    h: u32,
    px: Vec<u8>,
}

/// What the kept bitmaps of one page may hold together, and the largest one kept. A bitmap
/// over either, or fully transparent, or of a canvas that is not origin-clean, is not kept
/// (that canvas shows nothing, as before). When the total is over, the oldest are dropped
/// first (and with one that an element shows, its picture goes too).
const MAX_KEPT_BYTES: usize = 64 << 20;
const MAX_KEPT_ONE: usize = 16 << 20;

impl Uses {
    /// An offscreen canvas was collected: its id may name a new canvas.
    pub(crate) fn forget(&mut self, node: NodeId) {
        self.last.remove(&node);
        self.gens.remove(&node);
        if let Some(k) = self.kept.remove(&node) {
            self.kept_bytes -= k.px.len();
            self.kept_order.retain(|n| *n != node);
        }
    }

    /// Bytes of kept bitmaps (for tests and statistics).
    #[allow(dead_code)]
    pub(crate) fn kept_bytes(&self) -> usize {
        self.kept_bytes
    }

    fn take_kept(&mut self, node: NodeId) -> Option<Kept> {
        let k = self.kept.remove(&node)?;
        self.kept_bytes -= k.px.len();
        self.kept_order.retain(|n| *n != node);
        Some(k)
    }

    /// Keep `px` for `node`; returns the canvases whose bitmap was dropped to make room.
    fn put_kept(&mut self, node: NodeId, k: Kept) -> Vec<NodeId> {
        self.take_kept(node);
        self.kept_bytes += k.px.len();
        self.kept.insert(node, k);
        self.kept_order.push_back(node);
        let mut dropped = Vec::new();
        while self.kept_bytes > MAX_KEPT_BYTES {
            let Some(old) = self.kept_order.pop_front() else { break };
            if let Some(k) = self.kept.remove(&old) {
                self.kept_bytes -= k.px.len();
                dropped.push(old);
            }
        }
        dropped
    }
}

/// The kept bitmap of an element canvas that has no context, if it still matches the size the
/// element asks for: (width, height, pixels). Reading it is not a use of the context.
pub(crate) fn kept_pixels(st: &HostState, node: NodeId) -> Option<(u32, u32, Vec<u8>)> {
    let k = st.canvas_extra.uses.kept.get(&node)?;
    (st.page.canvas_attr_size(node) == (k.w, k.h)).then(|| (k.w, k.h, k.px.clone()))
}

/// The bitmap of the 2D context in `slot`, if it is worth keeping.
fn keepable(slot: &CanvasSlot) -> Option<Kept> {
    let CanvasCtx::D2(c) = &slot.ctx else { return None };
    let (w, h) = c.size();
    let bytes = w as usize * h as usize * 4;
    if !slot.clean || bytes == 0 || bytes > MAX_KEPT_ONE {
        return None;
    }
    let mut px = Vec::new();
    c.read_rgba(&mut px);
    if px.iter().all(|b| *b == 0) {
        return None;
    }
    px.shrink_to_fit();
    Some(Kept { w, h, px })
}

/// An element canvas lost its kept bitmap to the byte cap: it shows nothing now.
fn forget_picture(st: &mut HostState, node: NodeId) {
    if !super::natives_canvas::offscreen::is_offscreen(node) && !st.page.canvases.contains_key(&node) {
        st.page.images.remove(&node);
        st.page.dirty_paint = true;
    }
}

/// Canvas `node` is used now.
pub(crate) fn touch(st: &mut HostState, node: NodeId) {
    let task = st.now_ms.to_bits();
    let u = &mut st.canvas_extra.uses;
    u.serial += 1;
    u.last.insert(node, (u.serial, task));
}

/// `node`'s `width` or `height` was assigned: its kept bitmap (of a reclaimed context) is gone,
/// whatever the new size.
pub(crate) fn resized(st: &mut HostState, node: NodeId) {
    st.canvas_extra.uses.take_kept(node);
}

/// The generation of `node`'s context as packed into its objects.
pub(crate) fn gen_bits(st: &HostState, node: NodeId) -> u8 {
    (st.canvas_extra.uses.gens.get(&node).copied().unwrap_or(0) & 0xf) as u8
}

fn contexts(st: &HostState) -> usize {
    st.page.canvases.len() + st.canvas_extra.off.contexts()
}

/// True if one more context may be made, after reclaiming one if the cap is reached.
pub(crate) fn room(st: &mut HostState) -> bool {
    contexts(st) < MAX_CANVASES || reclaim(st)
}

/// Drop the 2D context of the least recently used canvas that is not shown. False if there is
/// none.
pub(crate) fn reclaim(st: &mut HostState) -> bool {
    let task = st.now_ms.to_bits();
    let doc = &st.page.doc;
    let uses = &st.canvas_extra.uses;
    // (used in this task, last use): a canvas never seen used counts as the oldest
    let key = |n: NodeId| match uses.last.get(&n) {
        Some(&(serial, t)) => (t == task, serial),
        None => (false, 0),
    };
    let elements = st.page.canvases.iter().filter(|(n, s)| matches!(s.ctx, CanvasCtx::D2(_)) && !doc.is_connected(**n)).map(|(n, _)| *n);
    let victim = elements.chain(st.canvas_extra.off.with_context()).min_by_key(|n| (key(*n), *n));
    let Some(node) = victim else { return false };
    let offscreen = super::natives_canvas::offscreen::is_offscreen(node);
    let slot = if offscreen { st.canvas_extra.off.slot(node) } else { st.page.canvases.get(&node) };
    let kept = slot.and_then(keepable);
    if offscreen {
        st.canvas_extra.off.drop_context(node);
    } else {
        st.page.canvases.remove(&node);
        // the picture the element shows stays while its bitmap is kept
        if kept.is_none() {
            st.page.images.remove(&node);
        }
        st.page.dirty_paint = true;
    }
    let u = &mut st.canvas_extra.uses;
    u.last.remove(&node);
    *u.gens.entry(node).or_insert(0) += 1;
    let dropped = match kept {
        Some(k) => u.put_kept(node, k),
        None => {
            u.take_kept(node);
            Vec::new()
        }
    };
    for n in dropped {
        forget_picture(st, n);
    }
    true
}

/// A call came into the context of `node`, which has none: if its context was reclaimed, give
/// it a new, blank 2D one (when there is room). Returns true if it has one now.
pub(crate) fn revive(st: &mut HostState, node: NodeId) -> bool {
    if st.canvas_extra.uses.gens.get(&node).copied().unwrap_or(0) == 0 || !room(st) {
        return false;
    }
    let kept = st.canvas_extra.uses.take_kept(node);
    if super::natives_canvas::offscreen::is_offscreen(node) {
        let made = st.canvas_extra.off.make_context(node);
        if let (true, Some(k), Some(slot)) = (made, kept, st.canvas_extra.off.slot_mut(node)) {
            restore(slot, &k);
        }
        return made;
    }
    if !st.page.doc.is_valid(node) {
        return false;
    }
    let size = st.page.canvas_attr_size(node);
    let ctx = CanvasCtx::D2(Box::new(invisium_canvas::Canvas2d::new(size.0, size.1)));
    let mut slot = CanvasSlot::new(ctx, size, true);
    if let Some(k) = &kept {
        restore(&mut slot, k);
    }
    st.page.canvases.insert(node, slot);
    true
}

/// A revived context starts from the bitmap its canvas had (when the size is still the same).
fn restore(slot: &mut CanvasSlot, k: &Kept) {
    if let CanvasCtx::D2(c) = &mut slot.ctx {
        c.write_rgba(k.w, k.h, &k.px);
    }
}
