//! Referrer policies (`referrer.rs`) and the private-network rule for the redirects of a tab's
//! own navigations, against local listeners.

use crate::referrer::referer;
use crate::tests_cors::{hdr, reply};
use crate::tests_service::*;
use crate::*;


fn u(s: &str) -> Url {
    Url::parse(s).unwrap()
}

#[test]
fn every_policy_sends_at_most_what_the_default_would() {
    use RefPolicy::*;
    let from = u("https://www.site-a.test/page?q=1#frag");
    let full = Some("https://www.site-a.test/page?q=1".to_string());
    let origin = Some("https://www.site-a.test/".to_string());
    let (same, cross_origin, cross_site, down) =
        (u("https://www.site-a.test/x"), u("https://img.site-a.test/x"), u("https://site-b.test/x"), u("http://site-b.test/x"));
    // (policy, same origin, another origin of the site, another site, a plain-HTTP address)
    let table = [
        (None, [&full, &origin, &origin, &None]),
        (Some(StrictOriginWhenCrossOrigin), [&full, &origin, &origin, &None]),
        (Some(NoReferrer), [&None, &None, &None, &None]),
        (Some(SameOrigin), [&full, &None, &None, &None]),
        (Some(Origin), [&origin, &origin, &origin, &None]),
        (Some(StrictOrigin), [&origin, &origin, &origin, &None]),
        // asking for more than the default gets the default
        (Some(UnsafeUrl), [&full, &origin, &origin, &None]),
        (Some(NoReferrerWhenDowngrade), [&full, &origin, &origin, &None]),
        (Some(OriginWhenCrossOrigin), [&full, &origin, &origin, &None]),
    ];
    for (policy, want) in table {
        for (to, want) in [&same, &cross_origin, &cross_site, &down].into_iter().zip(want) {
            assert_eq!(&referer(ReferrerPolicy::Full, Some(&from), policy, to), want, "{policy:?} -> {to:?}");
        }
    }
    // the standard's own table, before the cap (same origin, cross-origin, downgrade)
    use crate::referrer::{standard, Sends};
    let (n, o, f) = (Sends::Nothing, Sends::Origin, Sends::Full);
    for (p, want) in [
        (NoReferrer, [n, n, n]),
        (NoReferrerWhenDowngrade, [f, f, n]),
        (Origin, [o, o, o]),
        (OriginWhenCrossOrigin, [f, o, o]),
        (SameOrigin, [f, n, n]),
        (StrictOrigin, [o, o, n]),
        (StrictOriginWhenCrossOrigin, [f, o, n]),
        (UnsafeUrl, [f, f, f]),
    ] {
        assert_eq!([standard(p, true, false), standard(p, false, false), standard(p, false, true)], want, "{p:?}");
    }
    // the user's setting caps it further; a document of no web address sends nothing
    assert_eq!(referer(ReferrerPolicy::Never, Some(&from), Some(UnsafeUrl), &same), None);
    assert_eq!(referer(ReferrerPolicy::OriginOnCrossSite, Some(&from), None, &cross_site), origin);
    assert_eq!(referer(ReferrerPolicy::Full, Some(&u("data:text/html,x")), Some(UnsafeUrl), &same), None);
    // the same, on plain HTTP: no downgrade there, the same caps
    let plain = u("http://site-a.test/p?x");
    assert_eq!(referer(ReferrerPolicy::Full, Some(&plain), Some(UnsafeUrl), &u("http://site-b.test/")), Some("http://site-a.test/".into()));
    assert_eq!(referer(ReferrerPolicy::Full, Some(&plain), Some(NoReferrerWhenDowngrade), &u("http://site-a.test/y")), Some("http://site-a.test/p?x".into()));
}

#[test]
fn the_policy_is_applied_again_at_every_hop() {
    let srv = serve(|h| match path_of(h) {
        "/bounce" => {
            let port = hdr(h, "Host").and_then(|v| v.rsplit(':').next()).unwrap_or("").to_string();
            reply("302 Found", &[("Location", &format!("http://site-b.test:{port}/echo"))], "")
        }
        _ => reply("200 OK", &[], "ok"),
    });
    let svc = service(local_cfg());
    let page = srv.url("site-a.test", "/page?secret=1");
    for policy in [None, Some(RefPolicy::UnsafeUrl)] {
        let mut r = sub(&srv.url("site-a.test", "/bounce"), &page, ResourceKind::Image);
        r.referrer = Some(u(&page));
        r.referrer_policy = policy;
        fetch(&svc, r).unwrap();
    }
    let mut r = sub(&srv.url("site-a.test", "/bounce"), &page, ResourceKind::Image);
    r.referrer = Some(u(&page));
    r.referrer_policy = Some(RefPolicy::NoReferrer);
    fetch(&svc, r).unwrap();
    let heads = srv.heads();
    let referer = |i: usize| hdr(&heads[i], "Referer").map(str::to_string);
    for i in [0, 2] {
        // the same origin first: all of it; then another site: only the origin
        assert_eq!(referer(i), Some(page.clone()));
        assert_eq!(referer(i + 1), Some(format!("http://site-a.test:{}/", srv.port)));
    }
    assert_eq!((referer(4), referer(5)), (None, None));
}

