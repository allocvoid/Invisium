//! Editing in text fields (`<input>` of the text-like types, `<textarea>`): the selection,
//! typing, deleting, pasting, undo, the events script hears about them, and keeping the caret
//! in view. The field model is `page_field.rs`; keys and the pointer arrive through
//! `page_edit_input.rs`; painting is `paint_field.rs`.

use super::field::{fit_maxlength, multi_line, single_line, EditKind, Field, LineCache, SelDir};
use std::cell::RefCell;
use std::rc::Rc;
use super::{Page, PageAction};
use crate::atom::a;
use crate::dom::{NodeId, NO_NODE};
use crate::draw::Rect;
use crate::layout::NO_BOX;
use crate::script::EventInit;
use crate::style::ComputedStyle;
use crate::text::FontSystem;
use crate::text_bounds as tb;
use crate::text_geom::{self, LineBox, TextLine};
use std::collections::HashMap;

/// The most text one paste puts into a field (bytes).
pub const MAX_PASTE: usize = 1 << 20;

pub(crate) struct EditState {
    pub fields: HashMap<NodeId, Field>,
    /// Text the user copied or cut, for the embedder to put on the clipboard.
    pub copied: Option<String>,
    /// How many clicks in a row the next press is (1, 2 = word, 3 = all / line).
    pub clicks: u8,
    /// A press that selects in this field is going on (`NO_NODE`: none), how it selects
    /// (1 characters, 2 words, 3 lines), and the first unit it selected.
    pub drag: NodeId,
    pub drag_mode: u8,
    pub drag_unit: (usize, usize),
    /// The caret may have left the field's visible part.
    pub scroll_due: bool,
    /// The field the scroll position was last brought up to date for.
    pub scrolled_for: NodeId,
}

impl Default for EditState {
    fn default() -> Self {
        EditState { fields: HashMap::new(), copied: None, clicks: 1, drag: NO_NODE, drag_mode: 1, drag_unit: (0, 0), scroll_due: false, scrolled_for: NO_NODE }
    }
}

impl EditState {
    /// Layout or style ran again: fonts and sizes may differ, laid-out values are stale.
    pub(crate) fn drop_line_caches(&mut self) {
        for f in self.fields.values() {
            *f.lines.borrow_mut() = None;
        }
    }
}

/// `text` cut to at most `max` bytes, at a character boundary.
pub(crate) fn cut_text(text: &str, max: usize) -> &str {
    &text[..tb::snap_char(text, max)]
}

/// Lines of a field's text inside its content box, before the field is scrolled.
pub(crate) fn field_lines(fonts: &mut FontSystem, st: &ComputedStyle, value: &str, password: bool, multi: bool, content: (f32, f32)) -> Vec<TextLine> {
    let font = fonts.resolve(&st.font_family, st.font_weight, st.italic);
    let m = fonts.metrics(font, st.font_size);
    let text_h = m.ascent + m.descent;
    let lh = st.line_height_px(m.natural_line_height());
    let mut adv = advance(fonts, st, password);
    if multi {
        text_geom::lay_out(value, &mut adv, Some(content.0.max(1.0)), LineBox { height: lh, baseline: (lh - text_h) / 2.0 + m.ascent })
    } else {
        let mut lines = text_geom::lay_out(value, &mut adv, None, LineBox { height: text_h, baseline: m.ascent });
        let dy = (content.1 - text_h) / 2.0;
        for l in &mut lines {
            l.shift(0.0, dy);
        }
        lines
    }
}

/// The advance of each character as fields draw it (as `FontSystem::shape` places glyphs).
fn advance<'f>(fonts: &'f mut FontSystem, st: &ComputedStyle, password: bool) -> impl FnMut(char) -> f32 + 'f {
    let font = fonts.resolve(&st.font_family, st.font_weight, st.italic);
    let (size, ls) = (st.font_size, st.letter_spacing);
    move |c: char| {
        let g = fonts.glyph(font, if password { '\u{2022}' } else { c }).adv;
        g * size + if g > 0.0 { ls } else { 0.0 }
    }
}

