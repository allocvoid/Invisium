//! The browser's own context menu: one level of items and separators, drawn like the other
//! popups (address suggestions, privacy panel), kept inside the window (flipped at the right
//! and bottom edges, then clipped). While it is open it takes every pointer and key event:
//! Up / Down / Home / End move, Enter picks, Escape or a click outside closes (that click goes
//! nowhere else). Labels are text only: control and bidirectional-override characters are
//! removed and they are cut, whoever made them.

use super::*;
use crate::draw::Item;
use crate::MenuEntry;

pub(crate) const ROW_H: f32 = 28.0;
const SEP_H: f32 = 9.0;
pub(crate) const PAD: f32 = 4.0;
const MIN_W: f32 = 180.0;
pub(crate) const MAX_W: f32 = 360.0;
/// Most entries one menu keeps, and the longest label (characters).
pub const MAX_MENU_ENTRIES: usize = 32;
pub const MAX_LABEL: usize = 80;

#[derive(Default)]
pub(crate) struct Menu {
    pub open: bool,
    pub entries: Vec<MenuEntry>,
    pub rect: Rect,
    /// The highlighted row (keys or the pointer); only ever an enabled item.
    pub selected: Option<usize>,
    /// A button went down inside the menu (only its release there picks).
    pub armed: bool,
    /// The menu is the address field's (`address_menu.rs`): the chrome acts on its picks.
    pub address: bool,
    /// A list to pick one of (`menu_list.rs`), and its first shown entry.
    pub list: bool,
    pub first: usize,
    /// What the menu and its shadow are clipped to (a list: the page area); else the window.
    pub clip: Option<Rect>,
}

/// A label as the menu shows it: one line, no control or bidi formatting characters, cut.
pub fn clean_label(s: &str) -> String {
    let bidi = |c: char| matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    let t: String = s.chars().map(|c| if c.is_whitespace() { ' ' } else { c }).filter(|&c| !c.is_control() && !bidi(c)).take(MAX_LABEL).collect();
    t.trim().to_string()
}

fn enabled(e: &MenuEntry) -> bool {
    matches!(e, MenuEntry::Item { enabled: true, .. })
}

impl Chrome {
    /// Open the menu with its top-left corner at window point (x, y) (flipped to the left /
    /// upwards where it would leave the window). `keyboard`: opened with a key, so the first
    /// item is highlighted. A menu without an item to pick is not opened.
    pub fn open_menu(&mut self, x: f32, y: f32, entries: Vec<MenuEntry>, keyboard: bool, shaper: &mut dyn TextShaper) {
        let mut list: Vec<MenuEntry> = Vec::new();
        for e in entries.into_iter().take(MAX_MENU_ENTRIES) {
            match e {
                MenuEntry::Item { id, label, enabled } => list.push(MenuEntry::Item { id, label: clean_label(&label), enabled }),
                // no separator first, last or twice in a row
                MenuEntry::Separator if !list.is_empty() && !matches!(list.last(), Some(MenuEntry::Separator)) => list.push(MenuEntry::Separator),
                MenuEntry::Separator => {}
            }
        }
        while matches!(list.last(), Some(MenuEntry::Separator)) {
            list.pop();
        }
        if !list.iter().any(enabled) {
            self.close_menu();
            return;
        }
        let f = self.fonts(shaper);
        let mut widest: f32 = 0.0;
        let mut scratch = Vec::new();
        for e in &list {
            if let MenuEntry::Item { label, .. } = e {
                scratch.clear();
                widest = widest.max(shaper.shape(f.ui, self.theme.text_size, label, &mut scratch));
            }
        }
        let w = (widest + 48.0).clamp(MIN_W, MAX_W).min(self.w);
        let h = (list.iter().map(|e| if matches!(e, MenuEntry::Separator) { SEP_H } else { ROW_H }).sum::<f32>() + 2.0 * PAD).min(self.h);
        let ok = |v: f32| if v.is_finite() { v } else { 0.0 };
        let (x, y) = (ok(x), ok(y));
        let mut mx = if x + w > self.w { x - w } else { x };
        let mut my = if y + h > self.h { y - h } else { y };
        mx = mx.min(self.w - w).max(0.0);
        my = my.min(self.h - h).max(0.0);
        self.menu = Menu { open: true, rect: Rect::new(mx, my, w, h), selected: None, armed: false, entries: list, ..Default::default() };
        if keyboard {
            self.menu.selected = self.menu.entries.iter().position(enabled);
        }
        // the other popups give way
        self.panel_open = false;
        self.suggest.items.clear();
        self.suggest.selected = None;
    }

    pub fn close_menu(&mut self) {
        self.menu = Menu::default();
    }

    pub fn menu_is_open(&self) -> bool {
        self.menu.open
    }

    /// Where the open menu is drawn (window coordinates).
    pub fn menu_rect(&self) -> Option<Rect> {
        self.menu.open.then_some(self.menu.rect)
    }

    /// The open menu's entries, as shown (labels cleaned).
    pub fn menu_entries(&self) -> &[MenuEntry] {
        &self.menu.entries
    }

    pub fn menu_selected(&self) -> Option<usize> {
        self.menu.selected
    }

    /// Each entry's row, inside the window (rows that do not fit are not there).
    pub(crate) fn menu_rows(&self) -> Vec<(usize, Rect)> {
        let r = self.menu.rect;
        let mut y = r.y + PAD;
        let mut out = Vec::new();
        for (i, e) in self.menu.entries.iter().enumerate().skip(self.menu.first) {
            let h = if matches!(e, MenuEntry::Separator) { SEP_H } else { ROW_H };
            if y + h > r.bottom() - PAD + 0.5 {
                break;
            }
            out.push((i, Rect::new(r.x + PAD, y, (r.w - 2.0 * PAD).max(0.0), h)));
            y += h;
        }
        out
    }

