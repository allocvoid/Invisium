//! What a document asks for is cross-site when it is of another site than the address, or a
//! document above it is of another site (or of none): its SameSite cookies are neither sent nor
//! set, and it is third party, whatever the address. Against a local listener.

use crate::referrer::at_most;
use crate::tests_cors::{reply, script};
use crate::tests_service::*;
use crate::*;

/// Third-party cookies allowed: only SameSite decides.
fn open_cfg() -> NetConfig {
    NetConfig { cookies: CookiePolicy::AllowPartitioned, third_party: ThirdPartyPolicy::Allow, ..local_cfg() }
}

fn cookie_of(srv: &Server, path: &str) -> Option<String> {
    let heads = srv.heads();
    let h = heads.iter().rev().find(|h| path_of(h) == path).unwrap_or_else(|| panic!("{path} not asked for"));
    crate::tests_cors::hdr(h, "Cookie").map(str::to_string)
}

#[test]
fn a_request_from_below_a_document_of_another_site_is_cross_site() {
    let srv = serve(|h| match path_of(h).get(2..).unwrap_or("") {
        "/set" => reply("200 OK", &[("Set-Cookie", "lax=1; Path=/"), ("Set-Cookie", "strict=1; SameSite=Strict; Path=/")], ""),
        "/set-later" => reply("200 OK", &[("Set-Cookie", "later=1; Path=/")], ""),
        _ => reply("200 OK", &[], ""),
    });
    let both = Some("lax=1; strict=1".to_string());
    for (n, cfg) in [local_cfg(), open_cfg()].into_iter().enumerate() {
        let svc = service(cfg);
        let p = |path: &str| format!("/{n}{path}");
        let here = |path: &str| srv.url("site-a.test", &p(path));
        let top = srv.url("site-a.test", "/top");
        // a document of the tab's site, and one of another site
        let (own, other) = (Url::parse(&srv.url("site-a.test", "/frame")).unwrap(), Url::parse(&srv.url("site-b.test", "/frame")).unwrap());
        let from = |mut r: Request, by: &Url, foreign: bool| {
            r.initiator = Some(by.clone());
            r.foreign_ancestor = foreign;
            r
        };
        fetch(&svc, sub(&here("/set"), &top, ResourceKind::Image)).unwrap();
        let ask = |r: Request| {
            let _ = fetch(&svc, r);
        };
        // the tab's document, and a frame of its site right below it: first party, same-site
        ask(sub(&here("/tab"), &top, ResourceKind::Image));
        ask(from(sub(&here("/frame-own"), &top, ResourceKind::Image), &own, false));
        // a frame of another site asking the tab's site
        ask(from(sub(&here("/frame-other"), &top, ResourceKind::Image), &other, false));
        // a document of the tab's site below a frame of another site: a picture, a frame's
        // document, a form posted into a frame, a script's request
        ask(from(sub(&here("/below"), &top, ResourceKind::Image), &own, true));
        ask(from(sub(&here("/below-doc"), &top, ResourceKind::Frame), &own, true));
        let mut post = from(sub(&here("/below-post"), &top, ResourceKind::Frame), &own, true);
        post.method = Method::Post;
        ask(post);
        ask(from(script(&here("/below-fetch"), &top, FetchMode::Cors, Credentials::Include), &own, true));
        let got: Vec<_> = ["/tab", "/frame-own", "/frame-other", "/below", "/below-doc", "/below-post", "/below-fetch"].iter().map(|x| cookie_of(&srv, &p(x))).collect();
        assert_eq!(got, vec![both.clone(), both.clone(), None, None, None, None, None], "config {n}");
        // what such a response sets is dropped (SameSite cookies of a cross-site context, or
        // third party)
        ask(from(sub(&here("/set-later"), &top, ResourceKind::Image), &own, true));
        ask(sub(&here("/after"), &top, ResourceKind::Image));
        assert_eq!(cookie_of(&srv, &p("/after")), both, "config {n}");
        // a tab navigation a frame starts is judged by that frame: a GET carries Lax cookies
        // only, and the Strict one too only if it is same-site with no foreign document above
        let nav = |path: &str, foreign: bool| {
            let mut r = Request::get(Url::parse(&here(path)).unwrap(), ResourceKind::Document);
            r.navigated_by = Some(NavInitiator::Origin(own.clone()));
            r.foreign_ancestor = foreign;
            ask(r);
        };
        nav("/nav", false);
        nav("/nav-below", true);
        assert_eq!((cookie_of(&srv, &p("/nav")), cookie_of(&srv, &p("/nav-below"))), (both.clone(), Some("lax=1".into())), "config {n}");
    }
}

