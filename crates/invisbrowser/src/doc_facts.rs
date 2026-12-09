//! What the loader knows of each document that asks for something beyond what the request
//! itself says: whether a document above it (in the tab's tree of frames) is of another site
//! or of no origin (what it asks for is then cross-site: SameSite cookies, third party), and
//! its referrer policy, for the requests that leave the page without the page (downloads).

use invisium::page::FrameOpener;
use invisium_net::{same_site, RefPolicy, Request, Url};
use std::sync::Mutex;

/// Is a document above the one of origin (or address) `of` of another site than it, or of no
/// origin? `above`: their serialized origins, nearest first.
pub(crate) fn foreign_above(of: &str, above: &[String]) -> bool {
    let Some(me) = Url::parse(of).ok().filter(Url::is_http) else { return !above.is_empty() };
    above.iter().any(|a| Url::parse(a).ok().filter(Url::is_http).is_none_or(|a| !same_site(&a, &me)))
}

/// Per tab document (its address), asking origin and whether the asker is framed: the referrer
/// policy (`None`: the default) and whether a document above is foreign, as the pages last told
/// the loader. Several framed documents of one origin in a tab: the strictest of them (a policy
/// that differs is none at all; a foreign document above any of them counts for all). A framed
/// document of the tab's own origin cannot be told from the tab's document by what a download
/// names (its origin): it asks as the tab's document.
static DOCS: Mutex<Vec<(String, String, bool, Option<RefPolicy>, bool)>> = Mutex::new(Vec::new());
const DOCS_KEPT: usize = 256;

/// The document of origin `origin` (`framed` or the tab's own) in the tab whose document is at
/// `top` has `policy` and (`foreign`) a foreign document above it.
pub(crate) fn note(top: &str, origin: &str, framed: bool, policy: Option<RefPolicy>, foreign: bool) {
    let mut docs = DOCS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(d) = docs.iter_mut().find(|d| d.0 == top && d.1 == origin && d.2 == framed) {
        if framed {
            if d.3 != policy {
                d.3 = Some(RefPolicy::NoReferrer);
            }
            d.4 |= foreign;
        } else {
            (d.3, d.4) = (policy, foreign);
        }
        return;
    }
    if docs.len() >= DOCS_KEPT {
        docs.remove(0);
    }
    docs.push((top.to_string(), origin.to_string(), framed, policy, foreign));
}

/// What was noted for the tab's own document (`own`) or a framed one of `origin`; a document
/// never told of sends no referrer and, unless it is the tab's own, counts as below a foreign one.
pub(crate) fn facts(top: &str, origin: &str, own: bool) -> (Option<RefPolicy>, bool) {
    let docs = DOCS.lock().unwrap_or_else(|e| e.into_inner());
    docs.iter().find(|d| d.0 == top && d.1 == origin && d.2 != own).map_or((Some(RefPolicy::NoReferrer), !own), |d| (d.3, d.4))
}

/// A new tab that a framed document asked for (`Page::take_frame_opener`), asked as that
/// document: its address as the referrer with its policy, its origin for `Sec-Fetch-Site`,
/// SameSite cookies and local-network protection, and cross-site if a document above it is
/// of another site. Part B connects this where the tab's navigation request is made.
#[allow(dead_code)]
pub(crate) fn frame_opened(req: &mut Request, o: &FrameOpener) {
    let by = (o.origin != "null").then_some(o.address.as_str()).filter(|a| !a.is_empty());
    crate::loader::page_navigation(req, Some((by.unwrap_or("null"), o.local)), o.policy.map(crate::nav_referrer::net_policy));
    req.foreign_ancestor = foreign_above(&o.origin, &o.above);
}