/// Bring the one line laid out for `c.value` up to date with `value` by laying out only the
/// part that differs (what was typed, deleted, pasted); the rest moves. False if that cannot
/// be done (more than one line, a line break).
fn resplice(c: &mut LineCache, value: &str, adv: &mut dyn FnMut(char) -> f32) -> bool {
    if c.multi || c.lines.len() != 1 || value.as_bytes().contains(&b'\n') {
        return false;
    }
    let (old, new) = (c.value.as_bytes(), value.as_bytes());
    let mut p = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    while !(c.value.is_char_boundary(p) && value.is_char_boundary(p)) {
        p -= 1;
    }
    let room = old.len().min(new.len()) - p;
    let mut q = old.iter().rev().zip(new.iter().rev()).take(room).take_while(|(a, b)| a == b).count();
    while !(c.value.is_char_boundary(old.len() - q) && value.is_char_boundary(new.len() - q)) {
        q -= 1;
    }
    let (oe, ne) = (old.len() - q, new.len() - q);
    let line = &mut Rc::make_mut(&mut c.lines)[0];
    let (Ok(i0), Ok(i1)) = (line.offs.binary_search(&p), line.offs.binary_search(&oe)) else { return false };
    let mut pen = line.xs[i0];
    let (mut offs, mut xs) = (Vec::new(), Vec::new());
    for (b, ch) in value[p..ne].char_indices() {
        pen += adv(ch);
        offs.push(p + b + ch.len_utf8());
        xs.push(pen);
    }
    let (dx, db) = (pen - line.xs[i1], ne as isize - oe as isize);
    let tail = i0 + 1 + offs.len();
    line.offs.splice(i0 + 1..i1 + 1, offs);
    line.xs.splice(i0 + 1..i1 + 1, xs);
    for o in &mut line.offs[tail..] {
        *o = (*o as isize + db) as usize;
    }
    for x in &mut line.xs[tail..] {
        *x += dx;
    }
    c.value.clear();
    c.value.push_str(value);
    true
}

/// `field_lines`, from `cache` when it holds them for this value, size and kind of field
/// (and kept there when it is given). A single line that changed in one place is updated
/// in that place only.
pub(crate) fn cached_field_lines(
    cache: Option<&RefCell<Option<LineCache>>>,
    fonts: &mut FontSystem,
    st: &ComputedStyle,
    value: &str,
    password: bool,
    multi: bool,
    size: (f32, f32),
) -> Rc<Vec<TextLine>> {
    if let Some(cell) = cache {
        if let Some(c) = cell.borrow_mut().as_mut().filter(|c| c.size == size && c.password == password && c.multi == multi) {
            if c.value == value || resplice(c, value, &mut advance(fonts, st, password)) {
                return c.lines.clone();
            }
        }
    }
    let lines = Rc::new(field_lines(fonts, st, value, password, multi, size));
    if let Some(c) = cache {
        *c.borrow_mut() = Some(LineCache { value: value.to_string(), size, password, multi, lines: lines.clone() });
    }
    lines
}

/// The boundary of line `k` nearest to `x` where a caret may stand. The end of a line that
/// wraps belongs to the next line, so it is not offered.
pub(crate) fn pick_on_line(lines: &[TextLine], k: usize, x: f32, value: &str) -> usize {
    let Some(l) = lines.get(k) else { return value.len() };
    let wraps = lines.get(k + 1).is_some_and(|n| n.start() == l.end()) && l.offs.len() > 1;
    let end = l.end();
    l.offset_at_x(x, &|o| tb::is_cluster_boundary(value, o) && !(wraps && o == end))
}

impl Page {
    pub(crate) fn is_password(&self, node: NodeId) -> bool {
        self.doc.tag(node) == a::INPUT && self.doc.attr(node, a::TYPE).is_some_and(|t| t.eq_ignore_ascii_case("password"))
    }

    pub(crate) fn field_editable(&self, node: NodeId) -> bool {
        self.doc.attr(node, a::READONLY).is_none() && self.doc.attr(node, a::DISABLED).is_none()
    }

    pub(crate) fn maxlength(&self, node: NodeId) -> Option<usize> {
        self.doc.attr(node, a::MAXLENGTH).and_then(|m| m.trim().parse::<usize>().ok())
    }

    /// The editing state of a field, made on first use with the caret at the end.
    pub(crate) fn field_mut(&mut self, node: NodeId) -> &mut Field {
        let value = self.current_value(node);
        let f = self.edit.fields.entry(node).or_insert_with(|| {
            let mut f = Field::default();
            f.set_caret(value.len());
            f
        });
        f.clamp(&value);
        f
    }

    /// The field's content box in document coordinates, and its style.
    fn field_box(&self, node: NodeId) -> Option<(Rect, std::rc::Rc<ComputedStyle>)> {
        if !self.laid_out {
            return None;
        }
        let b = self.tree.box_for_node(node);
        if b == NO_BOX {
            return None;
        }
        let bx = &self.tree.boxes[b as usize];
        let st = self.styles.rc(bx.style);
        let (x, y) = self.tree.abs_pos(b);
        // (where it is drawn: minus the scroll containers it moves with, page_scroll.rs)
        let (sx, sy) = self.scroll_shift(b);
        let (x, y) = (x - sx, y - sy);
        let bw = st.border_width;
        let content = Rect::new(
            x + bw[3] + bx.pad[3],
            y + bw[0] + bx.pad[0],
            (bx.w - bw[1] - bw[3] - bx.pad[1] - bx.pad[3]).max(0.0),
            (bx.h - bw[0] - bw[2] - bx.pad[0] - bx.pad[2]).max(0.0),
        );
        Some((content, st))
    }

