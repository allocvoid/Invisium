//! `<select>` as the user works it.
//!
//! A drop-down's list is not drawn by the page: the page asks for one (`take_dropdown`) and
//! the window draws its own (`app_dropdown.rs`), showing the options as text only. The answer
//! (`dropdown_pick`) names an option by its number and is checked here against the list that
//! was offered: the same question, the option still there and enabled.
//!
//! A list box (`multiple`, or `size` above 1) is drawn in the page (`paint_list_box.rs`) as
//! rows of options; click picks one, Ctrl+click adds or removes one, Shift+click a range (with
//! `multiple`). Keys work a focused select: arrows, Home / End, a letter (the next option it
//! starts), and on a drop-down Space, Enter, Alt+Down or F4 open the list.
//!
//! What the user picks sets the options' `selected` attributes (what script reads) and fires
//! `input`, then `change`. A list box's first shown row is kept in `form_values`.

use super::*;
use crate::dom::Document;
use crate::draw::Rect;

/// Most options one list offers to the window, and the longest label (characters).
pub const MAX_OPTIONS: usize = 500;
pub const MAX_OPTION_LABEL: usize = 100;

/// The page asks the window for a drop-down list.
#[derive(Clone, Debug, PartialEq)]
pub struct DropdownAsk {
    /// Names this question; the answer must carry it.
    pub token: u64,
    /// The select's border box, in viewport coordinates (x, y, w, h).
    pub rect: (f32, f32, f32, f32),
    /// Each option's label (one line, cut) and whether it can be picked.
    pub options: Vec<(String, bool)>,
    pub selected: Option<usize>,
    /// Opened with a key.
    pub keyboard: bool,
}

#[derive(Default)]
pub(crate) struct DropState {
    next: u64,
    /// The question the window may answer: its token, the select, the options offered.
    open: Option<(u64, NodeId, Vec<NodeId>)>,
    ask: Option<DropdownAsk>,
    /// A list box's anchor for Shift: the select and the option's number.
    anchor: Option<(NodeId, usize)>,
    /// A frame's question passed on: this page's token, the frame's element, its token.
    route: Option<(u64, NodeId, u64)>,
}

/// Rows a list box shows: `size`, else 4 with `multiple`; 0 for a drop-down.
pub(crate) fn list_box_rows(doc: &Document, sel: NodeId) -> usize {
    let size = doc.attr(sel, a::SIZE).and_then(|s| s.trim().parse::<usize>().ok()).unwrap_or(0).min(1000);
    if size > 1 {
        size
    } else if doc.attr(sel, Atom::new("multiple")).is_some() {
        if size == 1 { 1 } else { 4 }
    } else {
        0
    }
}

impl Page {
    fn options_of(&self, sel: NodeId) -> Vec<NodeId> {
        self.doc.descendants(sel).filter(|&n| self.doc.tag(n) == a::OPTION).collect()
    }

    fn option_enabled(&self, sel: NodeId, o: NodeId) -> bool {
        let mut n = o;
        while n != NO_NODE && n != sel {
            if matches!(self.doc.tag(n), a::OPTION | a::OPTGROUP) && self.doc.attr(n, a::DISABLED).is_some() {
                return false;
            }
            n = self.doc.parent(n);
        }
        true
    }

    fn is_on(&self, o: NodeId) -> bool {
        self.doc.attr(o, a::SELECTED).is_some()
    }

    /// The option shown in a drop-down (the first selected one, else the first).
    fn current_option(&self, sel: NodeId, opts: &[NodeId]) -> Option<usize> {
        opts.iter().position(|&o| self.is_on(o)).or(if opts.is_empty() || list_box_rows(&self.doc, sel) > 0 { None } else { Some(0) })
    }

    /// Set which options are selected; true if anything changed.
    fn set_picked(&mut self, sel: NodeId, opts: &[NodeId], on: &dyn Fn(usize) -> bool) -> bool {
        let mut changed = false;
        for (i, &o) in opts.iter().enumerate() {
            let want = on(i);
            if want != self.is_on(o) {
                if let Some(el) = self.doc.element_mut(o) {
                    if want {
                        el.set_attr(a::SELECTED, "");
                    } else {
                        el.remove_attr(a::SELECTED);
                    }
                }
                changed = true;
            }
        }
        self.select_values.remove(&sel);
        if list_box_rows(&self.doc, sel) == 0 {
            self.form_values.remove(&sel);
        }
        self.dirty_style = true;
        self.dirty_paint = true;
        changed
    }

