//! Referrer policies: what a document and its elements say about the `Referer` their requests
//! may carry. The engine only reads the words; the network stack decides what is sent (and
//! never sends more than the default, `strict-origin-when-cross-origin`, would).
//!
//! A document's policy is the last valid `<meta name="referrer">` it has had (the embedder puts
//! a `Referrer-Policy` header in as such a meta ahead of the document's own, so a later meta
//! replaces the header's value), and so does a later change to a referrer meta's `content`;
//! removing the element does not undo it. A blank or inline (`srcdoc`) document has its
//! creator's until it says otherwise. An element's own
//! `referrerpolicy` (and `rel="noreferrer"` on a link or form) goes before the document's.

use super::Page;
use crate::atom::{a, Atom};
use crate::dom::NodeId;

/// The `Referrer-Policy` values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReferrerPolicy {
    NoReferrer,
    NoReferrerWhenDowngrade,
    Origin,
    OriginWhenCrossOrigin,
    SameOrigin,
    StrictOrigin,
    StrictOriginWhenCrossOrigin,
    UnsafeUrl,
}

impl ReferrerPolicy {
    /// One policy token (ASCII case-insensitive); `None` for anything else, the empty string
    /// included.
    pub fn token(t: &str) -> Option<ReferrerPolicy> {
        use ReferrerPolicy::*;
        Some(match t.trim().to_ascii_lowercase().as_str() {
            "no-referrer" => NoReferrer,
            "no-referrer-when-downgrade" => NoReferrerWhenDowngrade,
            "origin" => Origin,
            "origin-when-cross-origin" => OriginWhenCrossOrigin,
            "same-origin" => SameOrigin,
            "strict-origin" => StrictOrigin,
            "strict-origin-when-cross-origin" => StrictOriginWhenCrossOrigin,
            "unsafe-url" => UnsafeUrl,
            _ => return None,
        })
    }

    /// A `Referrer-Policy` header's value (several headers joined with commas): the last
    /// known token wins, unknown ones are ignored.
    pub fn header(v: &str) -> Option<ReferrerPolicy> {
        v.split(',').filter_map(ReferrerPolicy::token).last()
    }

    /// A `<meta name="referrer">` content: one token, or one of the legacy words.
    pub fn meta(content: &str) -> Option<ReferrerPolicy> {
        use ReferrerPolicy::*;
        match content.trim().to_ascii_lowercase().as_str() {
            "never" => Some(NoReferrer),
            "default" => Some(StrictOriginWhenCrossOrigin),
            "always" => Some(UnsafeUrl),
            "origin-when-crossorigin" => Some(OriginWhenCrossOrigin),
            t => ReferrerPolicy::token(t),
        }
    }

    pub fn as_str(self) -> &'static str {
        use ReferrerPolicy::*;
        match self {
            NoReferrer => "no-referrer",
            NoReferrerWhenDowngrade => "no-referrer-when-downgrade",
            Origin => "origin",
            OriginWhenCrossOrigin => "origin-when-cross-origin",
            SameOrigin => "same-origin",
            StrictOrigin => "strict-origin",
            StrictOriginWhenCrossOrigin => "strict-origin-when-cross-origin",
            UnsafeUrl => "unsafe-url",
        }
    }
}

/// What a navigation that page content started may say of its document (`Page::take_nav_referrer`):
/// the policy of the link, area or form that started it, else its document's (`None`: the
/// default). Part of the navigation request from the page to the embedder's loader
/// (`loader::fetch_document_as`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RefChoice {
    pub policy: Option<ReferrerPolicy>,
}

/// The policy words of one document (kept in `XDoc`).
#[derive(Default)]
pub(crate) struct RefState {
    /// From the document's own `<meta name="referrer">`: it replaces the header's.
    pub own: Option<ReferrerPolicy>,
    /// A blank or inline document's creator's.
    pub inherited: Option<ReferrerPolicy>,
    /// The last navigation a link or form of this document started: (its address, its choice).
    pub nav: Option<(String, RefChoice)>,
    /// From the response's `Referrer-Policy` header, as the embedder handed it over with the
    /// document (`Page::set_header_referrer_policy`, `Page::frame_loaded_as`).
    pub header: Option<ReferrerPolicy>,
}

impl Page {
    /// This document's referrer policy (`None`: it has none, the default applies).
    pub fn referrer_policy(&self) -> Option<ReferrerPolicy> {
        self.xdoc.referrer.own.or(self.xdoc.referrer.header).or(self.xdoc.referrer.inherited)
    }

    /// The document's response named `policy` in its `Referrer-Policy` header (the embedder
    /// parsed it: `ReferrerPolicy::header`). A `<meta name="referrer">` of the document, before
    /// or after this, replaces it.
    pub fn set_header_referrer_policy(&mut self, policy: Option<ReferrerPolicy>) {
        self.xdoc.referrer.header = policy;
    }

    /// A `<meta>` came into the document, or its `name` or `content` changed: a valid
    /// `name="referrer"` one sets the policy.
    pub(crate) fn discover_meta(&mut self, n: NodeId) {
        let named = self.doc.attr(n, a::NAME).is_some_and(|v| v.trim().eq_ignore_ascii_case("referrer"));
        if let Some(p) = self.doc.attr(n, a::CONTENT).filter(|_| named).and_then(ReferrerPolicy::meta) {
            self.xdoc.referrer.own = Some(p);
        }
    }

    /// The policy element `n` sets for what it loads or opens (`None`: the document's).
    pub(crate) fn element_referrer(&self, n: NodeId) -> Option<ReferrerPolicy> {
        if !self.doc.is_valid(n) {
            return None;
        }
        let noreferrer = matches!(self.doc.tag(n), a::LINK | a::A | a::AREA | a::FORM)
            && self.doc.attr(n, a::REL).is_some_and(|r| r.split_ascii_whitespace().any(|t| t.eq_ignore_ascii_case("noreferrer")));
        if noreferrer {
            return Some(ReferrerPolicy::NoReferrer);
        }
        self.doc.attr(n, Atom::new("referrerpolicy")).and_then(ReferrerPolicy::token)
    }

    /// A link, area or form `n` of this document starts a navigation to `url`: remember its choice.
    pub(crate) fn note_nav_referrer(&mut self, n: NodeId, url: &str) {
        let policy = self.element_referrer(n).or(self.referrer_policy());
        self.xdoc.referrer.nav = Some((url.to_string(), RefChoice { policy }));
    }

    /// What the navigation to `url` that this document just asked for (`PageAction::Navigate`
    /// / `Submit`) may say of it: the choice of the link or form that started it, else the
    /// document's own policy. The embedder takes it with the action and hands it to its loader.
    pub fn take_nav_referrer(&mut self, url: &str) -> RefChoice {
        match self.xdoc.referrer.nav.take() {
            Some((u, c)) if u == url => c,
            _ => RefChoice { policy: self.referrer_policy() },
        }
    }
}