    /// The field's content box and its lines of text (before the field is scrolled).
    pub(crate) fn field_geometry_with(&self, node: NodeId, fonts: &mut FontSystem) -> Option<(Rect, Rc<Vec<TextLine>>)> {
        let (content, st) = self.field_box(node)?;
        let value = self.current_value(node);
        let multi = self.doc.tag(node) == a::TEXTAREA;
        let cache = self.edit.fields.get(&node).map(|f| &f.lines);
        let lines = cached_field_lines(cache, fonts, &st, &value, self.is_password(node), multi, (content.w, content.h));
        Some((content, lines))
    }

    /// As `field_geometry_with`, with the page's own font system (none in some tests).
    pub(crate) fn field_geometry(&self, node: NodeId) -> Option<(Rect, Rc<Vec<TextLine>>)> {
        let fonts = self.fonts.clone()?;
        let mut f = fonts.try_borrow_mut().ok()?;
        f.set_scope(self.font_scope);
        self.field_geometry_with(node, &mut f)
    }

    /// Scroll the focused field so that its caret can be seen (called before painting).
    pub(crate) fn fix_field_scroll(&mut self, fonts: &mut FontSystem) {
        let node = self.focus;
        if !std::mem::take(&mut self.edit.scroll_due) && node == self.edit.scrolled_for {
            return;
        }
        self.edit.scrolled_for = node;
        if node == NO_NODE || !self.is_text_control(node) {
            return;
        }
        let Some((content, lines)) = self.field_geometry_with(node, fonts) else { return };
        let multi = self.doc.tag(node) == a::TEXTAREA;
        let f = self.field_mut(node);
        let Some(c) = text_geom::caret_rect(&lines, f.focus) else { return };
        let (mut sx, mut sy) = f.scroll;
        if multi {
            sx = 0.0;
            if c.y < sy {
                sy = c.y;
            }
            if c.y + c.h > sy + content.h {
                sy = c.y + c.h - content.h;
            }
            let total = lines.last().map_or(0.0, |l| l.bottom());
            sy = sy.clamp(0.0, (total - content.h).max(0.0));
        } else {
            if c.x < sx {
                sx = c.x;
            }
            if c.x + 1.0 > sx + content.w {
                sx = c.x + 1.0 - content.w;
            }
            let width = lines.iter().map(|l| l.right()).fold(0.0f32, f32::max);
            sx = sx.clamp(0.0, (width + 1.0 - content.w).max(0.0));
            sy = 0.0;
        }
        if (sx, sy) != f.scroll {
            f.scroll = (sx, sy);
            self.dirty_paint = true;
        }
    }

    /// Something about the focused field changed that is drawn: the caret shows at once.
    pub(crate) fn field_changed(&mut self) {
        self.caret_on = true;
        self.dirty_paint = true;
        self.edit.scroll_due = true;
    }

    fn input_init<'s>(input_type: &'s str, data: Option<&'s str>) -> EventInit<'s> {
        EventInit { input_type: Some(input_type), data, ..EventInit::default() }
    }

    /// Replace `range` of a field's value with `text` as the user did: `beforeinput` (which
    /// may cancel it), the change, then `input`. Returns true if the value changed.
    pub(crate) fn user_edit(&mut self, node: NodeId, range: (usize, usize), text: &str, input_type: &str, data: Option<&str>, kind: EditKind) -> bool {
        if !self.field_editable(node) {
            return false;
        }
        if self.script.is_some() && !self.fire(node, "beforeinput", Self::input_init(input_type, data)) {
            return false;
        }
        let mut value = self.current_value(node);
        let r = (tb::snap_char(&value, range.0), tb::snap_char(&value, range.1));
        if !self.field_mut(node).replace(&mut value, r, text, kind) {
            return false;
        }
        self.form_values.insert(node, value);
        self.field_changed();
        if self.script.is_some() {
            self.fire(node, "input", Self::input_init(input_type, data));
        }
        true
    }

    /// Undo (or redo) the last change of a field.
    pub(crate) fn user_history(&mut self, node: NodeId, redo: bool) -> bool {
        let can = self.field_mut(node);
        if !(if redo { can.can_redo() } else { can.can_undo() }) || !self.field_editable(node) {
            return false;
        }
        let it = if redo { "historyRedo" } else { "historyUndo" };
        if self.script.is_some() && !self.fire(node, "beforeinput", Self::input_init(it, None)) {
            return false;
        }
        let mut value = self.current_value(node);
        let f = self.field_mut(node);
        let done = if redo { f.redo(&mut value) } else { f.undo(&mut value) };
        if done {
            self.form_values.insert(node, value);
            self.field_changed();
            if self.script.is_some() {
                self.fire(node, "input", Self::input_init(it, None));
            }
        }
        done
    }

