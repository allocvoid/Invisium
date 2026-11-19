//! The text of a selection as browsers copy it (plain text: a line break between blocks,
//! two after a paragraph, one at `<br>`, a tab between table cells; list markers, hidden
//! content, `user-select: none` content, text fields' text and images' `alt` left out),
//! `Range.toString()` (the raw text of the range, as the DOM standard says), and the
//! rectangles a range covers on screen.

use super::super::Page;
use super::{byte_of, is_char_data, Key, SelPaint};
use crate::atom::a;
use crate::dom::live::Point;
use crate::dom::{Document, NodeData, NodeId, DOCUMENT_NODE, NO_NODE};
use crate::layout::{FragKind, F_IFC, NO_SRC};
use crate::style::{Display, UserSelect, Visibility};

/// Plain text being put together: white space collapsed as it is shown, line breaks
/// asked for between blocks merged.
pub(crate) struct TextOut {
    pub out: String,
    breaks: u8,
    space: bool,
    line_start: bool,
}

impl Default for TextOut {
    fn default() -> Self {
        TextOut { out: String::new(), breaks: 0, space: false, line_start: true }
    }
}

impl TextOut {
    fn flush(&mut self) {
        if self.breaks > 0 && !self.out.is_empty() {
            for _ in 0..self.breaks {
                self.out.push('\n');
            }
            self.line_start = true;
        }
        self.breaks = 0;
        if self.space && !self.line_start {
            self.out.push(' ');
        }
        self.space = false;
    }

    pub fn text(&mut self, s: &str, keep_ws: bool, keep_nl: bool) {
        for c in s.chars() {
            let ws = matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}');
            if ws && !keep_ws {
                if c == '\n' && keep_nl {
                    self.newline();
                } else {
                    self.space = true;
                }
                continue;
            }
            if c == '\r' {
                continue;
            }
            self.flush();
            self.out.push(c);
            self.line_start = c == '\n';
        }
    }

    /// A block starts or ends here: at least `n` line breaks before what follows.
    pub fn block(&mut self, n: u8) {
        self.breaks = self.breaks.max(n);
        self.space = false;
    }

    /// `<br>`.
    pub fn newline(&mut self) {
        self.space = false;
        self.flush();
        self.out.push('\n');
        self.line_start = true;
    }

    /// Between two table cells.
    pub fn tab(&mut self) {
        self.space = false;
        self.flush();
        self.out.push('\t');
        self.line_start = true;
    }
}

/// Elements whose content starts a line of its own.
fn is_block(d: Display) -> bool {
    !matches!(
        d,
        Display::Inline | Display::InlineBlock | Display::InlineFlex | Display::InlineGrid | Display::InlineTable | Display::Contents | Display::TableCell | Display::TableColumn | Display::TableColumnGroup
    )
}

/// The node after `n` in tree order (its first child first), not leaving `root`.
fn next_in_order(doc: &Document, n: NodeId, skip_children: bool) -> NodeId {
    if !skip_children {
        let c = doc.node(n).first_child;
        if c != NO_NODE {
            return c;
        }
    }
    let mut m = n;
    while m != NO_NODE {
        let s = doc.node(m).next;
        if s != NO_NODE {
            return s;
        }
        m = doc.parent(m);
    }
    NO_NODE
}

/// `Range.toString()`: the text of the Text nodes in the range, cut at its ends.
pub(crate) fn raw_text(doc: &Document, s: Point, e: Point) -> String {
    let piece = |p: Point, from_start: bool| -> String {
        match &doc.node(p.node).data {
            NodeData::Text(t) => {
                let b = crate::text_bounds::from_utf16(t, p.off as usize);
                if from_start { t[..b].to_string() } else { t[b..].to_string() }
            }
            _ => String::new(),
        }
    };
    if s.node == e.node && is_char_data(doc, s.node) {
        if let NodeData::Text(t) = &doc.node(s.node).data {
            let (a, b) = (crate::text_bounds::from_utf16(t, s.off as usize), crate::text_bounds::from_utf16(t, e.off as usize));
            return t.get(a..b.max(a)).unwrap_or("").to_string();
        }
        return String::new();
    }
    let mut out = piece(s, false);
    let first = if is_char_data(doc, s.node) {
        next_in_order(doc, s.node, true)
    } else {
        match doc.children(s.node).nth(s.off as usize) {
            Some(c) => c,
            None => next_in_order(doc, s.node, true),
        }
    };
    let stop = if is_char_data(doc, e.node) {
        e.node
    } else {
        match doc.children(e.node).nth(e.off as usize) {
            Some(c) => c,
            None => next_in_order(doc, e.node, true),
        }
    };
    let mut n = first;
    while n != NO_NODE && n != stop {
        if let NodeData::Text(t) = &doc.node(n).data {
            out.push_str(t);
        }
        n = next_in_order(doc, n, false);
    }
    out.push_str(&piece(e, true));
    out
}

