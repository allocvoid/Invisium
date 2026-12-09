//! Same-document history: fragment navigations (a link to `#id`, `location.hash`) and
//! `history.pushState` add an entry, `replaceState` changes the current one. The document
//! numbers its entries (`sid`, 0 = the one it was loaded in) and tells the embedder about each
//! change (`take_same_doc`); the embedder keeps them in the tab's history and, for Back /
//! Forward between two entries of this document, calls `traverse_to` instead of loading it
//! again: the address changes, the scroll position comes back and script hears `popstate`
//! (with the entry's state, kept on the script side by `sid`) and `hashchange`.
//!
//! What may be pushed: an address of the document's origin (http and https), or for other
//! addresses (`data:`, `blob:`, ...) only the same one with another fragment. Never another
//! origin, never an `invis:` address.

use super::*;

/// One same-document navigation, for the embedder: entry `sid` at `url`, reached from entry
/// `from` (`replace`: `sid` is `from`, its address changed).
#[derive(Clone, Debug, PartialEq)]
pub struct SameDocNav {
    pub url: String,
    pub sid: u32,
    pub from: u32,
    pub replace: bool,
}

/// Scroll positions kept for entries the document left (the oldest go first).
const MAX_KEPT: usize = 256;
/// Changes not yet taken by the embedder (a script pushing in a loop keeps the latest).
const MAX_OUT: usize = 64;
/// The longest address an entry may have.
const MAX_URL: usize = 8 << 10;

#[derive(Default)]
pub(crate) struct HistState {
    /// The entry the document is at, and the last number given out.
    pub(crate) cur: u32,
    next: u32,
    /// Where the document was scrolled when it left an entry.
    scroll: HashMap<u32, (f32, f32)>,
    out: Vec<SameDocNav>,
    /// `location.hash` changed the fragment from script: scroll to it once script returns.
    pub(crate) frag_due: bool,
    /// `history.go(n)` asked of the window (the first of a turn; `take_history_go`).
    pub(crate) go: Option<i32>,
    /// The `load` event is over (its handlers ran).
    pub(crate) load_over: bool,
    /// The address of the navigation script asked for that should replace the document's
    /// entry instead of adding one (`location.replace`, `reload()`, or any navigation started
    /// before the load event was over; `take_nav_replace`).
    /// (With: true for `location.replace` / `reload()`, false if only because of the load.)
    pub(crate) replace_url: Option<(String, bool)>,
}

/// `scheme://authority` of a web address.
fn web_origin(url: &str) -> Option<&str> {
    let (scheme, rest) = url.split_once("://")?;
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")) {
        return None;
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    Some(&url[..scheme.len() + 3 + end])
}

fn without_fragment(url: &str) -> &str {
    url.split('#').next().unwrap_or("")
}

pub(crate) fn fragment(url: &str) -> Option<&str> {
    url.split_once('#').map(|p| p.1)
}

/// May a document at `doc` change its address to `url` without loading?
pub fn may_rewrite(doc: &str, url: &str) -> bool {
    if url.len() > MAX_URL || url.get(..6).is_some_and(|s| s.eq_ignore_ascii_case("invis:")) {
        return false;
    }
    match (web_origin(doc), web_origin(url)) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
        (None, None) => without_fragment(doc) == without_fragment(url),
        _ => false,
    }
}

impl Page {
    /// Same-document navigations since the last call, in order.
    pub fn take_same_doc(&mut self) -> Vec<SameDocNav> {
        std::mem::take(&mut self.hist.out)
    }

    /// Whether the navigation to `url` that `take_action` just gave out should replace the
    /// document's history entry rather than add one (see `HistState::replace_url`): `Some(true)`
    /// asked for (`location.replace`, `reload()`), `Some(false)` only because the document was
    /// still loading (the window lets a user's click override that), `None` no.
    pub fn take_nav_replace(&mut self, url: &str) -> Option<bool> {
        self.hist.replace_url.take().filter(|u| u.0 == url).map(|u| u.1)
    }

    /// `history.go(n)` (also `back()` / `forward()`) for the window to act on, if asked.
    pub fn take_history_go(&mut self) -> Option<i32> {
        self.hist.go.take()
    }

    /// The entry of this document's history it is at now.
    pub fn history_entry(&self) -> u32 {
        self.hist.cur
    }

    /// How many entries this document has made (`history.length` as far as it knows).
    pub(crate) fn history_length(&self) -> u32 {
        self.hist.next.saturating_add(1)
    }

