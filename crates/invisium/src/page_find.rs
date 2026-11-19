//! Find in page: the text of the document as it is rendered, searched for a query; every
//! match gets a soft highlight and the current one a strong one (painted with the selection
//! highlight, `paint_select.rs`), and the current one is brought into view.
//!
//! What is searched is what the selection copies as shown text (`page_select_text.rs`):
//! text with a layout box, not `display: none`, not `visibility: hidden`, in the order the
//! flattened tree shows it, white space collapsed as rendered. A block boundary, `<br>`, a
//! table cell or a preserved line break is a break no match crosses; inline element
//! boundaries are not. `user-select: none` text is found. Not searched: the values of text
//! fields, images' `alt`, generated content, and the documents of frames (the top document
//! only).
//!
//! Matching is case-insensitive with simple Unicode case folding (one character to one: sharp s
//! does not match "SS", final sigma matches sigma) unless "match case" is on. Finding never
//! touches the page's selection, fires no events and is invisible to script (bringing a
//! match into view scrolls, and scrolling is seen by the page's `scroll` listeners).

use super::Page;
use crate::atom::a;
use crate::dom::{NodeData, NodeId, DOCUMENT_NODE, NO_NODE};
use crate::layout::{BoxId, FragKind, NO_BOX, NO_SRC};
use crate::style::{Display, Visibility};
use std::collections::HashMap;

#[path = "page_find_geom.rs"]
mod geom;
#[cfg(test)]
#[path = "page_find_tests.rs"]
mod tests;

/// Longest query, in characters (more is cut off).
pub const MAX_QUERY: usize = 1000;
/// Most matches counted and highlighted.
pub const MAX_MATCHES: usize = 10_000;
/// Stands between blocks in the searched text: no query holds it.
const BREAK: char = '\u{FFFF}';

/// What the find bar shows: how many matches (at most `MAX_MATCHES`; `capped`: there are
/// more), which one is current (0-based), and where it is on screen (viewport coordinates,
/// the bounding box of its pieces).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FindReport {
    pub count: u32,
    pub capped: bool,
    pub current: Option<u32>,
    pub rect: Option<[f32; 4]>,
}

/// Simple case folding of one character (`CaseFolding.txt` status C and S, where the result
/// is one character): what the case-insensitive search compares.
pub fn fold(c: char) -> char {
    if c.is_ascii() {
        return c.to_ascii_lowercase();
    }
    match c {
        '\u{a0}' => ' ',
        // final sigma, long s, capital sharp s
        '\u{3c2}' => '\u{3c3}',
        '\u{17f}' => 's',
        '\u{1e9e}' => '\u{df}',
        // Greek symbol forms
        '\u{3d0}' => '\u{3b2}',
        '\u{3d1}' => '\u{3b8}',
        '\u{3d5}' => '\u{3c6}',
        '\u{3d6}' => '\u{3c0}',
        '\u{3f0}' => '\u{3ba}',
        '\u{3f1}' => '\u{3c1}',
        '\u{3f5}' => '\u{3b5}',
        '\u{345}' | '\u{1fbe}' => '\u{3b9}',
        '\u{1e9b}' => '\u{1e61}',
        _ => {
            let mut l = c.to_lowercase();
            match (l.next(), l.next()) {
                (Some(x), None) => x,
                _ => c,
            }
        }
    }
}

/// The query as it is compared: white space runs as one space, folded unless `case`, at most
/// `MAX_QUERY` characters.
pub fn prepare_query(q: &str, case: bool) -> Vec<char> {
    let mut out = Vec::new();
    let mut space = false;
    for c in q.chars().take(MAX_QUERY) {
        if c.is_whitespace() || c == BREAK {
            if !space {
                out.push(' ');
            }
            space = true;
            continue;
        }
        space = false;
        out.push(if case { if c == '\u{a0}' { ' ' } else { c } } else { fold(c) });
    }
    out
}

/// A run of the searched text that comes, character for character, from one text node
/// starting at byte `byte` (`node` is `NO_NODE` for a break). `end`: the byte after its last.
#[derive(Clone, Copy, Debug)]
struct Seg {
    start: u32,
    node: NodeId,
    byte: u32,
    end: u32,
}

/// The searched text being put together (white space collapsed as `TextOut` does).
#[derive(Default)]
struct Build {
    buf: Vec<char>,
    segs: Vec<Seg>,
    brk: bool,
    space: Option<(NodeId, u32)>,
    line_start: bool,
    case: bool,
}

