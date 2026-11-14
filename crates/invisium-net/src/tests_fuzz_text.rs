//! Fuzz targets: the address parser and serialiser (with redirect resolution, `data:` URLs,
//! percent-decoding and the public-suffix / tracker lookups on hosts), `Set-Cookie` storage
//! and cookie matching.

use crate::cookies::{CookieJar, Ctx};
use crate::psl::{is_tracker, registrable_domain, same_site};
use crate::tests_fuzz::{assert_scales, run, Mutator, Rng};
use crate::url::{parse_data_url, percent_decode, Url};

const URLS: &[&str] = &[
    "https://user:pa%20ss@www.Example.COM:8443/a/./b/../c%2e/%2E%2e/d?q=1&r=%zz#frag#more",
    "http://[2001:db8::1]:80/x", "http://127.0.0.1/", "https://bücher.example/straße?ü#ü",
    "file:///C:/dir\\file.txt", "file://host/share", "data:text/plain;base64,SGVsbG8=",
    "data:,a%20b", "foo://h:1/p?q", "mailto:a@b", "javascript:alert(1)", "ws://a.b/c",
    "HTTP://A.B\\c\\d", "https://xn--bcher-kva.example/", "https://a.co.uk/", "blob:x",
    "http://a/b/c/d;p?q", "invis://settings", "https://x.doubleclick.net/p", "  http://a/\t\n",
];

const REFS: &[&str] = &["g", "./g", "../g", "//g", "/g", "?y", "#s", "g;x?y#s", "", "..", "../../../g", "\\\\x\\y", "https:g", "http:/g"];

fn same(a: &Url, b: &Url) -> bool {
    a == b
        && a.scheme() == b.scheme()
        && a.host() == b.host()
        && a.port() == b.port()
        && a.path() == b.path()
        && a.query() == b.query()
        && a.fragment() == b.fragment()
}

/// Parse, serialise, parse again: the same value, and the serialisation is printable ASCII
/// (spaces only in an opaque path such as `data:`, as the URL standard keeps them).
fn round_trip(u: &Url, input_len: usize) {
    let s = u.as_str();
    let opaque = u.host().is_empty() && u.scheme() != "file";
    assert!(s.bytes().all(|b| b.is_ascii_graphic() || (opaque && b == b' ')), "serialisation not printable: {s:?}");
    assert!(s.len() <= 12 * input_len + 64, "serialisation of {} bytes from {input_len}", s.len());
    let again = Url::parse(s).unwrap_or_else(|e| panic!("own serialisation {s:?} rejected: {e}"));
    assert!(same(u, &again), "round trip changed {s:?} into {:?}", again.as_str());
    let _ = (u.origin(), u.request_target(), u.referrer_string(), u.without_fragment(), u.host_port());
    let _ = (registrable_domain(u.host()), is_tracker(u.host()));
    let _ = (crate::privnet::host_is_local(u.host()), crate::connect::check_dns_name(u.host()));
}

fn check_url(input: &[u8]) {
    let s = String::from_utf8_lossy(input);
    let decoded = percent_decode(&s);
    assert!(decoded.len() <= s.len());
    if let Some((mime, body)) = parse_data_url(&s) {
        assert!(body.len() <= s.len() && mime.len() <= s.len() + 30);
    }
    let parsed = Url::parse(&s);
    if let Ok(u) = &parsed {
        round_trip(u, s.len());
    }
    // As a redirect target against a few bases.
    for base in ["https://a.example/dir/page?x#y", "foo://h/p", "mailto:x"] {
        let base = Url::parse(base).unwrap();
        if let Ok(j) = base.join(&s) {
            round_trip(&j, s.len() + base.as_str().len());
            let _ = same_site(&base, &j);
        }
    }
    if let Ok(u) = parsed {
        for r in REFS {
            if let Ok(j) = u.join(r) {
                round_trip(&j, s.len() + r.len());
            }
        }
    }
}

#[test]
fn fuzz_url() {
    let m = Mutator { lens: &[], max_len: 20_000 };
    run(
        "url",
        6000,
        1,
        |rng| {
            let (a, b) = (rng.pick(URLS).as_bytes(), rng.pick(URLS).as_bytes());
            if rng.one_in(10) { a.to_vec() } else { m.mutate(rng, a, b) }
        },
        check_url,
    );
}

#[test]
fn url_host_work_is_linear() {
    // One long non-ASCII host label (distinct code points: the worst case for punycode).
    let host = |n: usize| -> String {
        let label: String = (0..n).map(|i| char::from_u32(0x4e00 + i as u32).unwrap()).collect();
        format!("https://{label}.example/")
    };
    let (small, large) = (host(500), host(4000));
    assert_scales("long IDN label", 1, 24.0, |k| {
        let _ = Url::parse(if k == 1 { &small } else { &large });
    });
}

const COOKIES: &[&str] = &[
    "a=1; Domain=example.com; Path=/", "b=2", "c=3; Domain=com", "d=4; Secure; HttpOnly",
    "e=5; Max-Age=0", "f=6; Expires=Thu, 01 Jan 1970 00:00:10 GMT", "g=7; SameSite=None; Secure",
    "__Host-h=8; Secure; Path=/", "__Secure-i=9; Secure; Domain=.www.example.com",
    "j=10; Expires=Sun, 06-Nov-94 08:49:37 GMT; Max-Age=99999999999999999999",
    "k=11; Path=/a/b; SameSite=Strict", "l=; Domain=WWW.EXAMPLE.COM.", "m=12; Domain=127.0.0.1",
];

fn check_cookies(input: &[u8]) {
    let text = String::from_utf8_lossy(input);
    let mut jar = CookieJar::default();
    let urls: Vec<Url> = ["https://www.example.com/a/b", "http://www.example.com/", "http://127.0.0.1/x", "https://sub.www.example.com/a"]
        .iter()
        .map(|u| Url::parse(u).unwrap())
        .collect();
    for (i, line) in text.split('\n').enumerate() {
        let url = &urls[i % urls.len()];
        let ctx = Ctx { partition: "example.com", url, cross_site: i % 3 == 1, top_level_get: i % 2 == 0, now: 1_700_000_000 };
        if i % 5 == 4 {
            jar.store_from_script(&ctx, line);
        } else {
            jar.store(&ctx, line);
        }
    }
    let (largest, total) = jar.held();
    // name + value <= 4096, path <= 1024 (RFC 6265bis), domain no longer than a host.
    assert!(largest <= 4096 + 1024 + 256, "a cookie holds {largest} bytes");
    assert!(jar.count() <= 1000 && total <= jar.count() * (4096 + 1024 + 256));
    for url in &urls {
        for cross in [false, true] {
            let ctx = Ctx { partition: "example.com", url, cross_site: cross, top_level_get: true, now: 1_700_000_000 };
            if let Some(h) = jar.header_for(&ctx) {
                assert!(!h.bytes().any(|b| b < 0x20 && b != b'\t'), "control byte in Cookie header");
            }
            let _ = jar.script_string(&ctx);
        }
    }
}

#[test]
fn fuzz_cookies() {
    let m = Mutator { lens: &[], max_len: 30_000 };
    run(
        "cookies",
        3000,
        1,
        |rng| {
            let pick = |rng: &mut Rng| -> Vec<u8> {
                (0..1 + rng.below(6)).map(|_| *rng.pick(COOKIES)).collect::<Vec<_>>().join("\n").into_bytes()
            };
            let (a, b) = (pick(rng), pick(rng));
            if rng.one_in(10) { a } else { m.mutate(rng, &a, &b) }
        },
        check_cookies,
    );
}
