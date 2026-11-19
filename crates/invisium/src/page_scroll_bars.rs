//! The overlay scrollbars of scroll containers, worked with the mouse: drag the thumb (the
//! point grabbed stays under the pointer), press the track (a page towards the press, again
//! and again while it is held, until the thumb gets there), and the bar under the pointer is
//! drawn wide. The page does this itself, on its own thread: when it is busy the window does
//! not wait, and the moves it sent are applied when the page answers.
//!
//! Geometry is the painter's (`paint_scroll.rs` `thumb_geom`), in the container's port
//! coordinates; the pointer is brought there through `rect_space` (scroll containers, fixed
//! boxes, translations; for other transforms the bounding box, which is close enough for a
//! strip 12 px wide).

use super::*;
use crate::layout::{INNER_BAR_X, INNER_BAR_Y};
use crate::paint::scroll_bars::{thumb_geom, INNER_BAR_WIDE_X, INNER_BAR_WIDE_Y};

/// The strip along a container's edge that takes the pointer for its bar.
const HIT_W: f32 = 12.0;
/// A held press on the track: the first repeat, then one every so often (page clock).
const REPEAT_FIRST_MS: f64 = 350.0;
const REPEAT_EVERY_MS: f64 = 60.0;
/// How long the bars stay up after a drag ends away from the container.
const BARS_AFTER_MS: f64 = 1000.0;

/// A press on a container's bar that is still held.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum BarDrag {
    /// The thumb, held `grab` (layout units) from its start.
    Thumb { node: NodeId, axis: u8, grab: f32 },
    /// The track, held at viewport point `at`; the next page at `next` (infinite: the thumb
    /// holds the pointer, nothing is due until the pointer moves, and no frames meanwhile).
    Track { node: NodeId, axis: u8, at: (f32, f32), next: f64 },
}

impl BarDrag {
    pub(crate) fn node(&self) -> NodeId {
        match *self {
            BarDrag::Thumb { node, .. } | BarDrag::Track { node, .. } => node,
        }
    }
}

/// One bar in the port coordinates of its container (from the port's start on its axis).
#[derive(Clone, Copy, Debug)]
struct Geom {
    axis: u8,
    track0: f32,
    track: f32,
    thumb0: f32,
    thumb: f32,
    max: f32,
}

impl Geom {
    fn new(axis: u8, port: f32, max: f32, pos: f32) -> Option<Geom> {
        thumb_geom(port, max, pos).map(|(track0, track, thumb0, thumb)| Geom { axis, track0, track, thumb0, thumb, max })
    }

    /// Which way a press at `p` pages (`None`: on the thumb).
    fn dir(&self, p: f32) -> Option<f32> {
        let start = self.track0 + self.thumb0;
        if p < start {
            Some(-1.0)
        } else if p > start + self.thumb {
            Some(1.0)
        } else {
            None
        }
    }

    /// The position that puts the thumb's start at `p - grab`.
    fn scroll_for(&self, p: f32, grab: f32) -> f32 {
        let room = self.track - self.thumb;
        if !(room > 0.0) || !p.is_finite() {
            return 0.0;
        }
        ((p - grab - self.track0) / room).clamp(0.0, 1.0) * self.max
    }
}

fn wide_bit(axis: u8) -> u8 {
    if axis == INNER_BAR_Y {
        INNER_BAR_WIDE_Y
    } else {
        INNER_BAR_WIDE_X
    }
}

impl Page {
    /// Viewport point (x, y) in the port of container box `b`: layout units from the port's
    /// top left, and the port's size.
    fn port_point(&self, b: BoxId, x: f32, y: f32) -> Option<(f32, f32, f32, f32)> {
        let ((px, py, cw, ch), _) = self.inner_port(b);
        if !(cw > 0.0 && ch > 0.0) || !x.is_finite() || !y.is_finite() {
            return None;
        }
        let sp = self.rect_space(b);
        let [vx, vy, vw, vh] = self.rect_to_doc(sp, px, py, cw, ch);
        let (vx, vy) = (vx - self.scroll.0, vy - self.scroll.1);
        if !(vw > 0.0 && vh > 0.0) || !vx.is_finite() || !vy.is_finite() {
            return None;
        }
        Some(((x - vx) * cw / vw, (y - vy) * ch / vh, cw, ch))
    }

