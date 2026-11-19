//! Resolved values for `getComputedStyle`, as the CSSOM standard defines them: computed values
//! written back as CSS text, except that sizes, margins, paddings and positioned insets of an
//! element with a box are the USED values in pixels, and grid track lists of a grid container
//! with a box are the sizes layout gave the tracks. Shorthands are serialised from their
//! longhands; logical properties read the physical ones they map to.
//!
//! Everything here is a pure function of the computed style and the box: the native in
//! `natives_cssom.rs` brings style and layout up to date once, then reads as many properties as
//! the script asks for.

use super::cssom_values as v;
use crate::css::properties::prop_from_name;
use crate::css::values::{Color, LenCtx, Size};
use crate::layout::{BoxKind, LBox, LayoutTree};
use crate::style::*;

/// What a resolved value may depend on besides the computed style.
pub(crate) struct Ctx<'a> {
    pub s: &'a ComputedStyle,
    /// The element's principal box (absent for `display: none`, `contents`, no layout yet).
    pub bx: Option<&'a LBox>,
    /// The layout tree and the box's id, for grid tracks (children of the box).
    pub tree: Option<(&'a LayoutTree, u32)>,
    /// Lengths: font size, root font size, viewport.
    pub len: LenCtx,
    /// Width and height of the containing block (insets of positioned boxes).
    pub cb: (f32, f32),
    /// Absolutely positioned boxes: the border box's offset from the containing block's
    /// padding edge (x, y).
    pub abs: Option<(f32, f32)>,
    /// `@property` registrations: name -> (inherits, initial value).
    pub registered: &'a std::collections::HashMap<crate::atom::Atom, (bool, Option<std::rc::Rc<str>>)>,
}

impl Ctx<'_> {
    /// The box's content-box size.
    pub fn content(&self) -> Option<(f32, f32)> {
        let b = self.bx?;
        let bw = self.s.border_width;
        Some(((b.w - b.pad[1] - b.pad[3] - bw[1] - bw[3]).max(0.0), (b.h - b.pad[0] - b.pad[2] - bw[0] - bw[2]).max(0.0)))
    }
    /// A box with geometry of its own (inline boxes have none: they are line fragments).
    pub fn solid_box(&self) -> Option<&LBox> {
        self.bx.filter(|b| !matches!(b.kind, BoxKind::Inline | BoxKind::Text | BoxKind::Break))
    }
}

/// A number as CSS writes it: at most six significant digits, no trailing zeros, no `-0`.
pub(crate) fn num(x: f32) -> String {
    num64(x as f64)
}

/// `num` for a double: tiny and huge magnitudes in exponent form (`6.12323e-17`), as
/// browsers print them.
pub(crate) fn num64(x: f64) -> String {
    if !x.is_finite() || x == 0.0 {
        return "0".into();
    }
    let e = x.abs().log10().floor() as i32;
    if !(-6..21).contains(&e) {
        let s = format!("{x:.5e}");
        let (m, exp) = s.split_once('e').unwrap_or((&s, "0"));
        let m = if m.contains('.') { m.trim_end_matches('0').trim_end_matches('.') } else { m };
        return format!("{m}e{exp}");
    }
    let digits = (5 - e).clamp(0, 12) as usize;
    let s = format!("{x:.digits$}");
    let s = if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s };
    if s == "-0" {
        "0".into()
    } else {
        s
    }
}

/// Pixels, rounded to thousandths the way browsers print layout values.
pub(crate) fn px(x: f32) -> String {
    let r = ((x as f64) * 1000.0).round() / 1000.0;
    format!("{}px", num(r as f32))
}

pub(crate) fn color(c: Color) -> String {
    if c.a == 255 {
        return format!("rgb({}, {}, {})", c.r, c.g, c.b);
    }
    // the shortest alpha that maps back to the same byte (128 -> 0.5, not 0.502)
    let a = c.a as f32 / 255.0;
    let two = (a * 100.0).round() / 100.0;
    let alpha = if (two * 255.0).round() as u8 == c.a { two } else { (a * 1000.0).round() / 1000.0 };
    format!("rgba({}, {}, {}, {})", c.r, c.g, c.b, num(alpha))
}

