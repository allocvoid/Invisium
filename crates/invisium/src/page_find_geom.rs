//! Where matches are on screen, and bringing the current one into view.
//!
//! Rectangles come out through the same spaces the selection's rectangles use
//! (`page_select_geom.rs`: inner scrolling, transforms, fixed boxes); bringing a match into
//! view walks the scroll containers around it as `scrollIntoView` does
//! (`page_scroll_into.rs`), with a line of text instead of an element's box.

use super::super::Page;
use super::{glyph_in, text_box, text_frags};
use crate::layout::{BoxId, F_FIXED, NO_BOX};

/// Where a scrollport at `cur` (length `port`) goes so that `[at, at + len)` shows: where it
/// is when it shows already, else with the match in the middle.
fn reveal(at: f32, len: f32, port: f32, cur: f32) -> f32 {
    if at >= cur && at + len <= cur + port {
        cur
    } else {
        at + len / 2.0 - port / 2.0
    }
}

/// The bounding box of rectangles `[x, y, w, h]`.
fn union(rs: impl Iterator<Item = [f32; 4]>) -> Option<[f32; 4]> {
    let mut out: Option<[f32; 4]> = None;
    for [x, y, w, h] in rs {
        out = Some(match out {
            None => [x, y, w, h],
            Some([ox, oy, ow, oh]) => {
                let (x0, y0) = (ox.min(x), oy.min(y));
                [x0, y0, (ox + ow).max(x + w) - x0, (oy + oh).max(y + h) - y0]
            }
        });
    }
    out
}

impl Page {
    /// The lines match `m` covers, in layout coordinates: (its text box, the box laying the
    /// line out, `[x, y, w, h]`).
    fn find_lines(&self, m: usize) -> Vec<(BoxId, BoxId, [f32; 4])> {
        let f = &self.find;
        let mut out = Vec::new();
        let (Some(&a), Some(&b)) = (f.starts.get(m), f.starts.get(m + 1)) else { return out };
        if !self.laid_out {
            return out;
        }
        let tree = &self.tree;
        for &(node, lo, hi) in f.pieces.get(a as usize..b as usize).unwrap_or(&[]) {
            let (tb, root) = text_box(self, node);
            if root == NO_BOX {
                continue;
            }
            let (rx, ry) = tree.abs_pos(root);
            for fr in text_frags(tree, root, node) {
                let (mut x, mut x0, mut x1) = (fr.x, None, fr.x);
                for g in fr.g0..fr.g1 {
                    let adv = tree.glyphs.get(g as usize).map_or(0.0, |g| g.adv);
                    if glyph_in(tree, g, lo, hi) {
                        x0.get_or_insert(x);
                        x1 = x + adv;
                    }
                    x += adv;
                }
                if let Some(x0) = x0 {
                    out.push((tb, root, [rx + x0, ry + fr.y, x1 - x0, fr.h]));
                }
            }
        }
        out
    }

    /// The rectangles of match `m` as painted, in viewport coordinates.
    pub fn find_match_rects(&self, m: usize) -> Vec<[f32; 4]> {
        let (sx, sy) = self.scroll;
        self.find_lines(m)
            .into_iter()
            .map(|(_, root, [x, y, w, h])| {
                let [dx, dy, dw, dh] = self.rect_to_doc(self.content_space(root), x, y, w, h);
                [dx - sx, dy - sy, dw, dh]
            })
            .collect()
    }

    /// The bounding box of match `m` as painted (viewport coordinates).
    pub(crate) fn find_match_rect(&self, m: usize) -> Option<[f32; 4]> {
        union(self.find_match_rects(m).into_iter())
    }

    /// The current match's rectangles (viewport coordinates).
    pub fn find_current_rects(&self) -> Vec<[f32; 4]> {
        self.find.current.map_or_else(Vec::new, |c| self.find_match_rects(c))
    }

    /// Bring the current match into view: each scroll container around it, innermost first,
    /// then the viewport. What shows already does not move.
    pub(crate) fn find_show(&mut self) {
        let Some(c) = self.find.current else { return };
        let lines = self.find_lines(c);
        let Some(&(tb, _, _)) = lines.first() else { return };
        // (the lines of one match, in one block: one rectangle around them)
        let Some([mut x, mut y, w, h]) = union(lines.iter().filter(|l| l.0 == tb).map(|l| l.2)) else { return };
        let mut fixed = false;
        let mut b = tb;
        while b != NO_BOX {
            let bx = &self.tree.boxes[b as usize];
            fixed |= bx.flags & F_FIXED != 0;
            b = bx.parent;
        }
        let mut c = self.scroll_parent(tb);
        let mut guard = 0usize;
        while c != NO_BOX && guard <= self.tree.boxes.len() {
            guard += 1;
            let node = self.scroller_node(c);
            if node != crate::dom::NO_NODE {
                let ((px, py, cw, ch), (mx, my)) = self.inner_port(c);
                let (sx, sy) = self.inner_goal(node);
                let tx = reveal(x - px, w, cw, sx).clamp(0.0, mx);
                let ty = reveal(y - py, h, ch, sy).clamp(0.0, my);
                if (tx - sx).abs() >= 0.5 || (ty - sy).abs() >= 0.5 {
                    self.script_scroll(node, c, tx, ty, 1);
                }
                x -= tx;
                y -= ty;
            }
            c = self.scroll_parent(c);
        }
        if fixed {
            return;
        }
        let (vw, vh) = self.viewport;
        let (mx, my) = self.max_scroll();
        let to = (reveal(x, w, vw, self.scroll.0).clamp(0.0, mx), reveal(y, h, vh, self.scroll.1).clamp(0.0, my));
        if to != self.scroll {
            self.set_scroll(to.0, to.1);
            self.dirty_paint = true;
        }
    }
}
