//! `<img loading="lazy">` and `<iframe loading="lazy">`: the request is made only once the
//! element's box comes within `LAZY_MARGIN` viewport heights of the viewport (on every side),
//! and, inside scroll containers, within the same distance of each container's visible part.
//!
//! An element whose load is deferred keeps the state it has while loading (`complete` false, no
//! event, natural size 0); when it comes near, its load goes on as if it had just started. An
//! element without a box (`display: none`, inside one, or never inserted: `new Image()`) never
//! comes near and waits until it has a box that does. `loading="eager"`, a missing or an
//! invalid value: the load starts at once, as before.
//!
//! Privacy (the standard's rule): lazy loading is only in force when scripts run in the
//! document (`PageConfig::scripting`). With scripts off everything loads at once, so that a
//! page cannot learn how far the user scrolls without script. With scripts on a server still
//! learns roughly how far the user scrolled from which deferred images it was asked for (as
//! in every browser): nothing a script could not tell it anyway.
//!
//! Cost. The waiting elements are kept here, never found by walking the document. They are
//! looked at only after a layout, after the document or a container inside it scrolled and
//! after the viewport changed; while transforms move boxes without a layout (a transform
//! animation or transition on a kept layout) the others below are looked at again at most every
//! `ANIM_EVERY_MS` of page time, and once more after the last move; and then:
//! - those placed by the document's scrolling alone (no scroll container, fixed box, sticky box,
//!   transform or top-layer element around them: nearly all of them on real pages) sit in an
//!   index ordered by their top edge, and a check visits only the part of the index the
//!   viewport and its margins cover, at most `DOC_BUDGET` entries per frame;
//! - the others (and those without a box) are checked with the full geometry, round robin, at
//!   most `OTHER_BUDGET` per frame;
//! - after a layout the index is rebuilt: one pass over the boxes and one walk up from each
//!   waiting element (layout itself costs more than that).
//!
//! Work left over when a budget runs out continues on the next frame (`wants_frame`). The
//! number of entries examined is counted (`LazyState::checks`), for tests and diagnostics.
//!
//! Geometry is the one `getBoundingClientRect` and `IntersectionObserver` use
//! (`layout_rect`, `rect_space`, `rect_to_doc`); the scroll containers are walked as
//! `scroll_into_view` walks them (`scroll_parent`, `scroller_node`, `inner_port`).

use super::{FrameRequest, Page};
use crate::atom::a;
use crate::dom::{NodeId, NO_NODE};
use crate::layout::{BoxId, BoxKind, F_AFTER, F_ANON, F_BEFORE, F_FIXED, NO_BOX};
use std::collections::{BTreeMap, HashMap, HashSet};

/// How near is near: this many viewport heights beyond the visible part, on every side.
pub(crate) const LAZY_MARGIN: f32 = 1.5;
/// Index entries examined per frame at most.
pub(crate) const DOC_BUDGET: usize = 2048;
/// Other waiting elements checked per frame at most.
pub(crate) const OTHER_BUDGET: usize = 512;
/// While transforms move boxes without a layout (an animation, a transition), the others are
/// looked at again at most this often (page time).
pub(crate) const ANIM_EVERY_MS: f64 = 200.0;

/// One element whose load waits.
struct Waiting {
    /// The address its load will ask for (chosen when the load started, as before).
    url: String,
    /// An `<iframe>` (else an `<img>`).
    frame: bool,
    /// Its box in the current layout (`NO_BOX`: none, or not known since it was added).
    b: BoxId,
    /// Its key in `index`, if it is there.
    key: Option<(i64, NodeId)>,
}

#[derive(Default)]
pub(crate) struct LazyState {
    waiting: HashMap<NodeId, Waiting>,
    /// Waiting elements placed by the document's scrolling alone, by (top edge rounded down,
    /// element): (bottom edge, left edge, right edge), in document coordinates.
    index: BTreeMap<(i64, NodeId), (f32, f32, f32)>,
    /// The tallest box in `index` (a box that starts above the viewport may reach into it).
    tallest: f32,
    /// The other waiting elements, checked round robin from `cursor`.
    others: Vec<NodeId>,
    cursor: usize,
    /// Of `others`, how many are still to be checked since the last change.
    others_left: usize,
    /// The index has not been gone through since the last change (a budget ran out).
    doc_left: bool,
    /// The boxes changed (a layout ran) or elements were added: the index is built again.
    rebuild: bool,
    /// Something moved without a layout: a container scrolled.
    pub(crate) moved: bool,
    /// A kept layout moved a transform (an animation or transition on `transform`,
    /// `translate`, `rotate`, `scale`, or script setting one): the others are looked at again
    /// once `ANIM_EVERY_MS` has passed since the last such look, and once more after the last
    /// move (`busy` keeps frames coming until then).
    pub(crate) animated: bool,
    last_anim: f64,
    /// The scroll position and the viewport at the last check.
    seen: (f32, f32, f32, f32),
    /// Entries examined, and index rebuilds, since the page was made (tests, diagnostics).
    pub(crate) checks: u64,
    pub(crate) rebuilds: u64,
    /// In a frame: the part of its viewport the parent shows (and nears), in viewport
    /// coordinates (`lazy_frame_view`). `None`: not a frame, or not known yet (all of it);
    /// `Some(None)`: none of it is near the parent's viewport.
    outer: Option<Option<[f32; 4]>>,
}

