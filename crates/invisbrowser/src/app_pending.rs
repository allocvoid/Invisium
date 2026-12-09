//! A navigation under way, and the way back when it ends without a document.
//!
//! When a tab starts a navigation with none under way, it keeps a copy of everything the
//! navigation may change: the whole history (entries, marks, `left` flags), the position in
//! it, the tab's navigation number, the address shown, the title and the blocked count
//! (`Snap`). Navigations started while one is under way (a second Back, a typed address) keep
//! that copy. The copy goes only when the host says the new document is SHOWN
//! (`FromPage::Committed`); any end that leaves the old document on screen puts the copy back
//! whole (`hand_back`): a download, Stop before or after the document was handed to the host
//! (the host answers `FromPage::Dropped`), a navigation refused before it started.
//!
//! While a navigation is under way, the document still shown changes no history: its
//! same-document entries and `history.go` are refused (`app_history.rs` hears only the tab's
//! navigation), and a page navigation it starts on a user's click first ends the one under
//! way (`hand_back`), so it is judged against the history as it was.

use crate::app::Browser;
use crate::tab_history::TabHistory;

/// What a navigation may change in a tab.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Snap {
    pub history: TabHistory,
    pub pos: usize,
    pub nav: u64,
    pub url: String,
    pub shown_url: String,
    pub title: String,
    pub blocked: u32,
}

#[derive(Default)]
pub(crate) struct Pending {
    /// The tab as it was before the first navigation under way started (what is shown).
    base: Option<Snap>,
    /// Documents handed to the host and not shown yet: the tab as it was right after each
    /// was handed over (the oldest first; a few at most). Kept past a hand-back: the host may
    /// have shown one before it heard it should not.
    installed: Vec<(u64, Snap)>,
    /// Stop was pressed after this navigation's document went to the host: its answer
    /// (`Dropped` / `Committed`) decides.
    stop_wait: Option<u64>,
    /// When the latest navigation under way started: only a click in the shown document
    /// after it may end it (`may_restart`).
    since: Option<std::time::Instant>,
    /// The latest navigation, and who asked for it (`nav_by.rs`): its document makes the
    /// entry it is put in that asker's (`Browser::install_doc`).
    pub(crate) asked: Option<(u64, Option<crate::nav_by::NavBy>)>,
    /// The latest navigation was asked by page content: until it commits, the address shown
    /// stays that of the document still on screen (`Tab::address`).
    pub(crate) by_page: bool,
}

const MAX_INSTALLED: usize = 4;

impl Pending {
    pub(crate) fn under_way(&self) -> bool {
        self.base.is_some()
    }

    /// The tab as it was before the navigation under way.
    pub(crate) fn base(&self) -> Option<&Snap> {
        self.base.as_ref()
    }
}

impl Browser {
    fn snap(&self, idx: usize) -> Snap {
        let t = &self.tabs[idx];
        Snap { history: t.history.clone(), pos: t.pos, nav: t.nav, url: t.url.clone(), shown_url: t.shown_url.clone(), title: t.title.clone(), blocked: t.blocked }
    }

    fn restore(&mut self, idx: usize, s: Snap) {
        let t = &mut self.tabs[idx];
        t.history = s.history;
        t.pos = s.pos;
        t.nav = s.nav;
        t.url = s.url;
        t.shown_url = s.shown_url;
        t.title = s.title;
        t.blocked = s.blocked;
    }

    /// A navigation starts in tab `idx` (before it changes anything): the copy to go back to,
    /// unless one is under way already.
    pub(crate) fn nav_begins(&mut self, idx: usize) {
        if self.tabs[idx].pending.base.is_none() {
            let s = self.snap(idx);
            self.tabs[idx].pending.base = Some(s);
        }
        self.tabs[idx].pending.stop_wait = None;
        self.tabs[idx].pending.since = Some(std::time::Instant::now());
    }

    /// Document `nav`, still shown while a navigation is under way, may end that one (a page
    /// navigation or `history.go` it asks for, `app_history.rs`): only after a click or key
    /// press of the user in it since that navigation started.
    pub(crate) fn may_restart(&self, idx: usize, nav: u64) -> bool {
        let t = &self.tabs[idx];
        nav != 0 && nav != t.nav && nav == t.state.nav && t.pending.since.is_some_and(|s| t.same_doc.clicked_after(nav, s))
    }

    /// Stop was pressed while document `nav` was with the host: it asks for nothing now.
    pub(crate) fn stopped_doc(&self, idx: usize, nav: u64) -> bool {
        self.tabs[idx].pending.stop_wait == Some(nav)
    }

    /// The tab's pages end (`put_to_sleep`): what they held goes, so does the navigation
    /// under way with a document there; one still being fetched goes on.
    pub(crate) fn nav_asleep(&mut self, idx: usize) {
        if self.tabs[idx].pending.under_way() && !self.tabs[idx].doc_pending {
            self.hand_back(idx);
        }
        self.tabs[idx].pending.installed.clear();
    }

    /// Document `nav` is shown: the visit counts for the history library (only now: one
    /// stopped or handed back was never seen).
    fn visited(&mut self, idx: usize, nav: u64) {
        let t = &self.tabs[idx];
        let Some(url) = t.asker(nav).map(str::to_string) else { return };
        let tab_id = t.id;
        if url == "invis://internal" {
            // (an internal or error page in between: the next web page counts again)
            self.library.tab_closed(tab_id);
        } else {
            self.library.committed(tab_id, &url, "");
        }
    }