    /// Text typed into the focused field (replaces the selection).
    pub(crate) fn type_text(&mut self, text: &str) -> PageAction {
        let node = self.focus;
        let multi = self.doc.tag(node) == a::TEXTAREA;
        let clean = if multi { multi_line(text) } else { single_line(text) };
        let value = self.current_value(node);
        let sel = self.field_mut(node).sel();
        let fitted = fit_maxlength(&value, sel, &clean, self.maxlength(node)).to_string();
        if fitted.is_empty() {
            return PageAction::None;
        }
        let (it, data) = if fitted == "\n" { ("insertLineBreak", None) } else { ("insertText", Some(fitted.as_str())) };
        let changed = self.user_edit(node, sel, &fitted, it, data, EditKind::Typing);
        match self.take_pending() {
            Some(a) => a,
            None if changed || self.needs_update() => PageAction::Redraw,
            None => PageAction::None,
        }
    }

    /// Clipboard text the user pasted into the focused field.
    pub(crate) fn paste_own(&mut self, text: &str) -> PageAction {
        if !self.has_text_focus_own() {
            return PageAction::None;
        }
        let node = self.focus;
        self.dl.new_input();
        let text = cut_text(text, MAX_PASTE);
        let clean = if self.doc.tag(node) == a::TEXTAREA { multi_line(text) } else { single_line(text) };
        let value = self.current_value(node);
        let sel = self.field_mut(node).sel();
        let fitted = fit_maxlength(&value, sel, &clean, self.maxlength(node)).to_string();
        let changed = !fitted.is_empty() && self.user_edit(node, sel, &fitted, "insertFromPaste", Some(&fitted), EditKind::Other);
        match self.take_pending() {
            Some(a) => a,
            None if changed => PageAction::Redraw,
            None => PageAction::None,
        }
    }

    /// Copy (or cut) the field's selection for the embedder's clipboard. Password fields never
    /// give their text away. Returns true if the value changed (a cut).
    pub(crate) fn copy_selection(&mut self, node: NodeId, cut: bool) -> bool {
        if self.is_password(node) {
            return false;
        }
        let value = self.current_value(node);
        let f = self.field_mut(node);
        let sel = f.sel();
        // what goes to the clipboard is bounded like what comes from it
        let text = cut_text(f.selected(&value), MAX_PASTE).to_string();
        if text.is_empty() {
            return false;
        }
        if !cut {
            self.edit.copied = Some(text);
            return false;
        }
        // a cut that a listener cancelled, or a read-only field refused, copies nothing either
        let done = self.user_edit(node, sel, "", "deleteByCut", None, EditKind::Other);
        if done {
            self.edit.copied = Some(text);
        }
        done
    }

    /// What the user copied or cut since the last call, for the clipboard.
    pub(crate) fn take_copied_own(&mut self) -> Option<String> {
        self.edit.copied.take()
    }

    // ───────────── what script sees (`natives_edit.rs`) ─────────────

    /// The selection in UTF-16 code units, and its direction.
    pub(crate) fn script_selection(&mut self, node: NodeId) -> (usize, usize, SelDir) {
        let value = self.current_value(node);
        let f = self.field_mut(node);
        let (s, e) = f.sel();
        (tb::to_utf16(&value, s), tb::to_utf16(&value, e), f.dir)
    }

    /// `setSelectionRange`: offsets in UTF-16 code units, clamped to the value; a start after
    /// the end becomes the end. Returns true if the selection changed.
    pub(crate) fn script_set_selection(&mut self, node: NodeId, start: usize, end: usize, dir: SelDir) -> bool {
        let value = self.current_value(node);
        let e = tb::from_utf16(&value, end);
        let s = tb::from_utf16(&value, start).min(e);
        let f = self.field_mut(node);
        let before = (f.anchor, f.focus, f.dir);
        if dir == SelDir::Backward {
            f.select(e, s);
        } else {
            f.select(s, e);
        }
        f.dir = dir;
        let changed = before != (f.anchor, f.focus, f.dir);
        if changed && self.focus == node {
            self.field_changed();
        }
        changed
    }

    /// Script set the value: the caret goes to the end and the undo history is dropped.
    pub(crate) fn value_set_by_script(&mut self, node: NodeId) {
        let len = self.current_value(node).len();
        let f = self.field_mut(node);
        f.set_caret(len);
        f.drop_history();
        if self.focus == node {
            self.field_changed();
        }
    }
}
