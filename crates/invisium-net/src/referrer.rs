//! The `Referer` header: the user's setting, the asking document's (or element's) referrer
//! policy and the address it goes to, decided again at every hop of a redirect chain.
//!
//! Privacy first: no policy ever sends more than the default (`strict-origin-when-cross-origin`)
//! would. A page may ask for less (`no-referrer`, `same-origin`, `origin`, `strict-origin`), never
//! for more: `unsafe-url`, `no-referrer-when-downgrade` and `origin-when-cross-origin` are capped
//! at the default, so the full address only ever goes to the same origin and nothing goes from
//! a secure page to a plain-HTTP address.

use crate::psl::same_site;
use crate::types::{RefPolicy, ReferrerPolicy};
use crate::url::Url;

/// What a policy would send: nothing, the origin, or the full address.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum Sends {
    Nothing,
    Origin,
    Full,
}

/// What the standard has `policy` send from `r` to `target`.
pub(crate) fn standard(policy: RefPolicy, same_origin: bool, downgrade: bool) -> Sends {
    use RefPolicy::*;
    match policy {
        NoReferrer => Sends::Nothing,
        NoReferrerWhenDowngrade | StrictOriginWhenCrossOrigin if downgrade && !same_origin => Sends::Nothing,
        NoReferrerWhenDowngrade => Sends::Full,
        Origin => Sends::Origin,
        OriginWhenCrossOrigin | StrictOriginWhenCrossOrigin if same_origin => Sends::Full,
        OriginWhenCrossOrigin => Sends::Origin,
        SameOrigin if same_origin => Sends::Full,
        SameOrigin => Sends::Nothing,
        StrictOrigin if downgrade => Sends::Nothing,
        StrictOrigin | StrictOriginWhenCrossOrigin => Sends::Origin,
        UnsafeUrl => Sends::Full,
    }
}

/// What `policy` (`None`: the default) sends in each case once capped at the default: to the
/// same origin, to another, and to another over a downgrade (the same origin never is one).
fn table(policy: Option<RefPolicy>) -> [Sends; 3] {
    let p = policy.unwrap_or(RefPolicy::StrictOriginWhenCrossOrigin);
    [(true, false), (false, false), (false, true)].map(|(same, down)| standard(p, same, down).min(standard(RefPolicy::StrictOriginWhenCrossOrigin, same, down)))
}

/// A policy that sends at most what both `a` and `b` would (`None`: the default), and of
/// those the one that sends the most: a request's own choice (`fetch`'s `referrerPolicy`)
/// may only take away from its document's.
pub fn at_most(a: Option<RefPolicy>, b: Option<RefPolicy>) -> Option<RefPolicy> {
    use RefPolicy::*;
    let (ta, tb) = (table(a), table(b));
    let rank = |s: Sends| s as u8;
    [NoReferrer, NoReferrerWhenDowngrade, Origin, OriginWhenCrossOrigin, SameOrigin, StrictOrigin, StrictOriginWhenCrossOrigin, UnsafeUrl]
        .into_iter()
        .filter(|&c| table(Some(c)).iter().zip(ta.iter().zip(tb.iter())).all(|(c, (a, b))| c <= a && c <= b))
        .max_by_key(|&c| table(Some(c)).into_iter().map(rank).sum::<u8>())
        .or(Some(NoReferrer))
}

/// The `Referer` value for one hop: `user` is the user's setting, `policy` the asking
/// document's or element's (`None`: the default).
pub(crate) fn referer(user: ReferrerPolicy, referrer: Option<&Url>, policy: Option<RefPolicy>, target: &Url) -> Option<String> {
    let r = referrer?;
    if !r.is_http() {
        return None;
    }
    let same_origin = r.origin() == target.origin();
    let downgrade = r.is_secure() && !target.is_secure();
    let default = standard(RefPolicy::StrictOriginWhenCrossOrigin, same_origin, downgrade);
    let mut sends = standard(policy.unwrap_or(RefPolicy::StrictOriginWhenCrossOrigin), same_origin, downgrade).min(default);
    match user {
        ReferrerPolicy::Never => sends = Sends::Nothing,
        ReferrerPolicy::OriginOnCrossSite if !same_site(r, target) => sends = sends.min(Sends::Origin),
        _ => {}
    }
    match sends {
        Sends::Nothing => None,
        Sends::Origin => Some(format!("{}/", r.origin())),
        Sends::Full => Some(r.referrer_string()),
    }
}