/// A computed `Size` without a basis: lengths in px, percentages as written.
pub(crate) fn size(s: &Size, auto: &str) -> String {
    match s {
        Size::Px(p) => px(*p),
        Size::Pct(p) => format!("{}%", num(*p)),
        Size::MinContent => "min-content".into(),
        Size::MaxContent => "max-content".into(),
        Size::FitContent => "fit-content".into(),
        Size::Calc(c) => v::calc(c),
        Size::Auto => auto.into(),
    }
}

/// Every longhand `getComputedStyle` lists (`length`, `item(i)`), in the order browsers use.
pub(crate) const LONGHANDS: &[&str] = &[
    "align-content", "align-items", "align-self", "animation-delay", "animation-direction",
    "animation-duration", "animation-fill-mode", "animation-iteration-count", "animation-name",
    "animation-play-state", "animation-timing-function", "aspect-ratio", "backdrop-filter",
    "background-attachment", "background-clip", "background-color", "background-image",
    "background-origin", "background-position", "background-repeat", "background-size",
    "border-bottom-color", "border-bottom-left-radius", "border-bottom-right-radius",
    "border-bottom-style", "border-bottom-width", "border-collapse", "border-left-color",
    "border-left-style", "border-left-width", "border-right-color", "border-right-style",
    "border-right-width", "border-spacing", "border-top-color", "border-top-left-radius",
    "border-top-right-radius", "border-top-style", "border-top-width", "bottom", "box-shadow",
    "box-sizing", "clear", "color", "column-gap", "contain", "content", "cursor", "display",
    "filter", "flex-basis", "flex-direction", "flex-grow", "flex-shrink", "flex-wrap", "float",
    "font-family", "font-size", "font-style", "font-weight", "grid-auto-columns", "grid-auto-flow",
    "grid-auto-rows", "grid-column-end", "grid-column-start", "grid-row-end", "grid-row-start",
    "grid-template-areas", "grid-template-columns", "grid-template-rows", "height", "isolation",
    "justify-content", "justify-items", "justify-self", "left", "letter-spacing", "line-height",
    "list-style-type", "margin-bottom", "margin-left", "margin-right", "margin-top", "mask-image",
    "max-height", "max-width", "min-height", "min-width", "mix-blend-mode", "object-fit", "opacity",
    "order", "outline-color", "outline-offset", "outline-style", "outline-width", "overflow-wrap",
    "overflow-x", "overflow-y", "padding-bottom", "padding-left", "padding-right", "padding-top",
    "pointer-events", "position", "right", "rotate", "row-gap", "scale", "table-layout",
    "text-align", "text-decoration-color", "text-decoration-line", "text-indent", "text-overflow",
    "text-transform", "top", "transform", "transform-origin", "transition-delay",
    "transition-duration", "transition-property", "transition-timing-function", "translate",
    "vertical-align", "visibility", "white-space", "width", "will-change", "word-break",
    "word-spacing", "z-index", "-webkit-text-fill-color",
];

/// The resolved value of `name` (lower-case), or `None` for a property this engine does not know.
pub(crate) fn resolve(name: &str, cx: &Ctx) -> Option<String> {
    if let Some(out) = longhand(name, cx).or_else(|| super::cssom_shorthand::shorthand(name, cx)) {
        return Some(out);
    }
    // logical and prefixed names read the physical property they map to
    if let Some(p) = prop_from_name(name) {
        let canon = p.name();
        if canon != name {
            return longhand(canon, cx).or_else(|| super::cssom_shorthand::shorthand(canon, cx));
        }
    }
    None
}

fn kebab<T: std::fmt::Debug>(e: T) -> String {
    let d = format!("{e:?}");
    let mut out = String::with_capacity(d.len() + 4);
    for (i, ch) in d.chars().enumerate() {
        if ch.is_ascii_uppercase() && i > 0 {
            out.push('-');
        }
        out.push(ch.to_ascii_lowercase());
    }
    out
}

/// Used margin / padding / size when there is a box, computed value otherwise.
fn edge(cx: &Ctx, i: usize, margin: bool) -> String {
    let s = cx.s;
    let v = if margin { &s.margin[i] } else { &s.padding[i] };
    match (cx.solid_box(), cx.bx) {
        (Some(b), _) => px(if margin { b.margin[i] } else { b.pad[i] }),
        // inline boxes keep no edges of their own: percentages of the containing block's width
        (None, Some(_)) => px(v.px(cx.cb.0)),
        (None, None) => size(v, "auto"),
    }
}

