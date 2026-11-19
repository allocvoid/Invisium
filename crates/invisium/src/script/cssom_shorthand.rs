//! Shorthands in `getComputedStyle`: serialised from the resolved values of their longhands,
//! with the shortest form browsers print (or the empty string when the longhands cannot be
//! written as one shorthand, e.g. `border` with four different sides).

use super::cssom::{longhand, Ctx};
use super::cssom_values as v;
use crate::css::values::GridLine;
use crate::style::*;

fn get(name: &str, cx: &Ctx) -> String {
    longhand(name, cx).unwrap_or_default()
}

/// `top right bottom left` in the shortest form.
fn four(names: [&str; 4], cx: &Ctx) -> String {
    let [t, r, b, l] = names.map(|n| get(n, cx));
    if l == r {
        if b == t {
            if r == t {
                return t;
            }
            return format!("{t} {r}");
        }
        return format!("{t} {r} {b}");
    }
    format!("{t} {r} {b} {l}")
}

fn two(a: &str, b: &str, cx: &Ctx) -> String {
    let (a, b) = (get(a, cx), get(b, cx));
    if a == b {
        a
    } else {
        format!("{a} {b}")
    }
}

fn border_side(side: &str, cx: &Ctx) -> String {
    format!(
        "{} {} {}",
        get(&format!("border-{side}-width"), cx),
        get(&format!("border-{side}-style"), cx),
        get(&format!("border-{side}-color"), cx)
    )
}

fn same_sides(sides: &[&str], cx: &Ctx) -> String {
    let all: Vec<String> = sides.iter().map(|s| border_side(s, cx)).collect();
    if all.iter().all(|x| *x == all[0]) {
        all[0].clone()
    } else {
        String::new()
    }
}

/// `grid-row` / `grid-column`: the end is left out when it is what omitting it would give.
fn grid_pair(start: GridLine, end: GridLine, area: crate::atom::Atom) -> String {
    let (a, b) = (v::grid_line(start, area), v::grid_line(end, area));
    let implied = match start {
        GridLine::Named(n, 1) => GridLine::Named(n, 1) == end,
        _ => end == GridLine::Auto && area == crate::atom::Atom::NONE,
    };
    if implied || a == b && area != crate::atom::Atom::NONE {
        a
    } else {
        format!("{a} / {b}")
    }
}

fn grid_area(s: &ComputedStyle) -> String {
    let lines = [s.grid_row.0, s.grid_column.0, s.grid_row.1, s.grid_column.1];
    let mut parts: Vec<String> = lines.iter().map(|l| v::grid_line(*l, s.grid_area)).collect();
    // drop trailing values that equal what leaving them out implies
    let default = |i: usize| -> String {
        let from = if i == 3 { 1 } else { 0 };
        match lines[from] {
            GridLine::Named(n, 1) => n.as_str().to_string(),
            _ if s.grid_area != crate::atom::Atom::NONE => s.grid_area.as_str().to_string(),
            _ => "auto".into(),
        }
    };
    while parts.len() > 1 && parts[parts.len() - 1] == default(parts.len() - 1) {
        parts.pop();
    }
    parts.join(" / ")
}

fn font(cx: &Ctx) -> String {
    let s = cx.s;
    let mut out = String::new();
    if s.italic {
        out.push_str("italic ");
    }
    if s.font_weight != 400 {
        out.push_str(&format!("{} ", s.font_weight));
    }
    out.push_str(&get("font-size", cx));
    let lh = get("line-height", cx);
    if lh != "normal" {
        out.push_str(&format!(" / {lh}"));
    }
    out.push(' ');
    out.push_str(&get("font-family", cx));
    out
}

fn background(cx: &Ctx) -> String {
    let s = cx.s;
    let layer = |l: &BgLayer| {
        format!(
            "{} {} scroll {} {} / {} padding-box {}",
            v::image(&l.image, &cx.len),
            v::repeat(l.repeat),
            v::len(&l.pos.0, &cx.len),
            v::len(&l.pos.1, &cx.len),
            v::bg_size(&l.size, &cx.len),
            if s.bg_clip_text { "text" } else { "border-box" }
        )
    };
    let default = [BgLayer::default()];
    let layers: &[BgLayer] = s.background.as_deref().filter(|l| !l.is_empty()).map_or(&default[..], |l| &l[..]);
    let n = layers.len();
    layers
        .iter()
        .enumerate()
        .map(|(i, l)| if i + 1 == n { format!("{} {}", super::cssom::color(s.background_color), layer(l)) } else { layer(l) })
        .collect::<Vec<_>>()
        .join(", ")
}

