//! Hit testing in painting order. Painting records every box (and line fragment) it paints, in
//! the order it paints them, with the clips and transforms around it; a point hits the last
//! recorded box under it, so what is drawn on top is what receives the pointer.
//!
//! Size: an entry is 28 bytes, a clip/transform node 40 bytes plus 16 bytes of lookup memo.
//! Entries stop at `MAX_HIT_ENTRIES` (about 56 MiB); nodes are bounded by the layout (at most
//! one clip and one transform per box), since painting itself needs them.

use super::Env;
use crate::draw::{affine_inverse, affine_point, Rect};
use crate::layout::{BoxId, LayoutTree, NO_BOX};
use crate::style::{StyleStore, Visibility};
use std::cell::{Cell, RefCell};

/// No clip or transform around a box.
pub(super) const NO_ENV: u32 = u32::MAX;

/// Most hit entries one paint records (2 million: about 56 MiB).
pub(super) const MAX_HIT_ENTRIES: usize = 2_000_000;

#[derive(Clone, Copy)]
pub(super) struct HitEntry {
    pub(super) id: BoxId,
    pub(super) rect: Rect,
    /// The innermost clip/transform around it (a node of `HitList::env`).
    pub(super) env: u32,
    /// Painted against the viewport (`position: fixed`): it does not scroll.
    pub(super) fixed: bool,
}

/// The point in a node's space for one lookup: (stamp, x, y, inside).
type Memo = (u32, f32, f32, bool);

/// What one paint recorded for hit testing.
#[derive(Default)]
pub struct HitList {
    pub(super) entries: Vec<HitEntry>,
    /// Clips and transforms as a tree: (parent node or `NO_ENV`, what it is).
    pub(super) env: Vec<(u32, Env)>,
    /// Entries of the top-most modal dialog (start, end) and its box: while it is open only
    /// they can be hit, and a point outside lands on the dialog.
    pub(super) modal: Option<(usize, usize, BoxId)>,
    /// Per-node results of the current lookup, valid where the stamp matches (allocated once
    /// per record, never cleared).
    memo: RefCell<Vec<Memo>>,
    stamp: Cell<u32>,
    /// Per box: the space of its last entry (`box_space`), made on first use.
    spaces: RefCell<Option<std::collections::HashMap<BoxId, (u32, bool, f32, f32)>>>,
}