/// `top`, `right`, `bottom`, `left` (i = 0..4). A positioned element with a box reads used
/// values: `auto` on a relative box is the negated opposite side (or 0), on an absolute box
/// the distance layout put it at from the containing block's padding edge.
fn inset(cx: &Ctx, i: usize) -> String {
    let s = cx.s;
    let v = &s.inset[i];
    let Some(b) = cx.solid_box().filter(|_| s.is_positioned()) else { return size(v, "auto") };
    let basis = |k: usize| if k == 0 || k == 2 { cx.cb.1 } else { cx.cb.0 };
    if !v.is_auto() {
        return px(v.px(basis(i)));
    }
    if let (true, Some((x, y))) = (s.is_out_of_flow(), cx.abs) {
        let m = b.margin;
        return px(match i {
            0 => y - m[0],
            1 => cx.cb.0 - (x + b.w + m[1]),
            2 => cx.cb.1 - (y + b.h + m[2]),
            _ => x - m[3],
        });
    }
    let opp = &s.inset[(i + 2) % 4];
    if opp.is_auto() {
        "0px".into()
    } else {
        px(-opp.px(basis(i)))
    }
}

fn border_width(s: &ComputedStyle, i: usize) -> String {
    // a border whose style is none or hidden has no width
    if matches!(s.border_style[i], BorderStyle::None | BorderStyle::Hidden) {
        "0px".into()
    } else {
        px(s.border_width[i])
    }
}

pub(crate) fn border_color(s: &ComputedStyle, i: usize) -> String {
    color(if s.border_color_set & (1 << i) != 0 { s.border_color[i] } else { s.color })
}

fn box_size(cx: &Ctx, height: bool) -> String {
    let s = cx.s;
    if let Some(b) = cx.solid_box() {
        let used = if height {
            if s.box_sizing == BoxSizing::BorderBox { b.h } else { b.h - b.pad[0] - b.pad[2] - s.border_width[0] - s.border_width[2] }
        } else if s.box_sizing == BoxSizing::BorderBox {
            b.w
        } else {
            b.w - b.pad[1] - b.pad[3] - s.border_width[1] - s.border_width[3]
        };
        return px(used.max(0.0));
    }
    if cx.bx.is_some() {
        // a non-replaced inline box: `width` and `height` do not apply
        return "auto".into();
    }
    size(if height { &s.height } else { &s.width }, "auto")
}

fn align(a: Align) -> String {
    kebab(a)
}

