//! Editing keys for a page's text fields, and the clipboard they use.
//!
//! The window owns the system clipboard. Copy and cut happen in the page, which hands the
//! text back (`FromPage::Copy`); paste reads the clipboard here and hands the text to the
//! focused page (`ToPage::Paste`), only ever as the direct result of the user's paste key.
//!
//! The same small key language drives scripted tests: `INVIS_TEST_INPUT` steps `k <keys>`
//! and headless `--keys "<keys>"`. Keys are separated by spaces: `left right up down home
//! end bs del ins enter esc` or a letter, each with optional `ctrl+` / `shift+` in front
//! (`ctrl+shift+left`, `ctrl+c`, `shift+ins`); `t:<text>` types text (`~` is a space).

use invisium::page::{EditKey, Page};
use winit::keyboard::{Key as WKey, NamedKey};

/// What an editing key asks of the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PageEdit {
    Key { key: EditKey, ctrl: bool, shift: bool },
    Paste,
}

/// The editing a key does in a text field that has the keyboard, if any (as on Windows).
pub(crate) fn page_edit_for(key: &WKey, ctrl: bool, shift: bool, alt: bool) -> Option<PageEdit> {
    if alt {
        return None;
    }
    let k = |key: EditKey| Some(PageEdit::Key { key, ctrl, shift });
    let plain = |key: EditKey| Some(PageEdit::Key { key, ctrl: false, shift: false });
    match key {
        WKey::Named(n) => match n {
            NamedKey::ArrowLeft => k(EditKey::Left),
            NamedKey::ArrowRight => k(EditKey::Right),
            NamedKey::ArrowUp => k(EditKey::Up),
            NamedKey::ArrowDown => k(EditKey::Down),
            NamedKey::Home => k(EditKey::Home),
            NamedKey::End => k(EditKey::End),
            NamedKey::Backspace => Some(PageEdit::Key { key: EditKey::Backspace, ctrl, shift: false }),
            NamedKey::Delete if shift && !ctrl => plain(EditKey::Cut),
            NamedKey::Delete => Some(PageEdit::Key { key: EditKey::Delete, ctrl, shift: false }),
            NamedKey::Insert if ctrl && !shift => plain(EditKey::Copy),
            NamedKey::Insert if shift && !ctrl => Some(PageEdit::Paste),
            _ => None,
        },
        WKey::Character(s) if ctrl => match s.chars().next()?.to_ascii_lowercase() {
            'a' => plain(EditKey::SelectAll),
            'c' => plain(EditKey::Copy),
            'x' => plain(EditKey::Cut),
            'v' => Some(PageEdit::Paste),
            'z' if shift => plain(EditKey::Redo),
            'z' => plain(EditKey::Undo),
            'y' => plain(EditKey::Redo),
            _ => None,
        },
        _ => None,
    }
}

/// The editing keys that act on the page's selection when no text field has the keyboard:
/// Ctrl+A, Ctrl+C (Ctrl+Insert), and, while there is a selection, Shift with a movement key.
pub(crate) fn selection_edit(e: PageEdit, has_selection: bool) -> Option<PageEdit> {
    match e {
        PageEdit::Key { key: EditKey::SelectAll | EditKey::Copy, .. } => Some(e),
        PageEdit::Key { key: EditKey::Left | EditKey::Right | EditKey::Up | EditKey::Down | EditKey::Home | EditKey::End, shift: true, .. } if has_selection => Some(e),
        _ => None,
    }
}

/// Cut `text` to at most `max` bytes, at a character boundary.
pub(crate) fn cut_to(text: &mut String, max: usize) {
    if text.len() > max {
        let mut end = max;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
}

/// One step of a scripted key sequence.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum KeyStep {
    Press { key: WKey, ctrl: bool, shift: bool },
    Text(String),
}

