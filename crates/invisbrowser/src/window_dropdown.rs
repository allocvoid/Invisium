//! The window's side of a page's drop-down list (`app_dropdown.rs`): the chrome's menu opened
//! as a list under the select; a pick, Escape or a click outside answers the page.

use super::App;
use crate::app_dropdown::PICK_BASE;
use invis_chrome::draw::Rect;
use invis_chrome::Input;
use winit::keyboard::{Key as WKey, NamedKey};

impl App {
    /// Each turn: a list whose document left the front closes, a list closed without a pick
    /// tells the page, a question that arrived opens one. Some(changed) while a list is
    /// involved (the context menu's turn is skipped then).
    pub(super) fn dropdown_news(&mut self) -> Option<bool> {
        if let Some(s) = self.browser.ctx.dropdown.shown.clone() {
            // an ask that comes while a list is open is dropped, never opened later
            if let Some(late) = self.browser.ctx.dropdown.ready.take() {
                self.browser.dropdown_answer(&late, None);
            }
            if self.chrome.menu_is_list() {
                if self.browser.dropdown_current(&s) {
                    return Some(false);
                }
                self.chrome.close_menu();
            }
            // closed, or another menu took its place (the address menu): the page hears it
            self.browser.ctx.dropdown.shown = None;
            self.browser.dropdown_answer(&s, None);
            self.redraw_soon();
            return if self.chrome.menu_is_open() { None } else { Some(true) };
        }
        let s = self.browser.ctx.dropdown.ready.take()?;
        if self.chrome.menu_is_open() || !self.browser.dropdown_current(&s) {
            self.browser.dropdown_answer(&s, None);
            return None;
        }
        // the page's rectangle, in the window: refused if it is not a number; the list is
        // kept inside the page area (`open_list`)
        let z = self.zoom();
        let r = s.rect;
        let anchor = Rect::new(self.page_rect.x + r.0 * z, self.page_rect.y + r.1 * z, r.2 * z, r.3 * z);
        let entries = self.browser.dropdown_entries(&s);
        let fonts = self.browser.fonts.clone();
        self.chrome.open_list(anchor, self.page_rect, entries, s.selected.or(s.keyboard.then_some(0)), &mut *fonts.borrow_mut());
        if self.chrome.menu_is_open() {
            if !self.test_input.is_empty() || std::env::var_os("INVIS_TEST_INPUT").is_some() {
                eprintln!("[test] list at {:?}: {} options, selected {:?}", self.chrome.menu_rect(), s.options.len(), s.selected);
            }
            self.browser.ctx.dropdown.shown = Some(s);
        } else {
            self.browser.dropdown_answer(&s, None);
        }
        self.redraw_soon();
        Some(true)
    }

    /// A pick from the menu: true if it was the list's (the page hears which option).
    pub(super) fn dropdown_pick(&mut self, id: u32) -> bool {
        let Some(s) = self.browser.ctx.dropdown.shown.take() else { return false };
        if id < PICK_BASE {
            // another menu's item: the list it replaced is closed, the pick is that menu's
            self.browser.dropdown_answer(&s, None);
            return false;
        }
        let i = id.checked_sub(PICK_BASE).map(|i| i as usize);
        let ok = i.filter(|&i| s.options.get(i).is_some_and(|o| o.1) && self.browser.dropdown_current(&s));
        self.browser.dropdown_answer(&s, ok);
        true
    }

    /// A key while a list is open: the browser's own shortcuts (with Ctrl or Alt, the
    /// function keys, Tab) close it and then act. True if the key goes on past the list.
    pub(super) fn dropdown_lets_through(&mut self, key: &WKey) -> bool {
        if self.browser.ctx.dropdown.shown.is_none() || !self.chrome.menu_is_list() {
            return false;
        }
        let m = self.mods;
        let f_key = matches!(key, WKey::Named(n) if { let s = format!("{n:?}"); s.len() > 1 && s.starts_with('F') && s[1..].parse::<u8>().is_ok() });
        let browser_key = matches!(key, WKey::Named(NamedKey::Tab | NamedKey::BrowserBack | NamedKey::BrowserForward | NamedKey::BrowserRefresh | NamedKey::BrowserHome | NamedKey::ContextMenu));
        if !(m.ctrl || m.alt || f_key || browser_key) {
            return false;
        }
        if let Some(s) = self.browser.ctx.dropdown.shown.take() {
            self.chrome.close_menu();
            self.browser.dropdown_answer(&s, None);
            self.redraw_soon();
        }
        true
    }

    /// The wheel while a list is open scrolls it. True if taken.
    pub(super) fn dropdown_wheel(&mut self, dy: f32) -> bool {
        if self.browser.ctx.dropdown.shown.is_none() || !self.chrome.menu_is_open() {
            return false;
        }
        let (x, y) = self.cursor;
        self.chrome_input(Input::Wheel { x, y, dy });
        true
    }
}