    /// Move to `url` (checked by the caller with `may_rewrite`) as a new entry, or as the
    /// current one (`replace`). Returns the entry's number.
    pub(crate) fn record_same_doc(&mut self, url: String, replace: bool) -> u32 {
        let from = self.hist.cur;
        let sid = if replace {
            from
        } else {
            if self.hist.scroll.len() >= MAX_KEPT {
                if let Some(&oldest) = self.hist.scroll.keys().min() {
                    self.hist.scroll.remove(&oldest);
                }
            }
            self.hist.scroll.insert(from, self.scroll);
            self.hist.next = self.hist.next.saturating_add(1);
            self.hist.next
        };
        self.hist.cur = sid;
        if self.hist.out.len() >= MAX_OUT {
            self.hist.out.remove(0);
        }
        self.hist.out.push(SameDocNav { url: url.clone(), sid, from, replace });
        if self.base_url == self.url {
            self.base_url.clone_from(&url);
        }
        self.url = url;
        sid
    }

    /// A fragment navigation from a link: a new entry (the same one if the address does not
    /// change), the target scrolled to, `hashchange` if the fragment changed.
    pub(crate) fn fragment_nav(&mut self, url: String) -> PageAction {
        let old = self.url.clone();
        let same = url == old;
        self.record_same_doc(url.clone(), same);
        self.go_to_fragment();
        if fragment(&old) != fragment(&url) {
            self.fire(NO_NODE, "hashchange", EventInit { key: Some(&old), data: Some(&url), ..EventInit::default() });
        }
        self.take_pending().unwrap_or(PageAction::Redraw)
    }

    /// A fragment link in a document whose address the page may not change (an internal
    /// page): it only scrolls, as before, with no history entry.
    pub(crate) fn fragment_scroll_only(&mut self, url: &str) -> Option<PageAction> {
        let f = fragment(url)?;
        let t = if f.is_empty() { self.doc.document_element() } else { self.doc.element_by_id(f) };
        if t == NO_NODE {
            return None;
        }
        self.target = t;
        self.dirty_style |= self.stylist.has_dynamic_rules();
        self.scroll_to_node(t);
        Some(PageAction::Redraw)
    }

    /// Scroll to what the address's fragment names (the top for `#` and `#top`); it becomes
    /// the `:target`.
    pub(crate) fn go_to_fragment(&mut self) {
        let Some(frag) = fragment(&self.url).map(str::to_string) else { return };
        let t = self.mark_target();
        if t != NO_NODE {
            self.scroll_to_node(t);
        } else if frag.is_empty() || frag.eq_ignore_ascii_case("top") {
            self.scroll_to(self.scroll.0, 0.0);
        }
    }

    /// The element the address's fragment names becomes the `:target` (none without one).
    fn mark_target(&mut self) -> NodeId {
        let t = match fragment(&self.url) {
            Some(f) if !f.is_empty() => self.doc.element_by_id(f),
            _ => NO_NODE,
        };
        if self.target != t {
            self.target = t;
            self.dirty_style |= self.stylist.has_dynamic_rules();
        }
        t
    }

    /// The embedder went Back or Forward to entry `sid` of this document, at `url`: no load;
    /// the address changes, the scroll position it had there comes back (or the fragment's
    /// target), and script hears `popstate`, then `hashchange` if the fragment changed.
    pub fn traverse_to(&mut self, sid: u32, url: &str) -> PageAction {
        if sid > self.hist.next || !may_rewrite(&self.url, url) {
            return PageAction::None;
        }
        let old = self.url.clone();
        let here = self.hist.cur;
        self.hist.scroll.insert(here, self.scroll);
        self.hist.cur = sid;
        if self.base_url == self.url {
            self.base_url = url.to_string();
        }
        self.url = url.to_string();
        match self.hist.scroll.get(&sid).copied() {
            Some((x, y)) => {
                self.mark_target();
                self.scroll_to(x, y);
            }
            None => self.go_to_fragment(),
        }
        let sid_text = sid.to_string();
        self.fire(NO_NODE, "popstate", EventInit { data: Some(&sid_text), ..EventInit::default() });
        if fragment(&old) != fragment(url) {
            self.fire(NO_NODE, "hashchange", EventInit { key: Some(&old), data: Some(url), ..EventInit::default() });
        }
        self.take_pending().unwrap_or(PageAction::Redraw)
    }
}
