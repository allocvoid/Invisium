//! Whatever a page's script does outside input (timers and the promise jobs after them, fetch
//! and socket callbacks, worker and port messages, image `load` handlers) can change what the
//! window shows. The window draws only when told, so the host tells it when a message left
//! the shown document needing a picture it did not need before, and stays silent otherwise
//! (an idle page wakes nobody).

use crate::host::PageHost;
use crate::msg::FromPage;

/// What the window's picture of the shown page depends on, before a message is handled.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Shown {
    nav: u64,
    stale: bool,
    scroll: (f32, f32),
}

impl PageHost {
    pub(crate) fn shown_marks(&self) -> Option<Shown> {
        let lp = self.page.as_ref()?;
        Some(Shown { nav: lp.nav, stale: lp.page.needs_update(), scroll: lp.page.scroll() })
    }

    /// After a message: ask for a picture if the same document became stale or moved since it
    /// was last clean: before the message, or after handling it (`mid`: a frame made then; the
    /// workers' messages come after it). A document stale throughout was already asked for;
    /// a new one is asked for when shown.
    pub(crate) fn redraw_if_changed(&mut self, before: Option<Shown>, mid: Option<Shown>) {
        let (Some(b), Some(now)) = (before, self.shown_marks()) else { return };
        if b.nav != now.nav {
            return;
        }
        let was_clean = !b.stale || mid.is_some_and(|m| m.nav == now.nav && !m.stale);
        if (now.stale && was_clean) || now.scroll != b.scroll {
            self.out.push(FromPage::Redraw);
        }
    }
}