    /// After the user changed a select: `input`, then `change`.
    fn picked(&mut self, sel: NodeId, changed: bool) -> PageAction {
        if changed && self.script.is_some() {
            self.fire(sel, "input", EventInit::default());
            self.fire(sel, "change", EventInit::default());
        }
        match self.take_pending() {
            Some(a) => a,
            None if self.needs_update() => PageAction::Redraw,
            None => PageAction::None,
        }
    }

    /// The select's border box in viewport coordinates.
    fn select_view_rect(&self, sel: NodeId) -> Option<Rect> {
        let b = self.tree.box_for_node(sel);
        if !self.laid_out || b == NO_BOX {
            return None;
        }
        let (x, y) = self.tree.abs_pos(b);
        let bx = &self.tree.boxes[b as usize];
        Some(Rect::new(x - self.scroll.0, y - self.scroll.1, bx.w, bx.h))
    }

    /// Ask the window for the drop-down list of `sel`.
    pub(crate) fn open_dropdown(&mut self, sel: NodeId, keyboard: bool) -> PageAction {
        let opts = self.options_of(sel);
        let Some(r) = self.select_view_rect(sel) else { return PageAction::None };
        if opts.is_empty() {
            return PageAction::None;
        }
        let opts: Vec<NodeId> = opts.into_iter().take(MAX_OPTIONS).collect();
        let options = opts
            .iter()
            .map(|&o| {
                let label = self.doc.attr(o, Atom::new("label")).map(|s| s.to_string()).unwrap_or_else(|| self.doc.text_content(o));
                let label: String = label.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(MAX_OPTION_LABEL).collect();
                (label, self.option_enabled(sel, o))
            })
            .collect();
        self.dropdown.next += 1;
        let token = self.dropdown.next;
        let selected = self.current_option(sel, &opts);
        self.dropdown.ask = Some(DropdownAsk { token, rect: (r.x, r.y, r.w, r.h), options, selected, keyboard });
        self.dropdown.open = Some((token, sel, opts));
        PageAction::None
    }

    /// A drop-down list the window should open, if the page or one of its frames (nested too)
    /// asked for one. A frame's list is moved into this page's viewport and clipped to the
    /// frame's box; its answer goes back to that frame (`dropdown_pick`).
    pub fn take_dropdown(&mut self) -> Option<DropdownAsk> {
        if let Some(a) = self.dropdown.ask.take() {
            self.dropdown.route = None;
            return Some(a);
        }
        let mut nodes: Vec<NodeId> = self.frames.keys().copied().collect();
        nodes.sort_unstable();
        let mut found = None;
        for node in nodes {
            if let Some(ask) = self.frames.get_mut(&node).and_then(|f| f.page.take_dropdown()) {
                // (one question at a time: a later frame's is dropped)
                if found.is_none() {
                    found = Some((node, ask));
                }
            }
        }
        let (node, mut ask) = found?;
        let r = self.frame_rect(node)?;
        let (fx, fy) = (r.x - self.scroll.0, r.y - self.scroll.1);
        let (x, y, w, h) = ask.rect;
        let fin = |v: f32| v.is_finite();
        if !(fin(x) && fin(y) && fin(w) && fin(h)) {
            return None;
        }
        let (x0, y0) = ((fx + x).max(fx), (fy + y).max(fy));
        let (x1, y1) = ((fx + x + w.max(0.0)).min(fx + r.w), (fy + y + h.max(0.0)).min(fy + r.h));
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        self.dropdown.next += 1;
        let token = self.dropdown.next;
        self.dropdown.open = None;
        self.dropdown.route = Some((token, node, ask.token));
        ask.token = token;
        ask.rect = (x0, y0, x1 - x0, y1 - y0);
        Some(ask)
    }

