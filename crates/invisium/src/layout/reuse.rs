//! Layout reuse: after a style pass, decide whether anything layout reads changed. If nothing
//! did, the laid-out tree is kept: its boxes are pointed at the new styles (`relink`), the
//! scrollable overflow is measured again when a transform moved (`refresh_overflow`), and the
//! frame only repaints. With `INVIS_LAYOUT_CHECK=1` every kept tree is compared with a fresh full
//! layout (`reuse_check.rs`).
//!
//! What layout reads was taken from the layout code itself (`build.rs`, `mod.rs`, `inline.rs`,
//! `flex.rs`, `grid.rs`, `table.rs`, `overflow.rs`), not from a list of CSS properties: see
//! `classify`. Unknown means layout: every field of `ComputedStyle` must be named in one of the
//! two lists there, or the crate does not compile.

use super::*;
use crate::css::values::ContentItem;
use crate::dom::changes::hash_value;
use crate::dom::ChangeLog;
use crate::style::{anonymous_style, NO_STYLE};
use std::cell::Cell;

/// Why a layout ran (indices into `layout_reasons`).
pub const R_FIRST: usize = 0;
pub const R_VIEWPORT: usize = 1;
pub const R_EXPLICIT: usize = 2;
pub const R_TREE: usize = 3;
pub const R_ATTR: usize = 4;
pub const R_STYLE: usize = 5;
pub const R_PSEUDO: usize = 6;
pub const REASONS: usize = 7;

/// How the computed style of one element changed, as layout sees it: `Ok(moved)` when nothing
/// layout reads differs (`moved`: a transform changed value, which moves the scrollable
/// overflow), `Err(what)` naming the first difference that needs a layout.
pub fn classify(o: &ComputedStyle, n: &ComputedStyle) -> Result<bool, &'static str> {
    macro_rules! split {
        (layout [$($l:ident),* $(,)?] paint [$($p:ident),* $(,)?]) => {{
            // no `..`: a field added to `ComputedStyle` and named in neither list is an error
            let ComputedStyle { $($l: _,)* $($p: _,)* } = o;
            $(
                if o.$l != n.$l {
                    return Err(stringify!($l));
                }
            )*
        }};
    }
    split!(
        layout [
            // text: fonts, shaping, line breaking, line height
            font_size, font_weight, italic, font_family, line_height, text_align, white_space,
            letter_spacing, word_spacing, text_transform, text_indent, overflow_wrap, break_all,
            vertical_align, list_style, content,
            // tables
            border_collapse, border_spacing, table_layout_fixed,
            // boxes
            display, position, float, clear, box_sizing, overflow_x, overflow_y, width, height,
            min_width, min_height, max_width, max_height, margin, padding, inset, border_width,
            aspect_ratio,
            // flex and grid
            flex_direction, flex_wrap, justify_content, align_items, align_self, align_content,
            justify_items, justify_self, flex_grow, flex_shrink, flex_basis, order, row_gap,
            column_gap, grid_template_columns, grid_template_rows, grid_auto_rows,
            grid_auto_flow_column, grid_column, grid_row, grid_template_areas, grid_area,
        ]
        paint [
            // read by painting, hit testing or scripts at the time they run, never by layout
            color, visibility, cursor, pointer_events, user_select, scroll_bits, text_decoration,
            text_decoration_own, text_overflow_ellipsis, vars, vars_local, border_style,
            border_color, border_radius, bg_clip_text, text_bg, text_fill, opacity, z_index,
            masked, stacking, object_fit, transitions, animations, outline_color, outline_offset,
            border_color_set, outline_color_set,
            // with the boundary rules below
            background_color, background, box_shadow, outline_width, outline_style, transform,
            translate, rotate, scale, transform_origin,
        ]
    );
    // a transformed box is a containing block and a stacking context (`build.rs` `box_flags`)
    let (ot, nt) = (o.has_transform(), n.has_transform());
    if ot != nt {
        return Err("transform (set or removed)");
    }
    // an inline box gets line fragments only if it paints something (`inline.rs`)
    if o.display == Display::Inline && inline::needs_fragment(o) != inline::needs_fragment(n) {
        return Err("background / border / outline of an inline box (shown or gone)");
    }
    Ok(ot
        && (o.transform != n.transform
            || o.translate != n.translate
            || o.rotate != n.rotate
            || o.scale != n.scale
            || o.transform_origin != n.transform_origin))
}

