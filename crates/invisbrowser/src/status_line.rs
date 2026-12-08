//! What the window shows over the page about where the pointer is, which belongs to the tab in
//! front:
//!
//! - the status line: a hovered address and a notice ("toast") are taken down when another tab
//!   comes to the front or the front tab shows a new document (the page says nothing about the
//!   pointer until it moves again), and a notice when its time is up even if nothing else
//!   happens (the loop wakes for it);
//! - the tooltip of a page's `title` (`Page::title_at`): shown by the window itself (there is
//!   no system tooltip) once the pointer has rested on the same title for `TOOLTIP_DELAY`,
//!   inside the page area only (`invis_chrome` `chrome/tooltip.rs`), gone on a press, a key,
//!   the wheel, another title, the pointer leaving the page, or an open menu.

use super::App;
use crate::app::Browser;
use std::time::{Duration, Instant};

/// How long the pointer rests on a title before its tooltip shows.
pub const TOOLTIP_DELAY: Duration = Duration::from_millis(600);

impl Browser {
    /// Another tab came to the front, or the front tab shows a new document.
    pub(crate) fn front_changed(&mut self) {
        if self.status.is_some() || self.notice.is_some() || self.tooltip.is_some() {
            self.changed = true;
        }
        self.status = None;
        self.notice = None;
        self.hover = None;
        self.tooltip = None;
    }

    /// The visible page said which `title` is under the pointer after a move.
    pub(crate) fn tooltip_news(&mut self, active: bool, text: Option<String>) {
        if !active {
            return;
        }
        let text = text.map(|t| t.chars().take(invis_chrome::MAX_TOOLTIP_CHARS).collect::<String>());
        match (text, &self.tooltip) {
            (Some(t), Some((now, ..))) if *now == t => {}
            (Some(t), _) => {
                self.tooltip = Some((t, Instant::now(), false));
                self.redraw = true;
            }
            (None, Some(_)) => {
                self.tooltip = None;
                self.redraw = true;
            }
            (None, None) => {}
        }
    }
}

impl App {
    /// When the window has to look again at the status line or the tooltip; does what is due
    /// now (a notice whose time is up goes, a tooltip whose delay is over shows).
    pub(super) fn status_due(&mut self) -> Option<Instant> {
        let notice = self.notice_due();
        let tooltip = self.tooltip_due();
        notice.into_iter().chain(tooltip).min()
    }

    fn notice_due(&mut self) -> Option<Instant> {
        let until = self.browser.notice.as_ref().and_then(|n| n.1)?;
        if Instant::now() < until {
            return Some(until);
        }
        self.browser.notice = None;
        self.sync();
        None
    }

    fn tooltip_due(&mut self) -> Option<Instant> {
        let (cx, cy) = self.cursor;
        let wanted = self.browser.tooltip.clone().filter(|_| self.page_rect.contains(cx, cy) && !self.chrome.menu_is_open());
        let Some((text, since, handed)) = wanted else {
            self.hide_tooltip();
            return None;
        };
        // the chrome is handed each title once: what it then shows (cleaned again, or nothing
        // where there is no room) is never compared with the page's text, so a resting pointer
        // asks for no further pictures
        if handed {
            return None;
        }
        let due = since + TOOLTIP_DELAY;
        if Instant::now() < due {
            // (the tooltip of the title before goes at once)
            if self.chrome.tooltip().is_some() {
                self.chrome.hide_tooltip();
                self.redraw_soon();
            }
            return Some(due);
        }
        if let Some(t) = self.browser.tooltip.as_mut() {
            t.2 = true;
        }
        let fonts = self.browser.fonts.clone();
        if self.chrome.show_tooltip(&text, cx, cy, self.page_rect, &mut *fonts.borrow_mut()) {
            self.redraw_soon();
        }
        None
    }

    /// A press, a key or the wheel: the tooltip goes until the pointer rests on a title again.
    pub(super) fn hide_tooltip(&mut self) {
        self.browser.tooltip = None;
        if self.chrome.tooltip().is_some() {
            self.chrome.hide_tooltip();
            self.redraw_soon();
        }
    }
}

// (tests: `context_menu_window_tests.rs`, which builds a window-less `App`)