impl Build {
    /// The index of the first character at or after byte `ab` of text node `an`.
    fn index_of(&self, doc: &crate::dom::Document, an: NodeId, ab: u32) -> Option<u32> {
        let s = self.segs.iter().find(|s| s.node == an && s.end > ab)?;
        if ab <= s.byte {
            return Some(s.start);
        }
        let t = doc.text(an)?;
        Some(s.start + t.get(s.byte as usize..ab as usize).map_or(0, |r| r.chars().count() as u32))
    }

    fn push(&mut self, c: char, node: NodeId, byte: u32, len: u32) {
        let at = self.buf.len() as u32;
        self.buf.push(c);
        match self.segs.last_mut() {
            Some(s) if s.node == node && node != NO_NODE && s.end == byte => s.end = byte + len,
            _ => self.segs.push(Seg { start: at, node, byte, end: byte + len }),
        }
    }

    fn brk_now(&mut self) {
        if self.buf.last().is_some_and(|&c| c != BREAK) {
            self.push(BREAK, NO_NODE, 0, 0);
        }
        self.line_start = true;
    }

    fn flush(&mut self) {
        if std::mem::take(&mut self.brk) {
            self.brk_now();
        }
        if let Some((n, b)) = self.space.take() {
            if !self.line_start && self.buf.last() != Some(&' ') {
                self.push(' ', n, b, 1);
            }
        }
    }

    /// A run of printable ASCII (bytes `[s, e)` of `node`'s text) at once: the common case.
    fn ascii_run(&mut self, node: NodeId, t: &[u8], s: usize, e: usize) {
        let at = self.buf.len() as u32;
        if self.case {
            self.buf.extend(t[s..e].iter().map(|&b| b as char));
        } else {
            self.buf.extend(t[s..e].iter().map(|&b| b.to_ascii_lowercase() as char));
        }
        match self.segs.last_mut() {
            Some(g) if g.node == node && g.end == s as u32 => g.end = e as u32,
            _ => self.segs.push(Seg { start: at, node, byte: s as u32, end: e as u32 }),
        }
        self.line_start = false;
    }

    fn text(&mut self, node: NodeId, t: &str, keep_ws: bool, keep_nl: bool) {
        let bytes = t.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i].is_ascii_graphic() {
                self.flush();
                let s = i;
                while i < bytes.len() && bytes[i].is_ascii_graphic() {
                    i += 1;
                }
                self.ascii_run(node, bytes, s, i);
                continue;
            }
            let Some(c) = t.get(i..).and_then(|r| r.chars().next()) else { break };
            let (b, len) = (i as u32, c.len_utf8() as u32);
            i += c.len_utf8();
            let ws = matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}');
            if c == '\n' && (keep_ws || keep_nl) {
                self.space = None;
                self.brk = false;
                self.brk_now();
                continue;
            }
            if ws && !keep_ws {
                if self.space.is_none() {
                    self.space = Some((node, b));
                }
                continue;
            }
            if c == '\r' {
                continue;
            }
            self.flush();
            if c.is_whitespace() {
                // preserved white space, no-break and other Unicode spaces: a run of them is
                // one space for matching, as the query's is (the characters left out start a
                // new segment, so offsets stay right)
                if self.buf.last() != Some(&' ') {
                    self.push(' ', node, b, len);
                }
                self.line_start = false;
                continue;
            }
            let f = if self.case { c } else { fold(c) };
            self.push(f, node, b, len);
            self.line_start = false;
        }
    }

    fn block(&mut self) {
        self.brk = true;
        self.space = None;
    }
}

/// The highlights the painter draws: per text node, (first byte, end byte, match number).
#[derive(Default)]
pub(crate) struct FindPaint {
    pub by_node: HashMap<NodeId, Vec<[u32; 3]>>,
    pub current: u32,
}

#[derive(Default)]
pub(crate) struct FindState {
    /// The query as compared (empty: no search).
    query: Vec<char>,
    case: bool,
    /// Each match's pieces: (text node, first byte, end byte), in order.
    pieces: Vec<(NodeId, u32, u32)>,
    /// Per match, its first piece (and one past the last at the end).
    starts: Vec<u32>,
    capped: bool,
    current: Option<usize>,
    /// Where the current match begins (kept across searches again after changes).
    anchor: Option<(NodeId, u32)>,
    pub(crate) paint: Option<FindPaint>,
    /// A search again after a change found something new for the window to hear.
    report_due: bool,
    /// How long the last search took (milliseconds).
    pub(crate) last_ms: f32,
    /// Layout ran since the last search (set in `update_style_layout`).
    pub(crate) relaid: bool,
    /// The searched text as last put together (until layout runs again: typing a query
    /// searches it again without walking the document).
    text: Option<Build>,
}

