//! The context menu in the window (`impl App`): a right click or the menu key asks the page
//! (`context_menu.rs`), the answer opens the chrome's popup (`invis_chrome` `open_menu`),
//! and while it is open no pointer or key event reaches the page.

use super::App;
use crate::context_menu::Picked;
use crate::msg::{Pointer, ToPage};
use invis_chrome::{Action, Input, Key, MouseButton};
use invisium::page::PointerButton;
use std::time::Instant;
use winit::event::MouseButton as WButton;
use winit::keyboard::{Key as WKey, NamedKey};

#[cfg(test)]
#[path = "context_menu_window_tests.rs"]
mod tests;

impl App {
    /// The right button came up over the page at page point (px, py), after going down there:
    /// the page hears the release as before (with Shift: without its `contextmenu` event),
    /// then is asked what is there.
    pub(super) fn right_release(&mut self, px: f32, py: f32) {
        let shift = self.mods.shift;
        if shift {
            self.to_active(ToPage::Pointer(Pointer::UpOutside { button: PointerButton::Secondary }));
        } else {
            self.to_active(ToPage::Pointer(Pointer::Up { x: px, y: py, button: PointerButton::Secondary, new_tab: false }));
        }
        let at = self.cursor;
        self.browser.context_ask(px, py, at, shift, false);
        self.menu_news();
    }

    /// The pointer moved while the menu is open: it is the menu's. True if it took it.
    pub(super) fn menu_pointer(&mut self, x: f32, y: f32) -> bool {
        if !self.chrome.menu_is_open() {
            return false;
        }
        self.chrome_input(Input::MouseMove { x, y });
        true
    }

    /// A button went down. While the menu is open the press is the menu's alone (inside: an
    /// item; outside: it closes), and the page hears nothing of it, no blur either. Otherwise
    /// a question still on its way opens no menu any more. True if the menu took it.
    pub(super) fn menu_press(&mut self, button: WButton) -> bool {
        // (every press: the page's tooltip goes, `status_line.rs`)
        self.hide_tooltip();
        if !self.chrome.menu_is_open() {
            self.browser.context_forget();
            return false;
        }
        let (x, y) = self.cursor;
        // a right press outside the menu closes it and is an ordinary right click: its
        // release opens the menu for the new place
        if button == WButton::Right && !self.chrome.menu_rect().is_some_and(|r| r.contains(x, y)) {
            self.chrome.close_menu();
            self.browser.ctx.shown = None;
            self.browser.context_forget();
            self.redraw_soon();
            return false;
        }
        let button = match button {
            WButton::Middle => MouseButton::Middle,
            WButton::Right => MouseButton::Right,
            _ => MouseButton::Left,
        };
        self.chrome_input(Input::MouseDown { x, y, button, clicks: 1 });
        true
    }

    /// When a Shift+right-click's own menu is due, if one is waiting; opens it when it is.
    pub(super) fn menu_due(&mut self) -> Option<Instant> {
        let due = self.browser.context_due();
        if self.browser.ctx.ready.is_some() && self.menu_news() {
            self.redraw_soon();
        }
        due
    }

    /// The wheel while the menu is open goes nowhere. True if it took it.
    pub(super) fn menu_wheel(&mut self) -> bool {
        self.hide_tooltip();
        self.chrome.menu_is_open()
    }

