//! Same-document entries in a tab's history (`page_history.rs` is the document's side). A
//! fragment link or `pushState` adds an entry, `replaceState` changes the current one; Back /
//! Forward between two entries of the document that is shown moves it there without a load
//! (`ToPage::Traverse`). The address bar follows.
//!
//! What a page says is checked here again: only the document the tab shows (with no other
//! navigation under way), an address parsed again here whose origin its own document may have
//! (`may_rewrite` against the address the browser loaded it from, on the parsed form), never
//! `invis:`; what is shown is the parsed form with bidi formatting and control characters
//! taken out.
//!
//! Who added an entry matters. A click on the page (press and release), a pick in a list, or
//! a key press that is not a modifier alone and not an auto-repeat gives the document that got
//! it one credit, for `CREDIT_FOR`; the first new entry that document makes within that time
//! is the user's and uses it up. Entries a page adds without one are skipped by Back and
//! Forward (the toolbar and the keys; `history.go` still reaches them), so Back leaves the page
//! within one press per real user action. A document adds at most `MAX_UNPROMPTED` such
//! entries and a tab holds at most `MAX_SAME_DOC` same-document entries; past that, pushes only
//! change the current entry. The marks live in the history entries (`tab_history.rs`).
//!
//! Script traversals (`history.go`, `back()`, `forward()`) are the page's, not the user's:
//! without a click or key press in that document since the user's own last Back / Forward
//! (and within `CREDIT_FOR`), one that goes forward, or back within `UNDO_FOR` after the user
//! went forward, is ignored, and at most `MAX_SCRIPT_MOVES` happen per `SCRIPT_MOVES_FOR`.
//!
//! A page that sends the tab to another document (`location`, a form, `reload()`):
//! `location.replace`, `reload()`, the same address again, and anything started before the
//! document's `load` event was over replace its entry (`Page::take_nav_replace`); after that,
//! with the document's credit it adds an entry as usual, without one it adds an entry and the
//! entry it leaves is passed over by Back / Forward (`TabHistory::set_left`). A user's credit
//! overrides "still loading" (a click during the load adds an entry as usual), never an explicit
//! replace. A navigation that leaves the shown document in place puts the tab back as it was
//! (`app_pending.rs`).

use crate::app::{Browser, MAX_ADDRESS};
use crate::msg::{Pointer, ToPage};
use crate::tab_history::DocMark;
use invisium::page::{may_rewrite, SameDocNav};
use invisium_net::Url;
use std::time::{Duration, Instant};

/// Entries a document may add without a user action.
pub(crate) const MAX_UNPROMPTED: u32 = 50;
/// Same-document entries one tab keeps.
pub(crate) const MAX_SAME_DOC: usize = 200;
/// How long a click or key press counts for the document that got it.
pub(crate) const CREDIT_FOR: Duration = Duration::from_secs(1);
/// After the user's own Back / Forward, a script may not move the other way for this long
/// (without a new click or key press in its document).
pub(crate) const UNDO_FOR: Duration = Duration::from_secs(10);
/// Script traversals without a click or key press: at most this many per `SCRIPT_MOVES_FOR`.
pub(crate) const MAX_SCRIPT_MOVES: u32 = 3;
pub(crate) const SCRIPT_MOVES_FOR: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(crate) struct SameDocLog {
    /// The document that added entries without a user action, and how many.
    unprompted: (u64, u32),
    /// The last click or key press: the document (`state.nav`) that got it, and when. `credit`
    /// is the same until the document's next new entry uses it up.
    activation: Option<(u64, Instant)>,
    credit: Option<(u64, Instant)>,
    /// The last Back / Forward within a document sent to it: its document and number. What
    /// the document said before it moved there is stale.
    traversal: (u64, u64),
    /// The user's own last Back / Forward: when, and which way (-1 / 1).
    user_move: Option<(Instant, i32)>,
    /// Script traversals without the user: when the count began, and how many.
    script_moves: Option<(Instant, u32)>,
    /// A press gave the credit: its release gives none.
    pressed: bool,
    /// The document whose next navigation replaces its entry, and whether it asked for that
    /// (`FromPage::NavReplace`).
    pub(crate) replace_next: Option<(u64, bool)>,
    /// How the page navigation being started treats the history (`page_navigation`).
    pub(crate) page_nav: Option<PageNav>,
    /// That page navigation ends the one under way first (`Browser::may_restart`).
    pub(crate) restart: bool,
    /// What a document said of the navigation it asks for next (`FromPage::AskFacts`): the
    /// document, and its word.
    pub(crate) ask_facts: Option<(u64, crate::nav_by::AskFacts)>,
}

