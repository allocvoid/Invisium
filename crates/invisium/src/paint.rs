//! Painting: walks the layout tree and emits a display list (`invisium_draw::DrawList`).
//!
//! Text items reference the layout tree's glyph buffer directly (no copy); the few glyphs the
//! painter generates itself (form-control text) are appended after it and dropped on repaint.

use crate::atom::a;
use crate::css::values::{BgSize, Color, GradientDir, Image, Len, LenCtx, RadialSize, Size, Stop as CssStop};
use crate::dom::{Document, NodeId, NO_NODE};
use crate::draw::{affine_mul, Affine, DrawList, ImageId, Item, Radii, Rect, Rgba, Stop, NO_RADII};
use crate::layout::*;
use crate::style::{is_translation, BgLayer, BorderStyle, ComputedStyle, ObjectFit, Position, StyleStore, Visibility, DECO_LINE_THROUGH, DECO_OVERLINE, DECO_UNDERLINE};
use crate::text::{FontSystem, LGlyph};
use std::collections::HashMap;

#[path = "paint_field.rs"]
mod field;
#[cfg(test)]
#[path = "paint_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "paint_tests2.rs"]
mod tests2;

#[cfg(test)]
#[path = "paint_tests3.rs"]
mod tests3;

#[cfg(test)]
#[path = "paint_ellipsis_tests.rs"]
mod ellipsis_tests;

#[path = "paint_hit.rs"]
mod hit;
#[path = "paint_order.rs"]
mod order;
#[path = "paint_select.rs"]
mod select;
#[path = "paint_ellipsis.rs"]
mod ellipsis;
#[cfg(test)]
pub(crate) use select::find_work_done;
#[path = "paint_scroll.rs"]
pub(crate) mod scroll_bars;

use hit::{HitEntry, MAX_HIT_ENTRIES, NO_ENV};
pub use hit::HitList;
pub use order::record_hits;

#[derive(Clone, Copy, Debug)]
pub struct PaintImage {
    pub id: ImageId,
    pub width: f32,
    pub height: f32,
}

pub struct PaintInput<'a> {
    pub doc: &'a Document,
    pub styles: &'a StyleStore,
    pub fonts: &'a mut FontSystem,
    /// Decoded images for replaced elements (`<img>`, rasterised `<svg>`), by element.
    pub images: &'a HashMap<NodeId, PaintImage>,
    /// Decoded CSS background images, by absolute URL.
    pub bg_images: &'a HashMap<String, PaintImage>,
    /// Current values of text controls and selects (overrides the `value` attribute).
    pub form_values: &'a HashMap<NodeId, String>,
    pub focus: NodeId,
    pub caret_on: bool,
    /// Selection and scroll position of text fields that have been edited.
    pub(crate) fields: Option<&'a HashMap<NodeId, crate::page::field::Field>>,
    pub viewport_w: f32,
    pub viewport_h: f32,
}

/// The `::backdrop` of a top-layer element: its style's background over the viewport.
impl Painter<'_> {
    fn backdrop(&mut self, id: BoxId, vw: f32, vh: f32) {
        let node = self.tree.boxes[id as usize].node;
        let Some(&sid) = self.styles.backdrop.get(&node) else { return };
        let st = self.styles.rc(sid);
        if st.display == crate::style::Display::None || st.visibility != Visibility::Visible {
            return;
        }
        self.background(&st, Rect::new(0.0, 0.0, vw, vh), NO_RADII, st.opacity);
    }
}

pub struct PaintOutput {
    pub list: DrawList,
    /// Colour of the canvas behind the document (the surface is cleared to this).
    pub canvas: Rgba,
    /// What was painted where, in painting order, for hit testing.
    pub hits: HitList,
    /// The document has a background of its own (else `canvas` is the default, white).
    pub own_canvas: bool,
}

#[inline]
fn rgba(c: Color, alpha: f32) -> Rgba {
    Rgba { r: c.r, g: c.g, b: c.b, a: (c.a as f32 * alpha).round().clamp(0.0, 255.0) as u8 }
}

/// What surrounds the box being painted, outermost first: clips and transforms that are open
/// in the display list. A stacking context painted later replays the ones that apply to it.
#[derive(Clone, Copy)]
enum Env {
    Clip(Rect, Radii),
    Xf(Affine),
}

/// A box painted in a stacking context's layers rather than in normal flow order.
struct Deferred {
    id: BoxId,
    ox: f32,
    oy: f32,
    alpha: f32,
    /// Its layer: `z-index` (0 for `auto`).
    z: i32,
    /// The clips and transforms around it (a node of the env tree, `NO_ENV` for none).
    env: u32,
    fixed: bool,
    /// It is a stacking context of its own. Otherwise (a positioned box with `z-index: auto`)
    /// its positioned descendants belong to the enclosing stacking context.
    sc: bool,
    /// How many of the clips around it an absolutely positioned descendant keeps (its
    /// containing block's), as it was where the box was deferred: a stacking context that is
    /// not positioned (opacity, isolation, a flex item's z-index) is no containing block.
    cb: usize,
}

