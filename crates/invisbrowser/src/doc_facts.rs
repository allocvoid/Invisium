//! What the loader knows of each document that asks for something beyond what the request
//! itself says: whether a document above it (in the tab's tree of frames) is of another site
//! or of no origin (what it asks for is then cross-site: SameSite cookies, third party), and
//! its referrer policy, for the requests that leave the page without the page (downloads, and
//! a navigation whose page did not say: `nav_by.rs`).

use invisium_net::{same_site, RefPolicy, Url};
use std::sync::Mutex;

/// Is a document above the one of origin (or address) `of` of another site than it, or of no
/// origin? `above`: their serialized origins, nearest first.
pub(crate) fn foreign_above(of: &str, above: &[String]) -> bool {
    let Some(me) = Url::parse(of).ok().filter(Url::is_http) else { return !above.is_empty() };
    above.iter().any(|a| Url::parse(a).ok().filter(Url::is_http).is_none_or(|a| !same_site(&a, &me)))
}

/// A tab's document: the tab's id and the navigation that brought the document.
pub(crate) type Doc = (u64, u64);

/// Per tab document (`Doc`, and its address), asking origin and whether the asker is framed:
/// the referrer policy (`None`: the default) and whether a document above is foreign, as the
/// pages last told the loader. Several framed documents of one origin in a tab: the strictest
/// of them (a policy that differs is none at all; a foreign document above any of them counts
/// for all). A framed document of the tab's own origin cannot be told from the tab's document
/// by what a download names (its origin): it asks as the tab's document. A tab's documents
/// that were replaced are forgotten (`keep`); one never told of is read the least trusting way.
static DOCS: Mutex<Vec<(Doc, String, String, bool, Option<RefPolicy>, bool)>> = Mutex::new(Vec::new());
const DOCS_KEPT: usize = 256;

/// What is read of a document nothing is known of: no referrer, below a foreign document.
const UNKNOWN: (Option<RefPolicy>, bool) = (Some(RefPolicy::NoReferrer), true);

/// The document of origin `origin` (`framed` or the tab's own) in tab document `doc`, at `top`,
/// has `policy` and (`foreign`) a foreign document above it.
pub(crate) fn note(doc: Doc, top: &str, origin: &str, framed: bool, policy: Option<RefPolicy>, foreign: bool) {
    let mut docs = DOCS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(d) = docs.iter_mut().find(|d| d.0 == doc && d.1 == top && d.2 == origin && d.3 == framed) {
        if framed {
            if d.4 != policy {
                d.4 = Some(RefPolicy::NoReferrer);
            }
            d.5 |= foreign;
        } else {
            (d.4, d.5) = (policy, foreign);
        }
        return;
    }
    if docs.len() >= DOCS_KEPT {
        docs.remove(0);
    }
    docs.push((doc, top.to_string(), origin.to_string(), framed, policy, foreign));
}

/// What was noted for the tab's own document (`own`) or a framed one of `origin` in tab
/// document `doc` at `top`. Nothing known (or no document named): no referrer, below a
/// foreign document.
pub(crate) fn facts(doc: Option<Doc>, top: &str, origin: &str, own: bool) -> (Option<RefPolicy>, bool) {
    let Some(doc) = doc else { return UNKNOWN };
    let docs = DOCS.lock().unwrap_or_else(|e| e.into_inner());
    docs.iter().find(|d| d.0 == doc && d.1 == top && d.2 == origin && d.3 != own).map_or(UNKNOWN, |d| (d.4, d.5))
}

/// Tab `tab` holds only the documents of navigations `navs` now: forget the rest of its.
pub(crate) fn keep(tab: u64, navs: &[u64]) {
    DOCS.lock().unwrap_or_else(|e| e.into_inner()).retain(|d| d.0 .0 != tab || navs.contains(&d.0 .1));
}

/// The first of a range of tab ids no other browser in this process uses (the documents
/// here are keyed by tab).
pub(crate) fn tab_ids() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    (NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) << 20) + 1
}

/// Has the tab's own document of origin `origin` in tab document `doc` at `top` been told of
/// yet?
#[cfg(test)]
pub(crate) fn told(doc: Doc, top: &str, origin: &str) -> bool {
    DOCS.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|d| d.0 == doc && d.1 == top && d.2 == origin && !d.3)
}
