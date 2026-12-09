//! The older clipboard keys, for the browser's own text fields (the address and find fields):
//! Shift+Insert pastes, Ctrl+Insert copies, Shift+Delete cuts. They are the same edits as
//! Ctrl+V / C / X, so a field that has the keyboard takes them and none reaches the page.

use crate::{Key, Mods};

/// The Ctrl+letter that `key` with `mods` stands for, if it is one of the older keys.
pub(crate) fn clipboard_alias(key: &Key, mods: Mods) -> Option<char> {
    if mods.alt {
        return None;
    }
    match key {
        Key::Insert if mods.shift && !mods.ctrl => Some('v'),
        Key::Insert if mods.ctrl && !mods.shift => Some('c'),
        Key::Delete if mods.shift && !mods.ctrl => Some('x'),
        _ => None,
    }
}

/// The same key as the Ctrl+letter it stands for.
pub(crate) fn as_ctrl(c: char) -> (Key, Mods) {
    (Key::Char(c), Mods { ctrl: true, shift: false, alt: false })
}