/// Where a stacking context's negative layer ends: list and hit indices right before its
/// normal flow, with what is open in the list at that point (for negative contexts found only
/// later, inside its `z-index: auto` boxes).
struct NegMark {
    at: usize,
    hits_at: usize,
    env: Vec<Env>,
    fixed: bool,
}

/// The phases of normal-flow painting inside a stacking context (or a box painted as if it
/// were one: a float, an inline-block, a `z-index: auto` positioned box): block backgrounds,
/// then floats, then inline content. Each phase collects its items and hit entries apart and
/// they are joined in that order when the box is done.
const BG: usize = 0;
const FLOATS: usize = 1;
const INLINE: usize = 2;

struct Frame {
    /// The phase lists not being written now (the current one is in `Painter::list`/`hits`).
    slots: [(Vec<Item>, Vec<HitEntry>); 3],
    cur: usize,
    /// Clips and transforms opened inside the frame are written to a phase list only when that
    /// phase gets something drawn: `base` is the env depth at the frame's start, `open[k]` the
    /// env nodes open in phase `k`'s list (a prefix of what is open now).
    base: usize,
    open: [Vec<u32>; 3],
    /// What the enclosing frame (or the item) was writing to.
    saved: (Vec<Item>, Vec<HitEntry>),
}

/// Nesting of painted boxes beyond this is not painted (each level costs Rust stack: with the 32 MB of a page thread, in-flow nesting overflowed between 8,000 and 20,000 levels).
const MAX_PAINT_DEPTH: u32 = 5000;

#[path = "paint_list_box.rs"]
mod list_box;

struct Painter<'a> {
    doc: &'a Document,
    styles: &'a StyleStore,
    tree: &'a LayoutTree,
    fonts: &'a mut FontSystem,
    glyphs: Vec<LGlyph>,
    list: DrawList,
    images: &'a HashMap<NodeId, PaintImage>,
    bg_images: &'a HashMap<String, PaintImage>,
    form_values: &'a HashMap<NodeId, String>,
    focus: NodeId,
    caret_on: bool,
    fields: Option<&'a HashMap<NodeId, crate::page::field::Field>>,
    clips: Vec<Env>,
    /// The env-tree node of each entry of `clips`.
    env_ids: Vec<u32>,
    cb_clip_len: usize,
    deferred: Vec<Deferred>,
    in_fixed: bool,
    skip_bg: BoxId,
    /// Hit-test record: entries in painting order and the env tree.
    hits: Vec<HitEntry>,
    env_tree: Vec<(u32, Env)>,
    frames: Vec<Frame>,
    /// The box `paint_item` is painting, and whether it is a stacking context.
    item_root: BoxId,
    item_ctx: bool,
    root_mark: Option<NegMark>,
    /// Elements in the top layer (skipped where they are in the tree).
    top_set: std::collections::HashSet<NodeId>,
    modal: Option<(usize, usize, BoxId)>,
    /// Nesting of `paint_box` calls.
    depth: u32,
    /// Build only the hit record (no drawing: nothing is shaped or decoded).
    record_only: bool,
    /// Hit entries recorded so far (bounded by `MAX_HIT_ENTRIES`).
    recorded: usize,
    /// The document's selection, for its highlight (`paint_select.rs`).
    sel: Option<&'a crate::page::select::SelPaint<'a>>,
    /// Find-in-page matches, for their highlights (`paint_select.rs`).
    find: Option<&'a crate::page::find::FindPaint>,
}

fn radii_of(st: &ComputedStyle, w: f32, h: f32) -> Radii {
    let basis = w.min(h);
    let mut r = [0.0f32; 4];
    for i in 0..4 {
        r[i] = match &st.border_radius[i] {
            Size::Px(v) => *v,
            other => other.px(basis),
        }
        .max(0.0);
    }
    r
}

fn inner_radii(r: Radii, bw: &[f32; 4]) -> Radii {
    // top-left, top-right, bottom-right, bottom-left against (top,right,bottom,left) widths
    [
        (r[0] - bw[0].max(bw[3])).max(0.0),
        (r[1] - bw[0].max(bw[1])).max(0.0),
        (r[2] - bw[2].max(bw[1])).max(0.0),
        (r[3] - bw[2].max(bw[3])).max(0.0),
    ]
}

fn shade(c: Color, k: f32) -> Color {
    let f = |v: u8| ((v as f32) * k).round().clamp(0.0, 255.0) as u8;
    Color { r: f(c.r), g: f(c.g), b: f(c.b), a: c.a }
}

fn lighten(c: Color) -> Color {
    let f = |v: u8| (v as f32 + (255.0 - v as f32) * 0.55).round() as u8;
    Color { r: f(c.r), g: f(c.g), b: f(c.b), a: c.a }
}