    /// The window's answer to question `token`: option `index` was picked, or (None) the list
    /// closed without a pick. Nothing happens unless it answers the last question and the
    /// option is still in that select and enabled.
    pub fn dropdown_pick(&mut self, token: u64, index: Option<usize>) -> PageAction {
        if let Some((t, node, inner)) = self.dropdown.route.take() {
            if t == token {
                let Some(f) = self.frames.get_mut(&node) else { return PageAction::None };
                let a = f.page.dropdown_pick(inner, index);
                return self.frame_action(node, a);
            }
        }
        let Some((t, sel, opts)) = self.dropdown.open.take() else { return PageAction::None };
        let Some(i) = index.filter(|_| t == token) else { return PageAction::None };
        let ok = i < opts.len()
            && self.doc.is_connected(sel)
            && self.doc.tag(sel) == a::SELECT
            && self.doc.attr(sel, a::DISABLED).is_none()
            && self.options_of(sel).contains(&opts[i])
            && self.option_enabled(sel, opts[i]);
        if !ok {
            return PageAction::None;
        }
        let now = self.options_of(sel);
        let pick = now.iter().position(|&o| o == opts[i]).unwrap_or(usize::MAX);
        let changed = self.set_picked(sel, &now, &|k| k == pick);
        self.picked(sel, changed)
    }

    /// A click on select `sel` at viewport point (x, y): a list box picks the row there, a
    /// drop-down asks for its list.
    pub(crate) fn select_click(&mut self, sel: NodeId, x: f32, y: f32) -> PageAction {
        let rows = list_box_rows(&self.doc, sel);
        if rows == 0 {
            return self.open_dropdown(sel, false);
        }
        let Some(c) = self.frame_rect(sel) else { return PageAction::None };
        let (_, py) = (x + self.scroll.0, y + self.scroll.1);
        let row_h = (c.h / rows as f32).max(1.0);
        let top = self.list_box_top(sel);
        let row = ((py - c.y) / row_h).floor();
        if row < 0.0 || row >= rows as f32 {
            return PageAction::None;
        }
        let opts = self.options_of(sel);
        let i = top + row as usize;
        if i >= opts.len() || !self.option_enabled(sel, opts[i]) {
            return PageAction::None;
        }
        let multiple = self.doc.attr(sel, Atom::new("multiple")).is_some();
        let mods = self.pointer.mods;
        let (ctrl, shift) = (mods & crate::script::MOD_CTRL != 0, mods & crate::script::MOD_SHIFT != 0);
        let anchor = self.dropdown.anchor.filter(|a| a.0 == sel).map(|a| a.1);
        let changed = if multiple && shift && anchor.is_some() {
            let a = anchor.unwrap_or(i);
            let (lo, hi) = (a.min(i), a.max(i));
            let keep: Vec<bool> = opts.iter().map(|&o| self.is_on(o)).collect();
            let en: Vec<bool> = opts.iter().map(|&o| self.option_enabled(sel, o)).collect();
            self.set_picked(sel, &opts, &|k| ((lo..=hi).contains(&k) && en[k]) || (ctrl && keep[k]))
        } else if multiple && ctrl {
            self.dropdown.anchor = Some((sel, i));
            let was = self.is_on(opts[i]);
            let keep: Vec<bool> = opts.iter().map(|&o| self.is_on(o)).collect();
            self.set_picked(sel, &opts, &|k| if k == i { !was } else { keep[k] })
        } else {
            self.dropdown.anchor = Some((sel, i));
            self.set_picked(sel, &opts, &|k| k == i)
        };
        self.picked(sel, changed)
    }

    /// Look at nodes added since the last look for a list box: the wheel then goes to the
    /// page first (`wheel_needs_page`).
    pub(crate) fn note_list_boxes(&mut self) {
        let end = self.doc.nodes.len();
        if !self.inner.list_boxes {
            for n in self.inner.list_scanned..end {
                let n = n as NodeId;
                if self.doc.tag(n) == a::SELECT && list_box_rows(&self.doc, n) > 0 {
                    self.inner.list_boxes = true;
                    break;
                }
            }
        }
        self.inner.list_scanned = end;
    }

    /// The wheel over viewport point (x, y): a list box there with rows out of sight scrolls
    /// them. Some(what is left) if it took the vertical part.
    pub(crate) fn list_box_wheel(&mut self, x: f32, y: f32, dx: f32, dy: f32) -> Option<(f32, f32)> {
        if !self.inner.list_boxes || dy == 0.0 || !dy.is_finite() {
            return None;
        }
        let sel = self.control_at(self.node_at(x, y));
        if sel == NO_NODE || self.doc.tag(sel) != a::SELECT {
            return None;
        }
        let rows = list_box_rows(&self.doc, sel);
        let c = self.frame_rect(sel)?;
        let n = self.options_of(sel).len();
        if rows == 0 || n <= rows {
            return None;
        }
        let row_h = (c.h / rows as f32).max(1.0);
        let step = ((dy / row_h).round() as i64).clamp(-(n as i64), n as i64);
        let step = if step == 0 { dy.signum() as i64 } else { step };
        let top = self.list_box_top(sel) as i64;
        let to = (top + step).clamp(0, (n - rows) as i64);
        if to == top {
            return None;
        }
        self.form_values.insert(sel, to.to_string());
        self.dirty_paint = true;
        Some((dx, 0.0))
    }

