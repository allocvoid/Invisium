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
    /// The window glides the document sideways by this many page pixels.
    GlideX(f32),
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
        ScrollKey::Left | ScrollKey::Right if !state.doc_x || state.content.0 <= state.viewport.0 + 1.0 => KeyPlan::Nothing,
        ScrollKey::Left => KeyPlan::GlideX(-LINE),
        ScrollKey::Right => KeyPlan::GlideX(LINE),
    }
}

/// True if the window may scroll the document for a wheel turn by itself, before the page
/// hears of it.
pub(crate) fn wheel_free(state: &PageState) -> bool {
    state.nav != 0 && state.wheel_free
}

impl crate::host::PageHost {
    /// `ToPage::WheelXY`: listeners only (`seen`), or the page's frames and scroll containers
    /// take what they can and the rest goes back to the window.
    pub(crate) fn wheel_xy(&mut self, x: f32, y: f32, dx: f32, dy: f32, seen: bool, now: f64) {
        let Some(lp) = self.page.as_mut() else { return };
        if seen {
            lp.page.wheel_event_xy(x, y, dx, dy, false);
            self.run_scripts(now, true, true);
            return;
        }
        let left = lp.page.wheel_at(x, y, dx, dy);
        if left != (dx, dy) {
            self.out.push(crate::msg::FromPage::Redraw);
        }
        self.leftover(left.0, left.1);
    }

    /// What the page left of a wheel turn or a key, for the window to glide the document.
    pub(crate) fn leftover(&mut self, dx: f32, dy: f32) {
        use crate::msg::FromPage;
        if dy != 0.0 {
            self.out.push(FromPage::WheelLeft { dy });
        }
        if dx != 0.0 {
            self.out.push(FromPage::WheelLeftX { dx });
        }
    }
}
