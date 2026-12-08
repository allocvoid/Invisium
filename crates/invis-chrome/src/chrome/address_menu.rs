//! The address field's right-click menu: Cut, Copy, Paste, Paste and go, Select all, each
//! enabled only when it would do something. It is the same popup as the page's menu
//! (`menu_popup.rs`, same keys and pointer rules); what is different is that the chrome acts on
//! the pick itself (the field is the chrome's), so the window only hears what follows from it:
//! `Action::Navigate` for Paste and go, `Action::Suggest` for an edit.
//!
//! A right press on the field gives it the keyboard (everything selected, as a left click
//! would) or, when it already has it, leaves a selection alone and moves the caret otherwise;
//! the menu opens when the button comes up over the field. The window opens it from the
//! keyboard (the menu key, Shift+F10) with `open_address_menu` while the field has the keyboard.

use super::*;
use crate::MenuEntry;

#[cfg(test)]
#[path = "address_menu_tests.rs"]
mod tests;

/// The address menu's items (`Action::MenuPick` never carries them to the window).
pub mod address_item {
    pub const CUT: u32 = 101;
    pub const COPY: u32 = 102;
    pub const PASTE: u32 = 103;
    pub const PASTE_AND_GO: u32 = 104;
    pub const SELECT_ALL: u32 = 105;
}

impl Chrome {
    /// The menu's entries for the field as it is now and the clipboard's text (read once, here,
    /// when the user opens the menu).
    fn address_entries(&self, clipboard: &mut dyn Clipboard) -> Vec<MenuEntry> {
        use address_item::*;
        let it = |id: u32, label: &str, enabled: bool| MenuEntry::Item { id, label: label.to_string(), enabled };
        let sel = self.field.selection().is_some();
        let clip = clipboard.get().is_some_and(|t| !t.trim().is_empty());
        let all = self.field.selection() == Some((0, self.field.len()));
        vec![
            it(CUT, "Cut", sel),
            it(COPY, "Copy", sel),
            it(PASTE, "Paste", clip),
            it(PASTE_AND_GO, "Paste and go", clip),
            MenuEntry::Separator,
            it(SELECT_ALL, "Select all", self.field.len() > 0 && !all),
        ]
    }

    /// Open the address menu at window point (x, y) (`keyboard`: the first item highlighted).
    /// The field must have the keyboard; nothing opens otherwise.
    pub fn open_address_menu(&mut self, x: f32, y: f32, keyboard: bool, shaper: &mut dyn TextShaper, clipboard: &mut dyn Clipboard) {
        if !self.focused {
            return;
        }
        let entries = self.address_entries(clipboard);
        self.open_menu(x, y, entries, keyboard, shaper);
        self.menu.address = self.menu.open;
    }

    /// Where the keyboard opens the address menu: under the field, at its text's left edge.
    pub fn address_menu_point(&self) -> (f32, f32) {
        let g = self.geo();
        (g.text.x, g.address.bottom())
    }

    /// A new tab: the field gets the keyboard EMPTY (not the address of the page shown before,
    /// which `set_address` leaves alone while the field has the keyboard).
    pub fn focus_empty_address(&mut self) {
        self.blur(false);
        self.field.set_text("");
        self.focus_address(true);
    }

    /// The open menu is the address field's.
    pub fn address_menu_open(&self) -> bool {
        self.menu.open && self.menu.address
    }

    /// A right press on the field (`on_down`).
    pub(crate) fn address_right_down(&mut self, x: f32, shaper: &mut dyn TextShaper) {
        self.addr_right = true;
        if !self.focused {
            self.focus_address(true);
            return;
        }
        if self.field.selection().is_none() {
            let idx = self.hit_index(x, shaper);
            self.field.move_to(idx, false);
            self.fix_scroll(shaper);
        }
    }

    /// The right button came up: over the field after going down there, the menu opens. True
    /// if it was this (the event is then taken).
    pub(crate) fn address_menu_input(&mut self, input: &Input, state: &ChromeState, shaper: &mut dyn TextShaper, clipboard: &mut dyn Clipboard, o: &mut Outcome) -> bool {
        let Input::MouseUp { x, y, button: MouseButton::Right } = *input else { return false };
        if !std::mem::take(&mut self.addr_right) || self.hit(x, y, state) != Hit::Address {
            return false;
        }
        self.open_address_menu(x, y, false, shaper, clipboard);
        o.consumed = true;
        o.redraw = true;
        true
    }

    /// The address menu picked an item: do it here and take the `MenuPick` out of the outcome.
    pub(crate) fn address_menu_picked(&mut self, shaper: &mut dyn TextShaper, clipboard: &mut dyn Clipboard, o: &mut Outcome) {
        use address_item::*;
        let picks: Vec<u32> = o.actions.iter().filter_map(|a| if let Action::MenuPick(id) = a { Some(*id) } else { None }).collect();
        o.actions.retain(|a| !matches!(a, Action::MenuPick(_)));
        for id in picks {
            if !self.focused {
                return;
            }
            match id {
                CUT | COPY => {
                    if let Some(s) = self.field.selected_text() {
                        clipboard.set(&s);
                        if id == CUT {
                            self.field.delete_selection();
                        }
                    }
                }
                // the clipboard is read again now, at the user's pick
                PASTE => {
                    if let Some(s) = clipboard.get() {
                        self.field.insert(&s);
                    }
                }
                PASTE_AND_GO => {
                    let Some(s) = clipboard.get() else { continue };
                    // (the clipboard went blank since the menu opened: the field stays as it is)
                    if s.chars().all(|c| c.is_whitespace() || c.is_control()) {
                        continue;
                    }
                    self.field.select_all();
                    self.field.insert(&s);
                    let text = self.field.text.trim().to_string();
                    if !text.is_empty() {
                        // as if typed and Enter pressed (`field_key`)
                        o.actions.push(Action::Navigate(text));
                        o.actions.push(Action::FocusPage);
                        self.blur(false);
                        o.consumed = true;
                        o.redraw = true;
                        return;
                    }
                }
                SELECT_ALL => self.field.select_all(),
                _ => continue,
            }
            self.edited(shaper, o);
        }
    }
}
