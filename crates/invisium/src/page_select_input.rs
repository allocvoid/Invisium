//! Selecting page text with the pointer (press-drag, double and triple click, Shift+click,
//! dragging past the viewport's edge) and the keyboard (Ctrl+A, Shift with the movement
//! keys, Ctrl+C).

use super::super::edit::{cut_text, MAX_PASTE};
use super::super::{EditKey, Page, PageAction, PointerButton};
use super::{is_char_data, Key};
use crate::dom::live::Point;
use crate::dom::{NodeId, NO_NODE};
use crate::script::{EventInit, MOD_SHIFT};
use crate::style::{UserSelect, Visibility};
use crate::text_bounds as tb;
use std::cmp::Ordering;

/// `KeyboardEvent.key` of an editing key.
fn key_name(k: EditKey) -> &'static str {
    match k {
        EditKey::Left => "ArrowLeft",
        EditKey::Right => "ArrowRight",
        EditKey::Up => "ArrowUp",
        EditKey::Down => "ArrowDown",
        EditKey::Home => "Home",
        EditKey::End => "End",
        EditKey::Backspace => "Backspace",
        EditKey::Delete => "Delete",
        EditKey::SelectAll => "a",
        EditKey::Copy => "c",
        EditKey::Cut => "x",
        EditKey::Undo => "z",
        EditKey::Redo => "y",
    }
}

/// How far one pointer move past the viewport's edge scrolls while selecting.
const EDGE_SCROLL: f32 = 40.0;

impl Page {
    /// The unit a press of `mode` selects around `p`: nothing (characters), the word, or the
    /// block; an element with `user-select: all` is always selected whole.
    fn unit_at(&self, p: Point, mode: u8) -> (Point, Point) {
        let all = self.outermost(p.node, UserSelect::All);
        if all != NO_NODE {
            if let Some(u) = self.around(all) {
                return u;
            }
        }
        match mode {
            2 => match self.doc.text(p.node) {
                Some(t) => {
                    let (s, e) = tb::word_at(t, tb::from_utf16(t, p.off as usize));
                    (Point::new(p.node, tb::to_utf16(t, s) as u32), Point::new(p.node, tb::to_utf16(t, e) as u32))
                }
                None => (p, p),
            },
            3 => {
                let b = self.block_of(p.node);
                if b == NO_NODE {
                    return (p, p);
                }
                (Point::new(b, 0), Point::new(b, self.doc.node_len(b)))
            }
            _ => (p, p),
        }
    }

    /// The primary button went down at a point of the viewport over `node`; `control` is the
    /// form control there, if any (from `press_own`, before the field's own handling).
    pub(crate) fn select_press(&mut self, control: NodeId, node: NodeId, x: f32, y: f32) {
        self.sel.drag = false;
        if control != NO_NODE {
            // a text field selects in itself; other controls leave the selection alone
            if self.is_text_control(control) && self.sel.slot.is_some() {
                self.drop_sel_slot();
            }
            return;
        }
        let shift = self.pointer.mods & MOD_SHIFT != 0;
        let mode = self.edit.clicks.clamp(1, 3);
        let Some(p) = self.point_at(x, y) else {
            if !shift {
                self.drop_sel_slot();
            }
            return;
        };
        if self.user_select(p.node) == UserSelect::None {
            // (toolbars made of such content keep the selection the user made)
            return;
        }
        if !shift && self.link_at(node).is_some() {
            // a press on a link may be the start of its click: only the caret moves
            self.set_sel(p, p);
            return;
        }
        let extend = shift && mode == 1 && self.sel_points().is_some();
        if !extend && !self.fire(self.element_of(p.node), "selectstart", EventInit::default()) {
            return;
        }
        let mut unit = self.unit_at(p, mode);
        if extend {
            // the drag goes on from the anchor that is there
            let (anchor, _) = self.sel_points().unwrap_or((p, p));
            let to = if super::compare_points(&self.doc, p, anchor) == Some(Ordering::Less) { unit.0 } else { unit.1 };
            self.set_sel(anchor, to);
            unit = (anchor, anchor);
        } else {
            self.set_sel(unit.0, unit.1);
        }
        self.sel.drag = true;
        self.sel.drag_mode = mode;
        self.sel.drag_unit = unit;
    }

