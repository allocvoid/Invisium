//! Laid-out text as lines of positioned character boundaries: what a caret, a selection
//! highlight and a click inside text are computed from.
//!
//! A `TextLine` knows, for every character boundary on it, the byte offset into the source
//! text and the x where a caret there is drawn. Text fields build their lines with `lay_out`;
//! anything else that lays text out (page text) can build the same lines from its own runs
//! and use the same hit testing and highlight geometry.

use crate::draw::Rect;
use crate::text_bounds::is_cluster_boundary;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextLine {
    /// Byte offsets of the character boundaries on this line, ascending (at least one).
    pub offs: Vec<usize>,
    /// `xs[k]`: where a caret at `offs[k]` is drawn (same coordinates as `top`).
    pub xs: Vec<f32>,
    pub top: f32,
    pub height: f32,
    pub baseline: f32,
}

impl TextLine {
    pub fn start(&self) -> usize {
        self.offs.first().copied().unwrap_or(0)
    }
    pub fn end(&self) -> usize {
        self.offs.last().copied().unwrap_or(0)
    }
    pub fn left(&self) -> f32 {
        self.xs.first().copied().unwrap_or(0.0)
    }
    pub fn right(&self) -> f32 {
        self.xs.last().copied().unwrap_or(0.0)
    }
    pub fn bottom(&self) -> f32 {
        self.top + self.height
    }

    /// Where a caret at `off` is drawn on this line (the nearest boundary at or before it).
    pub fn x_of(&self, off: usize) -> f32 {
        match self.offs.binary_search(&off) {
            Ok(k) => self.xs[k],
            Err(0) => self.left(),
            Err(k) => self.xs[k - 1],
        }
    }

    /// The boundary of this line nearest to `x` among those `ok` accepts.
    pub fn offset_at_x(&self, x: f32, ok: &dyn Fn(usize) -> bool) -> usize {
        let mut best = (f32::INFINITY, self.start());
        for (k, &o) in self.offs.iter().enumerate() {
            if !ok(o) {
                continue;
            }
            let d = (self.xs[k] - x).abs();
            if d < best.0 {
                best = (d, o);
            }
        }
        best.1
    }

    /// The start of the character drawn at `x` (the end of the line past its last one).
    pub fn char_at_x(&self, x: f32) -> usize {
        for k in 0..self.offs.len().saturating_sub(1) {
            if x < self.xs[k + 1] {
                return self.offs[k];
            }
        }
        self.end()
    }

    /// Move everything by (dx, dy).
    pub fn shift(&mut self, dx: f32, dy: f32) {
        for x in &mut self.xs {
            *x += dx;
        }
        self.top += dy;
        self.baseline += dy;
    }
}

/// The line that shows a caret at `off`: the last one starting at or before it (at a soft
/// wrap, where the text goes on).
pub fn line_of(lines: &[TextLine], off: usize) -> usize {
    lines.iter().rposition(|l| l.start() <= off).unwrap_or(0)
}

/// The line under height `y` (the first or last one beyond the text).
pub fn line_at_y(lines: &[TextLine], y: f32) -> usize {
    match lines.iter().position(|l| y < l.bottom()) {
        Some(k) => k,
        None => lines.len().saturating_sub(1),
    }
}

/// The caret at `off`, one pixel wide.
pub fn caret_rect(lines: &[TextLine], off: usize) -> Option<Rect> {
    let l = lines.get(line_of(lines, off))?;
    Some(Rect::new(l.x_of(off), l.top, 1.0, l.height))
}

/// The nearest boundary to a point, among those `ok` accepts.
pub fn offset_at(lines: &[TextLine], x: f32, y: f32, ok: &dyn Fn(usize) -> bool) -> usize {
    match lines.get(line_at_y(lines, y)) {
        Some(l) => l.offset_at_x(x, ok),
        None => 0,
    }
}

/// The rectangles that highlight the text between offsets `a` and `b` (in any order). A
/// selection that goes on past the end of a line shows a little of the line break.
pub fn range_rects(lines: &[TextLine], a: usize, b: usize) -> Vec<Rect> {
    let (a, b) = (a.min(b), a.max(b));
    let mut out = Vec::new();
    if a == b {
        return out;
    }
    for (k, l) in lines.iter().enumerate() {
        if l.end() < a || l.start() > b || (l.end() == a && l.start() < a) {
            continue;
        }
        let x0 = l.x_of(a.max(l.start()));
        let mut x1 = l.x_of(b.min(l.end()));
        let next_start = lines.get(k + 1).map(|n| n.start());
        // the break after this line is selected too
        if b > l.end() && next_start.is_some_and(|s| s > l.end()) {
            x1 += (l.height * 0.3).max(3.0);
        }
        if x1 > x0 {
            out.push(Rect::new(x0, l.top, x1 - x0, l.height));
        }
    }
    out
}

