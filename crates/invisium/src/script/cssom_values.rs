//! Serialisers for the computed values that are more than a keyword or a length: transforms,
//! grid tracks, images, shadows, timing lists, custom properties.

pub(crate) use super::cssom_lists::*;
use super::cssom::{num, num64, px, size, Ctx};
use crate::atom::Atom;
use crate::css::values::{GridAreas, GridLine, Len, LenCtx, Size, SizeCalc, Track, TrackBreadth, TrackItem};
use crate::layout::{BoxId, NO_BOX};
use crate::style::*;

pub(crate) fn calc(c: &SizeCalc) -> String {
    fn inner(c: &SizeCalc) -> String {
        match c {
            SizeCalc::Px(v) => px(*v),
            SizeCalc::Pct(p) => format!("{}%", num(*p)),
            SizeCalc::Add(a, b) => format!("{} + {}", inner(a), inner(b)),
            SizeCalc::Sub(a, b) => format!("{} - {}", inner(a), inner(b)),
            SizeCalc::Scale(a, k) => format!("{} * {}", num(*k), inner(a)),
            SizeCalc::Min(v) => format!("min({})", v.iter().map(inner).collect::<Vec<_>>().join(", ")),
            SizeCalc::Max(v) => format!("max({})", v.iter().map(inner).collect::<Vec<_>>().join(", ")),
            SizeCalc::Clamp(a, b, c) => format!("clamp({}, {}, {})", inner(a), inner(b), inner(c)),
            SizeCalc::Round(_, a, b) => format!("round({}, {})", inner(a), inner(b)),
        }
    }
    match c {
        SizeCalc::Min(_) | SizeCalc::Max(_) | SizeCalc::Clamp(..) | SizeCalc::Round(..) => inner(c),
        _ => format!("calc({})", inner(c)),
    }
}

/// A specified length as a computed value: absolute in px, percentages kept.
pub(crate) fn len(l: &Len, cx: &LenCtx) -> String {
    match l.to_px(cx) {
        Some(p) => px(p),
        None => size(&l.to_size(cx), "auto"),
    }
}

pub(crate) fn pair_px(a: f32, b: f32) -> String {
    if a == b {
        px(a)
    } else {
        format!("{} {}", px(a), px(b))
    }
}

