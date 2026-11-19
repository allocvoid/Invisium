//! What the window does with a wheel turn or a scrolling key, from the page's last word
//! (`PageState`) alone: it never waits for a page that may be busy in a long script.

use crate::msg::PageState;
use invisium::page::ScrollKey;

/// One arrow-key step of the document.
pub(crate) const LINE: f32 = 48.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum KeyPlan {
    /// A scroll container inside the page takes it: send `ToPage::KeyScroll`.
    Page,
    /// The window glides the document by this many page pixels.
    Glide(f32),
    /// The window puts the document at this height at once (Home / End).
    Jump(f32),
    Nothing,
}

/// `view_h`: the page area's height in page pixels.
pub(crate) fn key_plan(state: &PageState, key: ScrollKey, view_h: f32) -> KeyPlan {
    if state.nav == 0 {
        return KeyPlan::Nothing;
    }
    if state.key_inner {
        return KeyPlan::Page;
    }
    match key {
        ScrollKey::Down => KeyPlan::Glide(LINE),
        ScrollKey::Up => KeyPlan::Glide(-LINE),
        ScrollKey::PageDown => KeyPlan::Glide(view_h * 0.9),
        ScrollKey::PageUp => KeyPlan::Glide(-view_h * 0.9),
        ScrollKey::Home => KeyPlan::Jump(0.0),
        ScrollKey::End => KeyPlan::Jump((state.content.1 - state.viewport.1).max(0.0)),
        ScrollKey::Left | ScrollKey::Right => KeyPlan::Nothing,
    }
}

/// True if the window may scroll the document for a wheel turn by itself, before the page
/// hears of it.
pub(crate) fn wheel_free(state: &PageState) -> bool {
    state.nav != 0 && state.wheel_free
}
