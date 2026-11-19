//! `INVIS_LAYOUT_CHECK=1`: a kept layout tree (`reuse.rs`) is compared with a fresh full layout
//! of the same document and styles, and any difference panics with the first box that differs.
//!
//! Compared: every box (kind, flags, node, the style it points at by value, tree links,
//! position, size, used margins and padding, baseline, fragment range, `aux`), every fragment,
//! the glyphs layout made (not the ones the painter appends) and their sources, generated text,
//! the root, the document's and every clipping box's scrollable size, the viewport's user
//! scrolling, and the sticky list with sticky boxes placed for the same scroll positions. Not
//! compared: the intrinsic-size caches inside boxes (private to one layout run) and
//! `inner_scroll` (the page's own state; the fresh tree gets the kept one's to place sticky
//! boxes).

use super::*;
use crate::text::LGlyph;

pub(crate) struct CheckInput<'a> {
    pub doc: &'a Document,
    pub fonts: &'a mut FontSystem,
    pub viewport: (f32, f32),
    pub image_sizes: &'a HashMap<NodeId, (f32, f32)>,
    pub scroll: (f32, f32),
}

/// A copy of a store that shares its styles (layout pushes anonymous styles into its copy).
pub(crate) fn copy_store(s: &StyleStore) -> StyleStore {
    StyleStore {
        styles: s.styles.clone(),
        of_node: s.of_node.clone(),
        before: s.before.clone(),
        after: s.after.clone(),
        backdrop: s.backdrop.clone(),
        base: s.base.clone(),
        root_font_size: s.root_font_size,
        vw: s.vw,
        vh: s.vh,
        slotting: s.slotting.clone(),
        registered: s.registered.clone(),
    }
}

fn same_f(a: f32, b: f32) -> bool {
    a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan())
}

fn same_fs(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same_f(*x, *y))
}

fn style_text(s: &StyleStore, id: StyleId) -> String {
    s.styles.get(id as usize).map_or_else(|| "(no style)".to_string(), |st| format!("{:?}", st))
}

fn same_style(ks: &StyleStore, a: StyleId, fs: &StyleStore, b: StyleId) -> bool {
    match (ks.styles.get(a as usize), fs.styles.get(b as usize)) {
        (Some(x), Some(y)) => Rc::ptr_eq(x, y) || format!("{:?}", x) == format!("{:?}", y),
        _ => false,
    }
}

fn same_glyph(a: &LGlyph, b: &LGlyph) -> bool {
    a.face == b.face && a.id == b.id && same_f(a.adv, b.adv)
}

/// Lay the document out from scratch and panic unless it gives `kept`.
pub(crate) fn check_kept(kept: &LayoutTree, styles: &StyleStore, input: CheckInput) {
    let mut fresh_styles = copy_store(styles);
    let mut fresh = layout_document(LayoutInput {
        doc: input.doc,
        styles: &mut fresh_styles,
        fonts: input.fonts,
        viewport_w: input.viewport.0,
        viewport_h: input.viewport.1,
        image_sizes: input.image_sizes,
    });
    fresh.inner_scroll = kept.inner_scroll.clone();
    fresh.place_sticky(&fresh_styles, input.scroll, input.viewport);
    if let Some(d) = first_difference(kept, styles, &fresh, &fresh_styles, input.doc) {
        panic!("layout reuse (INVIS_LAYOUT_CHECK): the kept layout differs from a full layout: {d}");
    }
}

fn describe(doc: &Document, t: &LayoutTree, id: BoxId) -> String {
    let b = &t.boxes[id as usize];
    let node = if doc.is_valid(b.node) { doc.tag(b.node).as_str() } else { "?" };
    format!("box {id} ({:?}, node {} <{}>, flags {:#x})", b.kind, b.node, node, b.flags)
}

