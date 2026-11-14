//! The editing state of one text field: its selection (a caret is an empty one), where it is
//! scrolled to, and its undo history. Pure data and string operations; `page_edit.rs` ties it
//! to the page (keys, the pointer, events, painting).
//!
//! Offsets are bytes of the field's value and always lie on character boundaries.

use crate::text_bounds as tb;

/// Undo history bounds, per field.
pub(crate) const UNDO_STEPS: usize = 100;
pub(crate) const UNDO_BYTES: usize = 1 << 20;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SelDir {
    #[default]
    None,
    Forward,
    Backward,
}

impl SelDir {
    pub fn as_str(self) -> &'static str {
        match self {
            SelDir::None => "none",
            SelDir::Forward => "forward",
            SelDir::Backward => "backward",
        }
    }
}

/// What made a change; runs of typing and of deleting are undone as one step.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum EditKind {
    Typing,
    DeleteBack,
    DeleteFwd,
    Other,
}

#[derive(Clone, Debug)]
struct Step {
    at: usize,
    removed: String,
    inserted: String,
    /// The selection before the change (anchor, focus).
    before: (usize, usize),
    kind: EditKind,
}

impl Step {
    fn bytes(&self) -> usize {
        self.removed.len() + self.inserted.len()
    }
}

/// The lines a field's value was last laid out in, and what for: kept between edits so that
/// moving the caret, selecting and painting do not lay the text out again.
#[derive(Clone, Debug)]
pub(crate) struct LineCache {
    pub value: String,
    pub size: (f32, f32),
    pub password: bool,
    pub multi: bool,
    pub lines: std::rc::Rc<Vec<crate::text_geom::TextLine>>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Field {
    /// The laid-out value (interior: the painter fills it through a shared reference).
    pub lines: std::cell::RefCell<Option<LineCache>>,
    pub anchor: usize,
    pub focus: usize,
    pub dir: SelDir,
    /// Where Up / Down aim, kept while they repeat.
    pub goal_x: Option<f32>,
    /// How far the text is scrolled inside the field.
    pub scroll: (f32, f32),
    undo: Vec<Step>,
    redo: Vec<Step>,
    undo_bytes: usize,
    /// The last step may still grow (the caret has not moved since).
    open: bool,
}

impl Field {
    /// The selection as (start, end).
    pub fn sel(&self) -> (usize, usize) {
        (self.anchor.min(self.focus), self.anchor.max(self.focus))
    }

    pub fn collapsed(&self) -> bool {
        self.anchor == self.focus
    }

    pub fn set_caret(&mut self, off: usize) {
        self.anchor = off;
        self.focus = off;
        self.dir = SelDir::None;
        self.goal_x = None;
        self.open = false;
    }

    /// Select from `anchor` to `focus` (the caret ends at `focus`).
    pub fn select(&mut self, anchor: usize, focus: usize) {
        self.anchor = anchor;
        self.focus = focus;
        self.dir = match focus.cmp(&anchor) {
            std::cmp::Ordering::Equal => SelDir::None,
            std::cmp::Ordering::Greater => SelDir::Forward,
            std::cmp::Ordering::Less => SelDir::Backward,
        };
        self.goal_x = None;
        self.open = false;
    }

    /// Move the caret to `off`, or with `extend` only its moving end.
    pub fn move_to(&mut self, off: usize, extend: bool) {
        if extend {
            let a = self.anchor;
            self.select(a, off);
        } else {
            self.set_caret(off);
        }
    }

    /// Keep the selection inside `value` (after the value changed underneath it).
    pub fn clamp(&mut self, value: &str) {
        self.anchor = tb::snap_char(value, self.anchor);
        self.focus = tb::snap_char(value, self.focus);
    }

