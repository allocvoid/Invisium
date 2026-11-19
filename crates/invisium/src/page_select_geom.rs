//! Where the selection's text is on screen: pointer positions to boundary points, and text
//! to rectangles.
//!
//! Layout positions (`abs_pos`) are not where things are painted: inner scroll containers
//! shift their content, transforms move, scale and turn it, fixed boxes stay with the
//! viewport. The painter's hit record knows all of that for every box it recorded (the
//! "space" of an entry: the clips and transforms around it, fixed or not), so a point of the
//! document is taken into the space of the inline content it falls on, and rectangles are
//! taken out of it, through the same transforms the painter used. Content with no entry in
//! the record (not painted yet) falls back to the scroll offsets alone.

use super::super::Page;
use crate::dom::live::Point;
use crate::dom::NO_NODE;
use crate::layout::{BoxId, BoxKind, FragKind, F_FIXED, F_IFC, NO_BOX, NO_SRC};
use crate::style::computed::is_translation;
use crate::text_bounds as tb;

/// How layout coordinates of some content map to document coordinates.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Space {
    /// As a hit entry was recorded: (env node, fixed), and the translation the painter folded
    /// into positions there (added before the env's transforms).
    Hit((u32, bool), f32, f32),
    /// Not recorded: add this offset.
    Plain(f32, f32),
}

impl Page {
    /// The hit record of what is drawn now (recorded again if the layout or a scroll position
    /// changed since).
    pub(crate) fn hits_ready(&self) {
        if !self.hits_valid.get() {
            // (a lookup records it; where does not matter)
            let _ = self.hit(0.0, 0.0);
        }
    }

    /// Whether box `b` is inside a box fixed to the viewport.
    fn in_fixed(&self, mut b: BoxId) -> bool {
        while b != NO_BOX {
            let bx = &self.tree.boxes[b as usize];
            if bx.flags & F_FIXED != 0 {
                return true;
            }
            b = bx.parent;
        }
        false
    }

    /// Without a hit entry: the content of `b` (inside its own scrolling when `own`) is
    /// shifted by the scroll containers around it, and fixed content goes with the viewport.
    fn plain_space(&self, b: BoxId, own: bool) -> Space {
        let (mut sx, mut sy) = self.scroll_shift(b);
        if own {
            if let Some(&(x, y, _)) = self.tree.inner_scroll.get(&b) {
                sx += x;
                sy += y;
            }
        }
        if self.in_fixed(b) {
            Space::Plain(self.scroll.0 - sx, self.scroll.1 - sy)
        } else {
            Space::Plain(-sx, -sy)
        }
    }

    /// The translation folded into where block-level box `b` was recorded (a pure
    /// `translate()` moves positions instead of adding a transform): its entry's corner less
    /// its layout corner.
    fn folded_shift(&self, b: BoxId) -> (f32, f32) {
        match self.hits.borrow().box_space(b) {
            Some((_, _, x, y)) => {
                let (ax, ay) = self.tree.abs_pos(b);
                (x - ax, y - ay)
            }
            None => (0.0, 0.0),
        }
    }

    /// From layout data alone, the space of box `b` (with `own`: of its scrolled content):
    /// its layout place moved by the scroll containers it is in, the viewport for fixed
    /// content, and the translations on its chain (the painter folds a pure translation into
    /// positions). `None` when a transform that is not a translation is on the chain, or the
    /// box is in the top layer: only the painter's record knows those.
    ///
    /// This is the common case and costs one walk up the box's ancestors; it needs no hit
    /// record (scripts read element rectangles in loops between DOM changes).
    pub(crate) fn layout_space(&self, b: BoxId, own: bool) -> Option<Space> {
        let boxes = &self.tree.boxes;
        let top = !self.doc.top_layer.is_empty();
        let (mut tx, mut ty) = (0.0, 0.0);
        let mut c = b;
        let mut guard = 0usize;
        while c != NO_BOX && guard <= boxes.len() {
            guard += 1;
            let bx = &boxes[c as usize];
            let st = self.styles.style(bx.style);
            // (transforms do not apply to non-replaced inline boxes: the painter places inline
            // content by its fragments and ignores them)
            let inline_box = matches!(bx.kind, BoxKind::Inline | BoxKind::Text | BoxKind::Break);
            if st.has_transform() && !inline_box {
                let m = st.transform_matrix(bx.w, bx.h)?;
                if !is_translation(&m) {
                    return None;
                }
                tx += m[4];
                ty += m[5];
            }
            if top && self.doc.top_layer.contains(&bx.node) {
                return None;
            }
            c = bx.parent;
        }
        match self.plain_space(b, own) {
            Space::Plain(dx, dy) => Some(Space::Plain(dx + tx, dy + ty)),
            s => Some(s),
        }
    }

