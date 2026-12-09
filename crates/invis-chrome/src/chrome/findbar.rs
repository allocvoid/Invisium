//! The find bar: a small box at the top right of the page area (Ctrl+F, F3), with a text
//! field (the address bar's editing model), "3 of 17", match case, previous, next and close.
//! It searches as you type: every change of its text or of "match case" is an
//! `Action::FindQuery`; Enter / F3 step (`Action::FindStep`, Shift: back); Escape and the
//! close button end it (`Action::FindClose`).

use super::*;

const BAR_W: f32 = 380.0;
const BAR_H: f32 = 40.0;
const BTN: f32 = 28.0;
const STATUS_W: f32 = 92.0;
const ICON_UP: &str = "\u{E70E}";
const ICON_DOWN: &str = "\u{E70D}";

/// The longest text the field holds: what is searched (`invisium::page::find::MAX_QUERY`).
pub const FIND_MAX_CHARS: usize = 1000;

/// Put `s` in place of the field's selection, cut so the field holds at most `FIND_MAX_CHARS`.
fn insert_capped(f: &mut TextField, s: &str) {
    f.delete_selection();
    let room = FIND_MAX_CHARS.saturating_sub(f.len());
    let s: String = s.chars().take(room).collect();
    f.insert(&s);
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum FindHit {
    None,
    Field,
    Case,
    Prev,
    Next,
    Close,
    Bar,
}

#[derive(Default)]
pub(crate) struct FindBar {
    pub open: bool,
    pub focused: bool,
    pub case: bool,
    pub field: TextField,
    /// "3 of 17", "no matches" (`None`: nothing to say yet).
    pub status: Option<String>,
    hover: Option<u8>,
    drag: Option<usize>,
}

pub(crate) struct FindGeo {
    pub bar: Rect,
    pub field: Rect,
    pub status: Rect,
    pub case: Rect,
    pub prev: Rect,
    pub next: Rect,
    pub close: Rect,
}

impl Chrome {
    pub(crate) fn find_geo(&self) -> FindGeo {
        let w = BAR_W.min((self.w - 2.0 * MARGIN).max(0.0));
        let bar = Rect::new((self.w - MARGIN - w).max(0.0), self.content_y() + 8.0, w, BAR_H);
        let by = bar.y + (BAR_H - BTN) / 2.0;
        let close = Rect::new(bar.right() - 6.0 - BTN, by, BTN, BTN);
        let next = Rect::new(close.x - 2.0 - BTN, by, BTN, BTN);
        let prev = Rect::new(next.x - 2.0 - BTN, by, BTN, BTN);
        let case = Rect::new(prev.x - 6.0 - BTN, by, BTN, BTN);
        let status = Rect::new(case.x - 4.0 - STATUS_W, bar.y, STATUS_W, BAR_H);
        let fx = bar.x + 10.0;
        let field = Rect::new(fx, by, (status.x - 4.0 - fx).max(0.0), BTN);
        FindGeo { bar, field, status, case, prev, next, close }
    }

    fn find_hit(&self, x: f32, y: f32) -> FindHit {
        if !self.find.open {
            return FindHit::None;
        }
        let g = self.find_geo();
        if !g.bar.contains(x, y) {
            FindHit::None
        } else if g.close.contains(x, y) {
            FindHit::Close
        } else if g.next.contains(x, y) {
            FindHit::Next
        } else if g.prev.contains(x, y) {
            FindHit::Prev
        } else if g.case.contains(x, y) {
            FindHit::Case
        } else if g.field.contains(x, y) || x < g.status.x {
            FindHit::Field
        } else {
            FindHit::Bar
        }
    }

    // ---------------------------------------------------------------- public state API

    /// Open the bar with its field focused and its text selected (Ctrl+F does this).
    pub fn open_find(&mut self) {
        if self.focused {
            self.blur(true);
        }
        self.find.open = true;
        self.find.focused = true;
        self.find.field.select_all();
    }

    pub fn find_is_open(&self) -> bool {
        self.find.open
    }

    pub fn find_focused(&self) -> bool {
        self.find.open && self.find.focused
    }

    pub fn find_text(&self) -> &str {
        &self.find.field.text
    }

    pub fn find_case(&self) -> bool {
        self.find.case
    }

    /// Put text in the bar (the page's selected text when Ctrl+F opened it).
    pub fn set_find_text(&mut self, text: &str) {
        let text: String = text.chars().take(FIND_MAX_CHARS).collect();
        self.find.field.set_text(&text);
        self.find.field.select_all();
    }

    /// Set "match case" (the tab in front's own query, when tabs change). Sends nothing.
    pub fn set_find_case(&mut self, case: bool) {
        self.find.case = case;
    }

    /// What the bar says about the matches.
    pub fn set_find_status(&mut self, status: Option<String>) {
        self.find.status = status.map(|s| s.chars().filter(|c| !c.is_control()).take(32).collect());
    }

    pub fn close_find(&mut self) {
        self.find = FindBar { field: TextField::default(), ..FindBar::default() };
    }

    // ---------------------------------------------------------------- input

    fn find_changed(&self, o: &mut Outcome) {
        o.actions.push(Action::FindQuery { text: self.find.field.text.clone(), case: self.find.case });
    }

    fn find_close_now(&mut self, o: &mut Outcome) {
        self.close_find();
        o.actions.push(Action::FindClose);
        o.actions.push(Action::FocusPage);
    }

    fn find_field_index(&self, x: f32, shaper: &mut dyn TextShaper) -> usize {
        let f = self.fonts(shaper);
        let offs = offsets(shaper, f.ui, self.theme.text_size, &self.find.field.text);
        let local = x - self.find_geo().field.x + self.find.field.scroll;
        let i = offs.iter().position(|&o| o >= local).unwrap_or(offs.len() - 1);
        if i > 0 && local - offs[i - 1] < offs[i] - local {
            i - 1
        } else {
            i
        }
    }

    fn find_fix_scroll(&mut self, shaper: &mut dyn TextShaper) {
        let f = self.fonts(shaper);
        let offs = offsets(shaper, f.ui, self.theme.text_size, &self.find.field.text);
        let width = (self.find_geo().field.w - 2.0).max(0.0);
        let total = offs[offs.len() - 1];
        let cx = offs[self.find.field.caret.min(offs.len() - 1)];
        let mut s = self.find.field.scroll;
        if cx - s > width {
            s = cx - width;
        }
        if cx < s {
            s = cx;
        }
        self.find.field.scroll = s.min((total - width).max(0.0)).max(0.0);
    }

    /// The find bar's share of the input. Returns true when it took the event.
    pub(crate) fn find_input(&mut self, input: &Input, state: &ChromeState, shaper: &mut dyn TextShaper, clipboard: &mut dyn Clipboard, o: &mut Outcome) -> bool {
        if self.focused {
            // the address bar has the keyboard
            self.find.focused = false;
        }
        match input {
            Input::Key { key: Key::Char(c), mods } if mods.ctrl && !mods.alt && c.eq_ignore_ascii_case(&'f') => {
                self.open_find();
                o.actions.push(Action::FindOpen);
            }
            Input::Key { key: Key::F3, mods } => {
                if self.find.open && !self.find.field.text.is_empty() {
                    o.actions.push(Action::FindStep { back: mods.shift });
                } else {
                    self.open_find();
                    o.actions.push(Action::FindOpen);
                }
            }
            Input::Key { key, mods } if self.find_focused() => return self.find_key(key, *mods, state, shaper, clipboard, o),
            Input::Text(s) if self.find_focused() => {
                let (len, sel) = (self.find.field.text.len(), self.find.field.selection().is_some());
                insert_capped(&mut self.find.field, s);
                self.find_fix_scroll(shaper);
                if sel || self.find.field.text.len() != len {
                    self.find_changed(o);
                }
            }
            Input::MouseDown { x, y, button, clicks } => {
                let hit = self.find_hit(*x, *y);
                if hit == FindHit::None {
                    self.find.focused = false;
                    self.find.drag = None;
                    return false;
                }
                if *button != MouseButton::Left {
                    o.consumed = true;
                    return true;
                }
                match hit {
                    FindHit::Close => self.find_close_now(o),
                    FindHit::Next | FindHit::Prev => o.actions.push(Action::FindStep { back: hit == FindHit::Prev }),
                    FindHit::Case => {
                        self.find.case = !self.find.case;
                        self.find_changed(o);
                    }
                    FindHit::Field | FindHit::Bar => {
                        if self.focused {
                            self.blur(true);
                        }
                        self.find.focused = true;
                        let idx = self.find_field_index(*x, shaper);
                        match clicks {
                            0 | 1 => {
                                self.find.field.move_to(idx, false);
                                self.find.drag = Some(idx);
                            }
                            2 => {
                                let (a, b) = self.find.field.word_range(idx);
                                self.find.field.anchor = a;
                                self.find.field.caret = b;
                            }
                            _ => self.find.field.select_all(),
                        }
                        self.find_fix_scroll(shaper);
                    }
                    FindHit::None => {}
                }
            }
            Input::MouseMove { x, y } => {
                if let Some(anchor) = self.find.drag {
                    let idx = self.find_field_index(*x, shaper);
                    self.find.field.anchor = anchor;
                    self.find.field.caret = idx;
                    self.find_fix_scroll(shaper);
                    o.cursor = Some(CursorKind::Text);
                } else {
                    let hit = self.find_hit(*x, *y);
                    let hover = match hit {
                        FindHit::Case => Some(0),
                        FindHit::Prev => Some(1),
                        FindHit::Next => Some(2),
                        FindHit::Close => Some(3),
                        _ => None,
                    };
                    let was = std::mem::replace(&mut self.find.hover, hover);
                    if hit == FindHit::None {
                        if was.is_some() {
                            o.redraw = true;
                        }
                        return false;
                    }
                    o.cursor = Some(if hit == FindHit::Field { CursorKind::Text } else if hover.is_some() { CursorKind::Pointer } else { CursorKind::Default });
                }
            }
            Input::MouseUp { x, y, .. } => {
                let dragging = self.find.drag.take().is_some();
                if !dragging && self.find_hit(*x, *y) == FindHit::None {
                    return false;
                }
            }
            Input::Wheel { x, y, .. } if self.find_hit(*x, *y) != FindHit::None => {}
            _ => return false,
        }
        o.consumed = true;
        o.redraw = true;
        true
    }

    /// A key while the bar has the keyboard. None reaches the page: what the bar has no use
    /// for is the browser's shortcut or nothing, as with the address bar.
    fn find_key(&mut self, key: &Key, mods: Mods, state: &ChromeState, shaper: &mut dyn TextShaper, clipboard: &mut dyn Clipboard, o: &mut Outcome) -> bool {
        if let Some(c) = super::edit_alias::clipboard_alias(key, mods) {
            let (k, m) = super::edit_alias::as_ctrl(c);
            return self.find_key(&k, m, state, shaper, clipboard, o);
        }
        let before = self.find.field.text.clone();
        let (ext, word) = (mods.shift, mods.ctrl);
        let f = &mut self.find.field;
        match key {
            Key::Enter => o.actions.push(Action::FindStep { back: mods.shift }),
            Key::Escape => self.find_close_now(o),
            Key::Left => f.left(ext, word),
            Key::Right => f.right(ext, word),
            // (as in the address bar)
            Key::Home | Key::Up | Key::PageUp => f.home(ext),
            Key::End | Key::Down | Key::PageDown => f.end(ext),
            Key::Backspace => f.backspace(word),
            Key::Delete => f.delete(word),
            Key::Char(c) if mods.ctrl && !mods.alt => match c.to_ascii_lowercase() {
                'a' => f.select_all(),
                'c' => {
                    if let Some(s) = f.selected_text() {
                        clipboard.set(&s);
                    }
                }
                'x' => {
                    if let Some(s) = f.selected_text() {
                        clipboard.set(&s);
                        f.delete_selection();
                    }
                }
                'v' => {
                    if let Some(s) = clipboard.get() {
                        insert_capped(f, &s);
                    }
                }
                // the browser's other shortcuts (new tab, close, address bar ...); the rest
                // (Ctrl+Z, Ctrl+Y ...) does nothing here and never edits the page
                _ => return self.find_other_key(key, mods, state, shaper, clipboard, o),
            },
            // Tab, F5, F6, Alt+Left ... are the browser's; the rest is taken
            _ => return self.find_other_key(key, mods, state, shaper, clipboard, o),
        }
        if self.find.open {
            self.find_fix_scroll(shaper);
            if self.find.field.text != before {
                self.find_changed(o);
            }
        }
        o.consumed = true;
        o.redraw = true;
        true
    }

    /// A key the bar has no use for: the browser's shortcut if it is one, else nothing; the
    /// page does not get it either way.
    fn find_other_key(&mut self, key: &Key, mods: Mods, state: &ChromeState, shaper: &mut dyn TextShaper, clipboard: &mut dyn Clipboard, o: &mut Outcome) -> bool {
        self.on_key(key, mods, state, shaper, clipboard, o);
        o.consumed = true;
        o.redraw = true;
        true
    }

    // ---------------------------------------------------------------- painting

    pub(crate) fn paint_find(&self, t: &Theme, f: Fonts, shaper: &mut dyn TextShaper, list: &mut DrawList, glyphs: &mut Vec<Glyph>) {
        if !self.find.open {
            return;
        }
        let g = self.find_geo();
        if g.bar.is_empty() {
            return;
        }
        let radii = [t.radius_sm; 4];
        list.rounded_rect(g.bar.inflate(1.0), t.border_light, [t.radius_sm + 1.0; 4]);
        list.rounded_rect(g.bar, t.bg_card, radii);
        list.stroke(g.bar, 1.0, if self.find.focused { t.blue_500 } else { t.border }, radii);

        // the field
        let size = t.text_size;
        let tr = g.field;
        let base = baseline_in(shaper, f.ui, size, &tr);
        let fl = &self.find.field;
        list.push_clip(tr, NO_RADII);
        if fl.text.is_empty() {
            put(list, glyphs, shaper, f.ui, size, tr.x, base, t.text_muted, "Find in page");
        } else {
            let offs = offsets(shaper, f.ui, size, &fl.text);
            if let (true, Some((s0, s1))) = (self.find.focused, fl.selection()) {
                let x0 = (tr.x + offs[s0] - fl.scroll).max(tr.x);
                let x1 = (tr.x + offs[s1] - fl.scroll).min(tr.right());
                let m = shaper.metrics(f.ui, size);
                list.rect(Rect::new(x0, base - m.ascent, x1 - x0, m.ascent + m.descent), t.blue_700);
            }
            put(list, glyphs, shaper, f.ui, size, tr.x - fl.scroll, base, t.text_primary, &fl.text);
        }
        if self.find.focused && self.window_focus {
            let offs = offsets(shaper, f.ui, size, &fl.text);
            let cx = tr.x + offs[fl.caret.min(offs.len() - 1)] - fl.scroll;
            let m = shaper.metrics(f.ui, size);
            list.rect(Rect::new(cx.clamp(tr.x, (tr.right() - 1.5).max(tr.x)), base - m.ascent, 1.5, m.ascent + m.descent), t.text_primary);
        }
        list.pop_clip();

        // "3 of 17"
        if let Some(s) = &self.find.status {
            let none = s == "no matches";
            let s = elide(shaper, f.ui, t.small_size, s, g.status.w);
            let mut scratch = Vec::new();
            let w = shaper.shape(f.ui, t.small_size, &s, &mut scratch);
            let b = baseline_in(shaper, f.ui, t.small_size, &g.status);
            put(list, glyphs, shaper, f.ui, t.small_size, g.status.right() - w, b, if none { t.warning } else { t.text_secondary }, &s);
        }

        // match case, previous, next, close
        let buttons = [(g.case, 0u8), (g.prev, 1), (g.next, 2), (g.close, 3)];
        for (r, i) in buttons {
            let on = i == 0 && self.find.case;
            if on {
                list.rounded_rect(r, t.blue_700, [t.radius_xs; 4]);
            } else if self.find.hover == Some(i) {
                list.rounded_rect(r, t.hover_overlay, [t.radius_xs; 4]);
            }
            let c = if on { t.text_primary } else { t.text_secondary };
            match i {
                0 => put_centered(list, glyphs, shaper, f.ui, t.small_size, &r, c, "Aa"),
                1 => put_centered(list, glyphs, shaper, f.icons, t.icon_size, &r, c, ICON_UP),
                2 => put_centered(list, glyphs, shaper, f.icons, t.icon_size, &r, c, ICON_DOWN),
                _ => put_centered(list, glyphs, shaper, f.icons, 10.0, &r, c, ICON_CLOSE),
            }
        }
    }
}