pub(crate) fn families(f: &[Atom]) -> String {
    let generic = ["serif", "sans-serif", "monospace", "cursive", "fantasy", "system-ui", "math", "emoji"];
    let mut out = Vec::with_capacity(f.len());
    for a in f {
        let s = a.as_str();
        let ident = !s.is_empty() && !s.starts_with(|c: char| c.is_ascii_digit()) && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        let plain = generic.contains(&s) || ident;
        out.push(if plain { s.to_string() } else { format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")) });
    }
    out.join(", ")
}

pub(crate) fn deco_line(bits: u8) -> String {
    let mut v = Vec::new();
    if bits & DECO_UNDERLINE != 0 {
        v.push("underline");
    }
    if bits & DECO_OVERLINE != 0 {
        v.push("overline");
    }
    if bits & DECO_LINE_THROUGH != 0 {
        v.push("line-through");
    }
    if v.is_empty() {
        "none".into()
    } else {
        v.join(" ")
    }
}

/// `row-gap` / `column-gap`: `normal` and `0` are one value in the computed style.
pub(crate) fn gap(s: &Size) -> String {
    match s {
        Size::Px(p) if *p == 0.0 => "normal".into(),
        other => size(other, "normal"),
    }
}

/// Only "something is set" is kept for these properties: unset reads exactly.
pub(crate) fn bit_or(bit: u8, unset: &str) -> String {
    if bit == 0 {
        unset.into()
    } else {
        String::new()
    }
}

// ───────────────────────────── grid ─────────────────────────────

fn breadth(b: &TrackBreadth, cx: &LenCtx) -> String {
    match b {
        TrackBreadth::Len(l) => len(l, cx),
        TrackBreadth::Fr(f) => format!("{}fr", num(*f)),
        TrackBreadth::Auto => "auto".into(),
        TrackBreadth::MinContent => "min-content".into(),
        TrackBreadth::MaxContent => "max-content".into(),
    }
}

fn track(t: &Track, cx: &LenCtx) -> String {
    let (a, b) = (breadth(&t.min, cx), breadth(&t.max, cx));
    // `1fr` is stored as minmax(auto, 1fr)
    if a == b || (t.min == TrackBreadth::Auto && matches!(t.max, TrackBreadth::Fr(_))) {
        b
    } else {
        format!("minmax({a}, {b})")
    }
}

fn names(n: &[Atom]) -> String {
    format!("[{}]", n.iter().map(|a| a.as_str()).collect::<Vec<_>>().join(" "))
}

/// A track list as specified (lengths absolutized).
pub(crate) fn tracks(list: &[TrackItem], cx: &LenCtx) -> String {
    let mut out: Vec<String> = Vec::with_capacity(list.len());
    for it in list {
        out.push(match it {
            TrackItem::One(t) => track(t, cx),
            TrackItem::Repeat(n, ts) => format!("repeat({n}, {})", ts.iter().map(|t| track(t, cx)).collect::<Vec<_>>().join(" ")),
            TrackItem::AutoRepeat { fit, tracks } => format!(
                "repeat({}, {})",
                if *fit { "auto-fit" } else { "auto-fill" },
                tracks.iter().map(|t| track(t, cx)).collect::<Vec<_>>().join(" ")
            ),
            TrackItem::Names(n) => names(n),
        });
    }
    out.join(" ")
}

enum Entry<'a> {
    Names(&'a [Atom]),
    Track(&'a Track),
}

fn fixed_px(b: &TrackBreadth, cx: &LenCtx, basis: f32) -> Option<f32> {
    match b {
        TrackBreadth::Len(l) => Some(l.to_px_with(cx, basis)),
        _ => None,
    }
}

/// The explicit tracks with `repeat()` expanded the way layout expands it.
fn expand<'a>(list: &'a [TrackItem], cx: &LenCtx, avail: f32, gap: f32) -> Vec<Entry<'a>> {
    let mut out = Vec::new();
    let others: f32 = list
        .iter()
        .map(|it| match it {
            TrackItem::One(t) => fixed_px(&t.max, cx, avail).or_else(|| fixed_px(&t.min, cx, avail)).unwrap_or(0.0) + gap,
            _ => 0.0,
        })
        .sum();
    for it in list {
        match it {
            TrackItem::One(t) => out.push(Entry::Track(t)),
            TrackItem::Names(n) => out.push(Entry::Names(n)),
            TrackItem::Repeat(n, ts) => {
                for _ in 0..(*n).min(1000) {
                    out.extend(ts.iter().map(Entry::Track));
                }
            }
            TrackItem::AutoRepeat { tracks, .. } => {
                let one: f32 = tracks.iter().map(|t| fixed_px(&t.min, cx, avail).or_else(|| fixed_px(&t.max, cx, avail)).unwrap_or(0.0) + gap).sum();
                let n = if one > 0.0 { ((avail + gap - others) / one).floor().clamp(1.0, 1000.0) as usize } else { 1 };
                for _ in 0..n {
                    out.extend(tracks.iter().map(Entry::Track));
                }
            }
        }
    }
    out
}

/// Track sizes from where layout put the grid items: one track per distinct start edge.
fn from_items(cx: &Ctx, rows: bool, gap: f32) -> Option<Vec<f32>> {
    let (tree, id) = cx.tree?;
    let b = tree.boxes.get(id as usize)?;
    let s = cx.s;
    let origin = if rows { s.border_width[0] + b.pad[0] } else { s.border_width[3] + b.pad[3] };
    let mut spans: Vec<(f32, f32)> = Vec::new();
    let mut c: BoxId = b.first_child;
    while c != NO_BOX {
        let k = &tree.boxes[c as usize];
        if !k.is_out_of_flow() {
            let (start, extent) = if rows { (k.y - k.margin[0], k.h + k.margin[0] + k.margin[2]) } else { (k.x - k.margin[3], k.w + k.margin[1] + k.margin[3]) };
            spans.push((start - origin, extent));
        }
        c = k.next;
    }
    if spans.is_empty() {
        return None;
    }
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut starts: Vec<(f32, f32)> = Vec::new();
    for (st, ext) in spans {
        match starts.last_mut() {
            Some(last) if (st - last.0).abs() < 0.5 => last.1 = last.1.max(ext),
            _ => starts.push((st, ext)),
        }
    }
    let n = starts.len();
    Some((0..n).map(|i| if i + 1 < n { (starts[i + 1].0 - starts[i].0 - gap).max(0.0) } else { starts[i].1 }).collect())
}

/// `grid-template-columns` / `-rows`: used track sizes for a grid container with a box.
pub(crate) fn grid_template(cx: &Ctx, rows: bool) -> String {
    let s = cx.s;
    let tpl = if rows { s.grid_template_rows.as_deref() } else { s.grid_template_columns.as_deref() };
    let content = if s.display.is_grid() { cx.content() } else { None };
    let Some((cw, ch)) = content else {
        return tpl.map_or("none".into(), |t| tracks(t, &cx.len));
    };
    let avail = if rows { ch } else { cw };
    let gap = if rows { s.row_gap.px(ch) } else { s.column_gap.px(cw) };
    let Some(tpl) = tpl else {
        return from_items(cx, rows, gap).map_or("none".into(), |v| v.iter().map(|x| px(*x)).collect::<Vec<_>>().join(" "));
    };
    let entries = expand(tpl, &cx.len, avail, gap);
    let list: Vec<&Track> = entries.iter().filter_map(|e| if let Entry::Track(t) = e { Some(*t) } else { None }).collect();
    let n = list.len();
    let intrinsic = list.iter().any(|t| fixed_px(&t.max, &cx.len, avail).is_none() && !matches!(t.max, TrackBreadth::Fr(_)));
    let sizes: Vec<f32> = match (intrinsic, from_items(cx, rows, gap)) {
        (true, Some(v)) if v.len() >= n => v,
        _ => {
            let fixed: f32 = list.iter().filter_map(|t| fixed_px(&t.max, &cx.len, avail)).sum();
            let fr: f32 = list.iter().map(|t| if let TrackBreadth::Fr(f) = t.max { f } else { 0.0 }).sum();
            let autos = list.iter().filter(|t| fixed_px(&t.max, &cx.len, avail).is_none() && !matches!(t.max, TrackBreadth::Fr(_))).count();
            let free = (avail - fixed - gap * n.saturating_sub(1) as f32).max(0.0);
            let unit = if fr > 0.0 { free / fr.max(1.0) } else { 0.0 };
            let auto = if fr == 0.0 && autos > 0 { free / autos as f32 } else { 0.0 };
            list.iter()
                .map(|t| match t.max {
                    TrackBreadth::Fr(f) => f * unit,
                    _ => fixed_px(&t.max, &cx.len, avail).unwrap_or(auto),
                })
                .collect()
        }
    };
    let mut out: Vec<String> = Vec::with_capacity(entries.len());
    let mut i = 0;
    for e in &entries {
        match e {
            Entry::Names(nm) => out.push(names(nm)),
            Entry::Track(_) => {
                out.push(px(sizes.get(i).copied().unwrap_or(0.0)));
                i += 1;
            }
        }
    }
    // implicit tracks after the explicit ones
    out.extend(sizes.iter().skip(i).map(|x| px(*x)));
    out.join(" ")
}

pub(crate) fn areas(a: &GridAreas) -> String {
    let mut cells = vec![vec!["."; a.cols]; a.rows];
    for (name, r, c, rs, cs) in &a.areas {
        for row in cells.iter_mut().skip(*r).take(*rs) {
            for cell in row.iter_mut().skip(*c).take(*cs) {
                *cell = name.as_str();
            }
        }
    }
    cells.iter().map(|r| format!("\"{}\"", r.join(" "))).collect::<Vec<_>>().join(" ")
}

pub(crate) fn grid_line(g: GridLine, area: Atom) -> String {
    match g {
        GridLine::Auto if area != Atom::NONE => area.as_str().into(),
        GridLine::Auto => "auto".into(),
        GridLine::Line(n) => n.to_string(),
        GridLine::Span(n) => format!("span {n}"),
        GridLine::Named(a, 1) => a.as_str().into(),
        GridLine::Named(a, n) => format!("{n} {}", a.as_str()),
    }
}

// ───────────────────────────── transforms ─────────────────────────────

pub(crate) fn transform(cx: &Ctx) -> String {
    let Some(ops) = cx.s.transform.as_deref() else { return "none".into() };
    let (w, h) = cx.solid_box().map_or((0.0, 0.0), |b| (b.w, b.h));
    // in doubles, as browsers compute it: rotate(90deg) gives cos = 6.12323e-17, not 0
    let mut m: [f64; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    for op in ops {
        let f: [f64; 6] = match op {
            TransformOp::Translate(x, y) => [1.0, 0.0, 0.0, 1.0, x.px(w) as f64, y.px(h) as f64],
            TransformOp::Scale(x, y) => [*x as f64, 0.0, 0.0, *y as f64, 0.0, 0.0],
            TransformOp::Rotate(deg) => {
                let (s, c) = (*deg as f64).to_radians().sin_cos();
                [c, s, -s, c, 0.0, 0.0]
            }
            TransformOp::Skew(ax, ay) => [1.0, (*ay as f64).to_radians().tan(), (*ax as f64).to_radians().tan(), 1.0, 0.0, 0.0],
            TransformOp::Matrix(mm) => mm.map(|v| v as f64),
        };
        let o = m;
        m = [
            o[0] * f[0] + o[2] * f[1],
            o[1] * f[0] + o[3] * f[1],
            o[0] * f[2] + o[2] * f[3],
            o[1] * f[2] + o[3] * f[3],
            o[0] * f[4] + o[2] * f[5] + o[4],
            o[1] * f[4] + o[3] * f[5] + o[5],
        ];
    }
    format!("matrix({})", m.iter().map(|v| num64(*v)).collect::<Vec<_>>().join(", "))
}

pub(crate) fn transform_origin(cx: &Ctx) -> String {
    let (x, y) = &cx.s.transform_origin;
    match cx.solid_box() {
        Some(b) => format!("{} {}", px(x.px(b.w)), px(y.px(b.h))),
        None => format!("{} {}", size(x, "0px"), size(y, "0px")),
    }
}

pub(crate) fn translate(x: &Size, y: &Size) -> String {
    if matches!(y, Size::Px(v) if *v == 0.0) {
        size(x, "0px")
    } else {
        format!("{} {}", size(x, "0px"), size(y, "0px"))
    }
}