fn same_style(old: &StyleStore, a: StyleId, new: &StyleStore, b: StyleId) -> Result<bool, (usize, &'static str)> {
    match (old.styles.get(a as usize), new.styles.get(b as usize)) {
        (Some(x), Some(y)) if Rc::ptr_eq(x, y) => Ok(false),
        (Some(x), Some(y)) => classify(x, y).map_err(|w| (R_STYLE, w)),
        _ => Err((R_PSEUDO, "a style that is not in the store")),
    }
}

/// Compare the store the kept layout tree was made with (`old`) with a new store of the same
/// document: `Ok(moved)` if layout reads the same from both, else why not.
pub(crate) fn store_change(old: &StyleStore, new: &StyleStore) -> Result<bool, (usize, &'static str)> {
    let mut moved = false;
    let len = old.of_node.len().max(new.of_node.len());
    for n in 0..len as NodeId {
        let (a, b) = (old.id_of(n), new.id_of(n));
        match (a == NO_STYLE, b == NO_STYLE) {
            (true, true) => {}
            (false, false) => moved |= same_style(old, a, new, b)?,
            _ => return Err((R_PSEUDO, "an element got or lost its style (shown or hidden)")),
        }
    }
    for (om, nm) in [(&old.before, &new.before), (&old.after, &new.after)] {
        if om.len() != nm.len() {
            return Err((R_PSEUDO, "::before / ::after (generated or gone)"));
        }
        for (n, &a) in om {
            let Some(&b) = nm.get(n) else { return Err((R_PSEUDO, "::before / ::after (generated or gone)")) };
            moved |= same_style(old, a, new, b)?;
        }
    }
    let same_slots = match (old.slotting.as_deref(), new.slotting.as_deref()) {
        (None, None) => true,
        (Some(x), Some(y)) => std::ptr::eq(x, y) || (x.assigned == y.assigned && x.slot_of == y.slot_of && x.slots == y.slots),
        (Some(x), None) | (None, Some(x)) => x.assigned.is_empty() && x.slot_of.is_empty() && x.slots.is_empty(),
    };
    if !same_slots {
        return Err((R_PSEUDO, "slot assignment"));
    }
    Ok(moved)
}

/// Attributes layout never reads: what they change reaches layout only through styles, which
/// the style comparison sees (`alt` is not one: a picture that failed to load shows it).
/// Everything else (`src`, `width`, `height`, `value`, `type`,
/// `colspan`, `rowspan`, `start`, `viewbox`, `controls`, `slot`, ... and names not known here)
/// counts as layout input.
pub(crate) fn style_only_attr(name: &str) -> bool {
    matches!(
        name,
        "class" | "id" | "style" | "title" | "role" | "tabindex" | "lang" | "dir" | "hidden" | "href" | "target" | "rel"
            | "name" | "placeholder" | "checked" | "selected" | "disabled" | "readonly" | "open"
    ) || name.starts_with("data-")
        || name.starts_with("aria-")
}

/// `n` is an `<svg>` or inside one: an inline SVG is one replaced box, what is inside it gets no
/// boxes (it is rasterised as a picture).
fn in_svg(doc: &Document, mut n: NodeId) -> bool {
    for _ in 0..4096 {
        if n == crate::dom::NO_NODE || !doc.is_valid(n) {
            return false;
        }
        if doc.tag(n) == a::SVG {
            return true;
        }
        n = doc.parent(n);
    }
    false
}

