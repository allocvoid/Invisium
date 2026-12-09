//! Scroll containers inside the page (boxes with `overflow` `auto`, `scroll` or `hidden`; the
//! viewport keeps its own position in `Page::scroll`).
//!
//! Positions live here, by element, and only for containers that were scrolled: a page with
//! 100,000 containers pays nothing for the ones nobody moved. After every layout `sync_inner`
//! re-clamps them against the new scrollable sizes, forgets elements that left the document
//! or stopped being scroll containers, and mirrors the rest into `LayoutTree::inner_scroll`
//! (by box), which the painter reads: content is drawn shifted inside the container's clip,
//! and the hit record follows the same transform. Moving a position therefore costs a repaint
//! (and a hit-record rebuild when the pointer next needs it), never a layout.
//!
//! Wheel input goes to the innermost container under the pointer that can still move that way,
//! and what it cannot take passes outwards (`overscroll-behavior` `contain` / `none` stops
//! it), ending at the viewport. Containers glide like the viewport does (the window's time
//! constant). `scroll` events are queued per element and fired once per frame (`step_inner`),
//! then `scrollend` once an element has come to rest.

use super::*;
use crate::layout::{F_AFTER, F_ANON, F_BEFORE, F_FIXED, F_OUT_OF_FLOW, F_POSITIONED, INNER_BAR_X, INNER_BAR_Y};
use crate::style::computed::{Overflow, SCROLL_BAR_NONE, SCROLL_OSB_X_CONTAIN, SCROLL_OSB_X_NONE, SCROLL_OSB_Y_CONTAIN, SCROLL_OSB_Y_NONE, SCROLL_SMOOTH};

/// The window's time constant for a gliding scroll (`invisbrowser` `SCROLL_EASE_MS`).
const EASE_MS: f64 = 55.0;
/// How long the scrollbars of a container stay up after it last moved.
const BARS_MS: f64 = 1000.0;

#[derive(Default)]
pub(crate) struct InnerScroll {
    /// Containers that are not at (0, 0): element -> (x, y).
    pub(crate) pos: HashMap<NodeId, (f32, f32)>,
    /// Where gliding containers are heading.
    goal: HashMap<NodeId, (f32, f32)>,
    /// The box of each element above in the current layout (rebuilt by `sync_inner`).
    at: HashMap<NodeId, BoxId>,
    /// Elements that moved since the last frame (one `scroll` event each at the next frame),
    /// and those that moved since their last `scrollend`.
    /// (`queued_set` holds the same elements, for O(1) membership: script may move 100,000
    /// containers in one task.)
    queued: Vec<NodeId>,
    queued_set: HashSet<NodeId>,
    moving: HashSet<NodeId>,
    /// Scrollbars shown: element -> until when (page clock), or `f64::INFINITY` while hovered.
    pub(crate) bars: HashMap<NodeId, f64>,
    pub(crate) hover: NodeId,
    /// The container last scrolled or clicked in (keys go there without a focused element).
    pub(crate) last: NodeId,
    /// The page clock at the previous `step_inner`.
    stepped: f64,
    /// Some container in the current layout can actually be scrolled by the user (set by
    /// `sync_inner` after every layout).
    pub(crate) any_scrollable: bool,
    /// A `wheel` listener exists somewhere (`wheel_any`), one that is not passive and so may
    /// cancel the scroll (`wheel_cancel`). Set when added, never cleared (natives_scroll.rs).
    wheel_any: bool,
    pub(crate) wheel_cancel: bool,
    /// A press on a container's bar that is still held (`page_scroll_bars.rs`).
    pub(crate) drag: Option<super::scroll_bar_input::BarDrag>,
    /// The bar drawn wide: (element, `INNER_BAR_WIDE_X` / `_Y`).
    pub(crate) hot: (NodeId, u8),
    /// Where a gliding document is heading (`page_scroll_ends.rs`).
    pub(crate) doc_goal: Option<(f32, f32)>,
    /// The document has an `onscroll` or `onwheel` attribute: the script engine starts for
    /// the events those handlers hear even on a page with no script of its own
    /// (`page_scroll_ends.rs`).
    pub(crate) attr_handlers: bool,
    /// The parsed document was looked at for handler attributes (`page_attr_handlers.rs`).
    pub(crate) attrs_looked: bool,
    /// A `keydown` / `keypress` listener exists (never forgotten): scrolling keys go through
    /// the page, which may cancel them (`page_keys.rs`).
    pub(crate) keys_cancel: bool,
    /// The embedder delivers key events itself (`Page::key_down`, `page_keys.rs`).
    pub(crate) keys_outside: bool,
    /// Nodes looked at for `onkeydown` / `onkeypress` (`page_attr_handlers.rs`).
    pub(crate) keys_scanned: usize,
    /// The document has a list box (`page_dropdown.rs`), and the nodes looked at for one.
    pub(crate) list_boxes: bool,
    pub(crate) list_scanned: usize,
}

