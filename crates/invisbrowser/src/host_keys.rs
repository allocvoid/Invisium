//! Keys on the page thread. The window sends `ToPage::KeyDown` before what the key does
//! (typing, an editing key, a scrolling key) and `ToPage::KeyUp` with the release; messages
//! arrive in order, so the page's answer to `keydown` / `keypress` can stop the action that
//! follows without the window waiting for it: the host remembers it (`key_gate`) until then.

use crate::host::PageHost;
use crate::msg::FromPage;
use invisium::page::KeyIn;

/// The longest text one key types (an input method may commit a few characters at once).
const MAX_KEY_TEXT: usize = 64;

impl PageHost {
    pub(crate) fn key_down(&mut self, key: KeyIn, text: Option<String>, now: f64) {
        self.key_gate = None;
        let (c, s, a) = self.mods;
        let Some(lp) = self.page.as_mut() else { return };
        lp.page.set_modifiers(c, s, a);
        let text = text.map(|t| t.chars().take(MAX_KEY_TEXT).collect::<String>());
        let (ok, action) = lp.page.key_down(&key, text.as_deref());
        self.key_gate = Some(ok);
        self.user_action(action);
        if !ok {
            // what the listener changed is all the key did
            self.out.push(FromPage::Redraw);
        }
        self.run_scripts(now, true, true);
    }

    pub(crate) fn key_up(&mut self, key: KeyIn, now: f64) {
        self.key_gate = None;
        let (c, s, a) = self.mods;
        let Some(lp) = self.page.as_mut() else { return };
        lp.page.set_modifiers(c, s, a);
        let action = lp.page.key_up(&key);
        self.user_action(action);
        self.run_scripts(now, true, true);
    }

    /// What a key does may happen: the page did not cancel its `keydown` (or no key event came
    /// before it). Answers once per key.
    pub(crate) fn key_allowed(&mut self) -> bool {
        self.key_gate.take().unwrap_or(true)
    }
}
