//! Keys and the pointer in a text field: caret movement, selection, deleting, the clipboard
//! keys, undo, and selecting with the mouse (press-drag, double and triple click, Shift+click).

use super::edit::pick_on_line;
use super::field::EditKind;
use super::{Page, PageAction, PointerButton};
use crate::atom::a;
use crate::dom::{NodeId, NO_NODE};
use crate::script::EventInit;
use crate::text_bounds as tb;
use crate::text_geom;

/// An editing key the embedder hands a page whose text field has the keyboard. Ctrl and
/// Shift come with it (`Page::edit_key`): Ctrl makes a move or a delete go by words (and
/// Home / End go to the very start / end), Shift extends the selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditKey {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    Backspace,
    Delete,
    SelectAll,
    Copy,
    Cut,
    Undo,
    Redo,
}

impl EditKey {
    /// `KeyboardEvent.key` of the key that does this.
    fn name(self) -> &'static str {
        match self {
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
}

impl Page {
    /// An editing key for the focused text field of this document: `keydown` (which may
    /// cancel what the key does), what it does, `keyup`.
    pub(crate) fn edit_key_own(&mut self, key: EditKey, ctrl: bool, shift: bool) -> PageAction {
        if !self.has_text_focus_own() {
            // the document's selection (`page_select_input.rs`)
            return self.select_key(key, ctrl, shift);
        }
        let node = self.focus;
        self.dl.new_input();
        // only what this key copies may reach the clipboard
        self.edit.copied = None;
        let k = EventInit { key: Some(key.name()), ..EventInit::default() };
        let proceed = self.own_key(node, "keydown", k);
        let mut changed = false;
        if proceed && self.focus == node && self.has_text_focus_own() {
            changed = self.apply_edit_key(node, key, ctrl, shift);
        }
        if self.script.is_some() {
            self.own_key(node, "keyup", k);
        }
        match self.take_pending() {
            Some(a) => a,
            None if changed || self.needs_update() => PageAction::Redraw,
            None => PageAction::None,
        }
    }

    /// Returns true if anything that is drawn changed.
    fn apply_edit_key(&mut self, node: NodeId, key: EditKey, ctrl: bool, shift: bool) -> bool {
        let value = self.current_value(node);
        let multi = self.doc.tag(node) == a::TEXTAREA;
        let f = self.field_mut(node);
        let ((s, e), focus, collapsed) = (f.sel(), f.focus, f.collapsed());
        let len = value.len();
        match key {
            EditKey::Left | EditKey::Right => {
                let left = key == EditKey::Left;
                let to = if !shift && !ctrl && !collapsed {
                    if left { s } else { e }
                } else if ctrl {
                    if left { tb::prev_word(&value, focus) } else { tb::next_word(&value, focus) }
                } else if left {
                    tb::prev_cluster(&value, focus)
                } else {
                    tb::next_cluster(&value, focus)
                };
                self.move_caret(node, to, shift)
            }
            EditKey::Home | EditKey::End => {
                let home = key == EditKey::Home;
                let to = if ctrl || !multi {
                    if home { 0 } else { len }
                } else {
                    self.line_edge(node, &value, focus, home)
                };
                self.move_caret(node, to, shift)
            }
            EditKey::Up | EditKey::Down if multi => self.move_vertically(node, &value, key == EditKey::Up, shift),
            EditKey::Up | EditKey::Down => false,
            EditKey::Backspace | EditKey::Delete => {
                let back = key == EditKey::Backspace;
                if !collapsed {
                    let it = if back { "deleteContentBackward" } else { "deleteContentForward" };
                    return self.user_edit(node, (s, e), "", it, None, EditKind::Other);
                }
                let (range, it, kind) = match (back, ctrl) {
                    (true, false) => ((tb::prev_cluster(&value, s), s), "deleteContentBackward", EditKind::DeleteBack),
                    (true, true) => ((tb::prev_word(&value, s), s), "deleteWordBackward", EditKind::DeleteBack),
                    (false, false) => ((s, tb::next_cluster(&value, s)), "deleteContentForward", EditKind::DeleteFwd),
                    (false, true) => ((s, tb::next_word(&value, s)), "deleteWordForward", EditKind::DeleteFwd),
                };
                range.0 != range.1 && self.user_edit(node, range, "", it, None, kind)
            }
            EditKey::SelectAll => {
                self.field_mut(node).select(0, len);
                self.field_changed();
                if len > 0 {
                    self.fire(node, "select", EventInit::default());
                }
                true
            }
            EditKey::Copy => {
                self.copy_selection(node, false);
                false
            }
            EditKey::Cut => self.copy_selection(node, true),
            EditKey::Undo => self.user_history(node, false),
            EditKey::Redo => self.user_history(node, true),
        }
    }