/// What a page navigation does to the tab's history.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PageNav {
    Replace,
    Push,
    /// Adds an entry; the one left is passed over by Back / Forward.
    PushLeaving,
}

impl SameDocLog {
    /// A click or key press in document `nav` since the user's own last Back / Forward and
    /// within `CREDIT_FOR`.
    fn activated(&self, nav: u64) -> bool {
        self.activation.is_some_and(|(n, t)| n == nav && t.elapsed() < CREDIT_FOR && self.user_move.map_or(true, |(m, _)| t > m))
    }

    /// A click or key press in document `nav` after `since`, still counting.
    pub(crate) fn clicked_after(&self, nav: u64, since: Instant) -> bool {
        self.activated(nav) && self.activation.is_some_and(|(_, t)| t > since)
    }

    /// Document `nav` said its next navigation replaces its entry: `Some(explicit)`.
    pub(crate) fn take_replace(&mut self, nav: u64) -> Option<bool> {
        self.replace_next.take().filter(|r| r.0 == nav).map(|r| r.1)
    }

    fn take_credit(&mut self, nav: u64) -> bool {
        self.credit.take().is_some_and(|(n, t)| n == nav && t.elapsed() < CREDIT_FOR)
    }

    #[cfg(test)]
    pub(crate) fn age_for_test(&mut self, d: Duration) {
        for c in [&mut self.activation, &mut self.credit].into_iter().flatten() {
            c.1 = c.1.checked_sub(d).unwrap_or(c.1);
        }
    }
}

/// What earns a credit: a press or release of a button on the page (one credit for the pair),
/// a pick in a list, a key press that is not a modifier alone, Escape or an auto-repeat. (The
/// page side uses the same rule for what it reports as the user's: `host.rs`.) Focus news and
/// other input never do.
pub(crate) fn is_activation(msg: &ToPage) -> bool {
    match msg {
        ToPage::Pointer(Pointer::Down { .. } | Pointer::Up { .. }) => true,
        ToPage::KeyDown { key, .. } => !is_modifier(&key.key) && !key.repeat && key.key != "Escape",
        ToPage::DropdownPick { index: Some(_), .. } => true,
        _ => false,
    }
}

/// A key that is only a modifier (or no real key): its press is no user gesture.
pub(crate) fn is_modifier(key: &str) -> bool {
    matches!(key, "Shift" | "Control" | "Alt" | "AltGraph" | "Meta" | "CapsLock" | "NumLock" | "ScrollLock" | "Fn" | "FnLock" | "Hyper" | "Super" | "Symbol" | "Dead" | "Unidentified" | "")
}

/// An address as the address bar may show it: no bidi formatting or control characters.
pub(crate) fn shown_form(url: &str) -> String {
    let bidi = |c: char| matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    url.chars().filter(|&c| !c.is_control() && !bidi(c)).collect()
}