impl InnerScroll {
    pub(crate) fn wants_frame(&self) -> bool {
        !self.goal.is_empty() || !self.queued.is_empty() || !self.moving.is_empty() || self.bars.values().any(|t| t.is_finite()) || matches!(self.drag, Some(super::scroll_bar_input::BarDrag::Track { next, .. }) if next.is_finite()) || self.doc_goal.is_some()
    }

    /// The layout is thrown away (`Page::hibernate`): boxes are forgotten, positions and
    /// glides are kept by element and applied again after the next layout (`sync_inner`).
    /// Node ids are never reused within a document (`Document::push` only appends), so the
    /// elements held here (`last`, `hover`) cannot come to mean another element.
    pub(crate) fn wheel_listened(&mut self, passive: bool) {
        self.wheel_any = true;
        self.wheel_cancel |= !passive;
    }

    pub(crate) fn has_goals(&self) -> bool {
        !self.goal.is_empty()
    }

    pub(crate) fn goal_nodes(&self) -> Vec<NodeId> {
        self.goal.keys().copied().collect()
    }

    /// Element `n` left the document: everything about its scrolling goes.
    pub(crate) fn forget(&mut self, n: NodeId) {
        self.pos.remove(&n);
        self.goal.remove(&n);
        self.bars.remove(&n);
        self.at.remove(&n);
        if self.last == n {
            self.last = NO_NODE;
        }
        if self.hover == n {
            self.hover = NO_NODE;
        }
        if self.hot.0 == n {
            self.hot = (NO_NODE, 0);
        }
        if self.drag.is_some_and(|d| d.node() == n) {
            self.drag = None;
        }
    }

    pub(crate) fn drop_boxes(&mut self) {
        self.at.clear();
        self.hover = NO_NODE;
        self.bars.clear();
        self.drag = None;
        self.hot = (NO_NODE, 0);
    }
}

/// Which axes the user may scroll a container on (`overflow` `auto` / `scroll`).
fn user_axes(st: &crate::style::ComputedStyle) -> (bool, bool) {
    let u = |o: Overflow| matches!(o, Overflow::Auto | Overflow::Scroll);
    (u(st.overflow_x), u(st.overflow_y))
}

impl Page {
    /// The element of a scroll-container box, if the box is one this page scrolls (text
    /// controls keep their own scrolling, `page_edit.rs`).
    pub(crate) fn scroller_node(&self, b: BoxId) -> NodeId {
        if !self.tree.is_scroller(&self.styles, b) {
            return NO_NODE;
        }
        let bx = &self.tree.boxes[b as usize];
        if bx.flags & (F_ANON | F_BEFORE | F_AFTER) != 0 || self.is_text_control(bx.node) {
            return NO_NODE;
        }
        bx.node
    }