    /// The space of element box `b` for its rectangle (`getBoundingClientRect` and the like):
    /// from layout data when that can tell, else from the painter's record.
    pub(crate) fn rect_space(&self, b: BoxId) -> Space {
        if b == NO_BOX || b as usize >= self.tree.boxes.len() {
            return Space::Plain(0.0, 0.0);
        }
        self.layout_space(b, false).unwrap_or_else(|| self.box_space(b))
    }

    /// The space of the inline content of `root` (where its line fragments were recorded).
    pub(crate) fn content_space(&self, root: BoxId) -> Space {
        if let Some(s) = self.layout_space(root, true) {
            return s;
        }
        self.record_content_space(root)
    }

    /// `content_space` as the painter's record has it.
    pub(crate) fn record_content_space(&self, root: BoxId) -> Space {
        let rb = &self.tree.boxes[root as usize];
        let frag = self.tree.fragments.get(rb.r0 as usize..rb.r1 as usize).and_then(|fs| fs.iter().find(|f| f.kind != FragKind::Atomic));
        if let Some(f) = frag {
            self.hits_ready();
            let found = self.hits.borrow().box_space(f.box_id);
            if let Some((env, fixed, _, _)) = found {
                let (dx, dy) = self.folded_shift(root);
                return Space::Hit((env, fixed), dx, dy);
            }
        }
        self.layout_space(root, true).unwrap_or_else(|| self.plain_space(root, true))
    }

    /// The space box `b` itself was painted in (its background, not its scrolled content; an
    /// inline box: where its line fragments are).
    pub(crate) fn box_space(&self, b: BoxId) -> Space {
        if b == NO_BOX || b as usize >= self.tree.boxes.len() {
            return Space::Plain(0.0, 0.0);
        }
        self.hits_ready();
        let found = self.hits.borrow().box_space(b);
        // (no entry of its own, e.g. an inline element whose text is in its text boxes)
        let Some((env, fixed, _, _)) = found else { return self.layout_space(b, false).unwrap_or_else(|| self.plain_space(b, false)) };
        let inline = matches!(self.tree.boxes[b as usize].kind, BoxKind::Inline | BoxKind::Text | BoxKind::Break);
        let (dx, dy) = self.folded_shift(if inline { self.ifc_root_of(b) } else { b });
        Space::Hit((env, fixed), dx, dy)
    }

    /// A point in `sp` (layout coordinates) where it is painted (document coordinates).
    pub(crate) fn to_doc(&self, sp: Space, x: f32, y: f32) -> (f32, f32) {
        match sp {
            Space::Hit(s, dx, dy) => self.hits.borrow().space_to_doc(s, self.scroll, x + dx, y + dy),
            Space::Plain(dx, dy) => (x + dx, y + dy),
        }
    }

    /// A document point in `sp` (`None` if a transform there cannot be undone).
    fn from_doc(&self, sp: Space, px: f32, py: f32) -> Option<(f32, f32)> {
        match sp {
            Space::Hit(s, dx, dy) => self.hits.borrow().doc_to_space(s, self.scroll, px, py, false).map(|(x, y)| (x - dx, y - dy)),
            Space::Plain(dx, dy) => Some((px - dx, py - dy)),
        }
    }