impl FindState {
    fn count(&self) -> usize {
        self.starts.len().saturating_sub(1)
    }
}

/// Elements whose content starts a line of its own (and table cells: a break each).
fn breaks(d: Display) -> bool {
    !matches!(d, Display::Inline | Display::InlineBlock | Display::InlineFlex | Display::InlineGrid | Display::InlineTable | Display::Contents)
}

/// Where `q` occurs in `text` (Knuth-Morris-Pratt: linear however hostile the text), not
/// overlapping, at most `max + 1` times.
fn find_all(text: &[char], q: &[char], max: usize) -> Vec<(u32, u32)> {
    let m = q.len();
    let mut out = Vec::new();
    if m == 0 || text.len() < m {
        return out;
    }
    let mut fail = vec![0usize; m];
    let mut k = 0;
    for i in 1..m {
        while k > 0 && q[i] != q[k] {
            k = fail[k - 1];
        }
        if q[i] == q[k] {
            k += 1;
        }
        fail[i] = k;
    }
    let mut k = 0;
    #[cfg(test)]
    let mut steps = 0u64;
    for (i, &c) in text.iter().enumerate() {
        while k > 0 && c != q[k] {
            k = fail[k - 1];
            #[cfg(test)]
            {
                steps += 1;
            }
        }
        #[cfg(test)]
        {
            steps += 1;
        }
        if c == q[k] {
            k += 1;
        }
        if k == m {
            out.push(((i + 1 - m) as u32, (i + 1) as u32));
            if out.len() > max {
                break;
            }
            k = 0;
        }
    }
    #[cfg(test)]
    WORK.with(|w| {
        let (cmp, runs) = w.get();
        w.set((cmp + steps, runs));
    });
    out
}

#[cfg(test)]
thread_local! {
    /// Tests count instead of timing: (character comparisons of the matcher, searches run).
    static WORK: std::cell::Cell<(u64, u64)> = const { std::cell::Cell::new((0, 0)) };
}

/// (character comparisons of the matcher, searches run) on this thread so far.
#[cfg(test)]
fn work() -> (u64, u64) {
    WORK.with(|w| w.get())
}

/// The byte where character `k` of the searched text starts, inside segment `s` (walking
/// forward from a cursor that only moves on: matches come in order).
fn byte_in(doc: &crate::dom::Document, s: &Seg, k: u32, cur: &mut (u32, u32, u32)) -> u32 {
    let t = doc.text(s.node).unwrap_or("");
    let (mut ck, mut cb) = if cur.0 == s.start && cur.1 <= k { (cur.1, cur.2) } else { (s.start, s.byte) };
    while ck < k {
        let c = t.get(cb as usize..).and_then(|r| r.chars().next());
        cb += c.map_or(1, |c| c.len_utf8() as u32);
        ck += 1;
    }
    *cur = (s.start, ck, cb);
    cb
}

impl Page {
    /// Search for `text` (`case`: match case) and bring the current match into view. The
    /// current match is the first one at or after the previous current one (typing more of a
    /// word stays where it was), else the first.
    pub fn find_query(&mut self, text: &str, case: bool) -> FindReport {
        let q = prepare_query(text, case);
        if q.iter().all(|&c| c == ' ') {
            self.find_close();
            return FindReport::default();
        }
        let fresh = self.find.query.is_empty();
        if fresh {
            self.find.anchor = None;
        }
        self.find.query = q;
        self.find.case = case;
        self.find_layout();
        self.find_run();
        if fresh && self.find.count() > 0 {
            let c = self.find_first_in_view();
            self.find_set_current(c);
        }
        self.find_show();
        self.find_report()
    }

    /// A fresh query's current match: the first at or below the top of the viewport (matches
    /// come in document order, which is taken as top to bottom: a binary search), else the
    /// first in the document.
    fn find_first_in_view(&self) -> usize {
        let n = self.find.count();
        let above = |m: usize| self.find_match_rect(m).is_some_and(|r| r[1] < -0.5);
        let (mut lo, mut hi) = (0, n);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if above(mid) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo < n {
            lo
        } else {
            0
        }
    }

    /// The next (or with `back` the previous) match becomes current, wrapping around at the
    /// ends, and is brought into view.
    pub fn find_step(&mut self, back: bool) -> FindReport {
        if self.find.query.is_empty() {
            return FindReport::default();
        }
        if self.dirty_style || self.dirty_layout || self.find.relaid {
            self.find_layout();
            self.find_run();
        }
        let n = self.find.count();
        if n > 0 {
            let c = self.find.current.unwrap_or(if back { 0 } else { n - 1 });
            let c = if back { (c + n - 1) % n } else { (c + 1) % n };
            self.find_set_current(c);
            self.find_show();
        }
        self.find_report()
    }