impl Browser {
    /// A message to the tab's page: what `is_activation` says earns the shown document one
    /// credit.
    pub(crate) fn history_credit(&mut self, idx: usize, msg: &ToPage) {
        if is_activation(msg) {
            let t = &mut self.tabs[idx];
            let now = Some((t.state.nav, Instant::now()));
            let d = &mut t.same_doc;
            d.activation = now;
            // a press and its release are one credit
            let release = matches!(msg, ToPage::Pointer(Pointer::Up { .. }));
            if !(release && std::mem::take(&mut d.pressed)) {
                d.credit = now;
            }
            d.pressed = matches!(msg, ToPage::Pointer(Pointer::Down { .. }));
        }
    }

    /// The user went Back (-1) or Forward (1) in tab `idx` (`app_nav.rs`).
    pub(crate) fn user_moved(&mut self, idx: usize, dir: i32) {
        let d = &mut self.tabs[idx].same_doc;
        d.user_move = Some((Instant::now(), dir));
        d.credit = None;
    }

    /// Document `nav` of tab `idx` changed its address without a load. `user`: the page
    /// says it was input it heard; `traversal`: the last Back / Forward it had heard of.
    pub(crate) fn same_doc(&mut self, idx: usize, nav: u64, n: SameDocNav, user: bool, traversal: u64) {
        let tab = &mut self.tabs[idx];
        // only the document of the tab's navigation (as for its other actions, `app_news.rs`)
        if nav == 0 || nav != tab.nav || tab.history.is_empty() || n.url.len() > MAX_ADDRESS {
            return;
        }
        // said before it heard of the last move: the move decides the entry
        if tab.same_doc.traversal.0 == nav && traversal < tab.same_doc.traversal.1 {
            return;
        }
        let Some(home) = tab.asker(nav) else { return };
        let Ok(parsed) = Url::parse(&n.url) else { return };
        let url = parsed.as_str().to_string();
        if url.len() > MAX_ADDRESS || !may_rewrite(home, &url) {
            return;
        }
        let len = tab.history.len();
        let pos = tab.pos.min(len - 1);
        let mut replace = n.replace;
        let user = !replace && user && tab.same_doc.take_credit(nav);
        if !replace && !user {
            let u = &mut tab.same_doc.unprompted;
            if u.0 != nav {
                *u = (nav, 0);
            }
            if u.1 >= MAX_UNPROMPTED {
                replace = true;
            } else {
                u.1 += 1;
            }
        }
        if !replace && tab.history.marked() >= MAX_SAME_DOC {
            replace = true;
        }
        let here = tab.history.mark(pos).filter(|t| t.nav == nav);
        if replace {
            if let Some(h) = tab.history.get_mut(pos) {
                *h = url.clone();
            }
            tab.history.set_mark(pos, Some(DocMark { nav, sid: n.sid, skip: here.is_some_and(|t| t.skip) }));
        } else {
            tab.history.set_mark(pos, Some(here.unwrap_or(DocMark { nav, sid: n.from, skip: false })));
            tab.history.truncate(pos + 1);
            tab.history.push_marked(url.clone(), DocMark { nav, sid: n.sid, skip: !user });
            tab.pos = pos + 1;
            tab.history.cap(&mut tab.pos);
        }
        let shown = shown_form(&url);
        tab.url = shown.clone();
        tab.shown_url = shown;
        self.changed = true;
        self.nav_wrote(idx, nav);
    }

    fn skipped(&self, idx: usize, i: usize) -> bool {
        self.tabs[idx].history.skipped(i)
    }

    /// Where Back goes from tab `idx`. Entries a page added by itself belong to the entry the
    /// user last reached before them: Back goes to the one before that.
    pub(crate) fn back_target(&self, idx: usize) -> Option<usize> {
        let t = &self.tabs[idx];
        let pos = t.pos.min(t.history.len().saturating_sub(1));
        let base = (0..=pos).rev().find(|&i| !self.skipped(idx, i)).unwrap_or(0);
        (0..base).rev().find(|&i| !self.skipped(idx, i))
    }

