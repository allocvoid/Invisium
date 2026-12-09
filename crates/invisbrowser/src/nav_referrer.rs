//! The loader's side of referrer policies: the engine's words for the network stack, a
//! document's `Referrer-Policy` header handed to the engine, and the policy of each tab's
//! document for the navigations it asks for.

use invisium::page::{RefChoice, ReferrerPolicy};
use invisium_net::{Headers, RefPolicy};
use std::sync::Mutex;

/// The engine's word for a policy, as the network stack has it.
pub(crate) fn net_policy(p: ReferrerPolicy) -> RefPolicy {
    match p {
        ReferrerPolicy::NoReferrer => RefPolicy::NoReferrer,
        ReferrerPolicy::NoReferrerWhenDowngrade => RefPolicy::NoReferrerWhenDowngrade,
        ReferrerPolicy::Origin => RefPolicy::Origin,
        ReferrerPolicy::OriginWhenCrossOrigin => RefPolicy::OriginWhenCrossOrigin,
        ReferrerPolicy::SameOrigin => RefPolicy::SameOrigin,
        ReferrerPolicy::StrictOrigin => RefPolicy::StrictOrigin,
        ReferrerPolicy::StrictOriginWhenCrossOrigin => RefPolicy::StrictOriginWhenCrossOrigin,
        ReferrerPolicy::UnsafeUrl => RefPolicy::UnsafeUrl,
    }
}

/// A document's markup with its `Referrer-Policy` header (if it names a known policy) put in
/// as the first `<meta name="referrer">`: the engine reads it like the document's own, and a
/// meta of the document's own, later in it, replaces it. It goes after a leading XML
/// declaration, comments and the doctype, so the document's mode stays what it was. Only the
/// policy's own name is written (never the header's text).
pub(crate) fn with_header_policy(html: String, headers: &Headers) -> String {
    let joined = headers.get_all("referrer-policy").collect::<Vec<_>>().join(",");
    let Some(policy) = ReferrerPolicy::header(&joined) else { return html };
    let at = prologue_end(&html);
    let meta = format!("<meta name=\"referrer\" content=\"{}\">", policy.as_str());
    let mut out = String::with_capacity(html.len() + meta.len());
    out.push_str(&html[..at]);
    out.push_str(&meta);
    out.push_str(&html[at..]);
    out
}

/// Where the prologue of a document ends: a byte order mark, white space, an XML declaration
/// or processing instruction, comments and a doctype, in any order.
fn prologue_end(html: &str) -> usize {
    let mut i = 0;
    loop {
        let rest = &html[i..];
        let trimmed = rest.trim_start_matches(|c: char| c == '\u{feff}' || c.is_ascii_whitespace());
        i += rest.len() - trimmed.len();
        let close = if trimmed.starts_with("<!--") {
            trimmed.find("-->").map(|e| e + 3)
        } else if trimmed.starts_with("<?") || trimmed.get(..9).is_some_and(|d| d.eq_ignore_ascii_case("<!doctype")) {
            trimmed.find('>').map(|e| e + 1)
        } else {
            None
        };
        match close {
            Some(n) => i += n,
            None => return i,
        }
    }
}

/// The policy of each tab's document, as its page last told the loader (tab, address,
/// policy): what a navigation that document asks for may say of it, until the asking page's
/// own choice (`RefChoice`) is carried to the loader with the navigation.
static TAB_DOCS: Mutex<Vec<(u64, String, Option<ReferrerPolicy>)>> = Mutex::new(Vec::new());
const TAB_DOCS_KEPT: usize = 256;

/// The tab's document at `url` has `policy` (its page says so on every fetch round).
pub(crate) fn note_tab_document(tab: u64, url: &str, policy: Option<ReferrerPolicy>) {
    let mut docs = TAB_DOCS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(d) = docs.iter_mut().find(|d| d.0 == tab) {
        if d.1 != url {
            d.1 = url.to_string();
        }
        d.2 = policy;
        return;
    }
    if docs.len() >= TAB_DOCS_KEPT {
        docs.remove(0);
    }
    docs.push((tab, url.to_string(), policy));
}

/// What a navigation the tab's document at `from` asked for may say of it: the page's own
/// choice if it came with the navigation; else that document's policy if its page has told
/// it; else nothing at all (no referrer: never more than the document may have allowed).
pub(crate) fn navigation_policy(tab: u64, from: &str, choice: Option<RefChoice>) -> Option<RefPolicy> {
    if let Some(c) = choice {
        return c.policy.map(net_policy);
    }
    let docs = TAB_DOCS.lock().unwrap_or_else(|e| e.into_inner());
    match docs.iter().find(|d| d.0 == tab && d.1 == from) {
        Some(d) => d.2.map(net_policy),
        None => Some(RefPolicy::NoReferrer),
    }
}

/// Has the tab's document at `url` told its policy yet?
#[cfg(test)]
pub(crate) fn told(tab: u64, url: &str) -> bool {
    TAB_DOCS.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|d| d.0 == tab && d.1 == url)
}