/// Vertical measures of one line of text.
#[derive(Clone, Copy, Debug)]
pub struct LineBox {
    pub height: f32,
    /// From the line's top to its baseline.
    pub baseline: f32,
}

/// Lay `text` out in lines from (0, 0): one per hard line break, and, with `wrap`, more where
/// a line would grow wider than that (after a space if there is one, else between any two
/// clusters). `adv` gives each character's advance.
pub fn lay_out(text: &str, adv: &mut dyn FnMut(char) -> f32, wrap: Option<f32>, lb: LineBox) -> Vec<TextLine> {
    let mut lines: Vec<TextLine> = Vec::new();
    let mut hs = 0;
    loop {
        let he = text[hs..].find('\n').map_or(text.len(), |p| hs + p);
        let mut cur = TextLine { offs: vec![hs], xs: vec![0.0], ..TextLine::default() };
        let mut pen = 0.0f32;
        let mut brk: Option<usize> = None;
        for (b, c) in text[hs..he].char_indices() {
            let off = hs + b;
            let a = adv(c);
            if let Some(w) = wrap {
                if pen + a > w && cur.offs.len() > 1 && !c.is_whitespace() && is_cluster_boundary(text, off) {
                    let k = brk.filter(|&k| k > 0).unwrap_or(cur.offs.len() - 1);
                    let x0 = cur.xs[k];
                    let rest = TextLine { offs: cur.offs[k..].to_vec(), xs: cur.xs[k..].iter().map(|x| x - x0).collect(), ..TextLine::default() };
                    cur.offs.truncate(k + 1);
                    cur.xs.truncate(k + 1);
                    lines.push(std::mem::replace(&mut cur, rest));
                    pen -= x0;
                    brk = None;
                }
            }
            pen += a;
            cur.offs.push(off + c.len_utf8());
            cur.xs.push(pen);
            if c == ' ' || c == '\t' || c == '\u{3000}' {
                brk = Some(cur.offs.len() - 1);
            }
        }
        lines.push(cur);
        if he >= text.len() {
            break;
        }
        hs = he + 1;
    }
    for (i, l) in lines.iter_mut().enumerate() {
        l.top = i as f32 * lb.height;
        l.height = lb.height;
        l.baseline = l.top + lb.baseline;
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mono(s: &str, wrap: Option<f32>) -> Vec<TextLine> {
        lay_out(s, &mut |c| if c == '\u{301}' { 0.0 } else { 10.0 }, wrap, LineBox { height: 20.0, baseline: 15.0 })
    }

    #[test]
    fn hard_and_soft_lines() {
        let l = mono("ab\ncd", None);
        assert_eq!(l.len(), 2);
        assert_eq!((l[0].start(), l[0].end(), l[1].start(), l[1].end()), (0, 2, 3, 5));
        assert_eq!(l[1].top, 20.0);
        let w = mono("one two three", Some(75.0));
        let words: Vec<(usize, usize)> = w.iter().map(|l| (l.start(), l.end())).collect();
        assert_eq!(words, vec![(0, 8), (8, 13)]);
        // a word longer than the line breaks between characters
        let long = mono("abcdefghij", Some(35.0));
        assert_eq!(long.iter().map(|l| l.end() - l.start()).collect::<Vec<_>>(), vec![3, 3, 3, 1]);
        assert_eq!(mono("", None).len(), 1);
    }

    #[test]
    fn hits_carets_and_highlights() {
        let l = mono("e\u{301}x\nyz", None);
        let ok = |o: usize| is_cluster_boundary("e\u{301}x\nyz", o);
        // the accent has no width: no caret between it and its letter
        assert_eq!(offset_at(&l, 9.0, 5.0, &ok), 3);
        assert_eq!(offset_at(&l, 2.0, 5.0, &ok), 0);
        assert_eq!(offset_at(&l, 100.0, 25.0, &ok), 7);
        assert_eq!(offset_at(&l, -5.0, 500.0, &ok), 5);
        assert_eq!(caret_rect(&l, 4), Some(Rect::new(20.0, 0.0, 1.0, 20.0)));
        assert_eq!(caret_rect(&l, 6), Some(Rect::new(10.0, 20.0, 1.0, 20.0)));
        let r = range_rects(&l, 3, 6);
        assert_eq!(r.len(), 2);
        assert_eq!((r[0].x, r[0].w), (10.0, 16.0));
        assert_eq!((r[1].x, r[1].w, r[1].y), (0.0, 10.0, 20.0));
        assert!(range_rects(&l, 2, 2).is_empty());
    }
}