impl Page {
    /// Keys and byte offsets of a range for `SelPaint` (`None` when it is not in the document),
    /// in shown order: slots may show light children in another order than the DOM's, so a
    /// range in DOM order can run backwards on screen; what lies between its two points is
    /// what is shown between them.
    pub(super) fn range_keys(&mut self, s: Point, e: Point) -> Option<(Key, Key, NodeId, usize, NodeId, usize)> {
        self.sel.ensure_order(&self.doc);
        let sk = self.sel.key(&self.doc, s)?;
        let ek = self.sel.key(&self.doc, e)?;
        let (sb, eb) = (byte_of(&self.doc, s), byte_of(&self.doc, e));
        Some(if ek < sk { (ek, sk, e.node, eb, s.node, sb) } else { (sk, ek, s.node, sb, e.node, eb) })
    }

    /// The selection's text as Ctrl+C copies it (and `getSelection().toString()` gives it).
    pub(crate) fn selection_text(&mut self) -> String {
        match self.sel_range() {
            Some((s, e)) if s != e => self.rendered_text(s, e),
            _ => String::new(),
        }
    }

    /// Per node: does layout show it (has it a box)? Text that is never shown (the fallback
    /// content of `<canvas>`, `<video>`, `<iframe>` ..., text of inline SVG, light children
    /// of a shadow host that no slot takes) is never copied. Lays the page out first if it
    /// changed.
    fn shown_nodes(&mut self) -> Vec<bool> {
        if self.dirty_style || self.dirty_layout || !self.laid_out {
            if let Some(f) = self.fonts.clone() {
                if let Ok(mut f) = f.try_borrow_mut() {
                    self.update_style_layout(&mut f);
                }
            }
        }
        let mut shown = vec![false; self.doc.nodes.len()];
        if self.laid_out {
            for b in &self.tree.boxes {
                if let Some(s) = shown.get_mut(b.node as usize) {
                    *s = true;
                }
            }
        }
        shown
    }

