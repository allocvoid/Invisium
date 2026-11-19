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
}

impl Uses {
    /// An offscreen canvas was collected: its id may name a new canvas.
    pub(crate) fn forget(&mut self, node: NodeId) {
        self.last.remove(&node);
        self.gens.remove(&node);
    }
}

/// Canvas `node` is used now.
pub(crate) fn touch(st: &mut HostState, node: NodeId) {
    let task = st.now_ms.to_bits();
    let u = &mut st.canvas_extra.uses;
    u.serial += 1;
    u.last.insert(node, (u.serial, task));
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
    if super::natives_canvas::offscreen::is_offscreen(node) {
        st.canvas_extra.off.drop_context(node);
    } else {
        st.page.canvases.remove(&node);
        st.page.images.remove(&node);
        st.page.dirty_paint = true;
    }
    let u = &mut st.canvas_extra.uses;
    u.last.remove(&node);
    *u.gens.entry(node).or_insert(0) += 1;
    true
}

/// A call came into the context of `node`, which has none: if its context was reclaimed, give
/// it a new, blank 2D one (when there is room). Returns true if it has one now.
pub(crate) fn revive(st: &mut HostState, node: NodeId) -> bool {
    if st.canvas_extra.uses.gens.get(&node).copied().unwrap_or(0) == 0 || !room(st) {
        return false;
    }
    if super::natives_canvas::offscreen::is_offscreen(node) {
        return st.canvas_extra.off.make_context(node);
    }
    if !st.page.doc.is_valid(node) {
        return false;
    }
    let size = st.page.canvas_attr_size(node);
    let ctx = CanvasCtx::D2(Box::new(invisium_canvas::Canvas2d::new(size.0, size.1)));
    st.page.canvases.insert(node, CanvasSlot::new(ctx, size, true));
    true
}
