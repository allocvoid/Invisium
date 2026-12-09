//! Who asked for a tab navigation. A navigation page content started names the document that
//! started it (`loader::page_navigation`): its address as the referrer, its origin for
//! `Sec-Fetch-Site`, SameSite cookies and local-network protection, whether a document above it
//! is of another site, and the referrer policy its link, form or document chose. The history
//! entry the navigation makes keeps that (`tab_history.rs`), so Reload, Back / Forward and a
//! sleeping tab that wakes send it again as the same document asked, never as the user's: a
//! navigation that was refused is refused again. `None` is the user's own.
//!
//! The page host sends what the asking document says with each navigation it asks for
//! (`FromPage::AskFacts`, right before the `Action`): the referrer choice its link or form made
//! (`Page::take_nav_referrer`) and, for a new tab a framed document asked for, that document
//! (`Page::take_frame_opener`). Frames never navigate the tab: a framed document's new tab
//! that is not the user's (it would become a navigation of this tab) is refused.

use invisium::page::{FrameOpener, RefChoice};
use invisium_net::{RefPolicy, Request, Url};

/// What the asking document said with the navigation to `url` it asked for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AskFacts {
    pub url: String,
    /// The policy of its link or form, else its document's.
    pub choice: RefChoice,
    /// A framed document asked for this new tab (the deepest one that did).
    pub opener: Option<FrameOpener>,
}

impl AskFacts {
    /// Facts for `url` when nothing is known of the asking document (its page said nothing,
    /// or the asker is a framed document the browser cannot name): the least trusting
    /// reading, a document of no origin below another (no referrer, cross-site, not local).
    pub(crate) fn untrusted(url: &str) -> AskFacts {
        let opener = FrameOpener {
            url: url.to_string(),
            origin: "null".into(),
            address: String::new(),
            local: false,
            above: vec!["null".into()],
            policy: Some(invisium::page::ReferrerPolicy::NoReferrer),
        };
        AskFacts { url: url.to_string(), choice: RefChoice::default(), opener: Some(opener) }
    }
}

/// The document that asked for a tab navigation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NavBy {
    /// Its address (the referrer), or `null`: a document of no origin.
    pub from: String,
    /// The network stack said it came from a local address.
    pub local: bool,
    /// A document above it is of another site, or of no origin.
    pub foreign: bool,
    /// The referrer policy for this navigation (`None`: the default).
    pub policy: Option<RefPolicy>,
}

impl NavBy {
    /// The tab's own document at `from` (`local`: its address space; `doc`: which one it is,
    /// if known). `choice`: what its page said with the navigation; without it, the document's
    /// policy as its page last told the loader (`doc_facts.rs`), and none known sends no
    /// referrer.
    pub(crate) fn document(from: &str, local: bool, choice: Option<RefChoice>, doc: Option<crate::doc_facts::Doc>) -> NavBy {
        let policy = match choice {
            Some(c) => c.policy.map(crate::nav_referrer::net_policy),
            None => match Url::parse(from).ok().filter(Url::is_http) {
                Some(top) => crate::doc_facts::facts(doc, top.as_str(), &top.origin(), true).0,
                None => Some(RefPolicy::NoReferrer),
            },
        };
        NavBy { from: from.to_string(), local, foreign: false, policy }
    }

    /// A document the browser cannot name asked (a document shown that it no longer knows
    /// the asker of): the least trusting reading, as `AskFacts::untrusted`.
    pub(crate) fn unknown() -> NavBy {
        NavBy { from: "null".into(), local: false, foreign: true, policy: Some(RefPolicy::NoReferrer) }
    }

    /// A framed document that asked for a new tab.
    pub(crate) fn frame(o: &FrameOpener) -> NavBy {
        let from = if o.origin == "null" || o.address.is_empty() { "null".to_string() } else { o.address.clone() };
        NavBy { from, local: o.local, foreign: crate::doc_facts::foreign_above(&o.origin, &o.above), policy: o.policy.map(crate::nav_referrer::net_policy) }
    }

    /// Who asked for the navigation to `url` that the tab's document at `from` (`local`)
    /// passed on, by what its page said (`facts`, if they are about `url`; `doc`: as for
    /// `document`).
    pub(crate) fn asked(from: &str, local: bool, url: &str, facts: Option<&AskFacts>, doc: Option<crate::doc_facts::Doc>) -> NavBy {
        match facts.filter(|f| f.url == url) {
            Some(AskFacts { opener: Some(o), .. }) => NavBy::frame(o),
            Some(f) => NavBy::document(from, local, Some(f.choice), None),
            None => NavBy::document(from, local, None, doc),
        }
    }

    /// Name it in the navigation's request.
    pub(crate) fn stamp(&self, req: &mut Request) {
        crate::loader::page_navigation(req, Some((&self.from, self.local)), self.policy);
        req.foreign_ancestor = self.foreign;
    }
}

impl crate::app::Browser {
    /// Load tab `idx`'s current entry again (Reload, a sleeping tab that wakes), as whoever
    /// asked for it.
    pub(crate) fn replay(&mut self, idx: usize) {
        let t = &self.tabs[idx];
        let (url, by) = match t.history.get(t.pos) {
            Some(u) => (u.clone(), t.history.by(t.pos).cloned()),
            None => (t.url.clone(), None),
        };
        if !url.is_empty() {
            self.navigate_by(idx, &url, false, None, by);
        }
    }

    /// A link of the browser's own page to `url` (in tab `idx`): the "Try again" of an error
    /// page (`invis://retry?...&again=1`) loads the tab's entry that failed again, as whoever
    /// asked for it (a replay, never a new entry of the user's); one for another address than
    /// the entry's does nothing. Only the "Open" link of the local-network page (no `again`)
    /// is the user's own navigation. `false`: not such a link.
    pub(crate) fn retry_entry(&mut self, idx: usize, url: &str) -> bool {
        if !url.starts_with("invis://retry?") || crate::loader::query_param(url, "again").as_deref() != Some("1") {
            return false;
        }
        let t = &self.tabs[idx];
        if crate::loader::query_param(url, "url").is_some_and(|u| t.history.get(t.pos) == Some(&u)) {
            self.replay(idx);
        }
        true
    }

    /// The document of navigation `nav` could not be had: the browser's page that says why. A
    /// navigation page content asked for that was refused for the local network leaves its
    /// address out of the address bar (the page names it, as text); the entry keeps it with
    /// who asked, so going there again is refused again.
    pub(crate) fn doc_failed(&mut self, idx: usize, nav: u64, e: invisium_net::NetError) {
        let url = self.tabs[idx].url.clone();
        let html = crate::loader::error_html(&e, &url);
        let shown = if matches!(e, invisium_net::NetError::LocalNetwork { by_user: false, .. }) { String::new() } else { url.clone() };
        self.install_doc(idx, nav, url, shown, html, true, false, None);
    }
}