/// Normalise CSS colour stops to offsets in 0..=1 along a gradient line of `length` pixels.
fn resolve_stops(stops: &[CssStop], length: f32, ctx: &LenCtx, alpha: f32, out: &mut Vec<Stop>) {
    let n = stops.len();
    let mut pos: Vec<Option<f32>> = stops
        .iter()
        .map(|s| s.pos.as_ref().map(|p| if length > 0.0 { p.to_px_with(ctx, length) / length } else { 0.0 }))
        .collect();
    if n == 0 {
        return;
    }
    if pos[0].is_none() {
        pos[0] = Some(0.0);
    }
    if pos[n - 1].is_none() {
        pos[n - 1] = Some(1.0);
    }
    // positions never decrease
    let mut last = f32::NEG_INFINITY;
    for p in pos.iter_mut().flatten() {
        if *p < last {
            *p = last;
        }
        last = *p;
    }
    // spread unpositioned stops evenly between their positioned neighbours
    let mut i = 0;
    while i < n {
        if pos[i].is_none() {
            let start = i - 1;
            let mut end = i;
            while pos[end].is_none() {
                end += 1;
            }
            let (a0, a1) = (pos[start].unwrap(), pos[end].unwrap());
            for k in i..end {
                pos[k] = Some(a0 + (a1 - a0) * (k - start) as f32 / (end - start) as f32);
            }
            i = end;
        } else {
            i += 1;
        }
    }
    for (s, p) in stops.iter().zip(pos) {
        out.push(Stop { offset: p.unwrap_or(0.0), color: rgba(s.color, alpha) });
    }
}

impl<'a> Painter<'a> {
    fn ctx(&self, st: &ComputedStyle) -> LenCtx {
        self.styles.len_ctx(st.font_size)
    }

    /// Offset contributed by inline-box ancestors between `id` and the IFC root `root`.
    fn inline_offset(&self, id: BoxId, root: BoxId) -> (f32, f32) {
        let (mut dx, mut dy) = (0.0, 0.0);
        let mut p = self.tree.boxes[id as usize].parent;
        while p != NO_BOX && p != root {
            let pb = &self.tree.boxes[p as usize];
            dx += pb.x;
            dy += pb.y;
            p = pb.parent;
        }
        (dx, dy)
    }

    fn fragments(&mut self, id: BoxId, x: f32, y: f32, alpha: f32) {
        let tree = self.tree;
        let b = &tree.boxes[id as usize];
        let ell_limit = self.ellipsis_limit(id, x);
        let ell_plan = match ell_limit {
            Some(limit) => self.ellipsis_plan(id, x, limit),
            None => Default::default(),
        };
        for fi in b.r0 as usize..b.r1 as usize {
            let mut f = tree.fragments[fi];
            let fb = &tree.boxes[f.box_id as usize];
            if f.kind != FragKind::Atomic {
                self.slot(INLINE);
                self.record_hit(f.box_id, Rect::new(x + f.x, y + f.y, f.w, f.h));
                if self.record_only {
                    continue;
                }
            }
            match f.kind {
                FragKind::InlineBox => {
                    let st = self.styles.rc(fb.style);
                    if st.visibility == Visibility::Visible {
                        self.decorations(NO_BOX, &st, Rect::new(x + f.x, y + f.y, f.w, f.h), alpha * st.opacity);
                    }
                }
                FragKind::Text => {
                    let st = self.styles.style(fb.style);
                    if st.visibility != Visibility::Visible {
                        continue;
                    }
                    let color = rgba(st.text_fill.unwrap_or(st.color), alpha);
                    let mut cut = false;
                    match ell_plan.get(&fi) {
                        Some(ellipsis::Plan::Hide) => continue,
                        Some(ellipsis::Plan::Dots) => {
                            self.text("\u{2026}", st, x + f.x, y + f.baseline, color);
                            continue;
                        }
                        Some(ellipsis::Plan::Cut { g1, w }) => {
                            f.g1 = *g1;
                            f.w = *w;
                            cut = true;
                        }
                        None => {}
                    }
                    if color.a != 255 {
                        if let Some(layers) = st.text_bg.clone() {
                            // The gradient spans the block when the block is inside the clipped
                            // element, otherwise (an inline owner) the run itself.
                            let area = if self.styles.style(b.style).text_bg.is_some() {
                                Rect::new(x, y, b.w, b.h)
                            } else {
                                Rect::new(x + f.x, y + f.y, f.w, f.h)
                            };
                            let ctx = self.ctx(st);
                            self.clipped_text(&layers, area, x + f.x, y + f.baseline, st.font_size, (f.g0, f.g1), alpha, &ctx);
                        }
                    }
                    self.find_text(f.box_id, &f, x, y);
                    self.sel_text(f.box_id, &f, x, y);
                    self.list.glyphs(x + f.x, y + f.baseline, f.w, st.font_size, color, (f.g0, f.g1));
                    if cut {
                        f.w += self.text("\u{2026}", st, x + f.x + f.w, y + f.baseline, color);
                    }
                    if st.text_decoration != 0 {
                        let t = (st.font_size / 14.0).round().max(1.0);
                        let fx = x + f.x;
                        if st.text_decoration & DECO_UNDERLINE != 0 {
                            self.list.rect(Rect::new(fx, (y + f.baseline + t).round(), f.w, t), color);
                        }
                        if st.text_decoration & DECO_OVERLINE != 0 {
                            self.list.rect(Rect::new(fx, (y + f.y).round(), f.w, t), color);
                        }
                        if st.text_decoration & DECO_LINE_THROUGH != 0 {
                            let mid = y + f.baseline - (f.baseline - f.y) * 0.32;
                            self.list.rect(Rect::new(fx, mid.round(), f.w, t), color);
                        }
                    }
                }
                FragKind::Atomic => {
                    match ell_plan.get(&fi) {
                        Some(ellipsis::Plan::Hide) => continue,
                        Some(ellipsis::Plan::Dots) => {
                            let st = self.styles.style(b.style);
                            let color = rgba(st.color, alpha);
                            self.text("\u{2026}", st, x + f.x, y + f.baseline, color);
                            continue;
                        }
                        _ => {}
                    }
                    let (dx, dy) = self.inline_offset(f.box_id, id);
                    self.paint_child(f.box_id, x + dx, y + dy, alpha);
                    self.sel_tint(f.box_id, x + dx, y + dy);
                }
            }
        }
    }