    /// Put the caret (or with `extend`, the moving end of the selection) at `to`.
    fn move_caret(&mut self, node: NodeId, to: usize, extend: bool) -> bool {
        let f = self.field_mut(node);
        let before = (f.anchor, f.focus);
        f.move_to(to, extend);
        let selected = !f.collapsed();
        if before == (f.anchor, f.focus) {
            return false;
        }
        self.field_changed();
        if extend && selected {
            self.fire(node, "select", EventInit::default());
        }
        true
    }

    /// Start or end of the line the caret is on as it is shown (lines that wrap included).
    fn line_edge(&self, node: NodeId, value: &str, at: usize, home: bool) -> usize {
        let Some((_, lines)) = self.field_geometry(node) else {
            let (s, e) = tb::line_at(value, at);
            return if home { s } else { e };
        };
        let k = text_geom::line_of(&lines, at);
        let l = &lines[k];
        if home {
            return l.start();
        }
        let wraps = lines.get(k + 1).is_some_and(|n| n.start() == l.end());
        if wraps && l.offs.len() > 1 {
            // the end of a wrapped line is the start of the next one: stop before it
            l.offs[l.offs.len() - 2]
        } else {
            l.end()
        }
    }

    /// Up / Down in a textarea, keeping the column the caret aims at.
    fn move_vertically(&mut self, node: NodeId, value: &str, up: bool, extend: bool) -> bool {
        let f = self.field_mut(node);
        let (focus, goal_x) = (f.focus, f.goal_x);
        let to;
        let mut goal = None;
        match self.field_geometry(node) {
            Some((_, lines)) => {
                let k = text_geom::line_of(&lines, focus);
                let x = goal_x.unwrap_or_else(|| lines[k].x_of(focus));
                goal = Some(x);
                to = match (up, k) {
                    (true, 0) => 0,
                    (true, k) => pick_on_line(&lines, k - 1, x, value),
                    (false, k) if k + 1 >= lines.len() => value.len(),
                    (false, k) => pick_on_line(&lines, k + 1, x, value),
                };
            }
            None => {
                // no fonts: by hard lines and characters
                let (s, e) = tb::line_at(value, focus);
                let col = value[s..focus].chars().count();
                let (ls, le) = if up {
                    if s == 0 {
                        (0, 0)
                    } else {
                        tb::line_at(value, s - 1)
                    }
                } else if e >= value.len() {
                    (value.len(), value.len())
                } else {
                    tb::line_at(value, e + 1)
                };
                to = value[ls..le].char_indices().nth(col).map_or(le, |(b, _)| ls + b);
            }
        }
        let moved = self.move_caret(node, tb::snap_cluster(value, to), extend);
        self.field_mut(node).goal_x = goal;
        moved
    }

    // ───────────── the pointer ─────────────