    /// A list box's first shown row.
    fn list_box_top(&self, sel: NodeId) -> usize {
        self.form_values.get(&sel).and_then(|v| v.parse().ok()).unwrap_or(0)
    }

    /// Keys go to the page first while a select has focus.
    pub(crate) fn select_takes_keys(&self) -> bool {
        self.focus != NO_NODE && self.doc.tag(self.focus) == a::SELECT && self.doc.attr(self.focus, a::DISABLED).is_none()
    }

    /// A key on the focused select (after its `keydown` was not cancelled). Some if the select
    /// used it: nothing else may happen with it.
    pub(crate) fn dropdown_key(&mut self, key: &str) -> Option<PageAction> {
        if !self.select_takes_keys() {
            return None;
        }
        let sel = self.focus;
        let rows = list_box_rows(&self.doc, sel);
        let alt = self.pointer.mods & crate::script::MOD_ALT != 0;
        if rows == 0 && (matches!(key, " " | "Enter" | "F4") || (alt && matches!(key, "ArrowDown" | "ArrowUp"))) {
            return Some(self.open_dropdown(sel, true));
        }
        let opts = self.options_of(sel);
        if opts.is_empty() {
            return None;
        }
        let en: Vec<bool> = opts.iter().map(|&o| self.option_enabled(sel, o)).collect();
        let cur = match rows {
            0 => self.current_option(sel, &opts),
            _ => self.dropdown.anchor.filter(|a| a.0 == sel).map(|a| a.1).or(opts.iter().position(|&o| self.is_on(o))),
        };
        let next_from = |from: Option<usize>, back: bool| -> Option<usize> {
            let n = opts.len();
            let mut k = from;
            for _ in 0..n {
                let c = match (k, back) {
                    (None, false) => 0,
                    (None, true) => n - 1,
                    (Some(c), false) if c + 1 < n => c + 1,
                    (Some(c), true) if c > 0 => c - 1,
                    _ => return None,
                };
                if en[c] {
                    return Some(c);
                }
                k = Some(c);
            }
            None
        };
        let to = match key {
            "ArrowDown" | "ArrowRight" if rows == 0 || key == "ArrowDown" => next_from(cur, false),
            "ArrowUp" | "ArrowLeft" if rows == 0 || key == "ArrowUp" => next_from(cur, true),
            "Home" => next_from(None, false),
            "End" => next_from(None, true),
            k if k.chars().count() == 1 && !k.starts_with(char::is_whitespace) => {
                let c = k.to_lowercase();
                let n = opts.len();
                let start = cur.map_or(0, |c| c + 1);
                (0..n).map(|d| (start + d) % n).find(|&i| en[i] && self.doc.text_content(opts[i]).trim().to_lowercase().starts_with(&c))
            }
            _ => return None,
        };
        let Some(i) = to else { return Some(PageAction::None) };
        let shift = self.pointer.mods & crate::script::MOD_SHIFT != 0;
        let multiple = self.doc.attr(sel, Atom::new("multiple")).is_some();
        let changed = if rows > 0 && multiple && shift {
            let a = self.dropdown.anchor.filter(|a| a.0 == sel).map_or(i, |a| a.1);
            let (lo, hi) = (a.min(i), a.max(i));
            self.set_picked(sel, &opts, &|k| (lo..=hi).contains(&k) && en[k])
        } else {
            if rows > 0 {
                self.dropdown.anchor = Some((sel, i));
            }
            self.set_picked(sel, &opts, &|k| k == i)
        };
        if rows > 0 {
            // keep the row in sight
            let top = self.list_box_top(sel);
            let top = if i < top { i } else if i >= top + rows { i + 1 - rows } else { top };
            self.form_values.insert(sel, top.to_string());
        }
        Some(self.picked(sel, changed))
    }
}
