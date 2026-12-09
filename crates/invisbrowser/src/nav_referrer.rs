//! The loader's side of referrer policies: the engine's words for the network stack, and a
//! document's `Referrer-Policy` header for the engine. (What a navigation a page asked for
//! may say of its document comes with the navigation: `nav_by.rs`.)

use invisium::page::ReferrerPolicy;
use invisium_net::{Headers, RefPolicy};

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

/// A response's `Referrer-Policy` header: the last policy it names that is known (every
/// value given, joined), or `None`. It goes to the page with the document
/// (`LoadDoc::referrer_policy`, `Page::frame_loaded_as`), never into its markup.
pub(crate) fn header_policy(headers: &Headers) -> Option<ReferrerPolicy> {
    let joined = headers.get_all("referrer-policy").collect::<Vec<_>>().join(",");
    ReferrerPolicy::header(&joined)
}