/// What a DOM change log means for layout. `Err` when it needs a layout whatever the styles
/// say; otherwise the parents whose child lists or text changed: they need a layout if they
/// have a style before or after the pass (`tree_change`).
pub(crate) fn dom_change(doc: &Document, log: &ChangeLog, old: &StyleStore, parents: &mut Vec<NodeId>) -> Result<(), (usize, &'static str)> {
    if log.overflow {
        return Err((R_TREE, "too many changes, or a new document"));
    }
    for &p in &log.children {
        if !in_svg(doc, p) {
            parents.push(p);
        }
    }
    for &c in &log.inserted {
        if !doc.is_valid(c) {
            return Err((R_TREE, "node inserted"));
        }
        let p = doc.parent(c);
        if p != crate::dom::NO_NODE && !in_svg(doc, p) {
            parents.push(p);
        }
        if doc.shadow.root_of.contains_key(&c) {
            return Err((R_TREE, "shadow root attached"));
        }
    }
    for (n, before) in &log.attrs {
        let n = *n;
        if !doc.is_valid(n) || in_svg(doc, doc.parent(n)) {
            continue;
        }
        let Some(el) = doc.element(n) else { continue };
        // `content: attr(...)` reads any attribute of the element it is generated for
        let reads_attr = |m: &HashMap<NodeId, StyleId>| {
            m.get(&n).and_then(|&id| old.styles.get(id as usize)).map_or(false, |st| {
                st.content.as_ref().map_or(false, |c| c.iter().any(|i| matches!(i, ContentItem::Attr(_))))
            })
        };
        let pseudo = reads_attr(&old.before) || reads_attr(&old.after);
        let changed = el
            .attrs
            .iter()
            .filter(|x| !before.attrs.iter().any(|(m, h)| *m == x.name && *h == hash_value(&x.value)))
            .map(|x| x.name)
            .chain(before.attrs.iter().filter(|(m, _)| el.attr(*m).is_none()).map(|(m, _)| *m));
        for name in changed {
            if pseudo || !style_only_attr(name.as_str()) {
                return Err((R_ATTR, name.as_str()));
            }
        }
    }
    Ok(())
}

/// Of the parents `dom_change` collected, is there one whose boxes exist before or after the
/// style pass (an element with a style, or a document / shadow root)?
/// A parent without a style before and after still counts when layout reads below it directly
/// (`read_below`).
pub(crate) fn tree_change(doc: &Document, parents: &[NodeId], old: &StyleStore, new: &StyleStore) -> bool {
    parents.iter().any(|&p| {
        !doc.is_valid(p) || !doc.is_element(p) || old.id_of(p) != NO_STYLE || new.id_of(p) != NO_STYLE || read_below(doc, p)
    })
}

/// Elements whose layout reads the DOM below them directly, not through styles or boxes: a
/// `<select>` is as wide as the text of its widest `<option>`, also of one under an
/// `<optgroup>`, which has no style (`display: none`) (`mod.rs` `replaced_intrinsic`). Every
/// other DOM read of layout is an attribute (counted by `dom_change` wherever it is) or the
/// children / text of an element that has a style (see `progress-LAYOUT-SPEED.md`, fix round).
const READS_BELOW: [crate::atom::Atom; 1] = [a::SELECT];

/// `n` or an ancestor of it is an element whose layout reads the DOM below it.
fn read_below(doc: &Document, mut n: NodeId) -> bool {
    for _ in 0..4096 {
        if n == crate::dom::NO_NODE || !doc.is_valid(n) {
            return false;
        }
        if READS_BELOW.contains(&doc.tag(n)) {
            return true;
        }
        n = doc.parent(n);
    }
    true
}

/// The display of an anonymous box, from its kind (`build.rs` `wrap` callers).
fn anon_display(kind: BoxKind) -> Option<Display> {
    Some(match kind {
        BoxKind::Block => Display::Block,
        BoxKind::Table => Display::Table,
        BoxKind::TableRow => Display::TableRow,
        BoxKind::TableCell => Display::TableCell,
        _ => return None,
    })
}