    /// The find bar closed: no highlights, nothing searched any more.
    pub fn find_close(&mut self) {
        if !self.find.query.is_empty() || self.find.paint.is_some() {
            self.dirty_paint = true;
        }
        let last_ms = self.find.last_ms;
        self.find = FindState { last_ms, ..FindState::default() };
    }

    /// What a search again after a change of the page found, when that differs from what the
    /// window last heard.
    pub fn find_take_report(&mut self) -> Option<FindReport> {
        if std::mem::take(&mut self.find.report_due) {
            return Some(self.find_report());
        }
        None
    }

    /// The page's selected text as a query to start from (Ctrl+F with text selected): `None`
    /// when nothing is selected, or it is more than one line or longer than a query.
    pub fn find_seed(&mut self) -> Option<String> {
        if !self.has_selection_own() {
            return None;
        }
        let t = self.selection_text();
        let t = t.trim();
        (!t.is_empty() && !t.contains('\n') && t.chars().count() <= MAX_QUERY).then(|| t.to_string())
    }

    /// How long the last search took, in milliseconds.
    pub fn find_ms(&self) -> f32 {
        self.find.last_ms
    }

    /// Layout ran while a query is open: search again (once per frame, from `update`),
    /// keeping the current match where it was, without scrolling.
    pub(crate) fn find_relaid(&mut self) {
        self.find.text = None;
        if self.find.query.is_empty() {
            return;
        }
        let before = (self.find.count(), self.find.capped, self.find.current);
        self.find_run();
        if (self.find.count(), self.find.capped, self.find.current) != before {
            self.find.report_due = true;
        }
    }

    /// Lay the page out if it changed (what is searched is what layout shows).
    fn find_layout(&mut self) {
        if self.dirty_style || self.dirty_layout || !self.laid_out {
            if let Some(f) = self.fonts.clone() {
                if let Ok(mut f) = f.try_borrow_mut() {
                    self.update_style_layout(&mut f);
                }
            }
        }
        if std::mem::take(&mut self.find.relaid) {
            self.find.text = None;
        }
    }

    fn find_set_current(&mut self, c: usize) {
        let f = &mut self.find;
        f.current = Some(c);
        f.anchor = f.starts.get(c).and_then(|&p| f.pieces.get(p as usize)).map(|&(n, b, _)| (n, b));
        if let Some(p) = f.paint.as_mut() {
            p.current = c as u32;
        }
        self.dirty_paint = true;
    }

    /// The searched text: the shown text nodes in flattened-tree order.
    fn find_text(&self, b: &mut Build) {
        let doc = &self.doc;
        let mut shown = vec![false; doc.nodes.len()];
        if self.laid_out {
            for bx in &self.tree.boxes {
                if let Some(s) = shown.get_mut(bx.node as usize) {
                    *s = true;
                }
            }
        }
        let mut flat = super::select::Flat::default();
        let mut kids = Vec::new();
        // (node, leaving it, tree scope)
        let mut stack: Vec<(NodeId, bool, NodeId)> = vec![(DOCUMENT_NODE, false, NO_NODE)];
        while let Some((n, exit, scope)) = stack.pop() {
            if exit {
                b.block();
                continue;
            }
            match &doc.node(n).data {
                NodeData::Text(t) => {
                    if !shown.get(n as usize).copied().unwrap_or(false) {
                        continue;
                    }
                    let e = self.element_of(n);
                    let Some(st) = self.styles.get(e).filter(|s| s.visibility == Visibility::Visible && s.display != Display::None) else { continue };
                    b.text(n, t, st.preserves_ws(), st.preserves_newlines());
                    continue;
                }
                NodeData::Element(_) | NodeData::Document => {}
                _ => continue,
            }
            let mut exit = false;
            if n != DOCUMENT_NODE && !doc.is_shadow_root(n) {
                let Some(st) = self.styles.get(n) else { continue };
                if st.display == Display::None {
                    continue;
                }
                match doc.tag(n) {
                    a::INPUT | a::TEXTAREA | a::SELECT | a::IMG => continue,
                    a::BR => {
                        b.block();
                        continue;
                    }
                    _ => {}
                }
                if breaks(st.display) {
                    b.block();
                    exit = true;
                }
            }
            if exit {
                stack.push((n, true, scope));
            }
            flat.kids(doc, n, scope, &mut kids);
            stack.extend(kids.iter().rev().map(|&(c, s)| (c, false, s)));
        }
    }