    /// The pointer moved while a press that selects is going on. Returns true if the
    /// selection changed.
    pub(crate) fn select_drag(&mut self, x: f32, y: f32) -> bool {
        if !self.sel.drag || self.pointer.buttons & PointerButton::Primary.mask() == 0 {
            return false;
        }
        let mut changed = false;
        // past the top or the bottom of the viewport the page scrolls along
        let vh = self.viewport.1;
        if y < 0.0 {
            changed |= self.scroll_by(0.0, y.max(-EDGE_SCROLL));
        } else if y > vh && vh > 0.0 {
            changed |= self.scroll_by(0.0, (y - vh).min(EDGE_SCROLL));
        }
        // and past the edges of the scroll container it started in, that container
        changed |= self.drag_scroll_inner(x, y, EDGE_SCROLL);
        let Some(mut p) = self.point_at(x, y) else { return changed };
        let (ua, ub) = self.sel.drag_unit;
        let after = super::compare_points(&self.doc, p, ua) != Some(Ordering::Less);
        // content that cannot be selected is stepped over
        let none = self.outermost(p.node, UserSelect::None);
        if none != NO_NODE {
            match self.around(none) {
                Some((b, e)) => p = if after { e } else { b },
                None => return changed,
            }
        }
        let (u0, u1) = self.unit_at(p, self.sel.drag_mode);
        let (anchor, focus) = if after { (ua, u1) } else { (ub, u0) };
        let before = self.sel_points();
        self.set_sel(anchor, focus);
        if self.sel_points() != before {
            self.flush_selection_change();
            changed = true;
        }
        changed
    }

    /// The press ended.
    pub(crate) fn select_release(&mut self) {
        self.sel.drag = false;
        self.flush_selection_change();
    }

    // ───────────── keys ─────────────

    /// An editing key while no text field has the keyboard: Ctrl+A, Ctrl+C and Shift with a
    /// movement key act on the document's selection.
    pub(crate) fn select_key(&mut self, key: EditKey, ctrl: bool, shift: bool) -> PageAction {
        self.dl.new_input();
        // only what this key copies may reach the clipboard
        self.edit.copied = None;
        let target = if self.focus != NO_NODE { self.focus } else { self.doc.body() };
        let k = EventInit { key: Some(key_name(key)), ..EventInit::default() };
        let proceed = target == NO_NODE || self.own_key(target, "keydown", k);
        if proceed {
            match key {
                EditKey::SelectAll => self.select_all(),
                EditKey::Copy => {
                    let text = self.selection_text();
                    if !text.is_empty() {
                        self.edit.copied = Some(cut_text(&text, MAX_PASTE).to_string());
                    }
                }
                EditKey::Left | EditKey::Right | EditKey::Up | EditKey::Down | EditKey::Home | EditKey::End if shift => {
                    self.extend_by_key(key, ctrl);
                }
                _ => {}
            }
        }
        if target != NO_NODE && self.script.is_some() {
            self.own_key(target, "keyup", k);
        }
        self.flush_selection_change();
        match self.take_pending() {
            Some(a) => a,
            None if self.needs_update() => PageAction::Redraw,
            None => PageAction::None,
        }
    }

    /// Ctrl+A without a text field: everything in the body that may be selected.
    fn select_all(&mut self) {
        let root = match self.doc.body() {
            NO_NODE => self.doc.document_element(),
            b => b,
        };
        if root == NO_NODE || self.user_select(root) == UserSelect::None {
            return;
        }
        if !self.fire(root, "selectstart", EventInit::default()) {
            return;
        }
        let len = self.doc.node_len(root);
        self.set_sel(Point::new(root, 0), Point::new(root, len));
    }

    /// Text the selection can step through: shown, selectable, not a field's own text, and
    /// more than white space.
    fn steppable(&self, n: NodeId) -> bool {
        let Some(t) = self.doc.text(n) else { return false };
        if !is_char_data(&self.doc, n) || self.doc.is_element(n) || t.trim().is_empty() || self.is_field_text(n) {
            return false;
        }
        matches!(self.sel_style(n), Some(s) if s.visibility == Visibility::Visible && s.user_select != UserSelect::None)
            && matches!(self.doc.node(n).data, crate::dom::NodeData::Text(_))
    }