#[test]
fn a_requests_own_policy_only_takes_away_from_its_documents() {
    use RefPolicy::*;
    // never more than either; and of those, the most
    assert_eq!(at_most(None, Some(NoReferrer)), Some(NoReferrer));
    assert_eq!(at_most(Some(NoReferrer), Some(UnsafeUrl)), Some(NoReferrer));
    assert_eq!(at_most(Some(SameOrigin), Some(Origin)), Some(NoReferrer));
    assert_eq!(at_most(Some(SameOrigin), Some(UnsafeUrl)), Some(SameOrigin));
    assert_eq!(at_most(None, Some(Origin)), Some(StrictOrigin));
    assert_eq!(at_most(Some(StrictOrigin), Some(SameOrigin)), Some(NoReferrer));
    assert_eq!(at_most(None, Some(StrictOrigin)), Some(StrictOrigin));
    let full = |p| crate::referrer::referer(ReferrerPolicy::Full, Some(&Url::parse("https://a.test/x?y").unwrap()), p, &Url::parse("https://a.test/z").unwrap());
    for a in [None, Some(NoReferrer), Some(SameOrigin), Some(Origin), Some(UnsafeUrl), Some(StrictOrigin)] {
        for b in [None, Some(NoReferrer), Some(SameOrigin), Some(Origin), Some(UnsafeUrl), Some(StrictOrigin)] {
            let m = at_most(a, b);
            // same origin, as an example: never more than either would send
            assert!(full(m).map_or(0, |s| s.len()) <= full(a).map_or(0, |s| s.len()).min(full(b).map_or(0, |s| s.len())), "{a:?} {b:?}");
        }
    }
}

#[test]
fn a_frame_below_a_document_of_another_site_is_third_party() {
    // (a local top: a secure context over plain HTTP, so a SameSite=None cookie is kept)
    let srv = serve(|h| match path_of(h) {
        "/set" => reply("200 OK", &[("Set-Cookie", "n=1; SameSite=None; Secure; Path=/")], ""),
        _ => reply("200 OK", &[], ""),
    });
    for (cfg, want) in [(local_cfg(), None), (open_cfg(), Some("n=1".to_string()))] {
        let svc = service(cfg);
        let top = srv.url("a.localhost", "/top");
        fetch(&svc, sub(&srv.url("a.localhost", "/set"), &top, ResourceKind::Image)).unwrap();
        let mut r = sub(&srv.url("a.localhost", "/below"), &top, ResourceKind::Image);
        r.initiator = Some(Url::parse(&srv.url("a.localhost", "/inner")).unwrap());
        r.foreign_ancestor = true;
        let _ = fetch(&svc, r);
        // first party only: third party, nothing; all allowed: SameSite=None goes cross-site
        assert_eq!(cookie_of(&srv, "/below"), want);
    }
}

#[test]
fn a_top_level_response_keeps_its_samesite_cookies_and_a_same_site_xhr_sends_them() {
    let srv = serve(|h| match path_of(h) {
        "/set" => reply("200 OK", &[("Set-Cookie", "strict=1; SameSite=Strict; Path=/"), ("Set-Cookie", "lax=1; SameSite=Lax; Path=/")], ""),
        _ => reply("200 OK", &[("Access-Control-Allow-Origin", "*")], ""),
    });
    let svc = service(local_cfg());
    let a = |path: &str| srv.url("site-a.test", path);
    // a link of another site (in a document below one of a third site) opens it in a tab: the
    // response is the tab's document, so it sets its SameSite cookies
    let mut link = Request::get(Url::parse(&a("/set")).unwrap(), ResourceKind::Document);
    link.navigated_by = Some(NavInitiator::Origin(Url::parse("http://site-b.test/page").unwrap()));
    link.foreign_ancestor = true;
    fetch(&svc, link).unwrap();
    // the tab's document asks its own site by script: both are sent
    let top = a("/top");
    let _ = fetch(&svc, script(&a("/xhr"), &top, FetchMode::Cors, Credentials::SameOrigin));
    let got = cookie_of(&srv, "/xhr").unwrap_or_default();
    assert!(got.contains("strict=1") && got.contains("lax=1"), "{got:?}");
}