/// Point every box at its style in `styles`, a store that differs from the one the tree was laid
/// out with only in what layout does not read: element boxes at their element's style, text at
/// the style of the element it was laid out in (`aux`), generated content at `::before` /
/// `::after`, anonymous boxes at a style derived again from their parent's (as `build.rs`
/// does). Returns false if some box has no style to point at (lay out instead).
///
/// `same_store`: no style pass ran since the tree's style ids were set (an animation gave an
/// element a style of its own): an anonymous box whose parent kept its style id keeps its own,
/// else the store would grow by every anonymous style at each such relink. After a style pass
/// the ids past the cascade were handed out again, so nothing is kept.
pub(crate) fn relink(tree: &mut LayoutTree, styles: &mut StyleStore, same_store: bool) -> bool {
    let mut anon: HashMap<(StyleId, Display), StyleId> = HashMap::new();
    let old: Vec<StyleId> = if same_store { tree.boxes.iter().map(|b| b.style).collect() } else { Vec::new() };
    for i in 0..tree.boxes.len() {
        let b = &tree.boxes[i];
        let sid = if b.flags & F_ANON != 0 {
            // an anonymous box is made after its parent, so the parent is already done
            let (Some(d), true) = (anon_display(b.kind), (b.parent as usize) < i) else { return false };
            let psid = tree.boxes[b.parent as usize].style;
            if psid as usize >= styles.styles.len() {
                return false;
            }
            if same_store && old[b.parent as usize] == psid && (b.style as usize) < styles.styles.len() {
                b.style
            } else {
                *anon.entry((psid, d)).or_insert_with(|| styles.push(anonymous_style(styles.style(psid), d)))
            }
        } else if b.flags & (F_BEFORE | F_AFTER) != 0 {
            let map = if b.flags & F_BEFORE != 0 { &styles.before } else { &styles.after };
            map.get(&b.node).copied().unwrap_or(NO_STYLE)
        } else if b.flags & F_ALT != 0 {
            styles.id_of(b.node)
        } else if b.kind == BoxKind::Text {
            styles.id_of(b.aux)
        } else {
            styles.id_of(b.node)
        };
        if sid == NO_STYLE {
            return false;
        }
        tree.boxes[i].style = sid;
    }
    true
}

/// Measure the scrollable overflow again on a kept tree (a transform moved). Sticky boxes go
/// back to where layout put them first, as overflow is measured there; the caller places them
/// again.
pub(crate) fn refresh_overflow(tree: &mut LayoutTree, styles: &StyleStore, doc: &Document, vw: f32) {
    if tree.root == NO_BOX {
        return;
    }
    for i in 0..tree.sticky.len() {
        let s = tree.sticky[i];
        if let Some(b) = tree.boxes.get_mut(s.id as usize) {
            b.x = s.base_x;
            b.y = s.base_y;
        }
    }
    overflow::compute(tree, styles, doc, vw);
}

// ───────────── switches and counters ─────────────

thread_local! {
    static ON: Cell<bool> = const { Cell::new(true) };
    static STATS: Cell<(u64, u64, f64)> = const { Cell::new((0, 0, 0.0)) };
    static WHY: Cell<[u64; REASONS]> = const { Cell::new([0; REASONS]) };
    static WHAT: Cell<&'static str> = const { Cell::new("") };
}

/// Switch layout reuse on or off for pages on this thread (measurements and tests: off lays
/// out after every style pass, as before reuse existed).
pub fn set_reuse(on: bool) {
    ON.with(|o| o.set(on));
}

pub fn reuse_on() -> bool {
    ON.with(|o| o.get())
}

/// `INVIS_LAYOUT_CHECK=1`: compare every kept layout tree with a fresh full layout.
pub fn check_enabled() -> bool {
    thread_local! {
        static CHECK: bool = std::env::var("INVIS_LAYOUT_CHECK").map_or(false, |v| !v.is_empty() && v != "0");
    }
    CHECK.with(|c| *c)
}

/// Layouts on this thread so far: (run, skipped because nothing layout reads changed, ms in the
/// layouts run).
pub fn layout_stats() -> (u64, u64, f64) {
    STATS.with(|s| s.get())
}

/// Why layouts on this thread ran: first layout of a document (or diagnostics), viewport size,
/// an explicit request (image or font arrived, canvas size, script text, shadow root, a layout
/// property animated), the document tree or text, an attribute layout reads, a computed style
/// property layout reads, generated content / slots / an element shown or hidden.
pub fn layout_reasons() -> [u64; REASONS] {
    WHY.with(|w| w.get())
}

/// The last style property or attribute that made a layout run ("" if none).
pub fn last_layout_cause() -> &'static str {
    WHAT.with(|w| w.get())
}

pub(crate) fn count_run(why: usize, what: &'static str, ms: f64) {
    STATS.with(|s| {
        let (a, b, c) = s.get();
        s.set((a + 1, b, c + ms));
    });
    WHY.with(|w| {
        let mut x = w.get();
        x[why.min(REASONS - 1)] += 1;
        w.set(x);
    });
    if matches!(why, R_STYLE | R_ATTR) {
        WHAT.with(|w| w.set(what));
    }
}

pub(crate) fn count_skip() {
    STATS.with(|s| {
        let (a, b, c) = s.get();
        s.set((a, b + 1, c));
    });
}