    fn menu_row_at(&self, x: f32, y: f32) -> Option<usize> {
        self.menu_rows().into_iter().find(|(i, r)| r.contains(x, y) && self.menu.entries.get(*i).is_some_and(enabled)).map(|(i, _)| i)
    }

    /// Pick entry `i` (if it is an enabled item that is shown): the menu closes.
    fn menu_pick(&mut self, i: usize, o: &mut Outcome) {
        let shown = self.menu_rows().iter().any(|(j, _)| *j == i);
        if let (true, Some(MenuEntry::Item { id, enabled: true, .. })) = (shown, self.menu.entries.get(i)) {
            o.actions.push(Action::MenuPick(*id));
            self.close_menu();
        }
    }

    /// The next enabled row after `from` (`back`: before), going round.
    fn menu_step(&self, from: Option<usize>, back: bool) -> Option<usize> {
        let shown: Vec<usize> = self.menu_rows().into_iter().map(|(i, _)| i).filter(|&i| enabled(&self.menu.entries[i])).collect();
        if shown.is_empty() {
            return None;
        }
        let pos = from.and_then(|f| shown.iter().position(|&i| i == f));
        let k = match (pos, back) {
            (None, false) => 0,
            (None, true) => shown.len() - 1,
            (Some(p), false) => (p + 1) % shown.len(),
            (Some(p), true) => (p + shown.len() - 1) % shown.len(),
        };
        Some(shown[k])
    }

    /// Input while the menu is open: all of it is the menu's. True if it was taken.
    pub(crate) fn menu_input(&mut self, input: &Input, o: &mut Outcome) -> bool {
        if !self.menu.open {
            return false;
        }
        if self.list_input(input, o) {
            return true;
        }
        let inside = |m: &Menu, x: f32, y: f32| m.rect.contains(x, y);
        match input {
            Input::MouseMove { x, y } => {
                if inside(&self.menu, *x, *y) {
                    let h = self.menu_row_at(*x, *y);
                    if h.is_some() && h != self.menu.selected {
                        self.menu.selected = h;
                        o.redraw = true;
                    }
                }
                o.cursor = Some(CursorKind::Default);
            }
            Input::MouseDown { x, y, .. } => {
                if inside(&self.menu, *x, *y) {
                    self.menu.armed = true;
                } else {
                    // a click outside closes the menu and does nothing else
                    self.close_menu();
                }
                o.redraw = true;
            }
            Input::MouseUp { x, y, .. } => {
                if std::mem::take(&mut self.menu.armed) {
                    if let Some(i) = self.menu_row_at(*x, *y) {
                        self.menu_pick(i, o);
                    }
                }
            }
            Input::Key { key, .. } => {
                match key {
                    Key::Escape => self.close_menu(),
                    Key::Enter => {
                        if let Some(i) = self.menu.selected {
                            self.menu_pick(i, o);
                        }
                    }
                    Key::Down | Key::Up => self.menu.selected = self.menu_step(self.menu.selected, *key == Key::Up),
                    Key::Home => self.menu.selected = self.menu_step(None, false),
                    Key::End => self.menu.selected = self.menu_step(None, true),
                    _ => {}
                }
                o.redraw = true;
            }
            Input::WindowFocus(false) => {
                self.close_menu();
                o.redraw = true;
                // (the rest of the chrome hears it too)
                return false;
            }
            Input::MouseLeave | Input::Wheel { .. } | Input::Text(_) | Input::WindowFocus(true) => {}
        }
        o.consumed = true;
        true
    }

    /// Draw the open menu, over everything else.
    pub(crate) fn paint_menu(&self, t: &Theme, f: Fonts, shaper: &mut dyn TextShaper, list: &mut DrawList, glyphs: &mut Vec<Glyph>) {
        if !self.menu.open || self.menu.rect.is_empty() {
            return;
        }
        let r = self.menu.rect;
        let radii = [t.radius_xs; 4];
        list.push_clip(self.menu.clip.unwrap_or(Rect::new(0.0, 0.0, self.w, self.h)), NO_RADII);
        list.push(Item::Shadow { rect: r, radii, dx: 0.0, dy: 8.0, blur: 24.0, spread: 0.0, color: t.blue_glow, inset: false });
        list.rounded_rect(r, t.bg_card, radii);
        list.stroke(r, 1.0, t.border, radii);
        list.push_clip(r, NO_RADII);
        for (i, row) in self.menu_rows() {
            match &self.menu.entries[i] {
                MenuEntry::Separator => list.rect(Rect::new(row.x + 6.0, row.y + (row.h - 1.0) / 2.0, (row.w - 12.0).max(0.0), 1.0), t.border),
                MenuEntry::Item { label, enabled, .. } => {
                    if *enabled && self.menu.selected == Some(i) {
                        list.rounded_rect(row, t.blue_700, [t.radius_xs - 2.0; 4]);
                    }
                    let x = row.x + 12.0;
                    let text = elide(shaper, f.ui, t.text_size, label, (row.right() - 12.0 - x).max(0.0));
                    if !text.is_empty() {
                        let b = baseline_in(shaper, f.ui, t.text_size, &row);
                        put(list, glyphs, shaper, f.ui, t.text_size, x, b, if *enabled { t.text_primary } else { t.text_disabled }, &text);
                    }
                }
            }
        }
        list.pop_clip();
        list.pop_clip();
    }
}
