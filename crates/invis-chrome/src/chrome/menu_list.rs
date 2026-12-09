//! The menu as a list to pick one of: a page's drop-down `<select>` (the browser passes the
//! options on as text). It opens under the control (above it where there is no room), at
//! least as wide, shows `LIST_ROWS` rows at a time and scrolls: the keys move the highlight
//! over every enabled entry (Up / Down / Home / End / Page Up / Page Down), a letter goes to
//! the next entry it starts, the wheel scrolls. Picking, Escape, clicks: as in the menu.

use super::menu_popup::{clean_label, Menu, MAX_W, PAD, ROW_H};
use super::*;
use crate::MenuEntry;

/// Most entries a list keeps.
pub const MAX_LIST_ENTRIES: usize = 500;
/// Rows shown at once.
pub const LIST_ROWS: usize = 12;
/// The gap a list keeps from the page area's edges (it never sits flush against the
/// browser's own bars, so it cannot pass for one of them).
pub const LIST_GAP: f32 = 4.0;

fn enabled(e: &MenuEntry) -> bool {
    matches!(e, MenuEntry::Item { enabled: true, .. })
}

impl Chrome {
    /// Open a list under `anchor` (window coordinates) with `selected` highlighted and in
    /// sight, entirely inside `within` (the page area: it never covers the tab strip, the
    /// toolbar, the status line's band or the find bar). Above the control where there is
    /// more room there; shorter, and scrolling, where it does not fit. Separators are dropped;
    /// a list without an enabled entry, or whose control is not in the area, is not opened.
    pub fn open_list(&mut self, anchor: Rect, within: Rect, entries: Vec<MenuEntry>, selected: Option<usize>, shaper: &mut dyn TextShaper) {
        self.close_menu();
        let Some(area) = self.list_area(within) else { return };
        let fin = |v: f32| v.is_finite();
        if !(fin(anchor.x) && fin(anchor.y) && fin(anchor.w) && fin(anchor.h)) {
            return;
        }
        // the control's part inside the area
        let (ax0, ay0) = (anchor.x.max(area.x), anchor.y.max(area.y));
        let (ax1, ay1) = ((anchor.x + anchor.w.max(0.0)).min(area.right()), (anchor.y + anchor.h.max(0.0)).min(area.bottom()));
        if ax1 < ax0 || ay1 < ay0 {
            return;
        }
        let list: Vec<MenuEntry> = entries
            .into_iter()
            .filter_map(|e| match e {
                MenuEntry::Item { id, label, enabled } => Some(MenuEntry::Item { id, label: clean_label(&label), enabled }),
                MenuEntry::Separator => None,
            })
            .take(MAX_LIST_ENTRIES)
            .collect();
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
        // never wider than MAX_W, however wide the control
        let w = (widest + 32.0).max(ax1 - ax0).min(MAX_W).min(area.w);
        let want = list.len().min(LIST_ROWS) as f32 * ROW_H + 2.0 * PAD;
        let (below, above) = (area.bottom() - ay1, ay0 - area.y);
        // rows that fit in a space of `room`
        let fit = |room: f32| ((room - 2.0 * PAD) / ROW_H).floor().max(0.0) * ROW_H + 2.0 * PAD;
        let (y, h) = if want <= below {
            (ay1, want)
        } else if want <= above {
            (ay0 - want, want)
        } else if below >= above && below >= ROW_H + 2.0 * PAD {
            (ay1, fit(below))
        } else if above >= ROW_H + 2.0 * PAD {
            let h = fit(above);
            (ay0 - h, h)
        } else {
            // no room beside the control: over it, inside the area
            let h = want.min(fit(area.h));
            (ay0.min(area.bottom() - h).max(area.y), h)
        };
        if h < ROW_H + 2.0 * PAD || w <= 0.0 {
            return;
        }
        let x = ax0.min(area.right() - w).max(area.x);
        let selected = selected.filter(|&i| list.get(i).is_some_and(enabled));
        // (it and its shadow are clipped to the area it is kept in: `paint_menu`)
        self.menu = Menu { open: true, rect: Rect::new(x, y, w, h), selected, entries: list, list: true, clip: Some(area), ..Default::default() };
        self.list_show(selected);
        self.panel_open = false;
        self.suggest.items.clear();
        self.suggest.selected = None;
    }