    /// Floats and absolutely positioned boxes nested inside inline content.
    fn out_of_flow_in_inline(&mut self, parent: BoxId, x: f32, y: f32, alpha: f32) {
        let tree = self.tree;
        let mut c = tree.boxes[parent as usize].first_child;
        while c != NO_BOX {
            let cb = &tree.boxes[c as usize];
            if cb.flags & (F_OUT_OF_FLOW | F_FLOAT) != 0 {
                self.paint_child(c, x, y, alpha);
            } else if cb.kind == BoxKind::Inline {
                self.out_of_flow_in_inline(c, x + cb.x, y + cb.y, alpha);
            }
            c = cb.next;
        }
    }

    fn decorations(&mut self, id: BoxId, st: &ComputedStyle, rect: Rect, alpha: f32) {
        if rect.w <= 0.0 && rect.h <= 0.0 {
            return;
        }
        let radii = radii_of(st, rect.w, rect.h);
        if let Some(shadows) = &st.box_shadow {
            for s in shadows.iter().rev().filter(|s| !s.inset) {
                self.list.push(Item::Shadow {
                    rect,
                    radii,
                    dx: s.x,
                    dy: s.y,
                    blur: s.blur,
                    spread: s.spread,
                    color: rgba(s.color, alpha),
                    inset: false,
                });
            }
        }
        if (id == NO_BOX || id != self.skip_bg) && !st.masked {
            self.background(st, rect, radii, alpha);
        }
        if let Some(shadows) = &st.box_shadow {
            for s in shadows.iter().rev().filter(|s| s.inset) {
                self.list.push(Item::Shadow {
                    rect,
                    radii,
                    dx: s.x,
                    dy: s.y,
                    blur: s.blur,
                    spread: s.spread,
                    color: rgba(s.color, alpha),
                    inset: true,
                });
            }
        }
        if st.has_visible_border() {
            let mut colors = [Rgba::TRANSPARENT; 4];
            for i in 0..4 {
                let base = st.border_color[i];
                let c = match st.border_style[i] {
                    // two-tone 3D styles: top/left vs bottom/right
                    BorderStyle::Inset | BorderStyle::Groove => {
                        if i == 0 || i == 3 {
                            shade(base, 0.6)
                        } else {
                            lighten(base)
                        }
                    }
                    BorderStyle::Outset | BorderStyle::Ridge => {
                        if i == 0 || i == 3 {
                            lighten(base)
                        } else {
                            shade(base, 0.6)
                        }
                    }
                    _ => base,
                };
                colors[i] = rgba(c, alpha);
            }
            let w = st.border_width;
            if colors.iter().zip(w.iter()).any(|(c, w)| c.a != 0 && *w > 0.0) {
                self.list.push(Item::Border { rect, widths: [w[0], w[1], w[2], w[3]], colors, radii });
            }
        }
        if st.outline_width > 0.0 && st.outline_style != BorderStyle::None {
            let d = st.outline_offset + st.outline_width;
            let r = rect.inflate(d);
            let rr = radii.map(|v| if v > 0.0 { v + d } else { 0.0 });
            self.list.stroke(r, st.outline_width, rgba(st.outline_color, alpha), rr);
        }
    }

    fn background(&mut self, st: &ComputedStyle, rect: Rect, radii: Radii, alpha: f32) {
        // `background-clip: text`: nothing is painted behind the box; the text fragments show it
        if st.bg_clip_text {
            return;
        }
        if !st.background_color.is_transparent() {
            self.list.rounded_rect(rect, rgba(st.background_color, alpha), radii);
        }
        let Some(layers) = &st.background else { return };
        let ctx = self.ctx(st);
        for layer in layers.iter().rev() {
            self.bg_layer(layer, rect, radii, alpha, &ctx);
        }
    }

