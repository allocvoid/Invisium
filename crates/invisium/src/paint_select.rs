//! The document's selection as it is painted: a highlight behind the selected part of each
//! piece of text (in the inline phase of the box that holds the text, right before its
//! glyphs), and a tint over pictures that lie inside the selection.

use super::Painter;
use crate::atom::a;
use crate::draw::{Rect, Rgba};
use crate::layout::{BoxId, BoxKind, Fragment, NO_SRC};
use crate::style::UserSelect;

/// Behind selected text (the colour text fields use too).
const HIGHLIGHT: Rgba = Rgba { r: 0x33, g: 0x8f, b: 0xff, a: 0x66 };
/// Over a selected picture.
const TINT: Rgba = Rgba { r: 0x33, g: 0x8f, b: 0xff, a: 0x55 };
/// Behind every find-in-page match, and behind the current one.
const FIND_MATCH: Rgba = Rgba { r: 0xff, g: 0xe2, b: 0x3a, a: 0xb0 };
const FIND_CURRENT: Rgba = Rgba { r: 0xff, g: 0x8c, b: 0x00, a: 0xe0 };

#[cfg(test)]
thread_local! {
    static FIND_WORK: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The find highlights' work counter (glyphs looked at, ranges tested): tests prove the
/// painting cost by counting it. Outside `cfg(test)` it compiles away.
#[inline(always)]
fn find_work(_n: usize) {
    #[cfg(test)]
    FIND_WORK.with(|w| w.set(w.get() + _n as u64));
}

/// The find highlights' work counted on this thread so far.
#[cfg(test)]
pub(crate) fn find_work_done() -> u64 {
    FIND_WORK.with(|w| w.get())
}

impl Painter<'_> {
    /// The highlight behind the selected glyphs of a text fragment of `text_box` (at the IFC
    /// root's position `(x, y)`).
    pub(super) fn sel_text(&mut self, text_box: BoxId, f: &Fragment, x: f32, y: f32) {
        let Some(sel) = self.sel else { return };
        let b = &self.tree.boxes[text_box as usize];
        if self.styles.style(b.style).user_select == UserSelect::None {
            return;
        }
        let Some((lo, hi)) = sel.text_bytes(b.node) else { return };
        let (mut gx, mut x0, mut x1) = (f.x, None, f.x);
        for g in f.g0..f.g1 {
            let adv = self.glyphs.get(g as usize).map_or(0.0, |g| g.adv);
            let src = self.tree.glyph_src.get(g as usize).copied().unwrap_or(NO_SRC);
            if src != NO_SRC && (src as usize) >= lo && (src as usize) < hi {
                x0.get_or_insert(gx);
                x1 = gx + adv;
            }
            gx += adv;
        }
        if let Some(x0) = x0 {
            self.list.rect(Rect::new(x + x0, y + f.y, x1 - x0, f.h), HIGHLIGHT);
        }
    }

    /// Find-in-page highlights behind the matched glyphs of a text fragment of `text_box`:
    /// soft for every match, strong for the current one.
    ///
    /// The node's ranges are sorted and disjoint: the fragment's source span (smallest and
    /// largest glyph source in one pass; right-to-left text need not rise) picks the ranges
    /// that can touch it by binary search, and one more pass over the glyphs walks those with
    /// a cursor (searching anew only where the source goes backwards). The work is about
    /// (glyphs + matches) per paint, never their product.
    pub(super) fn find_text(&mut self, text_box: BoxId, f: &Fragment, x: f32, y: f32) {
        let Some(find) = self.find else { return };
        let node = self.tree.boxes[text_box as usize].node;
        let Some(ranges) = find.by_node.get(&node) else { return };
        let tree = self.tree;
        let src_of = |g: u32| tree.glyph_src.get(g as usize).copied().unwrap_or(NO_SRC);
        let (mut smin, mut smax) = (u32::MAX, 0u32);
        for g in f.g0..f.g1 {
            let s = src_of(g);
            if s != NO_SRC {
                smin = smin.min(s);
                smax = smax.max(s);
            }
        }
        find_work(f.g1.saturating_sub(f.g0) as usize);
        if smin > smax {
            return;
        }
        // the ranges that end after the smallest source and start at or before the largest
        let a = ranges.partition_point(|r| {
            find_work(1);
            r[1] <= smin
        });
        let b = ranges.partition_point(|r| {
            find_work(1);
            r[0] <= smax
        });
        if a >= b {
            return;
        }
        let near = &ranges[a..b];
        let (current, fy, fh) = (find.current, f.y, f.h);
        let draw = |run: Option<(usize, f32, f32)>, list: &mut crate::draw::DrawList| {
            if let Some((i, x0, x1)) = run {
                let c = if near[i][2] == current { FIND_CURRENT } else { FIND_MATCH };
                list.rect(Rect::new(x + x0, y + fy, x1 - x0, fh), c);
            }
        };
        // the match being drawn: (index in `near`, from its first glyph to its last)
        let mut run: Option<(usize, f32, f32)> = None;
        let (mut gx, mut k) = (f.x, 0usize);
        for g in f.g0..f.g1 {
            let adv = self.glyphs.get(g as usize).map_or(0.0, |g| g.adv);
            let s = src_of(g);
            if s != NO_SRC {
                find_work(1);
                if k > 0 && s < near[k - 1][1] {
                    // the source went back (right-to-left): its range anew
                    k = near.partition_point(|r| {
                        find_work(1);
                        r[1] <= s
                    });
                }
                while k < near.len() && near[k][1] <= s {
                    find_work(1);
                    k += 1;
                }
                if k < near.len() && near[k][0] <= s {
                    match run.as_mut() {
                        Some(r) if r.0 == k => r.2 = gx + adv,
                        _ => {
                            draw(run.take(), &mut self.list);
                            run = Some((k, gx, gx + adv));
                        }
                    }
                }
            }
            gx += adv;
        }
        draw(run, &mut self.list);
    }

    /// A tint over a picture laid out inline (painted at `(x, y)` + its own position) when
    /// the selection holds all of it.
    pub(super) fn sel_tint(&mut self, id: BoxId, x: f32, y: f32) {
        let Some(sel) = self.sel else { return };
        let b = &self.tree.boxes[id as usize];
        if b.kind != BoxKind::Replaced || !matches!(self.doc.tag(b.node), a::IMG | a::SVG | a::CANVAS | a::VIDEO) {
            return;
        }
        if sel.covers(b.node) {
            self.list.rect(Rect::new(x + b.x, y + b.y, b.w, b.h), TINT);
        }
    }
}