    /// The box this one scrolls with: the nearest box its containing-block chain passes
    /// through (a fixed box scrolls with nothing).
    pub(crate) fn scroll_parent(&self, b: BoxId) -> BoxId {
        let Some(bx) = self.tree.boxes.get(b as usize) else { return NO_BOX };
        if bx.flags & F_FIXED != 0 {
            return NO_BOX;
        }
        let mut p = bx.parent;
        if bx.flags & F_OUT_OF_FLOW != 0 {
            // (FIXES) as layout's containing block: a positioned inline box is not one
            let establishes = |c: &crate::layout::LBox| {
                c.flags & F_POSITIONED != 0 && !matches!(c.kind, crate::layout::BoxKind::Inline | crate::layout::BoxKind::Text | crate::layout::BoxKind::Break)
            };
            while p != NO_BOX && !establishes(&self.tree.boxes[p as usize]) {
                p = self.tree.boxes[p as usize].parent;
            }
        }
        p
    }

    /// How far the scroll containers a box scrolls with have moved it (subtract from layout
    /// coordinates to get where it is drawn, the viewport's own scrolling aside).
    pub(crate) fn scroll_shift(&self, b: BoxId) -> (f32, f32) {
        if self.tree.inner_scroll.is_empty() || b == NO_BOX || b as usize >= self.tree.boxes.len() {
            return (0.0, 0.0);
        }
        let (mut sx, mut sy) = (0.0, 0.0);
        let mut c = self.scroll_parent(b);
        while c != NO_BOX {
            if let Some(&(x, y, _)) = self.tree.inner_scroll.get(&c) {
                sx += x;
                sy += y;
            }
            c = self.scroll_parent(c);
        }
        (sx, sy)
    }

    /// The scroll position of an element (0, 0 for one that is not a scrolled container).
    pub(crate) fn inner_pos(&self, node: NodeId) -> (f32, f32) {
        self.inner.pos.get(&node).copied().unwrap_or((0.0, 0.0))
    }

    /// The padding box of a container (left, top in layout coordinates, width, height) and how
    /// far it can scroll on each axis.
    pub(crate) fn inner_port(&self, b: BoxId) -> ((f32, f32, f32, f32), (f32, f32)) {
        // (a box that is not in the tree, as after `hibernate`, has no room to scroll)
        let Some(bx) = self.tree.boxes.get(b as usize) else { return ((0.0, 0.0, 0.0, 0.0), (0.0, 0.0)) };
        let bw = self.styles.style(bx.style).border_width;
        let (x, y) = self.tree.abs_pos(b);
        let (cw, ch) = ((bx.w - bw[1] - bw[3]).max(0.0), (bx.h - bw[0] - bw[2]).max(0.0));
        let (sw, sh) = self.tree.scroll_sizes.get(&b).copied().unwrap_or((cw, ch));
        ((x + bw[3], y + bw[0], cw, ch), ((sw - cw).max(0.0), (sh - ch).max(0.0)))
    }

    /// Move container `node` (box `b`) to (x, y), clamped. Returns true if it moved. Costs a
    /// repaint; script hears a `scroll` event at the next frame.
    pub(crate) fn set_inner(&mut self, node: NodeId, b: BoxId, x: f32, y: f32) -> bool {
        if node == NO_NODE || self.scroller_node(b) != node {
            return false;
        }
        let (_, (mx, my)) = self.inner_port(b);
        let clean = |v: f32, m: f32| if v.is_finite() { v.clamp(0.0, m) } else { 0.0 };
        let to = (clean(x, mx), clean(y, my));
        let from = self.inner_pos(node);
        if (to.0 - from.0).abs() < 0.01 && (to.1 - from.1).abs() < 0.01 {
            return false;
        }
        if to == (0.0, 0.0) {
            self.inner.pos.remove(&node);
        } else {
            self.inner.pos.insert(node, to);
        }
        self.inner.at.insert(node, b);
        self.inner.last = node;
        if self.inner.queued_set.insert(node) {
            self.inner.queued.push(node);
        }
        self.inner.moving.insert(node);
        // the bars come up while it moves
        let until = self.clock_ms + BARS_MS;
        let t = self.inner.bars.entry(node).or_insert(until);
        if t.is_finite() {
            *t = until;
        }
        self.mirror_inner(node, b);
        self.inner_moved();
        true
    }