fn transition(s: &ComputedStyle) -> String {
    let empty = TransStyle::default();
    let t = s.transitions.as_deref().unwrap_or(&empty);
    let n = t.props.len().max(1);
    (0..n)
        .map(|i| {
            format!(
                "{} {}s {} {}s",
                v::trans_prop(&cyc(&t.props, i, crate::css::properties::TransProp::All)),
                super::cssom::num(cyc(&t.durations, i, 0.0) / 1000.0),
                v::easing(&cyc(&t.easings, i, crate::anim::easing::Easing::EASE)),
                super::cssom::num(cyc(&t.delays, i, 0.0) / 1000.0)
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn animation(s: &ComputedStyle) -> String {
    v::anim_list(s, |a, i| {
        let name = a.names.get(i).copied().filter(|n| *n != crate::atom::Atom::NONE).map_or("none", |n| n.as_str());
        format!(
            "{}s {} {}s {} {} {} {} {}",
            super::cssom::num(cyc(&a.durations, i, 0.0) / 1000.0),
            v::easing(&cyc(&a.easings, i, crate::anim::easing::Easing::EASE)),
            super::cssom::num(cyc(&a.delays, i, 0.0) / 1000.0),
            v::iterations(cyc(&a.iterations, i, 1.0)),
            v::direction(cyc(&a.directions, i, crate::anim::Direction::Normal)),
            v::fill(cyc(&a.fills, i, crate::anim::Fill::None)),
            if cyc(&a.paused, i, false) { "paused" } else { "running" },
            name
        )
    })
}

pub(crate) fn shorthand(name: &str, cx: &Ctx) -> Option<String> {
    let s = cx.s;
    Some(match name {
        "margin" => four(["margin-top", "margin-right", "margin-bottom", "margin-left"], cx),
        "padding" => four(["padding-top", "padding-right", "padding-bottom", "padding-left"], cx),
        "inset" => four(["top", "right", "bottom", "left"], cx),
        "border-width" => four(["border-top-width", "border-right-width", "border-bottom-width", "border-left-width"], cx),
        "border-style" => four(["border-top-style", "border-right-style", "border-bottom-style", "border-left-style"], cx),
        "border-color" => four(["border-top-color", "border-right-color", "border-bottom-color", "border-left-color"], cx),
        "border-radius" => four(
            ["border-top-left-radius", "border-top-right-radius", "border-bottom-right-radius", "border-bottom-left-radius"],
            cx,
        ),
        "border-top" | "border-right" | "border-bottom" | "border-left" => border_side(&name[7..], cx),
        "border" => same_sides(&["top", "right", "bottom", "left"], cx),
        "border-inline" => same_sides(&["left", "right"], cx),
        "border-block" => same_sides(&["top", "bottom"], cx),
        "margin-inline" => two("margin-left", "margin-right", cx),
        "margin-block" => two("margin-top", "margin-bottom", cx),
        "padding-inline" => two("padding-left", "padding-right", cx),
        "padding-block" => two("padding-top", "padding-bottom", cx),
        "inset-inline" => two("left", "right", cx),
        "inset-block" => two("top", "bottom", cx),
        "outline" => format!("{} {} {}", get("outline-color", cx), get("outline-style", cx), get("outline-width", cx)),
        "overflow" => two("overflow-x", "overflow-y", cx),
        "gap" | "grid-gap" => two("row-gap", "column-gap", cx),
        "flex" => format!("{} {} {}", get("flex-grow", cx), get("flex-shrink", cx), get("flex-basis", cx)),
        "flex-flow" => format!("{} {}", get("flex-direction", cx), get("flex-wrap", cx)),
        "place-items" => two("align-items", "justify-items", cx),
        "place-content" => two("align-content", "justify-content", cx),
        "place-self" => two("align-self", "justify-self", cx),
        "grid-column" => grid_pair(s.grid_column.0, s.grid_column.1, s.grid_area),
        "grid-row" => grid_pair(s.grid_row.0, s.grid_row.1, s.grid_area),
        "grid-area" => grid_area(s),
        "grid-template" | "grid" => {
            let (r, c) = (get("grid-template-rows", cx), get("grid-template-columns", cx));
            if r == "none" && c == "none" && s.grid_template_areas.is_none() {
                "none".into()
            } else {
                format!("{r} / {c}")
            }
        }
        "background" => background(cx),
        "font" => font(cx),
        "list-style" => format!("outside none {}", get("list-style-type", cx)),
        "text-decoration" => format!("{} solid {}", get("text-decoration-line", cx), get("text-decoration-color", cx)),
        "transition" => transition(s),
        "animation" => animation(s),
        _ => return None,
    })
}
