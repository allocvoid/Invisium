//! Keyboard events as UI Events orders them, for every key the window passes on: `keydown`
//! at the focused element (the body when nothing has focus), then for a key that makes a
//! character `keypress`; what the key does follows only if neither was cancelled (typing:
//! `beforeinput`, the change, `input`), and `keyup` comes with the release.
//!
//! Once the window delivers key events this way (`key_down`), the engine's own `keydown` /
//! `keyup` around editing keys stay silent (`own_key`): they would come twice. Embedders that
//! never call `key_down` (the headless tool, tests) keep them.

use super::*;

/// A key as the window saw it. `key` / `code` are the UI Events values ("a", "Enter", " ";
/// "KeyA", "Enter", "Space"); they come from the window and are cut and cleaned here anyway.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KeyIn {
    pub key: String,
    pub code: String,
    pub repeat: bool,
    /// `KeyboardEvent.location`: 0 standard, 1 left, 2 right, 3 numpad.
    pub location: u8,
}

/// The longest `key` / `code` passed on (the longest real ones are about 20 bytes).
const MAX_NAME: usize = 32;

impl Page {
    /// A key went down. `text`: what it types, if anything (with no Ctrl or Alt held). Returns
    /// false if the page cancelled it (`keydown` or `keypress`): what the key would do must
    /// not happen. The action a handler asked for (a navigation) comes back as `action`.
    pub fn key_down(&mut self, k: &KeyIn, text: Option<&str>) -> (bool, PageAction) {
        let n = self.focus_frame;
        if let Some(f) = self.focused_frame() {
            let (ok, a) = f.key_down(k, text);
            return (ok, self.frame_action(n, a));
        }
        self.inner.keys_outside = true;
        let Some(target) = self.key_target() else { return self.select_keys(k, true, PageAction::None) };
        self.dl.new_input();
        let (key, code) = (clean(&k.key), clean(&k.code));
        let key_code = legacy_key_code(&key, &code);
        let data = format!("{code}|{key_code}|0|{}|{}", k.repeat as u8, k.location.min(3));
        let mut ok = self.fire(target, "keydown", EventInit { key: Some(&key), data: Some(&data), ..EventInit::default() });
        // a character key: `keypress` (Enter counts, as in every engine)
        let ch = text.and_then(|t| t.chars().next()).filter(|c| !c.is_control() || *c == '\r');
        if let (true, Some(c)) = (ok, ch) {
            let target = self.key_target().unwrap_or(target);
            let data = format!("{code}|{}|{}|{}|{}", c as u32, c as u32, k.repeat as u8, k.location.min(3));
            ok = self.fire(target, "keypress", EventInit { key: Some(&key), data: Some(&data), ..EventInit::default() });
        }
        let a = self.take_pending().unwrap_or(PageAction::None);
        self.select_keys(k, ok, a)
    }

    /// A key not cancelled on a focused select works it (`page_dropdown.rs`); then nothing
    /// else may happen with it.
    fn select_keys(&mut self, k: &KeyIn, ok: bool, a: PageAction) -> (bool, PageAction) {
        if !ok || a != PageAction::None {
            return (ok, a);
        }
        match self.dropdown_key(&clean(&k.key)) {
            Some(a) => (false, a),
            None => (true, a),
        }
    }

    /// The key came up.
    pub fn key_up(&mut self, k: &KeyIn) -> PageAction {
        let n = self.focus_frame;
        if let Some(f) = self.focused_frame() {
            let a = f.key_up(k);
            return self.frame_action(n, a);
        }
        let Some(target) = self.key_target() else { return PageAction::None };
        let (key, code) = (clean(&k.key), clean(&k.code));
        let data = format!("{code}|{}|0|0|{}", legacy_key_code(&key, &code), k.location.min(3));
        self.fire(target, "keyup", EventInit { key: Some(&key), data: Some(&data), ..EventInit::default() });
        self.take_pending().unwrap_or(PageAction::None)
    }

    /// A key listener that may cancel exists (here or in a frame): scrolling keys go through
    /// the page (`keydown` first) instead of being done by the window alone.
    pub fn keys_may_cancel(&self) -> bool {
        self.inner.keys_cancel || self.select_takes_keys() || self.frames.values().any(|f| f.page.keys_may_cancel())
    }

    /// The engine's own `keydown` / `keyup` around an editing key: silent once the window
    /// delivers key events itself (`key_down`), which then also decided whether it may act.
    pub(crate) fn own_key(&mut self, node: NodeId, kind: &str, init: EventInit) -> bool {
        if self.inner.keys_outside {
            return true;
        }
        self.fire(node, kind, init)
    }

    /// Where key events go: the focused element, else the body (else the root element).
    fn key_target(&mut self) -> Option<NodeId> {
        if self.script.is_none() {
            return None;
        }
        if self.focus != NO_NODE && self.doc.is_connected(self.focus) {
            return Some(self.focus);
        }
        Some(match self.doc.body() {
            NO_NODE => self.doc.document_element(),
            b => b,
        })
        .filter(|&n| n != NO_NODE)
    }
}

/// A name from the window, as script may see it: at most `MAX_NAME` bytes, no separators.
fn clean(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if out.len() + c.len_utf8() > MAX_NAME {
            break;
        }
        if c != '|' && (!c.is_control()) {
            out.push(c);
        }
    }
    out
}

/// `KeyboardEvent.keyCode` (legacy, still read by many pages): from the physical key for
/// letters, digits and punctuation, else from the key's name.
pub fn legacy_key_code(key: &str, code: &str) -> u32 {
    if let Some(l) = code.strip_prefix("Key").filter(|l| l.len() == 1 && l.as_bytes()[0].is_ascii_uppercase()) {
        return l.as_bytes()[0] as u32;
    }
    if let Some(d) = code.strip_prefix("Digit").filter(|d| d.len() == 1 && d.as_bytes()[0].is_ascii_digit()) {
        return d.as_bytes()[0] as u32;
    }
    if let Some(d) = code.strip_prefix("Numpad").filter(|d| d.len() == 1 && d.as_bytes()[0].is_ascii_digit()) {
        return 96 + (d.as_bytes()[0] - b'0') as u32;
    }
    let by_code = match code {
        "Space" => 32,
        "Semicolon" => 186,
        "Equal" => 187,
        "Comma" => 188,
        "Minus" => 189,
        "Period" => 190,
        "Slash" => 191,
        "Backquote" => 192,
        "BracketLeft" => 219,
        "Backslash" => 220,
        "BracketRight" => 221,
        "Quote" => 222,
        _ => 0,
    };
    if by_code != 0 {
        return by_code;
    }
    let mut cs = key.chars();
    if let (Some(c), None) = (cs.next(), cs.clone().next()) {
        if c.is_ascii_alphanumeric() {
            return c.to_ascii_uppercase() as u32;
        }
        if c == ' ' {
            return 32;
        }
    }
    match key {
        "Backspace" => 8,
        "Tab" => 9,
        "Enter" => 13,
        "Shift" => 16,
        "Control" => 17,
        "Alt" => 18,
        "Pause" => 19,
        "CapsLock" => 20,
        "Escape" => 27,
        "PageUp" => 33,
        "PageDown" => 34,
        "End" => 35,
        "Home" => 36,
        "ArrowLeft" => 37,
        "ArrowUp" => 38,
        "ArrowRight" => 39,
        "ArrowDown" => 40,
        "Insert" => 45,
        "Delete" => 46,
        "Meta" => 91,
        "ContextMenu" => 93,
        _ => match key.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
            Some(n @ 1..=24) => 111 + n,
            _ => 0,
        },
    }
}