    fn bg_layer(&mut self, layer: &BgLayer, rect: Rect, radii: Radii, alpha: f32, ctx: &LenCtx) {
        match &layer.image {
            Image::None => {}
            Image::Linear { dir, stops, repeating } => {
                let angle = match dir {
                    GradientDir::Angle(a) => *a,
                    GradientDir::Corner(h, v) => {
                        let t = rect.h.atan2(rect.w).to_degrees();
                        match (*h > 0, *v > 0) {
                            (true, false) => t,
                            (true, true) => 180.0 - t,
                            (false, true) => 180.0 + t,
                            (false, false) => 360.0 - t,
                        }
                    }
                };
                let rad = angle.to_radians();
                let length = (rect.w * rad.sin()).abs() + (rect.h * rad.cos()).abs();
                let mut out = Vec::with_capacity(stops.len());
                resolve_stops(stops, length, ctx, alpha, &mut out);
                if out.iter().all(|s| s.color.a == 0) {
                    return;
                }
                let span = self.list.add_stops(&out);
                self.list.push(Item::LinearGradient { rect, radii, angle, stops: span, repeating: *repeating });
            }
            Image::Radial { circle, size, center, stops, repeating } => {
                let cxp = center.0.to_px_with(ctx, rect.w);
                let cyp = center.1.to_px_with(ctx, rect.h);
                let (dl, dr, dt, db) = (cxp.abs(), (rect.w - cxp).abs(), cyp.abs(), (rect.h - cyp).abs());
                let (rx, ry) = match size {
                    RadialSize::Explicit(a, b) => (a.to_px_with(ctx, rect.w).max(0.01), b.to_px_with(ctx, rect.h).max(0.01)),
                    RadialSize::ClosestSide => {
                        if *circle {
                            let r = dl.min(dr).min(dt).min(db);
                            (r, r)
                        } else {
                            (dl.min(dr), dt.min(db))
                        }
                    }
                    RadialSize::FarthestSide => {
                        if *circle {
                            let r = dl.max(dr).max(dt).max(db);
                            (r, r)
                        } else {
                            (dl.max(dr), dt.max(db))
                        }
                    }
                    RadialSize::ClosestCorner => {
                        let (ax, ay) = (dl.min(dr), dt.min(db));
                        if *circle {
                            let r = (ax * ax + ay * ay).sqrt();
                            (r, r)
                        } else {
                            (ax * std::f32::consts::SQRT_2, ay * std::f32::consts::SQRT_2)
                        }
                    }
                    RadialSize::FarthestCorner => {
                        let (ax, ay) = (dl.max(dr), dt.max(db));
                        if *circle {
                            let r = (ax * ax + ay * ay).sqrt();
                            (r, r)
                        } else {
                            (ax * std::f32::consts::SQRT_2, ay * std::f32::consts::SQRT_2)
                        }
                    }
                };
                let (rx, ry) = (rx.max(0.01), ry.max(0.01));
                let mut out = Vec::with_capacity(stops.len());
                resolve_stops(stops, rx, ctx, alpha, &mut out);
                if out.iter().all(|s| s.color.a == 0) {
                    return;
                }
                let span = self.list.add_stops(&out);
                self.list.push(Item::RadialGradient { rect, radii, center: (cxp, cyp), radius: (rx, ry), stops: span, repeating: *repeating });
            }
            Image::Url(url) => {
                let Some(img) = self.bg_images.get(&**url).copied() else { return };
                if img.width <= 0.0 || img.height <= 0.0 || rect.is_empty() {
                    return;
                }
                let (tw, th) = match &layer.size {
                    BgSize::Auto => (img.width, img.height),
                    BgSize::Cover => {
                        let k = (rect.w / img.width).max(rect.h / img.height);
                        (img.width * k, img.height * k)
                    }
                    BgSize::Contain => {
                        let k = (rect.w / img.width).min(rect.h / img.height);
                        (img.width * k, img.height * k)
                    }
                    BgSize::Explicit(w, h) => {
                        let w = w.as_ref().map(|l| l.to_px_with(ctx, rect.w));
                        let h = h.as_ref().map(|l| l.to_px_with(ctx, rect.h));
                        match (w, h) {
                            (Some(w), Some(h)) => (w, h),
                            (Some(w), None) => (w, w * img.height / img.width),
                            (None, Some(h)) => (h * img.width / img.height, h),
                            (None, None) => (img.width, img.height),
                        }
                    }
                };
                if tw <= 0.01 || th <= 0.01 {
                    return;
                }
                let pos = |p: &Len, box_len: f32, tile: f32, basis_ctx: &LenCtx| -> f32 {
                    match p {
                        Len::Pct(v) => (box_len - tile) * v / 100.0,
                        other => other.to_px_with(basis_ctx, box_len - tile),
                    }
                };
                let px = pos(&layer.pos.0, rect.w, tw, ctx);
                let py = pos(&layer.pos.1, rect.h, th, ctx);
                // per axis: (draw start, draw length, uv start, uv end)
                let axis = |repeat: bool, box_len: f32, tile: f32, off: f32| -> (f32, f32, f32, f32) {
                    if repeat {
                        (0.0, box_len, -off / tile, (box_len - off) / tile)
                    } else {
                        let s = off.max(0.0);
                        let e = (off + tile).min(box_len);
                        (s, (e - s).max(0.0), (s - off) / tile, (e - off) / tile)
                    }
                };
                let (sx, lw, u0, u1) = axis(layer.repeat.0, rect.w, tw, px);
                let (sy, lh, v0, v1) = axis(layer.repeat.1, rect.h, th, py);
                if lw <= 0.0 || lh <= 0.0 {
                    return;
                }
                let covers = sx <= 0.0 && sy <= 0.0 && lw >= rect.w && lh >= rect.h;
                self.list.push(Item::Image {
                    rect: Rect::new(rect.x + sx, rect.y + sy, lw, lh),
                    image: img.id,
                    radii: if covers { radii } else { NO_RADII },
                    opacity: alpha,
                    uv: [u0, v0, u1, v1],
                    repeat: layer.repeat.0 || layer.repeat.1,
                });
            }
        }
    }