    /// Where a list may be drawn: `within` less the status line's band at its bottom and
    /// below the find bar while it is open; inside the window.
    fn list_area(&self, within: Rect) -> Option<Rect> {
        let fin = |v: f32| v.is_finite();
        if !(fin(within.x) && fin(within.y) && fin(within.w) && fin(within.h)) {
            return None;
        }
        let x0 = within.x.max(0.0);
        let mut y0 = within.y.max(self.content_rect().y);
        if self.find.open {
            y0 = y0.max(self.find_geo().bar.bottom() + 4.0);
        }
        let x1 = within.right().min(self.w);
        let y1 = (within.bottom() - super::panel::STATUS_H).min(self.h);
        let (x0, y0, x1, y1) = (x0 + LIST_GAP, y0 + LIST_GAP, x1 - LIST_GAP, y1 - LIST_GAP);
        (x1 > x0 && y1 > y0).then(|| Rect::new(x0, y0, x1 - x0, y1 - y0))
    }

    /// The open menu is a list (`open_list`).
    pub fn menu_is_list(&self) -> bool {
        self.menu.open && self.menu.list
    }

    /// Rows that fit.
    fn list_fit(&self) -> usize {
        (((self.menu.rect.h - 2.0 * PAD) / ROW_H).floor() as usize).max(1)
    }

    /// Scroll so that entry `i` is shown.
    fn list_show(&mut self, i: Option<usize>) {
        let fit = self.list_fit();
        if let Some(i) = i {
            if i < self.menu.first {
                self.menu.first = i;
            } else if i >= self.menu.first + fit {
                self.menu.first = i + 1 - fit;
            }
        }
    }

    /// The enabled entry `steps` enabled entries from `from` (no wrapping).
    fn list_step(&self, from: Option<usize>, steps: isize) -> Option<usize> {
        let on: Vec<usize> = (0..self.menu.entries.len()).filter(|&i| enabled(&self.menu.entries[i])).collect();
        let last = on.len().checked_sub(1)?;
        let k = match from.and_then(|f| on.iter().position(|&i| i == f)) {
            Some(p) => (p as isize + steps).clamp(0, last as isize) as usize,
            None if steps < 0 => last,
            None => 0,
        };
        Some(on[k])
    }

    /// Keys, letters and the wheel while a list is open. True if taken.
    pub(crate) fn list_input(&mut self, input: &Input, o: &mut Outcome) -> bool {
        if !self.menu.list {
            return false;
        }
        let page = self.list_fit().saturating_sub(1).max(1) as isize;
        let sel = self.menu.selected;
        let to = match input {
            Input::Key { key: Key::Down, .. } => self.list_step(sel, 1),
            Input::Key { key: Key::Up, .. } => self.list_step(sel, -1),
            Input::Key { key: Key::PageDown, .. } => self.list_step(sel, page),
            Input::Key { key: Key::PageUp, .. } => self.list_step(sel, -page),
            Input::Key { key: Key::Home, .. } => self.list_step(None, 0),
            Input::Key { key: Key::End, .. } => self.list_step(None, -1),
            Input::Key { key: Key::Char(c), .. } => self.list_letter(&c.to_string()),
            Input::Text(t) => self.list_letter(t),
            Input::Wheel { dy, .. } => {
                let rows = if dy.is_finite() { (dy / ROW_H).round() as isize } else { 0 };
                let rows = if rows == 0 && dy.is_finite() && *dy != 0.0 { dy.signum() as isize } else { rows };
                let max = self.menu.entries.len().saturating_sub(self.list_fit()) as isize;
                self.menu.first = (self.menu.first as isize + rows).clamp(0, max.max(0)) as usize;
                o.redraw = true;
                o.consumed = true;
                return true;
            }
            _ => return false,
        };
        if to.is_some() {
            self.menu.selected = to;
            self.list_show(to);
        }
        o.redraw = true;
        o.consumed = true;
        true
    }

    /// The next enabled entry after the highlight whose label starts with `t` (any case).
    fn list_letter(&self, t: &str) -> Option<usize> {
        let t = t.trim().to_lowercase();
        if t.is_empty() {
            return None;
        }
        let n = self.menu.entries.len();
        let start = self.menu.selected.map_or(0, |s| s + 1);
        (0..n).map(|d| (start + d) % n).find(|&i| match &self.menu.entries[i] {
            MenuEntry::Item { label, enabled: true, .. } => label.to_lowercase().starts_with(&t),
            _ => false,
        })
    }
}