    /// The bars container `b` (element `node`) has: [sideways, up and down].
    fn bar_geoms(&self, node: NodeId, b: BoxId) -> [Option<Geom>; 2] {
        let bits = self.bar_bits(b);
        let ((_, _, cw, ch), (mx, my)) = self.inner_port(b);
        let (sx, sy) = self.inner_pos(node);
        [
            if bits & INNER_BAR_X != 0 { Geom::new(INNER_BAR_X, cw, mx, sx) } else { None },
            if bits & INNER_BAR_Y != 0 { Geom::new(INNER_BAR_Y, ch, my, sy) } else { None },
        ]
    }

    /// The bar of container `b` whose strip holds viewport point (x, y), with the pointer's
    /// coordinate along it.
    fn bar_hit(&self, node: NodeId, b: BoxId, x: f32, y: f32) -> Option<(NodeId, BoxId, Geom, f32)> {
        let (lx, ly, cw, ch) = self.port_point(b, x, y)?;
        if !(lx >= 0.0 && ly >= 0.0 && lx <= cw && ly <= ch) {
            return None;
        }
        let [gx, gy] = self.bar_geoms(node, b);
        if let Some(g) = gy.filter(|_| lx >= cw - HIT_W) {
            return Some((node, b, g, ly));
        }
        gx.filter(|_| ly >= ch - HIT_W).map(|g| (node, b, g, lx))
    }

    /// The container bar under viewport point (x, y): the containers there from the innermost
    /// outwards, then the one whose bars show for the pointer.
    fn bar_at(&self, x: f32, y: f32) -> Option<(NodeId, BoxId, Geom, f32)> {
        if !self.laid_out || !self.inner.any_scrollable {
            return None;
        }
        let mut seen_hover = false;
        let mut c = self.hit(x, y);
        let mut guard = 0usize;
        while c != NO_BOX && guard <= self.tree.boxes.len() {
            guard += 1;
            let n = self.scroller_node(c);
            if n != NO_NODE {
                seen_hover |= n == self.inner.hover;
                if let Some(found) = self.bar_hit(n, c, x, y) {
                    return Some(found);
                }
            }
            c = self.scroll_parent(c);
        }
        // (a press in a padding area that draws nothing hits what is behind the container)
        let n = self.inner.hover;
        if !seen_hover && n != NO_NODE {
            let b = self.inner_box(n);
            if b != NO_BOX {
                return self.bar_hit(n, b, x, y);
            }
        }
        None
    }

    /// One page of container `node` (box `b`) on `axis`, gliding.
    fn bar_page(&mut self, node: NodeId, b: BoxId, axis: u8, dir: f32) {
        let ((_, _, cw, ch), _) = self.inner_port(b);
        let (gx, gy) = self.inner_goal(node);
        let (tx, ty) = if axis == INNER_BAR_Y { (gx, gy + dir * (ch * 0.9).max(1.0)) } else { (gx + dir * (cw * 0.9).max(1.0), gy) };
        self.script_scroll(node, b, tx, ty, 2);
    }

    /// The bar drawn wide: (element, `INNER_BAR_WIDE_*`), or none.
    fn set_bar_hot(&mut self, want: (NodeId, u8)) -> bool {
        // (no bits: none, whatever the element; `InnerScroll::default` holds node 0)
        let want = if want.0 == NO_NODE || want.1 == 0 { (NO_NODE, 0) } else { want };
        if want == self.inner.hot || (want.1 == 0 && self.inner.hot.1 == 0) {
            return false;
        }
        let old = std::mem::replace(&mut self.inner.hot, want);
        for n in [old.0, want.0] {
            if n != NO_NODE {
                let b = self.inner_box(n);
                if b != NO_BOX {
                    self.mirror_inner(n, b);
                }
            }
        }
        self.dirty_paint = true;
        true
    }

    /// The primary button went down at viewport point (x, y): true if a container's bar
    /// took it (the page hears nothing of it then, as in other browsers' scrollbars).
    pub(crate) fn bar_press(&mut self, x: f32, y: f32) -> bool {
        let Some((node, b, g, p)) = self.bar_at(x, y) else { return false };
        self.inner.last = node;
        let drag = match g.dir(p) {
            None => BarDrag::Thumb { node, axis: g.axis, grab: p - g.track0 - g.thumb0 },
            Some(dir) => {
                self.bar_page(node, b, g.axis, dir);
                BarDrag::Track { node, axis: g.axis, at: (x, y), next: self.clock_ms + REPEAT_FIRST_MS }
            }
        };
        self.inner.drag = Some(drag);
        self.inner.bars.insert(node, f64::INFINITY);
        self.set_bar_hot((node, wide_bit(g.axis)));
        self.mirror_inner(node, b);
        true
    }