    /// Text that shows a background through its glyphs (`background-clip: text`). The renderer
    /// has one colour per glyph run, so each glyph is its own run, coloured with the gradient's
    /// value at the glyph's centre. Linear gradients only; other images leave the text unpainted.
    #[allow(clippy::too_many_arguments)]
    fn clipped_text(&mut self, layers: &[BgLayer], area: Rect, x: f32, baseline: f32, size: f32, span: (u32, u32), alpha: f32, ctx: &LenCtx) {
        let Some((dir, stops, repeating)) = layers.iter().find_map(|l| match &l.image {
            Image::Linear { dir, stops, repeating } => Some((dir, stops, *repeating)),
            _ => None,
        }) else {
            return;
        };
        let angle = match dir {
            GradientDir::Angle(a) => *a,
            GradientDir::Corner(h, v) => {
                let t = area.h.atan2(area.w).to_degrees();
                match (*h > 0, *v > 0) {
                    (true, false) => t,
                    (true, true) => 180.0 - t,
                    (false, true) => 180.0 + t,
                    (false, false) => 360.0 - t,
                }
            }
        };
        let rad = angle.to_radians();
        let (sin, cos) = (rad.sin(), rad.cos());
        let length = (area.w * sin).abs() + (area.h * cos).abs();
        let mut resolved = Vec::with_capacity(stops.len());
        resolve_stops(stops, length, ctx, alpha, &mut resolved);
        if resolved.is_empty() || length <= 0.0 {
            return;
        }
        let sample = |t: f32| -> Rgba {
            let t = if repeating { t.rem_euclid(1.0) } else { t };
            let first = resolved[0];
            if t <= first.offset {
                return first.color;
            }
            for pair in resolved.windows(2) {
                let (a, b) = (pair[0], pair[1]);
                if t <= b.offset {
                    let k = if b.offset > a.offset { (t - a.offset) / (b.offset - a.offset) } else { 1.0 };
                    let mix = |p: u8, q: u8| (p as f32 + (q as f32 - p as f32) * k).round() as u8;
                    return Rgba { r: mix(a.color.r, b.color.r), g: mix(a.color.g, b.color.g), b: mix(a.color.b, b.color.b), a: mix(a.color.a, b.color.a) };
                }
            }
            resolved[resolved.len() - 1].color
        };
        let (cx, cy) = (area.x + area.w / 2.0, area.y + area.h / 2.0);
        let mid_y = baseline - size * 0.35;
        let mut pen = x;
        for k in span.0..span.1 {
            let Some(g) = self.glyphs.get(k as usize) else { break };
            let adv = g.adv;
            let t = ((pen + adv / 2.0 - cx) * sin - (mid_y - cy) * cos) / length + 0.5;
            self.list.glyphs(pen, baseline, adv, size, sample(t), (k, k + 1));
            pen += adv;
        }
    }

    /// Shape `text` and emit it; returns its width.
    fn text(&mut self, text: &str, st: &ComputedStyle, x: f32, baseline: f32, color: Rgba) -> f32 {
        let font = self.fonts.resolve(&st.font_family, st.font_weight, st.italic);
        let g0 = self.glyphs.len() as u32;
        let w = self.fonts.shape(font, st.font_size, text, st.letter_spacing, &mut self.glyphs);
        self.list.glyphs(x, baseline, w, st.font_size, color, (g0, self.glyphs.len() as u32));
        w
    }

    fn text_width(&mut self, text: &str, st: &ComputedStyle) -> f32 {
        let font = self.fonts.resolve(&st.font_family, st.font_weight, st.italic);
        self.fonts.measure(font, st.font_size, text)
    }

