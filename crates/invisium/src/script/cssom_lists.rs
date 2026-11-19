//! Serialisers for list-valued computed values: background layers, images, shadows,
//! transitions and animations, `content`, custom properties, and the initial values of
//! properties the engine does not implement.

use super::cssom::{color, num, px};
use super::cssom_values::len;
use crate::anim::easing::{Easing, StepPos};
use crate::anim::{Direction, Fill};
use crate::atom::Atom;
use crate::css::properties::TransProp;
use crate::css::values::{BgSize, ContentItem, GradientDir, Image, LenCtx, RadialSize};
use crate::style::*;

pub(crate) fn shadows(list: Option<&[Shadow]>) -> String {
    let Some(list) = list.filter(|l| !l.is_empty()) else { return "none".into() };
    list.iter()
        .map(|s| {
            let mut t = format!("{} {} {} {} {}", color(s.color), px(s.x), px(s.y), px(s.blur), px(s.spread));
            if s.inset {
                t.push_str(" inset");
            }
            t
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// A CSS string literal.
pub(crate) fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\a "),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\{:x} ", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub(crate) fn content(items: Option<&[ContentItem]>) -> String {
    let Some(items) = items else { return "normal".into() };
    if items.is_empty() {
        return "none".into();
    }
    items
        .iter()
        .map(|i| match i {
            ContentItem::Str(s) => quote(s),
            ContentItem::Attr(a) => format!("attr({})", a.as_str()),
            ContentItem::OpenQuote => "open-quote".into(),
            ContentItem::CloseQuote => "close-quote".into(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

// ───────────────────────────── backgrounds ─────────────────────────────

/// One value per background layer (one layer when there is no image).
pub(crate) fn bg_list(s: &ComputedStyle, f: impl Fn(&BgLayer) -> String) -> String {
    match s.background.as_deref().filter(|l| !l.is_empty()) {
        Some(layers) => layers.iter().map(f).collect::<Vec<_>>().join(", "),
        None => f(&BgLayer::default()),
    }
}

fn stops(list: &[crate::css::values::Stop], cx: &LenCtx) -> String {
    list.iter()
        .map(|s| match &s.pos {
            Some(p) => format!("{} {}", color(s.color), len(p, cx)),
            None => color(s.color),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) fn image(i: &Image, cx: &LenCtx) -> String {
    match i {
        Image::None => "none".into(),
        Image::Url(u) => format!("url({})", quote(u)),
        Image::Linear { dir, stops: st, repeating } => {
            let d = match dir {
                GradientDir::Angle(a) if (*a - 180.0).abs() < 1e-4 => String::new(),
                GradientDir::Angle(a) => format!("{}deg, ", num(*a)),
                GradientDir::Corner(h, v) => {
                    let mut w = vec![];
                    match v {
                        -1 => w.push("top"),
                        1 => w.push("bottom"),
                        _ => {}
                    }
                    match h {
                        -1 => w.push("left"),
                        1 => w.push("right"),
                        _ => {}
                    }
                    if w == ["bottom"] {
                        String::new()
                    } else {
                        format!("to {}, ", w.join(" "))
                    }
                }
            };
            format!("{}linear-gradient({d}{})", if *repeating { "repeating-" } else { "" }, stops(st, cx))
        }
        Image::Radial { circle, size, center, stops: st, repeating } => {
            let mut head: Vec<String> = Vec::new();
            if *circle {
                head.push("circle".into());
            }
            match size {
                RadialSize::FarthestCorner => {}
                RadialSize::ClosestSide => head.push("closest-side".into()),
                RadialSize::FarthestSide => head.push("farthest-side".into()),
                RadialSize::ClosestCorner => head.push("closest-corner".into()),
                RadialSize::Explicit(a, b) => {
                    head.push(if *circle { len(a, cx) } else { format!("{} {}", len(a, cx), len(b, cx)) })
                }
            }
            let at = format!("{} {}", len(&center.0, cx), len(&center.1, cx));
            if at != "50% 50%" {
                head.push(format!("at {at}"));
            }
            let head = if head.is_empty() { String::new() } else { format!("{}, ", head.join(" ")) };
            format!("{}radial-gradient({head}{})", if *repeating { "repeating-" } else { "" }, stops(st, cx))
        }
    }
}

pub(crate) fn bg_size(b: &BgSize, cx: &LenCtx) -> String {
    match b {
        BgSize::Auto => "auto".into(),
        BgSize::Cover => "cover".into(),
        BgSize::Contain => "contain".into(),
        BgSize::Explicit(a, b) => {
            let a = a.as_ref().map_or("auto".into(), |l| len(l, cx));
            match b {
                Some(b) => format!("{a} {}", len(b, cx)),
                None => a,
            }
        }
    }
}

pub(crate) fn repeat(r: (bool, bool)) -> &'static str {
    match r {
        (true, true) => "repeat",
        (true, false) => "repeat-x",
        (false, true) => "repeat-y",
        (false, false) => "no-repeat",
    }
}

// ───────────────────────────── timing ─────────────────────────────

pub(crate) fn times(list: Option<&[f32]>) -> String {
    match list.filter(|l| !l.is_empty()) {
        Some(l) => l.iter().map(|ms| format!("{}s", num(ms / 1000.0))).collect::<Vec<_>>().join(", "),
        None => "0s".into(),
    }
}

pub(crate) fn easing(e: &Easing) -> String {
    match e {
        Easing::Linear => "linear".into(),
        Easing::Bezier(a, b, c, d) => match (*a, *b, *c, *d) {
            (0.25, 0.1, 0.25, 1.0) => "ease".into(),
            (0.42, 0.0, 1.0, 1.0) => "ease-in".into(),
            (0.0, 0.0, 0.58, 1.0) => "ease-out".into(),
            (0.42, 0.0, 0.58, 1.0) => "ease-in-out".into(),
            _ => format!("cubic-bezier({}, {}, {}, {})", num(*a), num(*b), num(*c), num(*d)),
        },
        Easing::Steps(n, pos) => match pos {
            StepPos::End => format!("steps({n})"),
            StepPos::Start => format!("steps({n}, start)"),
            StepPos::None => format!("steps({n}, jump-none)"),
            StepPos::Both => format!("steps({n}, jump-both)"),
        },
        Easing::Points(p) => {
            format!("linear({})", p.iter().map(|(x, y)| format!("{} {}%", num(*y), num(x * 100.0))).collect::<Vec<_>>().join(", "))
        }
    }
}

pub(crate) fn easings(list: Option<&[Easing]>) -> String {
    match list.filter(|l| !l.is_empty()) {
        Some(l) => l.iter().map(easing).collect::<Vec<_>>().join(", "),
        None => "ease".into(),
    }
}

pub(crate) fn trans_prop(p: &TransProp) -> String {
    match p {
        TransProp::All => "all".into(),
        TransProp::None => "none".into(),
        TransProp::Prop(id) => id.name().into(),
        TransProp::Other => "all".into(),
    }
}

pub(crate) fn trans_props(s: &ComputedStyle) -> String {
    match s.transitions.as_deref().map(|t| &t.props[..]).filter(|l| !l.is_empty()) {
        Some(l) => l.iter().map(trans_prop).collect::<Vec<_>>().join(", "),
        None => "all".into(),
    }
}

pub(crate) fn anim_names(s: &ComputedStyle) -> String {
    match s.animations.as_deref().map(|a| &a.names[..]).filter(|l| !l.is_empty()) {
        Some(l) => l.iter().map(|n| if *n == Atom::NONE { "none" } else { n.as_str() }).collect::<Vec<_>>().join(", "),
        None => "none".into(),
    }
}

/// One value per animation (as many as there are names, at least one).
pub(crate) fn anim_list(s: &ComputedStyle, f: impl Fn(&AnimStyle, usize) -> String) -> String {
    let empty = AnimStyle::default();
    let a = s.animations.as_deref().unwrap_or(&empty);
    let n = a.names.len().max(1);
    (0..n).map(|i| f(a, i)).collect::<Vec<_>>().join(", ")
}

pub(crate) fn iterations(n: f32) -> String {
    if n.is_infinite() {
        "infinite".into()
    } else {
        num(n)
    }
}

pub(crate) fn direction(d: Direction) -> &'static str {
    match d {
        Direction::Normal => "normal",
        Direction::Reverse => "reverse",
        Direction::Alternate => "alternate",
        Direction::AlternateReverse => "alternate-reverse",
    }
}

pub(crate) fn fill(f: Fill) -> &'static str {
    match f {
        Fill::None => "none",
        Fill::Forwards => "forwards",
        Fill::Backwards => "backwards",
        Fill::Both => "both",
    }
}

// ───────────────────────────── custom properties ─────────────────────────────

/// `--name`: the computed token text (after `var()` substitution), trimmed; `None` when unset
/// or guaranteed-invalid (a cycle, a missing reference: stored as `initial`). `@property`
/// registrations: `inherits: false` reads the element's own value, unset reads the initial
/// value. Names are compared as text: a name from script is never interned.
pub(crate) fn custom(cx: &super::cssom::Ctx, name: &str) -> Option<String> {
    let s = cx.s;
    let reg = cx.registered.iter().find(|(k, _)| k.as_str() == name).map(|(_, r)| r);
    let found: Option<&str> = match reg {
        Some((false, _)) => s.vars_local.as_deref().and_then(|l| l.iter().rev().find(|(k, _)| k.as_str() == name)).map(|(_, v)| &**v),
        _ => {
            let mut m = s.vars.as_deref();
            let mut hit = None;
            while let Some(cur) = m {
                if let Some((_, v)) = cur.own.iter().rev().find(|(k, _)| k.as_str() == name) {
                    hit = Some(&**v);
                    break;
                }
                m = cur.parent.as_deref();
            }
            hit
        }
    };
    let found = found.filter(|v| !v.trim().eq_ignore_ascii_case("initial"));
    found.or_else(|| reg.and_then(|r| r.1.as_deref())).map(|v| v.trim().to_string())
}