    /// The pointer moved to (x, y): true while a press on a bar goes on (the move is the
    /// bar's then: the thumb follows, or a held track press pages towards the new point).
    pub(crate) fn bar_drag_to(&mut self, x: f32, y: f32) -> bool {
        let Some(drag) = self.inner.drag else { return false };
        let node = drag.node();
        let b = self.inner_box(node);
        if b == NO_BOX {
            // the container went away under the press: it ends
            self.bar_box_gone(node);
            return true;
        }
        match drag {
            BarDrag::Thumb { axis, grab, .. } => {
                let Some((lx, ly, ..)) = self.port_point(b, x, y) else { return true };
                let [gx, gy] = self.bar_geoms(node, b);
                let (cx, cy) = self.inner_pos(node);
                if axis == INNER_BAR_Y {
                    if let Some(g) = gy {
                        let v = g.scroll_for(ly, grab);
                        self.script_scroll(node, b, cx, v, 1);
                    }
                } else if let Some(g) = gx {
                    let v = g.scroll_for(lx, grab);
                    self.script_scroll(node, b, v, cy, 1);
                }
            }
            BarDrag::Track { axis, next, .. } => {
                // a press that was waiting for the pointer pages on from here
                let next = if next.is_finite() { next } else { self.clock_ms + REPEAT_EVERY_MS };
                self.inner.drag = Some(BarDrag::Track { node, axis, at: (x, y), next });
            }
        }
        true
    }

    /// The container of a press on its bar has no box any more: the press ends, and so does
    /// the "shown for as long as it is held" (and hovered) mark of its bars, so nothing is
    /// left wanting the bars forever, and the pointer coming back shows them again.
    fn bar_box_gone(&mut self, node: NodeId) {
        self.inner.drag = None;
        self.inner.bars.remove(&node);
        if self.inner.hover == node {
            self.inner.hover = NO_NODE;
        }
        self.set_bar_hot((NO_NODE, 0));
    }

    /// The button came up (anywhere, also outside the page): true if it ended a press on a
    /// bar.
    pub(crate) fn bar_release(&mut self) -> bool {
        let Some(drag) = self.inner.drag.take() else { return false };
        let node = drag.node();
        if self.inner.hover != node {
            if let Some(t) = self.inner.bars.get_mut(&node) {
                *t = self.clock_ms + BARS_AFTER_MS;
            }
        }
        self.set_bar_hot((NO_NODE, 0));
        true
    }

    /// The pointer is at (x, y) with no press on a bar: the bar under it is drawn wide.
    /// Returns true if that changed.
    pub(crate) fn bar_hover(&mut self, x: f32, y: f32) -> bool {
        if self.inner.drag.is_some() {
            return false;
        }
        let found = if self.inner.hover == NO_NODE { None } else { self.bar_at(x, y) };
        self.set_bar_hot(found.map_or((NO_NODE, 0), |(n, _, g, _)| (n, wide_bit(g.axis))))
    }

    /// Once per frame: a held press on a track pages on until the thumb (where its glide
    /// ends) holds the pointer.
    pub(crate) fn bar_repeat(&mut self) {
        let Some(BarDrag::Track { node, axis, at, next }) = self.inner.drag else { return };
        if self.clock_ms < next {
            return;
        }
        let b = self.inner_box(node);
        if b == NO_BOX {
            self.bar_box_gone(node);
            return;
        }
        self.inner.drag = Some(BarDrag::Track { node, axis, at, next: self.clock_ms + REPEAT_EVERY_MS });
        let Some((lx, ly, cw, ch)) = self.port_point(b, at.0, at.1) else { return };
        let (_, (mx, my)) = self.inner_port(b);
        let (gx, gy) = self.inner_goal(node);
        let (g, p) = if axis == INNER_BAR_Y { (Geom::new(axis, ch, my, gy), ly) } else { (Geom::new(axis, cw, mx, gx), lx) };
        match g.and_then(|g| g.dir(p)) {
            Some(dir) => self.bar_page(node, b, axis, dir),
            // the thumb (where its glide ends) holds the pointer: nothing is due until the
            // pointer moves (`bar_drag_to`), and the page wants no frames for it meanwhile
            None => self.inner.drag = Some(BarDrag::Track { node, axis, at, next: f64::INFINITY }),
        }
    }
}