impl HitList {
    pub(super) fn new(entries: Vec<HitEntry>, env: Vec<(u32, Env)>, modal: Option<(usize, usize, BoxId)>) -> HitList {
        HitList { entries, env, modal, memo: RefCell::new(Vec::new()), stamp: Cell::new(0), spaces: RefCell::new(None) }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// (hit entries, clip/transform nodes, approximate bytes held).
    pub fn size(&self) -> (usize, usize, usize) {
        let bytes = self.entries.capacity() * std::mem::size_of::<HitEntry>()
            + self.env.capacity() * std::mem::size_of::<(u32, Env)>()
            + self.memo.borrow().capacity() * std::mem::size_of::<Memo>();
        (self.entries.len(), self.env.len(), bytes)
    }

    /// The box drawn on top at a document point (`NO_BOX` if none). `scroll` is the document's
    /// scroll offset (fixed boxes are recorded in viewport coordinates). With `modal_only`, the
    /// rest of the document is inert.
    pub fn hit(&self, tree: &LayoutTree, styles: &StyleStore, px: f32, py: f32, scroll: (f32, f32), modal_only: bool) -> BoxId {
        let (lo, hi, fallback) = match (modal_only, self.modal) {
            (true, Some((s, e, b))) => (s, e.min(self.entries.len()), b),
            _ => (0, self.entries.len(), NO_BOX),
        };
        // a new stamp per lookup and per starting point (scrolling or fixed)
        let mut memo = self.memo.borrow_mut();
        if memo.len() < self.env.len() {
            memo.resize(self.env.len(), (u32::MAX, 0.0, 0.0, false));
        }
        let mut base = self.stamp.get().wrapping_add(2) & !1;
        if base >= u32::MAX - 1 {
            memo.iter_mut().for_each(|m| m.0 = u32::MAX);
            base = 0;
        }
        self.stamp.set(base);
        let mut chain: Vec<u32> = Vec::new();
        for e in self.entries[lo.min(hi)..hi].iter().rev() {
            let Some(b) = tree.boxes.get(e.id as usize) else { continue };
            let st = styles.style(b.style);
            if st.visibility != Visibility::Visible || !st.pointer_events {
                continue;
            }
            let start = if e.fixed { (px - scroll.0, py - scroll.1) } else { (px, py) };
            let Some((x, y)) = self.in_env(e.env, start, base | e.fixed as u32, &mut memo, &mut chain) else { continue };
            if x >= e.rect.x && x < e.rect.x + e.rect.w && y >= e.rect.y && y < e.rect.y + e.rect.h {
                return e.id;
            }
        }
        fallback
    }

    // ── read-only accessors for text selection (`page_select.rs`, added by FIXES) ──

    /// Where box `b`'s last entry was recorded: (env node, fixed, the entry's left and top,
    /// which include the translations the painter folded into positions). The first call
    /// indexes the record (one pass); later ones are lookups.
    pub fn box_space(&self, b: BoxId) -> Option<(u32, bool, f32, f32)> {
        let mut s = self.spaces.borrow_mut();
        s.get_or_insert_with(|| self.entries.iter().map(|e| (e.id, (e.env, e.fixed, e.rect.x, e.rect.y))).collect()).get(&b).copied()
    }

    /// A point in the space of `(env, fixed)` (layout coordinates under the transforms and
    /// inner scrolling around it) as it is painted, in document coordinates.
    pub fn space_to_doc(&self, (env, fixed): (u32, bool), scroll: (f32, f32), x: f32, y: f32) -> (f32, f32) {
        let (mut x, mut y) = (x, y);
        let mut n = env;
        let mut steps = 0;
        while n != NO_ENV && (n as usize) < self.env.len() && steps < self.env.len() {
            if let Env::Xf(m) = &self.env[n as usize].1 {
                (x, y) = affine_point(m, x, y);
            }
            n = self.env[n as usize].0;
            steps += 1;
        }
        if fixed { (x + scroll.0, y + scroll.1) } else { (x, y) }
    }

    /// A document point in the space of `(env, fixed)`; `None` if a transform cannot be
    /// undone, or (with `clip`) a clip on the way cuts it off.
    pub fn doc_to_space(&self, (env, fixed): (u32, bool), scroll: (f32, f32), px: f32, py: f32, clip: bool) -> Option<(f32, f32)> {
        let mut chain = Vec::new();
        let mut n = env;
        while n != NO_ENV && (n as usize) < self.env.len() && chain.len() < self.env.len() {
            chain.push(n);
            n = self.env[n as usize].0;
        }
        let mut p = if fixed { (px - scroll.0, py - scroll.1) } else { (px, py) };
        for &c in chain.iter().rev() {
            p = match &self.env[c as usize].1 {
                Env::Xf(m) => affine_inverse(m).map(|inv| affine_point(&inv, p.0, p.1))?,
                Env::Clip(r, _) => (!clip || (p.0 >= r.x && p.0 < r.x + r.w && p.1 >= r.y && p.1 < r.y + r.h)).then_some(p)?,
            };
        }
        Some(p)
    }

    /// The point in the space of env node `node`, or `None` if a clip on the way cuts it off.
    fn in_env(&self, node: u32, start: (f32, f32), stamp: u32, memo: &mut [Memo], chain: &mut Vec<u32>) -> Option<(f32, f32)> {
        if node == NO_ENV || node as usize >= self.env.len() {
            return Some(start);
        }
        // walk up to a node already known for this lookup (iteratively: nesting is
        // page-controlled)
        chain.clear();
        let mut n = node;
        while n != NO_ENV && (n as usize) < self.env.len() && memo[n as usize].0 != stamp {
            chain.push(n);
            n = self.env[n as usize].0;
        }
        let mut p = if n == NO_ENV || (n as usize) >= self.env.len() {
            Some(start)
        } else {
            let m = memo[n as usize];
            m.3.then_some((m.1, m.2))
        };
        for &c in chain.iter().rev() {
            p = p.and_then(|(x, y)| match &self.env[c as usize].1 {
                Env::Xf(m) => affine_inverse(m).map(|inv| affine_point(&inv, x, y)),
                Env::Clip(r, _) => (x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h).then_some((x, y)),
            });
            memo[c as usize] = match p {
                Some((x, y)) => (stamp, x, y, true),
                None => (stamp, 0.0, 0.0, false),
            };
        }
        p
    }
}
