//! Check of partial layouts (`INVIS_LAYOUT_CHECK=1`, or `relayout::set_check` in tests): the
//! tree a partial layout made is compared with a full layout of the same document, styles and
//! viewport, box by box (`reuse_check::first_difference`: every box, every fragment, glyphs,
//! generated text, scroll sizes, sticky boxes), plus the static positions of out-of-flow boxes.
//! The glyph arrays of the two differ in order (a partial layout copies reused glyphs first), so
//! both are put in one canonical order before comparing: marker glyphs, then every fragment's
//! glyphs, in box order.

use super::reuse_check::{copy_store, first_difference, CheckInput};
use super::*;

/// A copy of `t` with its glyphs in canonical order.
fn canonical(t: &LayoutTree) -> LayoutTree {
    let mut c = LayoutTree {
        boxes: t.boxes.clone(),
        fragments: t.fragments.clone(),
        glyphs: Vec::new(),
        glyph_base: 0,
        glyph_src: Vec::new(),
        gen_text: t.gen_text.clone(),
        root: t.root,
        width: t.width,
        height: t.height,
        sticky: t.sticky.clone(),
        scroll_sizes: t.scroll_sizes.clone(),
        user_scroll: t.user_scroll,
        inner_scroll: t.inner_scroll.clone(),
        statics: t.statics.clone(),
    };
    let base = (t.glyph_base as usize).min(t.glyphs.len());
    let copy = |c: &mut LayoutTree, g0: u32, g1: u32| -> (u32, u32) {
        let (a, b) = ((g0 as usize).min(base), (g1 as usize).min(base));
        let start = c.glyphs.len() as u32;
        if b > a {
            c.glyphs.extend_from_slice(&t.glyphs[a..b]);
            c.glyph_src.extend((a..b).map(|i| t.glyph_src.get(i).copied().unwrap_or(NO_SRC)));
        }
        (start, c.glyphs.len() as u32)
    };
    for i in 0..c.boxes.len() {
        let (kind, flags, r0, r1) = {
            let b = &c.boxes[i];
            (b.kind, b.flags, b.r0, b.r1)
        };
        if kind == BoxKind::Marker {
            let (a, b) = copy(&mut c, r0, r1);
            c.boxes[i].r0 = a;
            c.boxes[i].r1 = b;
        } else if flags & F_IFC != 0 {
            for f in r0 as usize..(r1 as usize).min(c.fragments.len()) {
                let (g0, g1) = (c.fragments[f].g0, c.fragments[f].g1);
                if g1 > g0 {
                    let (a, b) = copy(&mut c, g0, g1);
                    c.fragments[f].g0 = a;
                    c.fragments[f].g1 = b;
                }
            }
        }
    }
    c.glyph_base = c.glyphs.len() as u32;
    c
}

/// Lay the document out from scratch and panic unless it gives `partial`.
pub(crate) fn check_partial_layout(partial: &LayoutTree, styles: &StyleStore, input: CheckInput) {
    compare(partial, styles, input, "the partial layout differs from a full layout");
}

/// A layout was asked for and found nothing to do (no style pass, or one that changed nothing
/// layout reads, and nothing else recorded): panic unless the tree is what a full layout gives
/// now. (Catches a change that should have been laid out and was not recorded.)
pub(crate) fn check_unchanged_layout(tree: &LayoutTree, styles: &StyleStore, input: CheckInput) {
    compare(tree, styles, input, "a layout found nothing to do, but the tree differs from a full layout");
}

fn compare(partial: &LayoutTree, styles: &StyleStore, input: CheckInput, what: &str) {
    let mut fresh_styles = copy_store(styles);
    let mut fresh = layout_document(LayoutInput {
        doc: input.doc,
        styles: &mut fresh_styles,
        fonts: input.fonts,
        viewport_w: input.viewport.0,
        viewport_h: input.viewport.1,
        image_sizes: input.image_sizes,
    });
    fresh.inner_scroll = partial.inner_scroll.clone();
    fresh.place_sticky(&fresh_styles, input.scroll, input.viewport);
    let (p, f) = (canonical(partial), canonical(&fresh));
    if let Some(d) = first_difference(&p, styles, &f, &fresh_styles, input.doc) {
        panic!("partial layout (INVIS_LAYOUT_CHECK): {what}: {d}");
    }
    let same_statics = p.statics.len() == f.statics.len()
        && p.statics.iter().zip(&f.statics).all(|(a, b)| a.0 == b.0 && a.1.to_bits() == b.1.to_bits() && a.2.to_bits() == b.2.to_bits());
    if !same_statics {
        panic!("partial layout (INVIS_LAYOUT_CHECK): {what}: static positions of out-of-flow boxes differ: {:?} / {:?}", p.statics, f.statics);
    }
}