    /// Where in the field's value a point of the viewport is: the nearest gap between
    /// characters, and the start of the character under it.
    fn field_hit(&self, node: NodeId, x: f32, y: f32) -> Option<(usize, usize)> {
        let (content, lines) = self.field_geometry(node)?;
        let (sx, sy) = self.edit.fields.get(&node).map_or((0.0, 0.0), |f| f.scroll);
        let lx = x + self.scroll.0 - content.x + sx;
        let ly = y + self.scroll.1 - content.y + sy;
        let value = self.current_value(node);
        let k = text_geom::line_at_y(&lines, ly);
        let under = tb::snap_cluster(&value, lines.get(k).map_or(value.len(), |l| l.char_at_x(lx)));
        Some((pick_on_line(&lines, k, lx, &value), under))
    }

    /// The unit a press of `mode` selects around `hit`: a word (the one under the pointer),
    /// or all / the line.
    fn press_unit(&self, node: NodeId, value: &str, hit: (usize, usize), mode: u8) -> (usize, usize) {
        let off = hit.0;
        match mode {
            2 => tb::word_at(value, hit.1),
            3 if self.doc.tag(node) == a::TEXTAREA => tb::line_at(value, off),
            3 => (0, value.len()),
            _ => (off, off),
        }
    }

    /// The primary button went down at a point of the viewport, focusing `control` (from
    /// `press_own`): the caret goes to the nearest gap, or a word or line is selected.
    pub(crate) fn edit_press(&mut self, control: NodeId, x: f32, y: f32) {
        let clicks = std::mem::replace(&mut self.edit.clicks, 1);
        if control == NO_NODE || self.focus != control || !self.is_text_control(control) {
            return;
        }
        let value = self.current_value(control);
        let hit = self.field_hit(control, x, y).unwrap_or((value.len(), value.len()));
        let mode = clicks.clamp(1, 3);
        let shift = self.pointer.mods & crate::script::MOD_SHIFT != 0;
        let unit = self.press_unit(control, &value, hit, mode);
        let f = self.field_mut(control);
        if mode == 1 {
            f.move_to(hit.0, shift);
        } else {
            f.select(unit.0, unit.1);
        }
        self.edit.drag = control;
        self.edit.drag_mode = mode;
        self.edit.drag_unit = unit;
        self.field_changed();
    }

    /// The pointer moved while a press that selects in a field is going on. Returns true if
    /// the selection changed.
    pub(crate) fn edit_drag(&mut self, x: f32, y: f32) -> bool {
        let node = self.edit.drag;
        if node == NO_NODE || self.focus != node || self.pointer.buttons & PointerButton::Primary.mask() == 0 {
            return false;
        }
        let Some(hit) = self.field_hit(node, x, y) else { return false };
        let off = hit.0;
        let value = self.current_value(node);
        let (ua, ub) = self.edit.drag_unit;
        let mode = self.edit.drag_mode;
        let cur_anchor = self.field_mut(node).anchor;
        let (anchor, focus) = if mode == 1 {
            (cur_anchor, off)
        } else {
            let (a, b) = self.press_unit(node, &value, hit, mode);
            if off < ua {
                (ub, a)
            } else {
                (ua, b)
            }
        };
        let f = self.field_mut(node);
        if (f.anchor, f.focus) == (anchor, focus) {
            return false;
        }
        f.select(anchor, focus);
        self.field_changed();
        true
    }

    /// The press ended: a selection made with the pointer is announced.
    pub(crate) fn edit_release(&mut self) {
        self.edit.clicks = 1;
        let node = std::mem::replace(&mut self.edit.drag, NO_NODE);
        if node != NO_NODE && self.focus == node && self.edit.fields.get(&node).is_some_and(|f| !f.collapsed()) {
            self.fire(node, "select", EventInit::default());
        }
    }

    /// How many clicks in a row the next press is (the embedder counts them: 2 selects a
    /// word, 3 everything in an input or a line in a textarea).
    pub fn set_click_count(&mut self, clicks: u8) {
        self.edit.clicks = clicks.max(1);
        for f in self.frames.values_mut() {
            f.page.set_click_count(clicks);
        }
    }
}