    /// Document `nav` was handed to the host (`install`).
    pub(crate) fn nav_installed(&mut self, idx: usize, nav: u64) {
        if self.tabs[idx].pending.base.is_none() {
            return;
        }
        let mut s = self.snap(idx);
        s.nav = nav;
        s.shown_url = s.url.clone();
        let p = &mut self.tabs[idx].pending;
        if p.installed.len() >= MAX_INSTALLED {
            p.installed.remove(0);
        }
        p.installed.push((nav, s));
    }

    /// Document `nav`, handed to the host and not shown yet, changed its own entry (`same_doc`,
    /// `traverse_same_doc`): what showing it means changes with it.
    pub(crate) fn nav_wrote(&mut self, idx: usize, nav: u64) {
        if self.tabs[idx].pending.installed.iter().any(|d| d.0 == nav) {
            let mut s = self.snap(idx);
            s.nav = nav;
            s.shown_url = s.url.clone();
            if let Some(d) = self.tabs[idx].pending.installed.iter_mut().find(|d| d.0 == nav) {
                d.1 = s;
            }
        }
    }

    /// The host shows document `nav` now (`FromPage::Committed`).
    pub(crate) fn nav_committed(&mut self, idx: usize, nav: u64) {
        let t = &mut self.tabs[idx];
        if nav == t.nav {
            t.pending = Pending::default();
            self.visited(idx, nav);
            return;
        }
        // an earlier document the host showed before it heard of what came after (a newer
        // navigation, Stop): it is what is shown now
        let known = t.asker(nav).is_some();
        let p = &mut t.pending;
        let Some(i) = p.installed.iter().position(|d| d.0 == nav) else {
            // (one not known any more, newer than the one the tab had shown: the tab shows
            // its address over it, in the entry the tab was at; who asked for it is not known
            // any more either, and is not taken to be the user)
            if nav > t.state.nav && known {
                let shown = t.shown_url.clone();
                let by = Some(crate::nav_by::NavBy::unknown());
                let s = match p.base.as_mut() {
                    Some(s) => s,
                    None => {
                        t.nav = nav;
                        t.url = shown.clone();
                        let pos = t.pos;
                        if let Some(h) = t.history.get_mut(pos) {
                            *h = shown;
                        }
                        t.history.set_by(pos, by);
                        t.history.fresh(pos);
                        self.visited(idx, nav);
                        self.changed = true;
                        return;
                    }
                };
                s.nav = nav;
                s.url = shown.clone();
                s.shown_url = shown.clone();
                s.title.clone_from(&t.title);
                if let Some(h) = s.history.get_mut(s.pos) {
                    *h = shown;
                }
                s.history.set_by(s.pos, by);
                s.history.fresh(s.pos);
                self.visited(idx, nav);
            }
            return;
        };
        let (_, mut s) = p.installed.remove(i);
        p.installed.drain(..i);
        s.title.clone_from(&t.title);
        s.shown_url.clone_from(&t.shown_url);
        self.visited(idx, nav);
        let p = &mut self.tabs[idx].pending;
        if p.base.is_some() {
            // a navigation is still under way: going back now means going back to it
            p.base = Some(s);
        } else {
            // none: the tab is that document's
            p.installed.clear();
            self.restore(idx, s);
            self.changed = true;
        }
    }

    /// The host dropped document `nav` before showing it (`FromPage::Dropped`).
    pub(crate) fn nav_dropped(&mut self, idx: usize, nav: u64) {
        let t = &mut self.tabs[idx];
        t.pending.installed.retain(|d| d.0 != nav);
        if nav == t.nav && t.pending.stop_wait == Some(nav) {
            self.hand_back(idx);
        }
    }

    /// Stop in tab `idx`, before `cancel_loads`: true if the copy is put back now; otherwise,
    /// if the document is with the host, its answer decides (`nav_dropped`).
    pub(crate) fn nav_stopped(&mut self, idx: usize) -> bool {
        let t = &mut self.tabs[idx];
        if t.doc_pending {
            return true;
        }
        let nav = t.nav;
        if t.pending.installed.iter().any(|d| d.0 == nav) {
            t.pending.stop_wait = Some(nav);
        }
        false
    }

    /// The navigation under way in tab `idx` ended with the old document still shown: the tab
    /// is as it was before the first navigation under way started.
    pub(crate) fn hand_back(&mut self, idx: usize) {
        // the host holds this navigation's document: it must not show it now
        let nav = self.tabs[idx].nav;
        if self.tabs[idx].pending.installed.iter().any(|d| d.0 == nav) {
            self.to_page(idx, crate::msg::ToPage::CancelLoads);
        }
        let mut p = std::mem::take(&mut self.tabs[idx].pending);
        self.tabs[idx].pending.installed = std::mem::take(&mut p.installed);
        let t = &mut self.tabs[idx];
        t.doc_pending = false;
        t.nav_pushed = false;
        if let Some(h) = t.doc_handle.take() {
            h.cancel();
        }
        match p.base {
            Some(s) => self.restore(idx, s),
            None => {
                // (nothing known of the start: the shown document's address at least)
                if t.state.nav != 0 {
                    t.nav = t.state.nav;
                    t.url = t.shown_url.clone();
                }
            }
        }
        self.changed = true;
    }
}
