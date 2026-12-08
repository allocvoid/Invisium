//! `text-overflow: ellipsis`, drawn where the line is painted (layout is not touched): a block
//! with `overflow` other than visible, `white-space: nowrap` (or `pre`) and the property set
//! shows "…" where its text is cut at the content edge. Only whole glyphs are kept; when the
//! overflowing run starts too near the edge for the dots, the runs before it are shortened
//! (an image or inline-block that crosses the edge is hidden and the dots take its place).
//!
//! The dots show only while the box is not scrolled sideways (scrolled, its text is drawn in
//! full: that is what the user scrolled to see). The engine has no `direction` property:
//! text always starts at the left edge, so the cut is always at the right end.

use super::Painter;
use crate::layout::{BoxId, FragKind, NO_BOX};
use crate::style::{Overflow, WhiteSpace};
use std::collections::HashMap;

/// The dots, as one character.
const ELLIPSIS: &str = "\u{2026}";

/// What the painter does with one fragment of a block that has an ellipsis.
pub(super) enum Plan {
    /// Not drawn (past the dots).
    Hide,
    /// Draw only the glyphs before `g1` (`w` wide) and the dots after them.
    Cut { g1: u32, w: f32 },
    /// Not drawn; the dots are drawn where it starts.
    Dots,
}

impl Painter<'_> {
    /// The right edge of the content box (absolute) of the block `id` painted at `x`, when it
    /// shows an ellipsis for cut text.
    pub(super) fn ellipsis_limit(&self, id: BoxId, x: f32) -> Option<f32> {
        let b = &self.tree.boxes[id as usize];
        let st = self.styles.style(b.style);
        let clips = st.overflow_x != Overflow::Visible;
        let one_line = matches!(st.white_space, WhiteSpace::Nowrap | WhiteSpace::Pre);
        if !(st.text_overflow_ellipsis && clips && one_line) || b.first_child == NO_BOX {
            return None;
        }
        // scrolled sideways: the text it was scrolled to is drawn in full
        if self.tree.inner_scroll.get(&id).is_some_and(|s| s.0 != 0.0) {
            return None;
        }
        Some(x + b.w - st.border_width[1] - b.pad[1])
    }

    /// Plan the cut of every line of block `id` (painted at `x`) that runs past `limit`.
    pub(super) fn ellipsis_plan(&mut self, id: BoxId, x: f32, limit: f32) -> HashMap<usize, Plan> {
        let tree = self.tree;
        let styles = self.styles;
        let b = &tree.boxes[id as usize];
        let lim = limit - x;
        let mut plan = HashMap::new();
        // lines: fragments sharing a baseline, in order
        let mut lines: Vec<(i32, Vec<usize>)> = Vec::new();
        for fi in b.r0 as usize..b.r1 as usize {
            let f = &tree.fragments[fi];
            if f.kind == FragKind::InlineBox {
                continue;
            }
            let key = (f.baseline * 2.0).round() as i32;
            match lines.iter_mut().find(|l| l.0 == key) {
                Some(l) => l.1.push(fi),
                None => lines.push((key, vec![fi])),
            }
        }
        for (_, idxs) in lines {
            let Some(pos) = idxs.iter().position(|&i| tree.fragments[i].x + tree.fragments[i].w > lim + 0.01) else { continue };
            let fk = tree.fragments[idxs[pos]];
            let dots_st = if fk.kind == FragKind::Text { styles.style(tree.boxes[fk.box_id as usize].style) } else { styles.style(b.style) };
            let dots = self.text_width(ELLIPSIS, dots_st);
            for &i in &idxs[pos..] {
                plan.insert(i, Plan::Hide);
            }
            if fk.kind == FragKind::Text {
                let (g1, w) = self.keep_glyphs(fk.g0, fk.g1, lim - fk.x - dots);
                if lim - fk.x - dots >= 0.0 {
                    plan.insert(idxs[pos], Plan::Cut { g1, w });
                    continue;
                }
            }
            // the dots go before the fragment: shorten what is before it until they fit
            let mut at = fk.x;
            let mut first_hidden = pos;
            let mut anchored = false;
            for m in (0..pos).rev() {
                let i = idxs[m];
                let f = tree.fragments[i];
                if at + dots <= lim + 0.01 {
                    if f.kind == FragKind::Text {
                        plan.insert(i, Plan::Cut { g1: f.g1, w: f.w });
                        anchored = true;
                    }
                    break;
                }
                match f.kind {
                    FragKind::Text => {
                        let (g1, w) = self.keep_glyphs(f.g0, f.g1, lim - f.x - dots);
                        if lim - f.x - dots >= 0.0 && g1 > f.g0 {
                            plan.insert(i, Plan::Cut { g1, w });
                            anchored = true;
                            break;
                        }
                        plan.insert(i, Plan::Hide);
                    }
                    _ => {
                        plan.insert(i, Plan::Hide);
                    }
                }
                at = f.x;
                first_hidden = m;
            }
            if !anchored {
                plan.insert(idxs[first_hidden], Plan::Dots);
            }
        }
        plan
    }

    /// The glyphs of `g0..g1` that fit in `room` (whole glyphs): (end, width).
    fn keep_glyphs(&self, g0: u32, g1: u32, room: f32) -> (u32, f32) {
        let mut kept = g0;
        let mut w = 0.0;
        for g in g0..g1 {
            let adv = self.glyphs[g as usize].adv;
            if w + adv > room + 0.01 {
                break;
            }
            w += adv;
            kept = g + 1;
        }
        (kept, w)
    }
}