impl LazyState {
    /// Work is left over for the next frame.
    pub(crate) fn busy(&self) -> bool {
        !self.waiting.is_empty() && (self.doc_left || self.others_left > 0 || (self.animated && !self.others.is_empty()))
    }

    /// The boxes changed (a layout ran).
    pub(crate) fn relaid(&mut self) {
        if !self.waiting.is_empty() {
            self.rebuild = true;
        }
    }

    fn forget(&mut self, n: NodeId) -> Option<Waiting> {
        let w = self.waiting.remove(&n)?;
        if let Some(k) = w.key {
            self.index.remove(&k);
        }
        // (an entry of `others` is dropped when the round robin reaches it)
        Some(w)
    }
}

/// Do two rectangles `[x, y, w, h]` overlap or touch?
fn touch(r: [f32; 4], s: [f32; 4]) -> bool {
    r[0] <= s[0] + s[2] && s[0] <= r[0] + r[2] && r[1] <= s[1] + s[3] && s[1] <= r[1] + r[3]
}

fn grow(r: [f32; 4], m: f32) -> [f32; 4] {
    [r[0] - m, r[1] - m, r[2] + 2.0 * m, r[3] + 2.0 * m]
}

impl Page {
    /// Does element `n` load lazily now? (`<img>` / `<iframe>` with `loading=lazy`, in a
    /// document whose scripts run.)
    fn wants_lazy(&self, n: NodeId) -> bool {
        self.cfg.scripting
            && matches!(self.doc.tag(n), a::IMG | a::IFRAME)
            && self.doc.attr(n, a::LOADING).is_some_and(|v| v.eq_ignore_ascii_case("lazy"))
    }

    /// An image element's load of `url` starts: true if it waits until the element comes near
    /// (then nothing is asked for now). An element that does not load lazily stops waiting.
    pub(crate) fn lazy_defer(&mut self, n: NodeId, url: &str) -> bool {
        self.lazy_hold(n, url, false)
    }

    /// `lazy_defer` for an `<iframe>`'s document.
    pub(crate) fn lazy_defer_frame(&mut self, n: NodeId, url: &str) -> bool {
        self.lazy_hold(n, url, true)
    }

    fn lazy_hold(&mut self, n: NodeId, url: &str, frame: bool) -> bool {
        if !self.wants_lazy(n) || (!frame && !self.cfg.load_images) {
            self.lazy.forget(n);
            return false;
        }
        match self.lazy.waiting.get_mut(&n) {
            Some(w) => {
                w.url = url.to_string();
                w.frame = frame;
            }
            None => {
                self.lazy.waiting.insert(n, Waiting { url: url.to_string(), frame, b: NO_BOX, key: None });
                // its box is found on the next check
                self.lazy.rebuild = true;
            }
        }
        true
    }

    /// Is element `n`'s load waiting?
    pub(crate) fn lazy_waits(&self, n: NodeId) -> bool {
        self.lazy.waiting.contains_key(&n)
    }

    /// Element `n` has no load any more (its address was taken away).
    pub(crate) fn lazy_forget(&mut self, n: NodeId) {
        self.lazy.forget(n);
    }

    /// Script changed `n`'s `loading` attribute: no longer lazy, a waiting load starts now.
    pub(crate) fn lazy_attr_changed(&mut self, n: NodeId) {
        if self.lazy.waiting.contains_key(&n) && !self.wants_lazy(n) {
            self.lazy_release(n);
        } else if !self.lazy.waiting.contains_key(&n) && self.wants_lazy(n) {
            self.lazy_take_back(n);
        }
    }