/// Parse the key language (see the top of this file). Words it does not know are skipped.
pub(crate) fn parse_keys(spec: &str) -> Vec<KeyStep> {
    let mut out = Vec::new();
    for word in spec.split_whitespace() {
        if let Some(t) = word.strip_prefix("t:") {
            out.push(KeyStep::Text(t.replace('~', " ")));
            continue;
        }
        let (mut ctrl, mut shift) = (false, false);
        let mut rest = word;
        loop {
            let lower = rest.to_ascii_lowercase();
            if lower.starts_with("ctrl+") && rest.len() > 5 {
                ctrl = true;
                rest = &rest[5..];
            } else if lower.starts_with("shift+") && rest.len() > 6 {
                shift = true;
                rest = &rest[6..];
            } else {
                break;
            }
        }
        let named = match rest.to_ascii_lowercase().as_str() {
            "left" => Some(NamedKey::ArrowLeft),
            "right" => Some(NamedKey::ArrowRight),
            "up" => Some(NamedKey::ArrowUp),
            "down" => Some(NamedKey::ArrowDown),
            "home" => Some(NamedKey::Home),
            "end" => Some(NamedKey::End),
            "bs" | "backspace" => Some(NamedKey::Backspace),
            "del" | "delete" => Some(NamedKey::Delete),
            "ins" | "insert" => Some(NamedKey::Insert),
            "enter" => Some(NamedKey::Enter),
            "esc" | "escape" => Some(NamedKey::Escape),
            // the context menu (`context_menu.rs`): the menu key, and F10 (with `shift+`)
            "menu" => Some(NamedKey::ContextMenu),
            "f10" => Some(NamedKey::F10),
            _ => None,
        };
        let key = match named {
            Some(n) => WKey::Named(n),
            None if rest.chars().count() == 1 => WKey::Character(rest.to_ascii_lowercase().into()),
            None => continue,
        };
        out.push(KeyStep::Press { key, ctrl, shift });
    }
    out
}

/// Play scripted keys straight into a page (headless `--keys`), with `clip` as the clipboard;
/// `settle` runs after every step (timers, frames, layout).
pub(crate) fn play_on_page(page: &mut Page, spec: &str, clip: &mut Option<String>, settle: &mut dyn FnMut(&mut Page)) {
    for step in parse_keys(spec) {
        match step {
            KeyStep::Text(t) => {
                page.text_input(&t);
            }
            KeyStep::Press { key: WKey::Named(NamedKey::Enter), .. } => {
                page.enter();
            }
            KeyStep::Press { key: WKey::Named(NamedKey::Escape), .. } => {
                if page.has_text_focus() {
                    page.blur();
                } else {
                    page.clear_selection();
                }
            }
            KeyStep::Press { key, ctrl, shift } => match page_edit_for(&key, ctrl, shift, false) {
                Some(PageEdit::Key { key, ctrl, shift }) => {
                    page.set_modifiers(ctrl, shift, false);
                    page.edit_key(key, ctrl, shift);
                    page.set_modifiers(false, false, false);
                    if let Some(t) = page.take_copied() {
                        *clip = Some(t);
                    }
                }
                Some(PageEdit::Paste) => {
                    if let Some(t) = clip.clone() {
                        page.paste(&t);
                    }
                }
                None => {}
            },
        }
        settle(page);
    }
}

/// The window's clipboard: the system's, or, while scripted test input plays
/// (`INVIS_TEST_INPUT`), one in memory, so tests never touch the user's real clipboard.
pub(crate) struct Clip {
    system: Option<arboard::Clipboard>,
    memory: Option<String>,
    in_memory: bool,
}

impl Clip {
    pub(crate) fn for_window() -> Clip {
        if std::env::var_os("INVIS_TEST_INPUT").is_some() {
            return Clip::memory();
        }
        Clip { system: arboard::Clipboard::new().ok(), memory: None, in_memory: false }
    }

    pub(crate) fn memory() -> Clip {
        Clip { system: None, memory: None, in_memory: true }
    }
}

impl invis_chrome::Clipboard for Clip {
    fn get(&mut self) -> Option<String> {
        if self.in_memory {
            return self.memory.clone();
        }
        self.system.as_mut()?.get_text().ok()
    }
    fn set(&mut self, text: &str) {
        if self.in_memory {
            self.memory = Some(text.to_string());
        } else if let Some(c) = self.system.as_mut() {
            let _ = c.set_text(text.to_string());
        }
    }
}
