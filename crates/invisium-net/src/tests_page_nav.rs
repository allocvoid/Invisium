//! Top-level navigations that page content started (`Request::navigated_by` on a document
//! with no `top_level`): SameSite cookies, `Sec-Fetch-*` and the private-network guard, against
//! local listeners.

use crate::tests_cors::{hdr, reply};
use crate::tests_service::*;
use crate::*;


/// A tab navigation to `url`, started by `by` (`None`: the user), a POST if `post`.
fn nav(url: &str, by: Option<NavInitiator>, local: bool, post: bool) -> Request {
    let mut r = Request::get(Url::parse(url).unwrap(), ResourceKind::Document);
    r.navigated_by = by;
    r.initiator_local = local;
    if post {
        // (no body: the test server reads only the head)
        r.method = Method::Post;
    }
    r
}

fn by(url: &str) -> Option<NavInitiator> {
    Some(NavInitiator::Origin(Url::parse(url).unwrap()))
}

#[test]
fn a_navigation_a_page_started_gets_same_site_cookies_as_the_standard_has_them() {
    let srv = serve(|h| match path_of(h) {
        "/set" => reply("200 OK", &[("Set-Cookie", "s=1; Path=/; SameSite=Strict"), ("Set-Cookie", "l=1; Path=/; SameSite=Lax")], ""),
        "/set-strict" => reply("200 OK", &[("Set-Cookie", "t=1; Path=/; SameSite=Strict")], ""),
        "/bounce" => {
            let port = hdr(h, "Host").and_then(|v| v.rsplit(':').next()).unwrap_or("").to_string();
            reply("302 Found", &[("Location", &format!("http://site-a.test:{port}/echo"))], "")
        }
        _ => reply("200 OK", &[], "ok"),
    });
    let svc = service(local_cfg());
    let a = |path: &str| srv.url("site-a.test", path);
    assert!(fetch(&svc, nav(&a("/set"), None, false, false)).is_ok());
    let sent = |r: Request| {
        let got = fetch(&svc, r);
        assert!(got.is_ok(), "{got:?}");
        let heads = srv.heads();
        let c = hdr(heads.last().unwrap(), "Cookie").unwrap_or("").to_string();
        (c.contains("s=1"), c.contains("l=1"))
    };
    // the user's own navigation (typed, a bookmark, Back / Forward / Reload): both, either method
    assert_eq!(sent(nav(&a("/echo"), None, false, false)), (true, true));
    assert_eq!(sent(nav(&a("/echo"), None, false, true)), (true, true));
    // a same-site page (another subdomain): both, either method
    let same_site = by("http://www.site-a.test/page");
    assert_eq!(sent(nav(&a("/echo"), same_site.clone(), false, false)), (true, true));
    assert_eq!(sent(nav(&a("/echo"), same_site, false, true)), (true, true));
    // a cross-site page: Lax only for a safe method, Strict never
    let cross = by("http://site-b.test/page");
    assert_eq!(sent(nav(&a("/echo"), cross.clone(), false, false)), (false, true));
    assert_eq!(sent(nav(&a("/echo"), cross.clone(), false, true)), (false, false));
    // a document of no origin is cross-site to everything
    assert_eq!(sent(nav(&a("/echo"), Some(NavInitiator::Opaque), false, false)), (false, true));
    assert_eq!(sent(nav(&a("/echo"), Some(NavInitiator::Opaque), false, true)), (false, false));
    // a chain is cross-site if any hop was: site-a -> site-b -> back to site-a
    let own = by(&a("/page"));
    assert_eq!(sent(nav(&srv.url("site-b.test", "/bounce"), own.clone(), false, false)), (false, true));
    assert_eq!(sent(nav(&a("/echo"), own, false, false)), (true, true));
    // the response is a top-level document: it sets its SameSite cookies, whoever started it
    assert!(fetch(&svc, nav(&a("/set-strict"), cross, false, true)).is_ok());
    assert!(fetch(&svc, nav(&a("/echo"), None, false, false)).is_ok());
    let last = hdr(srv.heads().last().unwrap(), "Cookie").unwrap_or("").to_string();
    assert!(last.contains("t=1"), "{last}");
}

#[test]
fn a_public_page_never_sends_the_tab_to_a_local_address() {
    let srv = serve(|h| match path_of(h) {
        "/bounce" => {
            let port = hdr(h, "Host").and_then(|v| v.rsplit(':').next()).unwrap_or("").to_string();
            reply("302 Found", &[("Location", &format!("http://127.0.0.1:{port}/settings"))], "")
        }
        _ => reply("200 OK", &[], "router"),
    });
    let svc = service(local_cfg());
    let local = srv.url("127.0.0.1", "/settings");
    let public = by("http://site-a.test/page");
    // by any method, from a public page or a document of no origin, directly or by a redirect
    // (the error names the address refused, as a navigation page content started)
    let refused = Some(NetError::LocalNetwork { to: local.clone(), by_user: false });
    for post in [false, true] {
        assert_eq!(fetch(&svc, nav(&local, public.clone(), false, post)).err(), refused);
        assert_eq!(fetch(&svc, nav(&local, Some(NavInitiator::Opaque), false, post)).err(), refused);
    }
    assert!(srv.heads().is_empty(), "nothing reached the local address");
    assert_eq!(fetch(&svc, nav(&srv.url("site-a.test", "/bounce"), public.clone(), false, false)).err(), refused);
    assert_eq!(srv.heads().len(), 1, "only the public hop was sent");
    // the user goes there freely; so does a page that is itself local (by address or by where
    // it was served from)
    let got = fetch(&svc, nav(&local, None, false, true));
    assert!(got.is_ok(), "{got:?}");
    assert!(fetch(&svc, nav(&local, public, true, false)).is_ok());
    assert!(fetch(&svc, nav(&local, by(&srv.url("127.0.0.1", "/")), false, false)).is_ok());
    assert!(fetch(&svc, nav(&local, Some(NavInitiator::Opaque), true, false)).is_ok());
}

#[test]
fn a_navigation_a_page_started_says_so_and_the_users_own_does_not() {
    let srv = serve(|_| ok("doc"));
    let svc = service(local_cfg());
    // (a loopback address is potentially trustworthy, so it is told `Sec-Fetch-*`)
    let to = srv.url("127.0.0.1", "/doc");
    let head = |r: Request| {
        assert!(fetch(&svc, r).is_ok());
        let h = srv.heads().last().unwrap().clone();
        ["Sec-Fetch-Dest", "Sec-Fetch-Mode", "Sec-Fetch-Site"].map(|n| hdr(&h, n).map(str::to_string))
    };
    let s = |v: &str| Some(v.to_string());
    assert_eq!(head(nav(&to, by(&srv.url("127.0.0.1", "/")), false, false)), [s("document"), s("navigate"), s("same-origin")]);
    assert_eq!(head(nav(&to, Some(NavInitiator::Opaque), true, false)), [s("document"), s("navigate"), s("cross-site")]);
    assert_eq!(head(nav(&to, None, false, false)), [None, None, None]);
}