    /// Something drawn moved inside a container: repaint, hit record stale, sticky boxes
    /// placed again, observers told. No layout.
    fn inner_moved(&mut self) {
        self.dirty_paint = true;
        self.hits_valid.set(false);
        self.geom_changed = true;
        self.lazy.moved = true;
        if !self.tree.sticky.is_empty() && !self.dirty_layout && !self.dirty_style {
            self.tree.place_sticky(&self.styles, self.scroll, self.viewport);
        }
    }

    /// Copy one element's position and bars into the layout tree for the painter.
    pub(crate) fn mirror_inner(&mut self, node: NodeId, b: BoxId) {
        let (x, y) = self.inner_pos(node);
        let mut bars = if self.inner.bars.contains_key(&node) { self.bar_bits(b) } else { 0 };
        if bars != 0 && self.inner.hot.0 == node {
            bars |= self.inner.hot.1;
        }
        if x == 0.0 && y == 0.0 && bars == 0 {
            self.tree.inner_scroll.remove(&b);
        } else {
            self.tree.inner_scroll.insert(b, (x, y, bars));
        }
    }

    /// The scrollbars a container shows: an axis the user can scroll and that has somewhere to
    /// go, unless `scrollbar-width: none`.
    pub(crate) fn bar_bits(&self, b: BoxId) -> u8 {
        let Some(bx) = self.tree.boxes.get(b as usize) else { return 0 };
        let st = self.styles.style(bx.style);
        if st.scroll_bits & SCROLL_BAR_NONE != 0 {
            return 0;
        }
        let (ux, uy) = user_axes(&st);
        let (_, (mx, my)) = self.inner_port(b);
        (if ux && mx > 0.0 { INNER_BAR_X } else { 0 }) | (if uy && my > 0.0 { INNER_BAR_Y } else { 0 })
    }

    /// After a layout: positions re-clamped to the new sizes, elements that are gone or no
    /// longer scroll containers forgotten, the rest given to the painter.
    pub(crate) fn sync_inner(&mut self) {
        self.tree.inner_scroll.clear();
        self.inner.at.clear();
        // can the user scroll anything inside? (only clipping boxes have scroll sizes)
        let any = self.tree.scroll_sizes.iter().any(|(&b, &(sw, sh))| {
            if self.scroller_node(b) == NO_NODE {
                return false;
            }
            let st = self.styles.style(self.tree.boxes[b as usize].style);
            let (ux, uy) = user_axes(&st);
            let ((_, _, cw, ch), _) = self.inner_port(b);
            (ux && sw > cw + 0.5) || (uy && sh > ch + 0.5)
        });
        self.inner.any_scrollable = any;
        if self.inner.pos.is_empty() && self.inner.bars.is_empty() && self.inner.goal.is_empty() {
            return;
        }
        // one pass over the boxes for the elements that have state (an element's first own
        // box is the one that clips)
        let mut found: HashMap<NodeId, BoxId> = HashMap::new();
        for (i, bx) in self.tree.boxes.iter().enumerate() {
            let n = bx.node;
            if bx.flags & (F_ANON | F_BEFORE | F_AFTER) == 0 && !found.contains_key(&n) && (self.inner.pos.contains_key(&n) || self.inner.bars.contains_key(&n) || self.inner.goal.contains_key(&n)) {
                found.insert(n, i as BoxId);
            }
        }
        for (n, b) in found {
            if self.doc.is_connected(n) && self.scroller_node(b) == n {
                self.inner.at.insert(n, b);
            }
        }
        let at = &self.inner.at;
        self.inner.pos.retain(|n, _| at.contains_key(n));
        self.inner.goal.retain(|n, _| at.contains_key(n));
        self.inner.bars.retain(|n, _| at.contains_key(n));
        let nodes: Vec<(NodeId, BoxId)> = self.inner.at.iter().map(|(&n, &b)| (n, b)).collect();
        for (n, b) in nodes {
            let (_, (mx, my)) = self.inner_port(b);
            if let Some(p) = self.inner.pos.get_mut(&n) {
                *p = (p.0.min(mx), p.1.min(my));
                if *p == (0.0, 0.0) {
                    self.inner.pos.remove(&n);
                }
            }
            self.mirror_inner(n, b);
        }
    }