    /// `loading=lazy` was set after `src` in the same task: the request that `src` queued has
    /// not left the page yet (the embedder takes requests between tasks), so it is taken back
    /// and the load waits like one that was lazy from the start. Nothing is taken back that
    /// another element also asked for, or that was already sent.
    fn lazy_take_back(&mut self, n: NodeId) {
        if self.doc.tag(n) != a::IMG || !self.cfg.load_images {
            return;
        }
        let Some(url) = self.img.loads.get(&n).filter(|l| l.state == super::images::PENDING && !l.url.is_empty()).map(|l| l.url.clone()) else { return };
        // only the request this element's own load made, and nobody else wants the address
        let mine = self.img.asked_by.get(&url) == Some(&n);
        let shared = self.image_nodes.get(&url).is_some_and(|v| v.iter().any(|m| *m != n));
        let queued = self.requests.iter().any(|r| r.kind == super::ResKind::Image && r.url == url);
        if !mine || shared || !queued {
            return;
        }
        self.requests.retain(|r| !(r.kind == super::ResKind::Image && r.url == url));
        self.requested_images.remove(&url);
        self.img.reqs.retain(|_, u| *u != url);
        self.img.asked_by.remove(&url);
        if let Some(v) = self.image_nodes.get_mut(&url) {
            v.retain(|m| *m != n);
        }
        self.img.cors_urls.remove(&url);
        self.lazy_hold(n, &url, false);
    }

    /// (images loaded, image loads still waiting) of this document.
    pub fn image_counts(&self) -> (usize, usize) {
        let loaded = self.img.loads.values().filter(|l| l.state == super::images::LOADED).count();
        let waiting = self.lazy.waiting.values().filter(|w| !w.frame).count();
        (loaded, waiting)
    }

    /// Look at the waiting elements if anything moved since the last look (called by `update`
    /// once styles and layout are up to date; bounded per call, see the module notes).
    pub(crate) fn lazy_check(&mut self) {
        self.lazy_check_own();
        // the frames' pictures are judged against what this document shows of them
        if !self.frames.is_empty() {
            let nodes: Vec<NodeId> = self.frames.keys().copied().collect();
            for n in nodes {
                self.lazy_frame_view(n);
                if let Some(f) = self.frames.get_mut(&n) {
                    if f.page.lazy.moved {
                        f.page.lazy_check();
                    }
                }
            }
        }
    }

    fn lazy_check_own(&mut self) {
        if self.lazy.waiting.is_empty() {
            self.lazy.rebuild = false;
            self.lazy.moved = false;
            self.lazy.animated = false;
            self.lazy.others.clear();
            self.lazy.others_left = 0;
            self.lazy.doc_left = false;
            return;
        }
        if !self.laid_out || self.layout_stale() {
            return;
        }
        let seen = (self.scroll.0, self.scroll.1, self.viewport.0, self.viewport.1);
        let mut again = std::mem::take(&mut self.lazy.moved) || seen != self.lazy.seen;
        self.lazy.seen = seen;
        if std::mem::take(&mut self.lazy.rebuild) {
            self.lazy_rebuild();
            again = true;
        }
        // transforms moving: what they can move (the others: images in the index have no
        // transform around them) is looked at again, at a low rate
        let mut moved_others = false;
        if self.lazy.animated {
            let (now, last) = (self.clock_ms, self.lazy.last_anim);
            if self.lazy.others.is_empty() {
                self.lazy.animated = false;
            } else if again || now - last >= ANIM_EVERY_MS || now < last {
                self.lazy.animated = false;
                self.lazy.last_anim = now;
                moved_others = true;
            }
        }
        if again {
            self.lazy.doc_left = true;
        }
        if again || moved_others {
            self.lazy.others_left = self.lazy.others.len();
        }
        let mut near: Vec<NodeId> = Vec::new();
        if self.lazy.doc_left {
            self.lazy_scan_index(&mut near);
        }
        if self.lazy.others_left > 0 {
            self.lazy_scan_others(&mut near);
        }
        for n in near {
            self.lazy_release(n);
        }
    }

    /// The margin around the visible parts, in pixels.
    fn lazy_margin(&self) -> f32 {
        LAZY_MARGIN * self.viewport.1.max(0.0)
    }

    /// The visible part of this document in document coordinates: its viewport, and for a
    /// frame only what the parent shows of it. `None`: nothing of it is near.
    fn lazy_port(&self) -> Option<[f32; 4]> {
        let (sx, sy) = self.scroll;
        match self.lazy.outer {
            None => Some([sx, sy, self.viewport.0, self.viewport.1]),
            Some(None) => None,
            Some(Some(r)) => Some([sx + r[0], sy + r[1], r[2], r[3]]),
        }
    }