    /// Search the shown text for the query: matches, their pieces, the current one, and what
    /// the painter draws.
    fn find_run(&mut self) {
        let t0 = std::time::Instant::now();
        #[cfg(test)]
        WORK.with(|w| {
            let (cmp, runs) = w.get();
            w.set((cmp, runs + 1));
        });
        let b = match self.find.text.take() {
            Some(b) if b.case == self.find.case && !self.find.relaid => b,
            _ => {
                let mut b = Build { case: self.find.case, line_start: true, ..Build::default() };
                self.find_text(&mut b);
                b
            }
        };
        let anchor_at = self.find.anchor.and_then(|(n, at)| b.index_of(&self.doc, n, at));
        let mut found = find_all(&b.buf, &self.find.query, MAX_MATCHES);
        let capped = found.len() > MAX_MATCHES;
        found.truncate(MAX_MATCHES);
        let (segs, buf_len, doc) = (&b.segs, b.buf.len() as u32, &self.doc);
        let mut pieces: Vec<(NodeId, u32, u32)> = Vec::with_capacity(found.len());
        let mut starts = Vec::with_capacity(found.len() + 1);
        let (mut si, mut cur) = (0usize, (u32::MAX, 0, 0));
        for &(s, e) in &found {
            let first = pieces.len();
            starts.push(first as u32);
            while si + 1 < segs.len() && segs[si + 1].start <= s {
                si += 1;
            }
            let mut i = si;
            while i < segs.len() && segs[i].start < e {
                let sg = segs[i];
                let sg_end = segs.get(i + 1).map_or(buf_len, |n| n.start);
                i += 1;
                if sg.node == NO_NODE {
                    continue;
                }
                let lo = if s > sg.start { byte_in(doc, &sg, s, &mut cur) } else { sg.byte };
                let hi = if e < sg_end { byte_in(doc, &sg, e, &mut cur) } else { sg.end };
                let own = pieces.len() > first;
                match pieces.last_mut() {
                    Some(p) if own && p.0 == sg.node => p.2 = p.2.max(hi),
                    _ => pieces.push((sg.node, lo, hi)),
                }
            }
        }
        starts.push(pieces.len() as u32);
        let n = found.len();
        let prev = self.find.current;
        let current = if n == 0 { None } else { anchor_at.and_then(|a| found.iter().position(|m| m.0 >= a)).or(prev.map(|p| p.min(n - 1))).or(Some(0)) };
        let mut paint = FindPaint::default();
        for m in 0..n {
            for &(node, lo, hi) in &pieces[starts[m] as usize..starts[m + 1] as usize] {
                paint.by_node.entry(node).or_default().push([lo, hi, m as u32]);
            }
        }
        let f = &mut self.find;
        f.pieces = pieces;
        f.starts = starts;
        f.capped = capped;
        f.current = None;
        f.paint = Some(paint);
        f.relaid = false;
        f.text = Some(b);
        match current {
            Some(c) => self.find_set_current(c),
            // (the anchor stays: a query typed back to one that matches finds its place)
            None => self.dirty_paint = true,
        }
        self.find.last_ms = t0.elapsed().as_secs_f32() * 1000.0;
    }

    fn find_report(&mut self) -> FindReport {
        let f = &self.find;
        let (count, capped, current) = (f.count() as u32, f.capped, f.current.map(|c| c as u32));
        let rect = current.and_then(|c| self.find_match_rect(c as usize));
        FindReport { count, capped, current, rect }
    }
}

/// Whether a text box's glyph `g` comes from bytes `[lo, hi)` of its text.
fn glyph_in(tree: &crate::layout::LayoutTree, g: u32, lo: u32, hi: u32) -> bool {
    let src = tree.glyph_src.get(g as usize).copied().unwrap_or(NO_SRC);
    src != NO_SRC && src >= lo && src < hi
}

/// The text box of a node and the box laying out its line (`NO_BOX` when not laid out).
fn text_box(p: &Page, node: NodeId) -> (BoxId, BoxId) {
    let tb = p.tree.box_for_node(node);
    if tb == NO_BOX {
        return (NO_BOX, NO_BOX);
    }
    (tb, p.ifc_root_of(tb))
}

/// The line fragments of `node`'s text inside `root`'s inline content.
fn text_frags<'t>(tree: &'t crate::layout::LayoutTree, root: BoxId, node: NodeId) -> impl Iterator<Item = &'t crate::layout::Fragment> + 't {
    let rb = &tree.boxes[root as usize];
    tree.fragments[rb.r0 as usize..rb.r1 as usize].iter().filter(move |f| f.kind == FragKind::Text && tree.boxes[f.box_id as usize].node == node)
}