    /// The box of a container element in the current layout, if it is one.
    pub(crate) fn inner_box(&self, node: NodeId) -> BoxId {
        // (a box remembered from an older layout must still be this element's container)
        if let Some(&b) = self.inner.at.get(&node) {
            if self.scroller_node(b) == node {
                return b;
            }
        }
        let b = self.tree.box_for_node(node);
        if b != NO_BOX && self.scroller_node(b) == node {
            b
        } else {
            NO_BOX
        }
    }

    /// Scroll the containers from box `b` outwards by (dx, dy), each taking what it can on
    /// the axes the user may scroll (gliding there when `smooth`). Returns what is left for
    /// the viewport.
    pub(crate) fn scroll_chain(&mut self, b: BoxId, dx: f32, dy: f32, smooth: bool) -> (f32, f32) {
        let (mut dx, mut dy) = (dx, dy);
        let mut c = b;
        let mut guard = 0usize;
        while c != NO_BOX && (dx != 0.0 || dy != 0.0) && guard <= self.tree.boxes.len() {
            guard += 1;
            let node = self.scroller_node(c);
            if node != NO_NODE {
                let st = self.styles.rc(self.tree.boxes[c as usize].style);
                let (ux, uy) = user_axes(&st);
                let (_, (mx, my)) = self.inner_port(c);
                let from = self.inner.goal.get(&node).copied().unwrap_or_else(|| self.inner_pos(node));
                let tx = if ux { (from.0 + dx).clamp(0.0, mx) } else { from.0 };
                let ty = if uy { (from.1 + dy).clamp(0.0, my) } else { from.1 };
                if tx != from.0 || ty != from.1 {
                    self.inner.last = node;
                    if smooth {
                        self.inner.goal.insert(node, (tx, ty));
                        self.inner.at.insert(node, c);
                    } else {
                        self.inner.goal.remove(&node);
                        self.set_inner(node, c, tx, ty);
                    }
                }
                dx -= tx - from.0;
                dy -= ty - from.1;
                // a rounding crumb is nothing: passed on, it would move (and give the keys
                // to) the container outside
                if dx.abs() < 0.01 {
                    dx = 0.0;
                }
                if dy.abs() < 0.01 {
                    dy = 0.0;
                }
                // `overscroll-behavior` keeps the rest from passing on (where it can scroll)
                let bits = st.scroll_bits;
                if mx > 0.0 && bits & (SCROLL_OSB_X_CONTAIN | SCROLL_OSB_X_NONE) != 0 {
                    dx = 0.0;
                }
                if my > 0.0 && bits & (SCROLL_OSB_Y_CONTAIN | SCROLL_OSB_Y_NONE) != 0 {
                    dy = 0.0;
                }
            }
            c = self.scroll_parent(c);
        }
        (dx, dy)
    }

    /// The wheel over viewport point (x, y): a frame under it first, then the containers
    /// under it from the innermost outwards. Returns what is left for the viewport.
    pub fn wheel_at(&mut self, x: f32, y: f32, dx: f32, dy: f32) -> (f32, f32) {
        if let Some((left, frame)) = self.wheel_frame_at(x, y, dx, dy) {
            // what the frame and its document could not take passes to the containers around
            // the frame element, then to this page's viewport
            if left == (0.0, 0.0) || frame == NO_BOX {
                return left;
            }
            return self.scroll_chain(frame, left.0, left.1, true);
        }
        // listeners hear it first, and one that is not passive may cancel the scroll
        if !self.wheel_event_xy(x, y, dx, dy, true) {
            return (0.0, 0.0);
        }
        // a list box under the pointer scrolls its rows first
        if let Some(left) = self.list_box_wheel(x, y, dx, dy) {
            return left;
        }
        let b = self.hit(x, y);
        if b == NO_BOX {
            return (dx, dy);
        }
        self.scroll_chain(b, dx, dy, true)
    }

    /// Fire `wheel` at the element under (x, y) if the page listens for it (`cancelable`:
    /// false when the window has scrolled already). Returns false if it was cancelled.
    pub fn wheel_event(&mut self, x: f32, y: f32, dy: f32, cancelable: bool) -> bool {
        self.wheel_event_xy(x, y, 0.0, dy, cancelable)
    }