    /// The text between two boundary points as it is shown.
    pub(crate) fn rendered_text(&mut self, s: Point, e: Point) -> String {
        let shown = self.shown_nodes();
        let Some((sk, ek, s_node, s_byte, e_node, e_byte)) = self.range_keys(s, e) else { return String::new() };
        let sel = &self.sel;
        let view = SelPaint { order: &sel.order, last: &sel.last, s: sk, e: ek, s_node, s_byte, e_node, e_byte };
        let doc = &self.doc;
        let mut out = TextOut::default();
        // the nodes in the order they are shown (slotted children at their slots)
        let mut flat = super::Flat::default();
        let mut kids = Vec::new();
        let mut stack: Vec<(NodeId, u8, NodeId)> = vec![(DOCUMENT_NODE, 0, NO_NODE)];
        while let Some((n, exit, scope)) = stack.pop() {
            if exit > 0 {
                out.block(exit);
                continue;
            }
            let (pre, last) = (sel.order[n as usize] as u64, sel.last[n as usize] as u64);
            if Key(last * 2 + 1, u32::MAX) < sk || Key(pre * 2, 0) >= ek {
                continue;
            }
            match &doc.node(n).data {
                NodeData::Text(t) => {
                    if !shown.get(n as usize).copied().unwrap_or(false) {
                        continue;
                    }
                    let Some((lo, hi)) = view.text_bytes(n) else { continue };
                    let st = self.sel_style(n);
                    let Some(st) = st.filter(|s| s.visibility == Visibility::Visible && s.display != Display::None) else { continue };
                    let (lo, hi) = (lo.min(t.len()), hi.min(t.len()));
                    if let Some(part) = t.get(lo..hi) {
                        out.text(part, st.preserves_ws(), st.preserves_newlines());
                    }
                    continue;
                }
                NodeData::Element(_) => {}
                NodeData::Document => {}
                _ => continue,
            }
            let mut exit = 0;
            if n != DOCUMENT_NODE && !doc.is_shadow_root(n) {
                let Some(st) = self.styles.get(n) else { continue };
                if st.display == Display::None || st.user_select == UserSelect::None {
                    continue;
                }
                match doc.tag(n) {
                    a::INPUT | a::TEXTAREA | a::SELECT | a::IMG => continue,
                    a::BR => {
                        out.newline();
                        continue;
                    }
                    _ => {}
                }
                if st.display == Display::TableCell && doc.prev_element(n) != NO_NODE {
                    out.tab();
                }
                if is_block(st.display) {
                    exit = if doc.tag(n) == a::P { 2 } else { 1 };
                    out.block(exit);
                }
            }
            if exit > 0 {
                stack.push((n, exit, scope));
            }
            flat.kids(doc, n, scope, &mut kids);
            stack.extend(kids.iter().rev().map(|&(c, s)| (c, 0, s)));
        }
        out.out
    }

    /// The rectangles (viewport coordinates) the text and pictures of a range cover.
    pub(crate) fn range_rects(&mut self, s: Point, e: Point) -> Vec<[f32; 4]> {
        let mut out = Vec::new();
        if !self.laid_out {
            return out;
        }
        let (sx, sy) = self.scroll;
        if s == e {
            if let Some(([x, y, w, h], _)) = self.caret_rect(s) {
                out.push([x - sx, y - sy, w, h]);
            }
            return out;
        }
        let Some((sk, ek, s_node, s_byte, e_node, e_byte)) = self.range_keys(s, e) else { return out };
        // each line's rectangles are taken out through the transforms and scrolling the
        // painter applied to that inline content (the bounding box of what is painted)
        let sel = &self.sel;
        let view = SelPaint { order: &sel.order, last: &sel.last, s: sk, e: ek, s_node, s_byte, e_node, e_byte };
        let tree = &self.tree;
        let mut put = |sp, x: f32, y: f32, w: f32, h: f32| {
            let [dx, dy, dw, dh] = self.rect_to_doc(sp, x, y, w, h);
            out.push([dx - sx, dy - sy, dw, dh]);
        };
        for (r, rb) in tree.boxes.iter().enumerate() {
            if rb.flags & F_IFC == 0 || rb.r0 == rb.r1 {
                continue;
            }
            let (rx, ry) = tree.abs_pos(r as u32);
            let mut space = None;
            for f in &tree.fragments[rb.r0 as usize..rb.r1 as usize] {
                let node = tree.boxes[f.box_id as usize].node;
                match f.kind {
                    FragKind::Text => {
                        let Some((lo, hi)) = view.text_bytes(node) else { continue };
                        let (mut x, mut x0, mut x1) = (f.x, None, f.x);
                        for g in f.g0..f.g1 {
                            let src = tree.glyph_src.get(g as usize).copied().unwrap_or(NO_SRC);
                            let adv = tree.glyphs[g as usize].adv;
                            if src != NO_SRC && (src as usize) >= lo && (src as usize) < hi {
                                x0.get_or_insert(x);
                                x1 = x + adv;
                            }
                            x += adv;
                        }
                        if let Some(x0) = x0 {
                            let sp = *space.get_or_insert_with(|| self.content_space(r as u32));
                            put(sp, rx + x0, ry + f.y, x1 - x0, f.h);
                        }
                    }
                    FragKind::Atomic if view.covers(node) => {
                        let sp = *space.get_or_insert_with(|| self.content_space(r as u32));
                        put(sp, rx + f.x, ry + f.y, f.w, f.h);
                    }
                    _ => {}
                }
            }
        }
        out
    }
}