    /// The document bounding box `[x, y, w, h]` of a layout rectangle in `sp`.
    pub(crate) fn rect_to_doc(&self, sp: Space, x: f32, y: f32, w: f32, h: f32) -> [f32; 4] {
        let c = [self.to_doc(sp, x, y), self.to_doc(sp, x + w, y), self.to_doc(sp, x, y + h), self.to_doc(sp, x + w, y + h)];
        let (mut x0, mut y0, mut x1, mut y1) = (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
        for (cx, cy) in c {
            x0 = x0.min(cx);
            y0 = y0.min(cy);
            x1 = x1.max(cx);
            y1 = y1.max(cy);
        }
        [x0, y0, x1 - x0, y1 - y0]
    }

    /// The nearest box at or above `b` that lays out inline content.
    pub(crate) fn ifc_root_of(&self, mut b: BoxId) -> BoxId {
        while b != NO_BOX {
            let bx = &self.tree.boxes[b as usize];
            if bx.flags & F_IFC != 0 {
                return b;
            }
            b = bx.parent;
        }
        NO_BOX
    }

    /// Below block `b`, the box with inline content nearest to height `py` (layout
    /// coordinates of `b`'s space; a scrolled container's children are shifted by its scroll).
    fn ifc_below(&self, mut b: BoxId, mut py: f32) -> BoxId {
        let (_, mut by) = self.tree.abs_pos(b);
        for _ in 0..10_000 {
            let bx = &self.tree.boxes[b as usize];
            if bx.flags & F_IFC != 0 {
                return b;
            }
            if let Some(&(_, sy, _)) = self.tree.inner_scroll.get(&b) {
                // (only what the container shows: a point beside it reaches its nearest edge)
                py = py.clamp(by, by + bx.h) + sy;
            }
            let mut pick = NO_BOX;
            let mut pick_y = by;
            for c in self.tree.children(b) {
                let cb = &self.tree.boxes[c as usize];
                let cy = by + cb.y;
                if pick == NO_BOX || cy <= py {
                    pick = c;
                    pick_y = cy;
                }
                if cy + cb.h > py && cy <= py {
                    break;
                }
            }
            if pick == NO_BOX {
                return NO_BOX;
            }
            b = pick;
            by = pick_y;
        }
        NO_BOX
    }

    /// The boundary point nearest to `(lx, ly)` (layout coordinates of the space of `root`'s
    /// inline content) among its lines.
    pub(crate) fn point_in_ifc(&self, root: BoxId, lx: f32, ly: f32) -> Option<Point> {
        let tree = &self.tree;
        let rb = &tree.boxes[root as usize];
        let (rx, ry) = tree.abs_pos(root);
        let (lx, ly) = (lx - rx, ly - ry);
        let mut best: Option<(f32, usize)> = None;
        for fi in rb.r0 as usize..rb.r1 as usize {
            let f = &tree.fragments[fi];
            let ok = match f.kind {
                FragKind::Text => tree.glyph_src.get(f.g0 as usize).is_some_and(|&s| s != NO_SRC),
                FragKind::Atomic => true,
                FragKind::InlineBox => false,
            };
            if !ok {
                continue;
            }
            let dist = |v: f32, lo: f32, len: f32| if v < lo { lo - v } else if v > lo + len { v - lo - len } else { 0.0 };
            let score = dist(ly, f.y, f.h) * 10_000.0 + dist(lx, f.x, f.w);
            if best.is_none_or(|(s, _)| score < s) {
                best = Some((score, fi));
            }
        }
        let f = tree.fragments[best?.1];
        let node = tree.boxes[f.box_id as usize].node;
        if f.kind == FragKind::Atomic {
            let parent = self.doc.parent(node);
            if parent == NO_NODE {
                return None;
            }
            let i = self.doc.index_of(node);
            return Some(Point::new(parent, if lx < f.x + f.w / 2.0 { i } else { i + 1 }));
        }
        let text = self.doc.text(node)?;
        let (mut x, mut best_g, mut best_d) = (f.x, f.g0, f32::INFINITY);
        for g in f.g0..=f.g1 {
            let d = (x - lx).abs();
            if d < best_d {
                best_d = d;
                best_g = g;
            }
            if g < f.g1 {
                x += tree.glyphs[g as usize].adv;
            }
        }
        let src = |g: u32| tree.glyph_src.get(g as usize).copied().unwrap_or(NO_SRC);
        let byte = if best_g < f.g1 {
            src(best_g)
        } else {
            let s = src(f.g1 - 1);
            if s == NO_SRC { s } else { tb::next_cluster(text, (s as usize).min(text.len())) as u32 }
        };
        if byte == NO_SRC {
            return None;
        }
        let byte = tb::snap_cluster(text, (byte as usize).min(text.len()));
        Some(Point::new(node, tb::to_utf16(text, byte) as u32))
    }

    /// The boundary point nearest to a point of the viewport: in the inline content under it,
    /// taken into that content's space (so the line and character painted there).
    pub(crate) fn point_at(&self, x: f32, y: f32) -> Option<Point> {
        if !self.laid_out || self.tree.root == NO_BOX {
            return None;
        }
        let (px, py) = (x + self.scroll.0, y + self.scroll.1);
        let hit = match self.hit(x, y) {
            NO_BOX => self.tree.root,
            b => b,
        };
        let mut root = self.ifc_root_of(hit);
        if root == NO_BOX {
            let (_, ly) = self.from_doc(self.box_space(hit), px, py)?;
            root = self.ifc_below(hit, ly);
        }
        if root == NO_BOX {
            return None;
        }
        let (lx, ly) = self.from_doc(self.content_space(root), px, py)?;
        self.point_in_ifc(root, lx, ly)
    }

    /// Where a caret at `p` is in layout coordinates of its inline content's space:
    /// (x, top, height), and the box whose inline content holds it.
    pub(crate) fn caret_local(&self, p: Point) -> Option<(f32, f32, f32, BoxId)> {
        let text = self.doc.text(p.node)?;
        let byte = tb::from_utf16(text, p.off as usize) as u32;
        let tbox = self.tree.box_for_node(p.node);
        let root = self.ifc_root_of(tbox);
        if root == NO_BOX {
            return None;
        }
        let (rx, ry) = self.tree.abs_pos(root);
        let rb = &self.tree.boxes[root as usize];
        let mut found = None;
        for fi in rb.r0 as usize..rb.r1 as usize {
            let f = &self.tree.fragments[fi];
            if f.box_id != tbox || f.kind != FragKind::Text {
                continue;
            }
            let mut x = f.x;
            for g in f.g0..f.g1 {
                let s = self.tree.glyph_src.get(g as usize).copied().unwrap_or(NO_SRC);
                if s != NO_SRC && s >= byte {
                    return Some((rx + x, ry + f.y, f.h, root));
                }
                x += self.tree.glyphs[g as usize].adv;
            }
            found = Some((rx + x, ry + f.y, f.h, root));
        }
        found
    }

    /// The caret at `p` as painted: its document bounding box `[x, y, w, h]` and the box
    /// whose inline content holds it.
    pub(crate) fn caret_rect(&self, p: Point) -> Option<([f32; 4], BoxId)> {
        let (x, y, h, root) = self.caret_local(p)?;
        Some((self.rect_to_doc(self.content_space(root), x, y, 0.0, h), root))
    }

    /// A drag that goes past an edge of the scroll container the selection started in scrolls
    /// that container along (at most `edge` px per pointer move). Returns true if it moved.
    pub(crate) fn drag_scroll_inner(&mut self, x: f32, y: f32, edge: f32) -> bool {
        let anchor = self.sel.drag_unit.0;
        if anchor.node == NO_NODE || !self.laid_out {
            return false;
        }
        let b = self.tree.box_for_node(anchor.node);
        let (node, c) = self.container_of(b);
        if c == NO_BOX {
            return false;
        }
        let ((px, py, pw, ph), _) = self.inner_port(c);
        let [vx, vy, vw, vh] = self.rect_to_doc(self.box_space(c), px, py, pw, ph);
        let (dx, dy) = (x + self.scroll.0, y + self.scroll.1);
        let past = |p: f32, lo: f32, len: f32| if p < lo { (p - lo).max(-edge) } else if p > lo + len { (p - lo - len).min(edge) } else { 0.0 };
        let (mx, my) = (past(dx, vx, vw), past(dy, vy, vh));
        if mx == 0.0 && my == 0.0 {
            return false;
        }
        let (cx, cy) = self.inner_pos(node);
        self.set_inner(node, c, cx + mx, cy + my)
    }

    /// Where a caret at `p` is drawn, in document coordinates: (x, top, height), and the box
    /// whose inline content holds it.
    pub(crate) fn caret_at(&self, p: Point) -> Option<(f32, f32, f32, BoxId)> {
        let ([x, y, w, h], root) = self.caret_rect(p)?;
        Some((x + w / 2.0, y, h, root))
    }
}