    /// Where Forward goes: the nearest later entry a page did not add by itself.
    pub(crate) fn forward_target(&self, idx: usize) -> Option<usize> {
        let t = &self.tabs[idx];
        (t.pos + 1..t.history.len()).find(|&i| !self.skipped(idx, i))
    }

    /// Back / Forward (or `history.go`) to history entry `to` of tab `idx` within the document
    /// it shows: true if the document was told to move there (no load needed). Both entries
    /// must be marked as that document's (checked here, before anything is shown).
    pub(crate) fn traverse_same_doc(&mut self, idx: usize, to: usize) -> bool {
        let tab = &mut self.tabs[idx];
        let shown = tab.state.nav;
        if shown == 0 || shown != tab.nav || tab.doc_pending || to >= tab.history.len() {
            return false;
        }
        let (Some(a), Some(b)) = (tab.history.mark(tab.pos), tab.history.mark(to)) else { return false };
        if a.nav != shown || b.nav != shown {
            return false;
        }
        let url = tab.history[to].clone();
        tab.pos = to;
        tab.url = shown_form(&url);
        tab.shown_url = tab.url.clone();
        let seq = if tab.same_doc.traversal.0 == shown { tab.same_doc.traversal.1 + 1 } else { 1 };
        tab.same_doc.traversal = (shown, seq);
        // a move is a navigation: what was clicked before it earns nothing after it
        tab.same_doc.credit = None;
        self.changed = true;
        self.to_page(idx, ToPage::Traverse { nav: shown, sid: b.sid, url, seq });
        true
    }

    /// `history.go(delta)` from document `nav` (also `back()` / `forward()`): ignored unless
    /// it is the tab's document, outside the list, to an internal page's entry, or when the
    /// rules for traversals without the user say so (see the top of this file).
    pub(crate) fn history_go(&mut self, idx: usize, nav: u64, delta: i32) {
        // the document still shown, on a user's click after another navigation started: that
        // one ends first if the move will be made, judged against the history as it was
        if delta != 0 && self.may_restart(idx, nav) {
            let fits = self.tabs[idx].pending.base().is_some_and(|b| {
                let to = b.pos as i64 + delta as i64;
                (0..b.history.len() as i64).contains(&to) && {
                    let u = &b.history[to as usize];
                    !u.to_ascii_lowercase().starts_with("invis:") && !crate::loader::is_object_address(u)
                }
            });
            if fits {
                self.hand_back(idx);
            }
        }
        let t = &self.tabs[idx];
        if delta == 0 || nav == 0 || nav != t.nav || nav != t.state.nav || t.doc_pending {
            return;
        }
        let to = t.pos as i64 + delta as i64;
        if to < 0 || to >= t.history.len() as i64 {
            return;
        }
        let to = to as usize;
        if t.history[to].to_ascii_lowercase().starts_with("invis:") {
            return;
        }
        let d = &t.same_doc;
        let script = !d.activated(nav);
        if script {
            let undoes = d.user_move.is_some_and(|(at, dir)| at.elapsed() < UNDO_FOR && dir == -delta.signum());
            if delta > 0 || undoes {
                return;
            }
            let d = &mut self.tabs[idx].same_doc;
            let (since, n) = d.script_moves.filter(|(at, _)| at.elapsed() < SCRIPT_MOVES_FOR).unwrap_or((Instant::now(), 0));
            if n >= MAX_SCRIPT_MOVES {
                return;
            }
            d.script_moves = Some((since, n + 1));
        }
        if self.traverse_same_doc(idx, to) {
            return;
        }
        // a move no user asked for loads an entry the user asked for as the document that
        // moved (the page may have rewritten its address: `replaceState`)
        let asker = script.then(|| {
            let t = &self.tabs[idx];
            let d = t.docs.iter().rev().find(|d| d.0 == nav);
            let from = d.map_or(t.url.as_str(), |d| d.1.as_str());
            crate::nav_by::NavBy::document(from, d.is_some_and(|d| d.2), None, Some((t.id, nav)))
        });
        self.go_to_entry_as(idx, to, asker);
    }