    /// Tell frame `n` which part of its viewport this document shows (its viewport and margin,
    /// as far as the frame's box reaches into it; a box inside a scroll container of this
    /// document counts as if the container did not clip it). Called before the frame updates.
    pub(crate) fn lazy_frame_view(&mut self, n: NodeId) {
        // where the frame's box is in this document's coordinates as the element checks see it
        // (fixed boxes, scrolling ancestors, transforms), not where plain layout put it
        let placed = self.frame_rect(n).map(|mut fr| {
            let b = self.tree.box_for_node(n);
            if b != NO_BOX {
                let (x, y, w, h) = self.layout_rect(b);
                let r = self.rect_to_doc(self.rect_space(b), x, y, w, h);
                if r[0].is_finite() && r[1].is_finite() {
                    fr.x += r[0] - x;
                    fr.y += r[1] - y;
                }
            }
            fr
        });
        let outer = match (placed, self.lazy_port()) {
            (Some(fr), Some(p)) => {
                let g = grow(p, self.lazy_margin());
                let (x0, y0) = (fr.x.max(g[0]), fr.y.max(g[1]));
                let (x1, y1) = ((fr.x + fr.w).min(g[0] + g[2]), (fr.y + fr.h).min(g[1] + g[3]));
                if x1 >= x0 && y1 >= y0 {
                    Some(Some([x0 - fr.x, y0 - fr.y, x1 - x0, y1 - y0]))
                } else {
                    Some(None)
                }
            }
            (Some(_), None) => Some(None),
            (None, _) => None,
        };
        if let Some(f) = self.frames.get_mut(&n) {
            if f.page.lazy.outer != outer {
                f.page.lazy.outer = outer;
                f.page.lazy.moved = true;
            }
        }
    }

    /// Find each waiting element's box and sort it into the index or the others.
    fn lazy_rebuild(&mut self) {
        self.lazy.rebuilds += 1;
        self.lazy.index.clear();
        self.lazy.others.clear();
        self.lazy.cursor = 0;
        self.lazy.tallest = 0.0;
        let mut found: HashMap<NodeId, BoxId> = HashMap::with_capacity(self.lazy.waiting.len());
        for (i, bx) in self.tree.boxes.iter().enumerate() {
            if bx.flags & (F_ANON | F_BEFORE | F_AFTER) == 0 && bx.kind != BoxKind::Marker && self.lazy.waiting.contains_key(&bx.node) {
                found.entry(bx.node).or_insert(i as BoxId);
            }
        }
        let sticky: HashSet<BoxId> = self.tree.sticky.iter().map(|s| s.id).collect();
        // (in document order, near enough: the others are checked round robin from the top)
        let mut nodes: Vec<NodeId> = self.lazy.waiting.keys().copied().collect();
        nodes.sort_unstable();
        for n in nodes {
            let b = if self.doc.is_connected(n) { found.get(&n).copied().unwrap_or(NO_BOX) } else { NO_BOX };
            let place = if b != NO_BOX && self.plain_placed(b, &sticky) { Some(self.layout_rect(b)) } else { None };
            let l = &mut self.lazy;
            let Some(w) = l.waiting.get_mut(&n) else { continue };
            w.b = b;
            w.key = None;
            match place {
                Some((x, y, bw, bh)) if [x, y, bw, bh].iter().all(|v| v.is_finite()) => {
                    let key = (y.floor() as i64, n);
                    w.key = Some(key);
                    l.index.insert(key, (y + bh, x, x + bw));
                    l.tallest = l.tallest.max(bh);
                }
                _ => l.others.push(n),
            }
        }
    }

    /// Is box `b` placed in the document by the document's scrolling alone? Then its layout
    /// rectangle is where it is in the document (what `rect_space` would say: `Plain(0, 0)`).
    fn plain_placed(&self, b: BoxId, sticky: &HashSet<BoxId>) -> bool {
        let boxes = &self.tree.boxes;
        let top = !self.doc.top_layer.is_empty();
        let mut c = b;
        let mut guard = 0usize;
        while c != NO_BOX && guard <= boxes.len() {
            guard += 1;
            let bx = &boxes[c as usize];
            if bx.flags & F_FIXED != 0 || sticky.contains(&c) || self.styles.style(bx.style).has_transform() {
                return false;
            }
            if c != b && self.tree.is_scroller(&self.styles, c) {
                return false;
            }
            if top && self.doc.top_layer.contains(&bx.node) {
                return false;
            }
            c = bx.parent;
        }
        true
    }