    /// `p` as a position in text: itself when it is in text, else the nearest text after it
    /// (`forward`) or before it.
    fn text_pos(&mut self, p: Point, forward: bool) -> Option<Point> {
        if self.doc.text(p.node).is_some() {
            return Some(p);
        }
        self.sel.ensure_order(&self.doc);
        let Key(major, _) = self.sel.key(&self.doc, p)?;
        let i0 = (major / 2) as usize;
        if forward {
            let n = (i0..self.sel.seq.len()).map(|i| self.sel.seq[i]).find(|&n| self.steppable(n))?;
            Some(Point::new(n, 0))
        } else {
            // an even key is the point before node i0: only what comes before it counts
            let top = if major % 2 == 0 { i0 } else { i0 + 1 };
            let n = (0..top.min(self.sel.seq.len())).rev().map(|i| self.sel.seq[i]).find(|&n| self.steppable(n))?;
            Some(Point::new(n, self.doc.node_len(n)))
        }
    }

    /// The position one character (or with `word`, one word) on from `p`.
    fn step(&mut self, p: Point, forward: bool, word: bool) -> Option<Point> {
        let q = self.text_pos(p, forward)?;
        let text = self.doc.text(q.node)?.to_string();
        let at = tb::from_utf16(&text, q.off as usize);
        let inside = if forward { at < text.trim_end().len() } else { at > text.len() - text.trim_start().len() };
        if inside {
            let to = match (forward, word) {
                (true, true) => tb::next_word(&text, at),
                (true, false) => tb::next_cluster(&text, at),
                (false, true) => tb::prev_word(&text, at),
                (false, false) => tb::prev_cluster(&text, at),
            };
            return Some(Point::new(q.node, tb::to_utf16(&text, to) as u32));
        }
        // on into the next (previous) piece of text
        self.sel.ensure_order(&self.doc);
        let pre = *self.sel.order.get(q.node as usize)? as usize;
        let n = if forward {
            (pre + 1..self.sel.seq.len()).map(|i| self.sel.seq[i]).find(|&n| self.steppable(n))?
        } else {
            (0..pre).rev().map(|i| self.sel.seq[i]).find(|&n| self.steppable(n))?
        };
        let t = self.doc.text(n)?;
        let to = if forward {
            let lead = t.len() - t.trim_start().len();
            if word { tb::next_word(t, lead) } else { tb::next_cluster(t, lead) }
        } else {
            let end = t.trim_end().len();
            if word { tb::prev_word(t, end) } else { tb::prev_cluster(t, end) }
        };
        Some(Point::new(n, tb::to_utf16(t, to) as u32))
    }

    /// Shift with a movement key: the focus moves, the anchor stays.
    fn extend_by_key(&mut self, key: EditKey, ctrl: bool) {
        let Some((anchor, focus)) = self.sel_points() else { return };
        let root = match self.doc.body() {
            NO_NODE => self.doc.document_element(),
            b => b,
        };
        let to = match key {
            EditKey::Left | EditKey::Right => self.step(focus, key == EditKey::Right, ctrl),
            EditKey::Home | EditKey::End if ctrl => {
                (root != NO_NODE).then(|| Point::new(root, if key == EditKey::Home { 0 } else { self.doc.node_len(root) }))
            }
            _ => {
                let forward = matches!(key, EditKey::Down | EditKey::End);
                let q = self.text_pos(focus, forward);
                q.and_then(|q| match key {
                    // (the line's ends, in its own space)
                    EditKey::Home | EditKey::End => {
                        let (_, y, h, ifc) = self.caret_local(q)?;
                        self.point_in_ifc(ifc, if key == EditKey::Home { -1.0e6 } else { 1.0e6 }, y + h / 2.0)
                    }
                    _ => {
                        let (x, y, h, _) = self.caret_at(q)?;
                        let to = if key == EditKey::Up { y - 2.0 } else { y + h + 2.0 };
                        self.point_at(x - self.scroll.0, to - self.scroll.1)
                    }
                })
            }
        };
        if let Some(to) = to {
            if self.user_select(to.node) != UserSelect::None {
                self.set_sel(anchor, to);
            }
        }
    }
}