#[test]
fn a_public_address_the_user_opened_never_redirects_into_the_local_network() {
    let srv = serve(|h| {
        let port = hdr(h, "Host").and_then(|v| v.rsplit(':').next()).unwrap_or("").to_string();
        match path_of(h) {
            "/to-local" => reply("302 Found", &[("Location", &format!("http://127.0.0.1:{port}/router"))], ""),
            "/to-public" => reply("302 Found", &[("Location", &format!("http://site-a.test:{port}/to-local"))], ""),
            "/to-other-local" => reply("302 Found", &[("Location", &format!("http://a.localhost:{port}/router"))], ""),
            "/to-name" => reply("302 Found", &[("Location", &format!("http://intranet.test:{port}/router"))], ""),
            _ => reply("200 OK", &[], "router"),
        }
    });
    let svc = service(local_cfg());
    // a name that resolves to a local address (refused when connecting, not by its look)
    svc.map_host("intranet.test", std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
    let user = |url: &str| fetch(&svc, Request::get(u(url), ResourceKind::Document));
    // typed or bookmarked public address -> local: refused, nothing reaches the local one; the
    // error names the exact address refused, as the user's own navigation
    let refused = NetError::LocalNetwork { to: srv.url("127.0.0.1", "/router"), by_user: true };
    assert_eq!(user(&srv.url("site-a.test", "/to-local")).err(), Some(refused.clone()));
    // local -> public -> local: refused at the second redirect
    assert_eq!(user(&srv.url("127.0.0.1", "/to-public")).err(), Some(refused));
    let by_name = NetError::LocalNetwork { to: srv.url("intranet.test", "/router"), by_user: true };
    assert_eq!(user(&srv.url("site-a.test", "/to-name")).err(), Some(by_name));
    assert!(!srv.heads().iter().any(|h| path_of(h) == "/router"), "{:?}", srv.heads());
    // a local address the user opened, and redirects between local addresses: allowed
    assert_eq!(user(&srv.url("127.0.0.1", "/router")).unwrap().body, b"router");
    assert_eq!(user(&srv.url("127.0.0.1", "/to-other-local")).unwrap().body, b"router");
}

#[test]
fn redirects_between_local_addresses_are_followed_behind_a_proxy() {
    let srv = serve(|h| {
        let port = hdr(h, "Host").and_then(|v| v.rsplit(':').next()).unwrap_or("").to_string();
        match path_of(h) {
            "/to-local" => reply("302 Found", &[("Location", &format!("http://127.0.0.1:{port}/router"))], ""),
            "/to-other-local" => reply("302 Found", &[("Location", &format!("http://a.localhost:{port}/router"))], ""),
            _ => reply("200 OK", &[], "router"),
        }
    });
    let (http, _) = crate::tests_m2::fake_connect_proxy(None);
    let (socks, _) = crate::tests_m2::fake_socks5(None);
    for proxy in [ProxyConfig::Http { host: "127.0.0.1".into(), port: http, auth: None }, ProxyConfig::Socks5 { host: "127.0.0.1".into(), port: socks, auth: None }] {
        let svc = service(NetConfig { proxy: proxy.clone(), ..local_cfg() });
        let user = |url: &str| fetch(&svc, Request::get(u(url), ResourceKind::Document));
        // a local address to another: a hop is local by its address, whatever the route
        let got = user(&srv.url("127.0.0.1", "/to-other-local"));
        assert_eq!(got.map(|r| r.body), Ok(b"router".to_vec()), "{proxy:?}");
        // a public one to a local one: still refused
        let refused = NetError::LocalNetwork { to: srv.url("127.0.0.1", "/router"), by_user: true };
        assert_eq!(user(&srv.url("site-a.test", "/to-local")).err(), Some(refused), "{proxy:?}");
    }
}