    /// Content of replaced elements and form controls.
    fn replaced(&mut self, id: BoxId, st: &ComputedStyle, rect: Rect, alpha: f32) {
        let b = &self.tree.boxes[id as usize];
        let node = b.node;
        let tag = self.doc.tag(node);
        let bw = &st.border_width;
        let content = Rect::new(
            rect.x + bw[3] + b.pad[3],
            rect.y + bw[0] + b.pad[0],
            (rect.w - bw[1] - bw[3] - b.pad[1] - b.pad[3]).max(0.0),
            (rect.h - bw[0] - bw[2] - b.pad[0] - b.pad[2]).max(0.0),
        );
        if content.is_empty() {
            return;
        }
        let input_type = if tag == a::INPUT { self.doc.attr(node, a::TYPE).unwrap_or("text").to_ascii_lowercase() } else { String::new() };
        let is_image = tag == a::IMG || tag == a::SVG || (tag == a::INPUT && input_type == "image");
        if is_image || self.images.contains_key(&node) {
            let Some(img) = self.images.get(&node).copied() else { return };
            let rr = inner_radii(radii_of(st, rect.w, rect.h), bw);
            let (mut dst, mut uv) = (content, [0.0f32, 0.0, 1.0, 1.0]);
            if img.width > 0.0 && img.height > 0.0 {
                let (iw, ih) = (img.width, img.height);
                match st.object_fit {
                    ObjectFit::Fill => {}
                    ObjectFit::Cover => {
                        // crop the source so it fills the box at its own aspect ratio
                        let k = (content.w / iw).max(content.h / ih);
                        let (vw, vh) = (content.w / (iw * k), content.h / (ih * k));
                        uv = [(1.0 - vw) / 2.0, (1.0 - vh) / 2.0, (1.0 + vw) / 2.0, (1.0 + vh) / 2.0];
                    }
                    ObjectFit::Contain | ObjectFit::ScaleDown | ObjectFit::None => {
                        let mut k = (content.w / iw).min(content.h / ih);
                        if st.object_fit != ObjectFit::Contain {
                            k = k.min(1.0);
                        }
                        let (dw, dh) = (iw * k, ih * k);
                        dst = Rect::new(content.x + (content.w - dw) / 2.0, content.y + (content.h - dh) / 2.0, dw, dh);
                    }
                }
            }
            self.list.push(Item::Image { rect: dst, image: img.id, radii: rr, opacity: alpha, uv, repeat: false });
            return;
        }
        let color = rgba(st.color, alpha);
        let font = self.fonts.resolve(&st.font_family, st.font_weight, st.italic);
        let m = self.fonts.metrics(font, st.font_size);
        let baseline = content.y + (content.h - (m.ascent + m.descent)) / 2.0 + m.ascent;
        match tag {
            a::INPUT => match input_type.as_str() {
                "checkbox" | "radio" => {
                    if self.doc.attr(node, a::CHECKED).is_some() {
                        let inset = rect.inflate(-3.0);
                        let rr = if input_type == "radio" { [inset.w / 2.0; 4] } else { [1.5; 4] };
                        self.list.rounded_rect(inset, rgba(Color::hex(0x2563eb), alpha), rr);
                    }
                }
                "submit" | "button" | "reset" => {
                    let label = self.doc.attr(node, a::VALUE).map(|s| s.to_string()).unwrap_or_else(|| match input_type.as_str() {
                        "submit" => "Submit".into(),
                        "reset" => "Reset".into(),
                        _ => String::new(),
                    });
                    let w = self.text_width(&label, st);
                    self.text(&label, st, content.x + ((content.w - w) / 2.0).max(0.0), baseline, color);
                }
                "file" => {
                    // a button, then the chosen file names (the page stores them as the value)
                    let label = "Choose file";
                    let bw = self.text_width(label, st) + 16.0;
                    // everything stays inside the control's box: pages hide file controls by
                    // shrinking them to a pixel
                    self.list.push_clip(content, NO_RADII);
                    let button = Rect::new(content.x, content.y + 1.0, bw.min(content.w), (content.h - 2.0).max(0.0));
                    self.list.rounded_rect(button, rgba(Color::hex(0xe5e7eb), alpha), [3.0; 4]);
                    self.list.stroke(button, 1.0, rgba(Color::hex(0x9ca3af), alpha), [3.0; 4]);
                    self.text(label, st, button.x + 8.0, baseline, rgba(Color::hex(0x111827), alpha));
                    let chosen = self.form_values.get(&node).filter(|v| !v.is_empty()).cloned().unwrap_or_else(|| "No file chosen".into());
                    self.text(&chosen, st, button.x + bw + 8.0, baseline, color);
                    self.list.pop_clip();
                }
                "range" | "color" => {}
                _ => {
                    let value = self.form_values.get(&node).cloned().or_else(|| self.doc.attr(node, a::VALUE).map(|s| s.to_string())).unwrap_or_default();
                    self.text_field(node, &value, st, content, alpha);
                }
            },
            a::TEXTAREA => {
                let value = self.form_values.get(&node).cloned().unwrap_or_else(|| self.doc.text_content(node));
                self.text_field(node, &value, st, content, alpha);
            }
            a::SELECT if crate::page::list_box_rows(self.doc, node) > 0 => self.list_box(node, st, content, alpha),
            a::SELECT => {
                let label = self.form_values.get(&node).cloned().unwrap_or_else(|| {
                    let opts: Vec<NodeId> = self.doc.descendants(node).filter(|&n| self.doc.tag(n) == a::OPTION).collect();
                    let chosen = opts.iter().copied().find(|&o| self.doc.attr(o, a::SELECTED).is_some()).or(opts.first().copied());
                    chosen.map(|o| self.doc.text_content(o).trim().to_string()).unwrap_or_default()
                });
                self.list.push_clip(content, NO_RADII);
                self.text(&label, st, content.x, baseline, color);
                self.list.pop_clip();
                // drop-down arrow in the right padding
                let ax = rect.right() - bw[1] - 14.0;
                self.text("\u{25be}", st, ax, baseline, rgba(st.color, alpha * 0.7));
            }
            a::IFRAME | a::VIDEO | a::AUDIO | a::OBJECT | a::EMBED => {
                // embedded content is not loaded: show a quiet placeholder
                self.list.rect(content, rgba(Color::rgba(128, 128, 128, 36), alpha));
                let label = match tag {
                    a::IFRAME => "frame not loaded",
                    a::VIDEO => "video",
                    a::AUDIO => "audio",
                    _ => "embedded content",
                };
                if content.w > 90.0 && content.h > 20.0 {
                    let mut ls = st.clone();
                    ls.font_size = 12.0;
                    let w = self.text_width(label, &ls);
                    self.text(label, &ls, content.x + ((content.w - w) / 2.0).max(0.0), content.y + content.h / 2.0 + 4.0, rgba(Color::rgba(128, 128, 128, 255), alpha));
                }
            }
            _ => {}
        }
    }
}