    /// Load history entry `to` of tab `idx` (Back / Forward / `history.go` to another
    /// document).
    pub(crate) fn go_to_entry(&mut self, idx: usize, to: usize) {
        self.go_to_entry_as(idx, to, None);
    }

    /// `go_to_entry`; an entry the user asked for is loaded as `asker` if one is given (a
    /// script's move).
    fn go_to_entry_as(&mut self, idx: usize, to: usize, asker: Option<crate::nav_by::NavBy>) {
        self.nav_begins(idx);
        let nav = self.tabs[idx].nav;
        let url = self.tabs[idx].history[to].clone();
        // (as whoever asked for that entry: `nav_by.rs`)
        let by = self.tabs[idx].history.by(to).cloned().or(asker);
        self.tabs[idx].pos = to;
        self.navigate_by(idx, &url, false, None, by);
        self.unless_started(idx, nav);
    }

    /// A navigation was refused before it started (`navigate_by`): what was moved for it goes
    /// back (`app_pending.rs`).
    fn unless_started(&mut self, idx: usize, nav_before: u64) {
        if self.tabs[idx].nav == nav_before {
            self.hand_back(idx);
        }
    }

    /// What a navigation document `nav` of tab `idx` asks for does to the history (see the top
    /// of this file): noted for `page_navigation`. `replace`: the page says it replaces
    /// (`Some(true)`: asked for; `Some(false)`: only because it was still loading).
    /// False: it is not to be made at all.
    pub(crate) fn page_nav_ask(&mut self, idx: usize, nav: u64, ask: &crate::msg::Ask, user: bool, replace: Option<bool>) -> bool {
        use crate::msg::Ask;
        let url = match ask {
            Ask::Navigate { url, new_tab } if !(*new_tab && user) => url,
            Ask::Submit { url, .. } => url,
            _ => return true,
        };
        // the document still shown while another navigation is under way: only on a click
        // after that one started, and then it ends that one first (`page_nav_go`, once every
        // refusal has said yes) and is judged against the history as it was; else nothing
        let restart = self.may_restart(idx, nav);
        if nav != self.tabs[idx].nav && self.tabs[idx].pending.under_way() && !restart {
            return false;
        }
        let t = &mut self.tabs[idx];
        let here = match t.pending.base().filter(|_| restart) {
            Some(b) => b.history.get(b.pos).cloned(),
            None => t.history.get(t.pos).cloned(),
        };
        let again = here.is_some_and(|h| h == *url);
        let mode = if replace == Some(true) || again {
            PageNav::Replace
        } else if t.same_doc.take_credit(nav) {
            PageNav::Push
        } else if replace == Some(false) {
            PageNav::Replace
        } else {
            PageNav::PushLeaving
        };
        t.same_doc.page_nav = Some(mode);
        t.same_doc.restart = restart;
        true
    }

    /// Start a page navigation in tab `idx` the way `mode` says (none: an ordinary one).
    pub(crate) fn page_nav_go(&mut self, idx: usize, url: &str, body: Option<crate::loader::FormBody>, by: Option<crate::nav_by::NavBy>, mode: Option<PageNav>) {
        if std::mem::take(&mut self.tabs[idx].same_doc.restart) {
            if crate::loader::is_object_address(url) {
                return;
            }
            self.hand_back(idx);
        }
        match mode.unwrap_or(PageNav::Push) {
            PageNav::Replace => self.navigate_by(idx, url, false, body, by),
            PageNav::Push => self.navigate_by(idx, url, true, body, by),
            PageNav::PushLeaving => {
                self.nav_begins(idx);
                let nav = self.tabs[idx].nav;
                let pos = self.tabs[idx].pos;
                self.tabs[idx].history.set_left(pos, true);
                self.navigate_by(idx, url, true, body, by);
                self.unless_started(idx, nav);
            }
        }
    }
}