    /// `wheel_event` on both axes (dx: sideways).
    pub fn wheel_event_xy(&mut self, x: f32, y: f32, dx: f32, dy: f32, cancelable: bool) -> bool {
        if self.inner.wheel_any {
            self.boot_for_attrs();
        }
        if !self.inner.wheel_any || self.script.is_none() || !dy.is_finite() || !dx.is_finite() {
            return true;
        }
        let target = self.pointer_target(self.node_at(x, y));
        let data = format!("{dy} {dx}");
        let init = EventInit { x, y, data: Some(&data), key: if cancelable { None } else { Some("passive") }, ..EventInit::default() };
        self.fire(target, "wheel", init) || !cancelable
    }

    /// Whether the wheel must go to the page before anything moves: it has frames, a
    /// container the user can scroll, or a wheel listener that may cancel. Otherwise the
    /// window scrolls the document itself and tells the page afterwards (`wheel_event`).
    pub fn wheel_needs_page(&self) -> bool {
        !self.frames.is_empty() || self.inner.any_scrollable || self.inner.wheel_cancel || self.inner.list_boxes
    }

    /// The axes the user may scroll the document on (the viewport's `overflow`).
    pub fn user_scroll(&self) -> (bool, bool) {
        self.tree.user_scroll
    }

    /// How the document's own scrollbars look, from the root element's `scrollbar-width`:
    /// 0 auto, 1 thin, 2 none.
    pub fn viewport_bar_style(&self) -> u8 {
        let Some(bx) = self.tree.boxes.get(self.tree.root as usize) else { return 0 };
        let bits = self.styles.style(bx.style).scroll_bits;
        if bits & SCROLL_BAR_NONE != 0 {
            2
        } else if bits & crate::style::computed::SCROLL_BAR_THIN != 0 {
            1
        } else {
            0
        }
    }

    /// The innermost scroll container a box is drawn in (`NO_NODE` if none).
    pub(crate) fn container_of(&self, b: BoxId) -> (NodeId, BoxId) {
        let mut c = if b == NO_BOX { NO_BOX } else { self.scroll_parent(b) };
        let mut guard = 0usize;
        while c != NO_BOX && guard <= self.tree.boxes.len() {
            guard += 1;
            let n = self.scroller_node(c);
            if n != NO_NODE {
                return (n, c);
            }
            c = self.scroll_parent(c);
        }
        (NO_NODE, NO_BOX)
    }

    /// The pointer is over box `b`: the innermost container there that can scroll shows its
    /// bars while the pointer stays.
    pub(crate) fn inner_hover(&mut self, b: BoxId) {
        let mut found = (NO_NODE, NO_BOX);
        if b != NO_BOX && self.laid_out {
            let mut c = b;
            let mut guard = 0usize;
            while c != NO_BOX && guard <= self.tree.boxes.len() {
                guard += 1;
                let n = self.scroller_node(c);
                if n != NO_NODE && self.bar_bits(c) != 0 {
                    found = (n, c);
                    break;
                }
                c = self.scroll_parent(c);
            }
        }
        if found.0 == self.inner.hover {
            return;
        }
        let old = std::mem::replace(&mut self.inner.hover, found.0);
        if old != NO_NODE {
            if let Some(t) = self.inner.bars.get_mut(&old) {
                *t = self.clock_ms + BARS_MS / 2.0;
            }
        }
        if found.0 != NO_NODE {
            self.inner.bars.insert(found.0, f64::INFINITY);
            self.inner.at.insert(found.0, found.1);
            self.mirror_inner(found.0, found.1);
            self.dirty_paint = true;
        }
    }