    /// A key: while the menu is open every key is the menu's; the menu key and Shift+F10 open
    /// it (at the pointer over the page, else at the page's top-left corner). True if taken.
    pub(super) fn menu_key(&mut self, key: &WKey) -> bool {
        if self.dropdown_lets_through(key) {
            return false;
        }
        if !matches!(key, WKey::Named(NamedKey::Shift | NamedKey::Control | NamedKey::Alt | NamedKey::Super | NamedKey::Meta)) {
            self.hide_tooltip();
        }
        if self.chrome.menu_is_open() {
            let k = match key {
                WKey::Named(NamedKey::ArrowUp) => Some(Key::Up),
                WKey::Named(NamedKey::ArrowDown) => Some(Key::Down),
                WKey::Named(NamedKey::Home) => Some(Key::Home),
                WKey::Named(NamedKey::End) => Some(Key::End),
                WKey::Named(NamedKey::Enter) => Some(Key::Enter),
                WKey::Named(NamedKey::Escape) => Some(Key::Escape),
                WKey::Named(NamedKey::PageUp) => Some(Key::PageUp),
                WKey::Named(NamedKey::PageDown) => Some(Key::PageDown),
                WKey::Character(c) => c.chars().next().map(Key::Char),
                _ => None,
            };
            if let Some(k) = k {
                self.chrome_input(Input::Key { key: k, mods: self.mods });
            }
            return true;
        }
        let m = self.mods;
        let opens = matches!(key, WKey::Named(NamedKey::ContextMenu)) || (matches!(key, WKey::Named(NamedKey::F10)) && m.shift && !m.ctrl && !m.alt);
        if !opens {
            // a key (not a modifier alone): a question still on its way opens nothing
            if !matches!(key, WKey::Named(NamedKey::Shift | NamedKey::Control | NamedKey::Alt | NamedKey::Super | NamedKey::Meta)) {
                self.browser.context_forget();
            }
            return false;
        }
        // the address field has the keyboard: its own menu (`invis_chrome` `address_menu.rs`)
        if self.chrome.address_focused() {
            let (x, y) = self.chrome.address_menu_point();
            let fonts = self.browser.fonts.clone();
            self.chrome.open_address_menu(x, y, true, &mut *fonts.borrow_mut(), &mut self.clip);
            self.redraw_soon();
            return true;
        }
        let (cx, cy) = self.cursor;
        let at = if self.page_rect.contains(cx, cy) { (cx, cy) } else { (self.page_rect.x + 16.0, self.page_rect.y + 16.0) };
        if let Some((px, py)) = self.page_point(at.0, at.1) {
            self.browser.context_ask(px, py, at, false, true);
            self.menu_news();
        }
        true
    }

    /// The user picked an item (`Action::MenuPick`).
    pub(super) fn menu_pick(&mut self, id: u32) {
        if self.dropdown_pick(id) {
            return;
        }
        if self.browser.context_pick(id, &mut self.clip) == Picked::OpenFind {
            self.chrome.open_find();
            crate::find::action(&mut self.browser, Action::FindOpen);
        }
    }

    /// Each turn: a menu whose tab or document is no longer in front closes; an answer that
    /// arrived opens one, unless a menu is open (its rows never change). True if the menu
    /// changed.
    pub(super) fn menu_news(&mut self) -> bool {
        if let Some(changed) = self.dropdown_news() {
            return changed;
        }
        let mut changed = false;
        // (the address field's menu is not about the page: a page change leaves it open)
        if self.chrome.menu_is_open() && !self.chrome.address_menu_open() && !self.browser.ctx.shown.as_ref().is_some_and(|s| self.browser.context_current(s)) {
            self.chrome.close_menu();
            changed = true;
        }
        if !self.chrome.menu_is_open() {
            self.browser.ctx.shown = None;
        }
        let Some(s) = self.browser.ctx.ready.take() else { return changed };
        if !self.browser.context_current(&s) || self.chrome.menu_is_open() {
            return changed;
        }
        let entries = self.browser.context_entries(&s);
        let fonts = self.browser.fonts.clone();
        self.chrome.open_menu(s.at.0, s.at.1, entries, s.keyboard, &mut *fonts.borrow_mut());
        if self.chrome.menu_is_open() {
            if !self.test_input.is_empty() || std::env::var_os("INVIS_TEST_INPUT").is_some() {
                let labels: Vec<String> = self.chrome.menu_entries().iter().map(|e| format!("{e:?}")).collect();
                eprintln!("[test] menu at {:?}: {}", self.chrome.menu_rect(), labels.join(", "));
            }
            self.browser.ctx.shown = Some(s);
        }
        self.redraw_soon();
        true
    }
}