pub(crate) fn longhand(name: &str, cx: &Ctx) -> Option<String> {
    let s = cx.s;
    Some(match name {
        "display" => kebab(s.display),
        "position" => kebab(s.position),
        "float" => if s.is_out_of_flow() { "none".into() } else { kebab(s.float) },
        "clear" => kebab(s.clear),
        "box-sizing" => kebab(s.box_sizing),
        "visibility" => kebab(s.visibility),
        "opacity" => num(s.opacity),
        "z-index" => s.z_index.map_or("auto".into(), |z| z.to_string()),
        "overflow-x" => kebab(s.overflow_x),
        "overflow-y" => kebab(s.overflow_y),
        "width" => box_size(cx, false),
        "height" => box_size(cx, true),
        "min-width" => size(&s.min_width, "auto"),
        "min-height" => size(&s.min_height, "auto"),
        "max-width" => size(&s.max_width, "none"),
        "max-height" => size(&s.max_height, "none"),
        "margin-top" => edge(cx, 0, true),
        "margin-right" => edge(cx, 1, true),
        "margin-bottom" => edge(cx, 2, true),
        "margin-left" => edge(cx, 3, true),
        "padding-top" => edge(cx, 0, false),
        "padding-right" => edge(cx, 1, false),
        "padding-bottom" => edge(cx, 2, false),
        "padding-left" => edge(cx, 3, false),
        "top" => inset(cx, 0),
        "right" => inset(cx, 1),
        "bottom" => inset(cx, 2),
        "left" => inset(cx, 3),
        "border-top-width" => border_width(s, 0),
        "border-right-width" => border_width(s, 1),
        "border-bottom-width" => border_width(s, 2),
        "border-left-width" => border_width(s, 3),
        "border-top-style" => kebab(s.border_style[0]),
        "border-right-style" => kebab(s.border_style[1]),
        "border-bottom-style" => kebab(s.border_style[2]),
        "border-left-style" => kebab(s.border_style[3]),
        "border-top-color" => border_color(s, 0),
        "border-right-color" => border_color(s, 1),
        "border-bottom-color" => border_color(s, 2),
        "border-left-color" => border_color(s, 3),
        "border-top-left-radius" => size(&s.border_radius[0], "0px"),
        "border-top-right-radius" => size(&s.border_radius[1], "0px"),
        "border-bottom-right-radius" => size(&s.border_radius[2], "0px"),
        "border-bottom-left-radius" => size(&s.border_radius[3], "0px"),
        "border-collapse" => if s.border_collapse { "collapse".into() } else { "separate".into() },
        "border-spacing" => v::pair_px(s.border_spacing.0, s.border_spacing.1),
        "table-layout" => if s.table_layout_fixed { "fixed".into() } else { "auto".into() },
        "outline-width" => if s.outline_style == BorderStyle::None { "0px".into() } else { px(s.outline_width) },
        "outline-style" => kebab(s.outline_style),
        "outline-color" => color(if s.outline_color_set { s.outline_color } else { s.color }),
        "outline-offset" => px(s.outline_offset),
        "color" => color(s.color),
        "background-color" => color(s.background_color),
        "-webkit-text-fill-color" => color(s.text_fill.unwrap_or(s.color)),
        "font-size" => px(s.font_size),
        "font-weight" => s.font_weight.to_string(),
        "font-style" => if s.italic { "italic".into() } else { "normal".into() },
        "font-family" => v::families(&s.font_family),
        "line-height" => match s.line_height {
            LineHeight::Normal => "normal".into(),
            LineHeight::Number(n) => px(n * s.font_size),
            LineHeight::Px(p) => px(p),
        },
        "text-align" => match s.text_align {
            TextAlign::Left => "start".into(),
            TextAlign::BlockCenter => "-webkit-center".into(),
            other => kebab(other),
        },
        "text-decoration-line" => v::deco_line(s.text_decoration_own),
        "text-decoration-color" | "caret-color" => color(s.color),
        "text-transform" => kebab(s.text_transform),
        "text-indent" => px(s.text_indent),
        "letter-spacing" => if s.letter_spacing == 0.0 { "normal".into() } else { px(s.letter_spacing) },
        "word-spacing" => px(s.word_spacing),
        "white-space" => kebab(s.white_space),
        "vertical-align" => match s.vertical_align {
            VAlign::Length(l) => px(l),
            other => kebab(other),
        },
        "word-break" => if s.break_all { "break-all".into() } else { "normal".into() },
        "overflow-wrap" => kebab(s.overflow_wrap),
        "text-overflow" => if s.text_overflow_ellipsis { "ellipsis".into() } else { "clip".into() },
        "list-style-type" => kebab(s.list_style),
        "cursor" => match s.cursor {
            Cursor::ResizeH => "ew-resize".into(),
            Cursor::ResizeV => "ns-resize".into(),
            other => kebab(other),
        },
        "pointer-events" => if s.pointer_events { "auto".into() } else { "none".into() },
        "flex-direction" => kebab(s.flex_direction),
        "flex-wrap" => kebab(s.flex_wrap),
        "justify-content" => align(s.justify_content),
        "align-items" => align(s.align_items),
        "align-self" => align(s.align_self),
        "align-content" => align(s.align_content),
        "justify-items" => align(s.justify_items),
        "justify-self" => align(s.justify_self),
        "flex-grow" => num(s.flex_grow),
        "flex-shrink" => num(s.flex_shrink),
        "flex-basis" => size(&s.flex_basis, "auto"),
        "order" => s.order.to_string(),
        "row-gap" => v::gap(&s.row_gap),
        "column-gap" => v::gap(&s.column_gap),
        "grid-template-columns" => v::grid_template(cx, false),
        "grid-template-rows" => v::grid_template(cx, true),
        "grid-auto-rows" => s.grid_auto_rows.as_deref().map_or("auto".into(), |t| v::tracks(t, &cx.len)),
        // not kept by the computed style
        "grid-auto-columns" => String::new(),
        "grid-auto-flow" => if s.grid_auto_flow_column { "column".into() } else { "row".into() },
        "grid-template-areas" => s.grid_template_areas.as_deref().map_or("none".into(), v::areas),
        "grid-column-start" => v::grid_line(s.grid_column.0, s.grid_area),
        "grid-column-end" => v::grid_line(s.grid_column.1, s.grid_area),
        "grid-row-start" => v::grid_line(s.grid_row.0, s.grid_area),
        "grid-row-end" => v::grid_line(s.grid_row.1, s.grid_area),
        "transform" => v::transform(cx),
        "transform-origin" => v::transform_origin(cx),
        "translate" => s.translate.as_ref().map_or("none".into(), |(x, y)| v::translate(x, y)),
        "rotate" => if s.rotate == 0.0 { "none".into() } else { format!("{}deg", num(s.rotate)) },
        "scale" => match s.scale {
            (x, y) if x == 1.0 && y == 1.0 => "none".into(),
            (x, y) if x == y => num(x),
            (x, y) => format!("{} {}", num(x), num(y)),
        },
        "box-shadow" => v::shadows(s.box_shadow.as_deref()),
        "content" => v::content(s.content.as_deref()),
        "object-fit" => kebab(s.object_fit),
        "aspect-ratio" => s.aspect_ratio.map_or("auto".into(), |r| format!("{} / 1", num(r))),
        "isolation" => if s.stacking & SC_ISOLATE != 0 { "isolate".into() } else { "auto".into() },
        // only "something is set" is kept for these (see the report): unset is exact
        "filter" => v::bit_or(s.stacking & SC_FILTER, "none"),
        "backdrop-filter" => v::bit_or(s.stacking & SC_BACKDROP, "none"),
        "will-change" => v::bit_or(s.stacking & SC_WILL_CHANGE, "auto"),
        "contain" => v::bit_or(s.stacking & SC_CONTAIN, "none"),
        "mix-blend-mode" => v::bit_or(s.stacking & SC_BLEND, "normal"),
        "mask-image" => v::bit_or(s.masked as u8, "none"),
        "background-image" => v::bg_list(s, |l| v::image(&l.image, &cx.len)),
        "background-size" => v::bg_list(s, |l| v::bg_size(&l.size, &cx.len)),
        "background-position" => v::bg_list(s, |l| format!("{} {}", v::len(&l.pos.0, &cx.len), v::len(&l.pos.1, &cx.len))),
        "background-repeat" => v::bg_list(s, |l| v::repeat(l.repeat).into()),
        "background-clip" => if s.bg_clip_text { "text".into() } else { v::bg_list(s, |_| "border-box".into()) },
        "background-origin" => v::bg_list(s, |_| "padding-box".into()),
        "background-attachment" => v::bg_list(s, |_| "scroll".into()),
        "transition-property" => v::trans_props(s),
        "transition-duration" => v::times(s.transitions.as_deref().map(|t| &t.durations[..])),
        "transition-delay" => v::times(s.transitions.as_deref().map(|t| &t.delays[..])),
        "transition-timing-function" => v::easings(s.transitions.as_deref().map(|t| &t.easings[..])),
        "animation-name" => v::anim_names(s),
        "animation-duration" => v::times(s.animations.as_deref().map(|a| &a.durations[..])),
        "animation-delay" => v::times(s.animations.as_deref().map(|a| &a.delays[..])),
        "animation-timing-function" => v::easings(s.animations.as_deref().map(|a| &a.easings[..])),
        "animation-iteration-count" => v::anim_list(s, |a, i| v::iterations(cyc(&a.iterations, i, 1.0))),
        "animation-direction" => v::anim_list(s, |a, i| v::direction(cyc(&a.directions, i, crate::anim::Direction::Normal)).into()),
        "animation-fill-mode" => v::anim_list(s, |a, i| v::fill(cyc(&a.fills, i, crate::anim::Fill::None)).into()),
        "animation-play-state" => v::anim_list(s, |a, i| if cyc(&a.paused, i, false) { "paused".into() } else { "running".into() }),
        _ if name.starts_with("--") => v::custom(cx, name)?,
        _ => return None,
    })
}