    /// The part of the index the viewport and its margins cover.
    fn lazy_scan_index(&mut self, near: &mut Vec<NodeId>) {
        let m = self.lazy_margin();
        let Some(port) = self.lazy_port() else {
            self.lazy.doc_left = false;
            return;
        };
        let (top, bottom, left, right) = (port[1] - m, port[1] + port[3] + m, port[0] - m, port[0] + port[2] + m);
        let from = ((top - self.lazy.tallest).floor().max(i64::MIN as f32) as i64, 0 as NodeId);
        let mut seen = 0usize;
        let mut done = true;
        for (&(y0, n), &(y1, x0, x1)) in self.lazy.index.range(from..) {
            if y0 as f32 > bottom {
                break;
            }
            if seen == DOC_BUDGET {
                done = false;
                break;
            }
            seen += 1;
            if y1 >= top && x0 <= right && x1 >= left {
                near.push(n);
            }
        }
        self.lazy.checks += seen as u64;
        self.lazy.doc_left = !done;
        // (what is near leaves the index now, so the next frame goes on past it)
        for n in near.iter() {
            if let Some(k) = self.lazy.waiting.get_mut(n).and_then(|w| w.key.take()) {
                self.lazy.index.remove(&k);
            }
        }
    }

    /// Up to `OTHER_BUDGET` of the others, with the full geometry.
    fn lazy_scan_others(&mut self, near: &mut Vec<NodeId>) {
        let mut budget = OTHER_BUDGET;
        while budget > 0 && self.lazy.others_left > 0 && !self.lazy.others.is_empty() {
            budget -= 1;
            self.lazy.others_left -= 1;
            self.lazy.checks += 1;
            if self.lazy.cursor >= self.lazy.others.len() {
                self.lazy.cursor = 0;
            }
            let at = self.lazy.cursor;
            let n = self.lazy.others[at];
            let b = match self.lazy.waiting.get(&n) {
                Some(w) if w.key.is_none() && !near.contains(&n) => w.b,
                _ => {
                    // released since, or already in the index
                    self.lazy.others.swap_remove(at);
                    continue;
                }
            };
            if self.lazy_near(n, b) {
                near.push(n);
                self.lazy.others.swap_remove(at);
            } else {
                self.lazy.cursor += 1;
            }
        }
        if self.lazy.others.is_empty() {
            self.lazy.others_left = 0;
        }
    }

    /// Is element `n` (box `b`) near the viewport and near the visible part of every scroll
    /// container it is in?
    fn lazy_near(&self, n: NodeId, b: BoxId) -> bool {
        if b == NO_BOX || self.tree.boxes.get(b as usize).map_or(true, |bx| bx.node != n) {
            return false;
        }
        let m = self.lazy_margin();
        let (x, y, w, h) = self.layout_rect(b);
        let r = self.rect_to_doc(self.rect_space(b), x, y, w, h);
        let Some(port) = self.lazy_port() else { return false };
        if !touch(r, grow(port, m)) {
            return false;
        }
        let mut c = self.scroll_parent(b);
        let mut guard = 0usize;
        while c != NO_BOX && guard <= self.tree.boxes.len() {
            guard += 1;
            if self.scroller_node(c) != NO_NODE {
                let ((px, py, cw, ch), _) = self.inner_port(c);
                let port = self.rect_to_doc(self.rect_space(c), px, py, cw, ch);
                if !touch(r, grow(port, m)) {
                    return false;
                }
            }
            c = self.scroll_parent(c);
        }
        true
    }

    /// Element `n` came near (or stopped being lazy): its load goes on.
    fn lazy_release(&mut self, n: NodeId) {
        let Some(w) = self.lazy.forget(n) else { return };
        if w.frame {
            // still the frame's address, and still room for a frame
            let room = self.real_frames() + self.frame_requests.len() + self.blob.frames.len() < super::frames::MAX_FRAMES;
            if room && self.frame_srcs.get(&n) == Some(&super::frames::src_key(&w.url)) && !self.frame_requests.iter().any(|r| r.node == n) {
                let by = self.origin();
                let referrer_policy = self.element_referrer(n);
                self.frame_requests.push(FrameRequest { node: n, url: w.url, body: None, by, from: None, referrer_policy });
            }
            return;
        }
        // the element's load is still the one that waited
        let current = self.img.loads.get(&n).is_some_and(|l| l.url == w.url && l.state == super::images::PENDING);
        if current {
            self.image_fetch(n, w.url);
        }
    }
}

#[cfg(test)]
#[path = "page_lazy_tests.rs"]
mod tests;
