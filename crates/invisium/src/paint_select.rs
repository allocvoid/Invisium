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