/// Paint the document. The returned list's `Glyphs` spans index `tree.glyphs`.
pub fn paint(tree: &mut LayoutTree, input: PaintInput) -> PaintOutput {
    paint_with(tree, input, None, None)
}

/// `paint`, with the document's selection (and find-in-page matches) highlighted.
pub(crate) fn paint_with<'a>(tree: &mut LayoutTree, input: PaintInput<'a>, sel: Option<&'a crate::page::select::SelPaint<'a>>, find: Option<&'a crate::page::find::FindPaint>) -> PaintOutput {
    let mut out = PaintOutput { list: DrawList::new(), canvas: Rgba::WHITE, hits: HitList::default(), own_canvas: false };
    if tree.root == NO_BOX {
        return out;
    }
    // drop glyphs generated by the previous paint
    tree.glyphs.truncate(tree.glyph_base as usize);
    let glyphs = std::mem::take(&mut tree.glyphs);

    // The root's background (or the body's, when the root has none) covers the whole canvas.
    let root = tree.root;
    let mut canvas_box = root;
    let has_bg = |b: BoxId| {
        let st = input.styles.style(tree.boxes[b as usize].style);
        !st.background_color.is_transparent() || st.background.is_some()
    };
    if !has_bg(root) {
        let body = input.doc.body();
        if body != NO_NODE {
            if let Some(bb) = tree.children(root).find(|&c| tree.boxes[c as usize].node == body) {
                if has_bg(bb) {
                    canvas_box = bb;
                }
            }
        }
    }
    let canvas_style = input.styles.rc(tree.boxes[canvas_box as usize].style);
    out.own_canvas = !canvas_style.background_color.is_transparent();
    if canvas_style.background_color.a == 255 {
        out.canvas = rgba(canvas_style.background_color, 1.0);
    } else if !canvas_style.background_color.is_transparent() {
        // translucent canvas colours are composited over white
        let c = canvas_style.background_color;
        let a = c.a as f32 / 255.0;
        let mix = |v: u8| (v as f32 * a + 255.0 * (1.0 - a)).round() as u8;
        out.canvas = Rgba::rgb(mix(c.r), mix(c.g), mix(c.b));
    }

    let tree_ref: &LayoutTree = tree;
    let (vw, vh) = (input.viewport_w, input.viewport_h);
    let mut p = Painter::new(tree_ref, input, glyphs, canvas_box, false);
    p.sel = sel;
    p.find = find;
    if canvas_style.background.is_some() {
        let area = Rect::new(0.0, 0.0, tree_ref.width.max(vw), tree_ref.height.max(vh));
        let ctx = p.ctx(&canvas_style);
        if let Some(layers) = &canvas_style.background {
            for layer in layers.iter().rev() {
                p.bg_layer(layer, area, NO_RADII, 1.0, &ctx);
            }
        }
    }
    p.paint_context(Deferred { id: root, ox: 0.0, oy: 0.0, alpha: 1.0, z: 0, env: NO_ENV, fixed: false, sc: true, cb: 0 });
    p.top_layer(vw, vh);
    let Painter { glyphs, list, hits, env_tree, modal, .. } = p;
    tree.glyphs = glyphs;
    out.list = list;
    out.hits = HitList::new(hits, env_tree, modal);
    out
}

impl<'a> Painter<'a> {
    fn new(tree: &'a LayoutTree, input: PaintInput<'a>, glyphs: Vec<LGlyph>, skip_bg: BoxId, record_only: bool) -> Painter<'a> {
        Painter {
            doc: input.doc,
            styles: input.styles,
            tree,
            fonts: input.fonts,
            glyphs,
            list: DrawList::new(),
            images: input.images,
            bg_images: input.bg_images,
            form_values: input.form_values,
            focus: input.focus,
            caret_on: input.caret_on,
            fields: input.fields,
            clips: Vec::new(),
            env_ids: Vec::new(),
            cb_clip_len: 0,
            deferred: Vec::new(),
            in_fixed: false,
            skip_bg,
            hits: Vec::new(),
            env_tree: Vec::new(),
            frames: Vec::new(),
            item_root: NO_BOX,
            item_ctx: false,
            root_mark: None,
            top_set: input.doc.top_layer.iter().copied().collect(),
            modal: None,
            depth: 0,
            record_only,
            sel: None,
            recorded: 0,
            find: None,
        }
    }
}