    pub fn selected<'v>(&self, value: &'v str) -> &'v str {
        let (a, b) = self.sel();
        value.get(a..b).unwrap_or("")
    }

    /// Replace `range` of `value` with `text`; the caret ends after the new text. Returns
    /// false if nothing changed.
    pub fn replace(&mut self, value: &mut String, range: (usize, usize), text: &str, kind: EditKind) -> bool {
        let (a, b) = (tb::snap_char(value, range.0), tb::snap_char(value, range.1.max(range.0)));
        if a == b && text.is_empty() {
            return false;
        }
        let removed = value[a..b].to_string();
        let before = (self.anchor, self.focus);
        value.replace_range(a..b, text);
        let step = Step { at: a, removed, inserted: text.to_string(), before, kind };
        self.record(step);
        self.redo.clear();
        let caret = a + text.len();
        self.anchor = caret;
        self.focus = caret;
        self.dir = SelDir::None;
        self.goal_x = None;
        self.open = matches!(kind, EditKind::Typing | EditKind::DeleteBack | EditKind::DeleteFwd);
        true
    }

    fn record(&mut self, step: Step) {
        if self.open {
            if let Some(last) = self.undo.last_mut() {
                let grows = last.kind == step.kind
                    && match step.kind {
                        EditKind::Typing => step.removed.is_empty() && last.at + last.inserted.len() == step.at,
                        EditKind::DeleteBack => step.inserted.is_empty() && last.inserted.is_empty() && step.at + step.removed.len() == last.at,
                        EditKind::DeleteFwd => step.inserted.is_empty() && last.inserted.is_empty() && step.at == last.at,
                        EditKind::Other => false,
                    };
                if grows {
                    self.undo_bytes += step.bytes();
                    match step.kind {
                        EditKind::Typing => last.inserted.push_str(&step.inserted),
                        EditKind::DeleteBack => {
                            last.removed.insert_str(0, &step.removed);
                            last.at = step.at;
                        }
                        _ => last.removed.push_str(&step.removed),
                    }
                    self.bound();
                    return;
                }
            }
        }
        self.undo_bytes += step.bytes();
        self.undo.push(step);
        self.bound();
    }

    fn bound(&mut self) {
        while !self.undo.is_empty() && (self.undo.len() > UNDO_STEPS || self.undo_bytes > UNDO_BYTES) {
            let s = self.undo.remove(0);
            self.undo_bytes -= s.bytes();
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self, value: &mut String) -> bool {
        let Some(s) = self.undo.pop() else { return false };
        self.undo_bytes -= s.bytes();
        let end = s.at + s.inserted.len();
        if value.get(s.at..end) != Some(s.inserted.as_str()) {
            // the value changed in a way the history does not know: it is no longer usable
            self.drop_history();
            return false;
        }
        value.replace_range(s.at..end, &s.removed);
        let (a, f) = s.before;
        self.select(tb::snap_char(value, a), tb::snap_char(value, f));
        self.redo.push(s);
        true
    }

    pub fn redo(&mut self, value: &mut String) -> bool {
        let Some(s) = self.redo.pop() else { return false };
        let end = s.at + s.removed.len();
        if value.get(s.at..end) != Some(s.removed.as_str()) {
            self.drop_history();
            return false;
        }
        value.replace_range(s.at..end, &s.inserted);
        self.set_caret(s.at + s.inserted.len());
        self.undo_bytes += s.bytes();
        self.undo.push(s);
        self.bound();
        true
    }

    pub fn drop_history(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.undo_bytes = 0;
        self.open = false;
    }

    /// History held (steps, bytes), for tests.
    #[cfg(test)]
    pub fn history(&self) -> (usize, usize) {
        (self.undo.len(), self.undo_bytes)
    }
}

/// The part of `text` that fits a field holding `value` with `range` about to be replaced,
/// given a `maxlength` in UTF-16 code units: cut at a cluster boundary.
pub(crate) fn fit_maxlength<'t>(value: &str, range: (usize, usize), text: &'t str, max: Option<usize>) -> &'t str {
    let Some(max) = max else { return text };
    let kept = tb::utf16_len(value) - tb::utf16_len(value.get(range.0..range.1).unwrap_or(""));
    let room = max.saturating_sub(kept);
    if tb::utf16_len(text) <= room {
        return text;
    }
    let cut = tb::snap_cluster(text, tb::from_utf16(text, room));
    &text[..cut]
}

/// Text as a single-line field takes it: line breaks removed, other control characters too.
pub(crate) fn single_line(text: &str) -> String {
    text.chars().filter(|&c| c != '\n' && c != '\r' && (!c.is_control() || c == '\t')).map(|c| if c == '\t' { ' ' } else { c }).collect()
}

/// Text as a textarea takes it: CR LF and CR become LF, other control characters go.
pub(crate) fn multi_line(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n").chars().filter(|&c| c == '\n' || c == '\t' || !c.is_control()).collect()
}
