//! Key events for the page (`impl App`): every key the browser's own controls did not take
//! goes to the page as `ToPage::KeyDown` before what it does, also with nothing focused, and
//! its release as `ToPage::KeyUp` (only for keys the page heard go down). The `key` / `code`
//! values are the UI Events ones, made from what the system reported.

use super::App;
use crate::msg::{PageKey, ToPage};
use invisium::page::KeyIn;
use winit::event::KeyEvent;
use winit::keyboard::{Key as WKey, KeyLocation, NamedKey, PhysicalKey};

/// At most this many keys held down at once are remembered (a stuck list is cut).
const MAX_DOWN: usize = 16;

#[derive(Default)]
pub(crate) struct PageKeys {
    /// The system's report of the key being handled now (physical key, repeat, location).
    pub(crate) now: Option<KeyIn>,
    /// The keys a page heard go down and not yet come up: `code`, and the tab and document
    /// that heard it (its release goes there only).
    down: Vec<(String, u64, u64)>,
    /// A field of the browser's (address or find) had the keyboard when last looked at.
    in_field: bool,
}

/// A system key event as the page sees it.
pub(crate) fn key_in(e: &KeyEvent) -> KeyIn {
    let code = match e.physical_key {
        PhysicalKey::Code(c) => match format!("{c:?}").as_str() {
            // (winit names the spec's Meta keys after Super)
            "SuperLeft" => "MetaLeft".to_string(),
            "SuperRight" => "MetaRight".to_string(),
            s => s.to_string(),
        },
        PhysicalKey::Unidentified(_) => String::new(),
    };
    let location = match e.location {
        KeyLocation::Standard => 0,
        KeyLocation::Left => 1,
        KeyLocation::Right => 2,
        KeyLocation::Numpad => 3,
    };
    KeyIn { key: key_name(&e.logical_key), code, repeat: e.repeat, location }
}

/// `KeyboardEvent.key` for a key.
pub(crate) fn key_name(key: &WKey) -> String {
    match key {
        WKey::Character(s) => s.to_string(),
        WKey::Named(NamedKey::Space) => " ".to_string(),
        WKey::Named(NamedKey::Super) => "Meta".to_string(),
        WKey::Named(n) => format!("{n:?}"),
        WKey::Dead(_) => "Dead".to_string(),
        WKey::Unidentified(_) => "Unidentified".to_string(),
    }
}

/// `KeyboardEvent.code` guessed from the key, for keys that come without a physical key
/// (`INVIS_TEST_INPUT`): US layout letters, digits and the named keys.
fn guess_code(key: &WKey) -> String {
    match key {
        WKey::Character(s) => {
            let mut cs = s.chars();
            match (cs.next(), cs.next()) {
                (Some(c), None) if c.is_ascii_alphabetic() => format!("Key{}", c.to_ascii_uppercase()),
                (Some(c), None) if c.is_ascii_digit() => format!("Digit{c}"),
                (Some(' '), None) => "Space".to_string(),
                _ => String::new(),
            }
        }
        WKey::Named(NamedKey::Space) => "Space".to_string(),
        WKey::Named(n @ (NamedKey::Enter | NamedKey::Tab | NamedKey::Backspace | NamedKey::Escape | NamedKey::Delete | NamedKey::Home | NamedKey::End | NamedKey::PageUp | NamedKey::PageDown | NamedKey::Insert)) => format!("{n:?}"),
        WKey::Named(n @ (NamedKey::ArrowLeft | NamedKey::ArrowRight | NamedKey::ArrowUp | NamedKey::ArrowDown)) => format!("{n:?}"),
        WKey::Named(n) if format!("{n:?}").starts_with('F') && format!("{n:?}")[1..].parse::<u8>().is_ok() => format!("{n:?}"),
        _ => String::new(),
    }
}

impl App {
    /// A key went down and the browser's controls did not take it: the page shown in front
    /// hears it first. `text`: what it types (no Ctrl or Alt held).
    pub(super) fn page_key_down(&mut self, key: &WKey, text: Option<&str>) {
        // only while the page area has the keyboard: not while the user types an address,
        // searches, or works a menu or panel of the browser's
        if !self.page_has_keyboard() {
            return;
        }
        let Some((tab, nav)) = self.browser.tabs.get(self.browser.active).filter(|t| t.state.nav != 0).map(|t| (t.id, t.state.nav)) else { return };
        let k = match self.page_keys.now.take() {
            Some(k) => k,
            None => KeyIn { key: key_name(key), code: guess_code(key), repeat: false, location: 0 },
        };
        let held = &mut self.page_keys.down;
        held.retain(|d| d.0 != k.code);
        if held.len() >= MAX_DOWN {
            held.remove(0);
        }
        held.push((k.code.clone(), tab, nav));
        self.to_active(ToPage::KeyDown { key: k, text: text.filter(|t| !t.is_empty()).map(str::to_string) });
    }

    /// A key came up: the page hears it if it heard the key go down.
    pub(super) fn page_key_up(&mut self, key: &WKey, k: Option<KeyIn>) {
        let k = k.unwrap_or_else(|| KeyIn { key: key_name(key), code: guess_code(key), repeat: false, location: 0 });
        let Some(i) = self.page_keys.down.iter().position(|c| c.0 == k.code) else { return };
        let (_, tab, nav) = self.page_keys.down.remove(i);
        // to the document that heard it go down, if it is still there
        if let Some(idx) = self.browser.index_of(tab).filter(|&i| self.browser.tabs[i].state.nav == nav) {
            self.browser.to_page(idx, ToPage::KeyUp(k));
        }
    }

    /// THE gate for keyboard input to pages: a message that carries a key, text, the
    /// clipboard or an edit goes to the page only while the page area has the keyboard.
    /// (`ToPage::KeyUp` goes only to the document that heard the key go down: `page_key_up`.)
    pub(super) fn keys_may_reach_page(&self, msg: &ToPage) -> bool {
        let keyboard = match msg {
            ToPage::Key(k) => !matches!(k, PageKey::Blur),
            ToPage::Text(_) | ToPage::EditKey { .. } | ToPage::Paste(_) | ToPage::KeyScroll(_) | ToPage::KeyDown { .. } => true,
            _ => false,
        };
        !keyboard || self.page_has_keyboard()
    }

    /// After the browser's controls handled input: when the keyboard moved into the address
    /// or find field (a click, Ctrl+L, F6, Alt+D, Ctrl+F ...), the page hears its field lose
    /// it (`PageKey::Blur`, never a gesture). Each move there is told again.
    pub(super) fn keyboard_moved(&mut self) {
        let field = self.chrome.address_focused() || self.chrome.find_focused();
        if field && !self.page_keys.in_field {
            self.to_active(ToPage::Key(PageKey::Blur));
        }
        self.page_keys.in_field = field;
    }

    /// The page area has the keyboard: no field, menu or panel of the browser's has it.
    pub(super) fn page_has_keyboard(&self) -> bool {
        !self.chrome.address_focused() && !self.chrome.find_focused() && !self.chrome.menu_is_open() && !self.chrome.panel_open()
    }
}