/// The first difference between a kept tree and a fresh one, described (None if equal).
pub(crate) fn first_difference(kept: &LayoutTree, ks: &StyleStore, fresh: &LayoutTree, fs: &StyleStore, doc: &Document) -> Option<String> {
    if kept.boxes.len() != fresh.boxes.len() || kept.root != fresh.root {
        return Some(format!("{} boxes (root {}) kept, {} (root {}) fresh", kept.boxes.len(), kept.root, fresh.boxes.len(), fresh.root));
    }
    for (i, (k, f)) in kept.boxes.iter().zip(&fresh.boxes).enumerate() {
        let what = if (k.kind, k.flags, k.node) != (f.kind, f.flags, f.node) {
            "kind, flags or node"
        } else if (k.parent, k.first_child, k.last_child, k.next) != (f.parent, f.first_child, f.last_child, f.next) {
            "tree links"
        } else if !same_fs(&[k.x, k.y, k.w, k.h, k.baseline], &[f.x, f.y, f.w, f.h, f.baseline]) {
            "position, size or baseline"
        } else if !same_fs(&k.margin, &f.margin) || !same_fs(&k.pad, &f.pad) {
            "used margin or padding"
        } else if (k.r0, k.r1, k.aux) != (f.r0, f.r1, f.aux) {
            "fragment range or aux"
        } else if !same_style(ks, k.style, fs, f.style) {
            let (x, y) = (style_text(ks, k.style), style_text(fs, f.style));
            let diff: Vec<String> = x.split(", ").zip(y.split(", ")).filter(|(p, q)| p != q).map(|(p, q)| format!("{p} / {q}")).take(6).collect();
            return Some(format!("{}: style (kept / fresh) {:?}", describe(doc, kept, i as BoxId), diff));
        } else {
            continue;
        };
        return Some(format!("{}: {what}: kept {:?} / fresh {:?}", describe(doc, kept, i as BoxId), k, f));
    }
    if kept.fragments.len() != fresh.fragments.len() {
        return Some(format!("{} fragments kept, {} fresh", kept.fragments.len(), fresh.fragments.len()));
    }
    for (i, (k, f)) in kept.fragments.iter().zip(&fresh.fragments).enumerate() {
        if (k.kind, k.box_id, k.g0, k.g1) != (f.kind, f.box_id, f.g0, f.g1) || !same_fs(&[k.x, k.y, k.w, k.h, k.baseline], &[f.x, f.y, f.w, f.h, f.baseline]) {
            return Some(format!("fragment {i}: kept {k:?} / fresh {f:?}"));
        }
    }
    let (kg, fg) = (&kept.glyphs[..(kept.glyph_base as usize).min(kept.glyphs.len())], &fresh.glyphs[..(fresh.glyph_base as usize).min(fresh.glyphs.len())]);
    if kg.len() != fg.len() || !kg.iter().zip(fg).all(|(a, b)| same_glyph(a, b)) {
        return Some("glyphs".into());
    }
    if kept.glyph_src != fresh.glyph_src || kept.gen_text != fresh.gen_text {
        return Some("glyph sources or generated text".into());
    }
    if !same_fs(&[kept.width, kept.height], &[fresh.width, fresh.height]) {
        return Some(format!("document scroll size: kept {} x {} / fresh {} x {}", kept.width, kept.height, fresh.width, fresh.height));
    }
    if kept.user_scroll != fresh.user_scroll {
        return Some("user scrolling of the viewport".into());
    }
    if kept.scroll_sizes.len() != fresh.scroll_sizes.len()
        || kept.scroll_sizes.iter().any(|(b, (w, h))| fresh.scroll_sizes.get(b).map_or(true, |(x, y)| !same_fs(&[*w, *h], &[*x, *y])))
    {
        return Some(format!("scroll sizes of clipping boxes: kept {:?} / fresh {:?}", kept.scroll_sizes, fresh.scroll_sizes));
    }
    if kept.sticky.len() != fresh.sticky.len()
        || kept.sticky.iter().zip(&fresh.sticky).any(|(k, f)| k.id != f.id || !same_fs(&[k.base_x, k.base_y], &[f.base_x, f.base_y]))
    {
        return Some("sticky boxes".into());
    }
    None
}