    /// Once per frame: gliding containers move on, `scroll` events go out (one per element
    /// that moved), `scrollend` for those that came to rest, bars that timed out go.
    pub(crate) fn step_inner(&mut self, now: f64) {
        let dt = if self.inner.stepped > 0.0 { (now - self.inner.stepped).clamp(1.0, 100.0) } else { 16.0 };
        self.inner.stepped = now;
        // a held press on a container's track pages on (page_scroll_bars.rs), a gliding
        // document moves on (page_scroll_ends.rs)
        self.bar_repeat();
        self.step_doc_glide(dt);
        // (no layout, as after `hibernate`: glides wait for the next one; `sync_inner` keeps
        // those whose element is still a container)
        if !self.inner.goal.is_empty() && !self.tree.boxes.is_empty() {
            let k = (1.0 - (-dt / EASE_MS).exp()) as f32;
            let goals: Vec<(NodeId, (f32, f32))> = self.inner.goal.iter().map(|(&n, &g)| (n, g)).collect();
            for (n, g) in goals {
                let b = self.inner_box(n);
                if b == NO_BOX {
                    self.inner.goal.remove(&n);
                    continue;
                }
                let p = self.inner_pos(n);
                let step = |from: f32, to: f32| {
                    let left = to - from;
                    let mut s = left * k;
                    if s.abs() < 1.0 {
                        s = left.signum() * left.abs().min(1.0);
                    }
                    if (left - s).abs() < 0.5 {
                        to
                    } else {
                        from + s
                    }
                };
                let next = (step(p.0, g.0), step(p.1, g.1));
                let moved = self.set_inner(n, b, next.0, next.1);
                if next == g || !moved {
                    self.inner.goal.remove(&n);
                }
            }
        }
        if !self.inner.queued.is_empty() {
            self.boot_for_attrs();
        }
        let fired = std::mem::take(&mut self.inner.queued);
        let fired_set = std::mem::take(&mut self.inner.queued_set);
        let script = self.script.is_some();
        for &n in &fired {
            if script && self.doc.is_connected(n) {
                self.fire(n, "scroll", EventInit::default());
            }
        }
        // at rest: moved before, not this frame, not gliding
        let rest: Vec<NodeId> = self.inner.moving.iter().copied().filter(|n| !fired_set.contains(n) && !self.inner.goal.contains_key(n)).collect();
        for n in rest {
            self.inner.moving.remove(&n);
            if script && self.doc.is_connected(n) {
                self.fire(n, "scrollend", EventInit::default());
            }
        }
        let now = self.clock_ms.max(now);
        let gone: Vec<NodeId> = self.inner.bars.iter().filter(|(_, &t)| t <= now).map(|(&n, _)| n).collect();
        for n in gone {
            self.inner.bars.remove(&n);
            let b = self.inner_box(n);
            if b != NO_BOX {
                self.mirror_inner(n, b);
                self.dirty_paint = true;
            }
        }
    }

    /// Whether script asked for smooth scrolling (`behavior`), or the element's
    /// `scroll-behavior` does when script left it to `auto`.
    pub(crate) fn smooth_for(&self, b: BoxId, behavior: u8) -> bool {
        match behavior {
            1 => false,
            2 => true,
            _ => self.tree.boxes.get(b as usize).is_some_and(|bx| self.styles.style(bx.style).scroll_bits & SCROLL_SMOOTH != 0),
        }
    }

    /// Where a container is heading (where it is, if it is not gliding).
    pub(crate) fn inner_goal(&self, node: NodeId) -> (f32, f32) {
        self.inner.goal.get(&node).copied().unwrap_or_else(|| self.inner_pos(node))
    }

    /// Script scrolls container `node` (box `b`) to (x, y) (`behavior`: 0 the element's
    /// `scroll-behavior`, 1 instant, 2 smooth).
    pub(crate) fn script_scroll(&mut self, node: NodeId, b: BoxId, x: f32, y: f32, behavior: u8) -> bool {
        if b == NO_BOX || self.scroller_node(b) != node {
            return false;
        }
        if self.smooth_for(b, behavior) {
            let (_, (mx, my)) = self.inner_port(b);
            let clean = |v: f32, m: f32| if v.is_finite() { v.clamp(0.0, m) } else { 0.0 };
            self.inner.goal.insert(node, (clean(x, mx), clean(y, my)));
            self.inner.at.insert(node, b);
            true
        } else {
            self.inner.goal.remove(&node);
            self.set_inner(node, b, x, y)
        }
    }
}
