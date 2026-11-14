//! Regression tests for what the fuzz targets found, each with the bytes written out.

use crate::cookies::{CookieJar, Ctx};
use crate::cors::{filter_response_headers, preflight_passes};
use crate::dns::{decode_response, TYPE_A};
use crate::types::{Headers, Method};
use crate::url::{parse_data_url, Url, UrlError};

/// url.rs `parse_data_url` sliced the string at byte 5 without a char-boundary check.
/// Found as `foo:\xbe/h:1/p?q` (fuzz input 666f6f3abe2f683a312f703f71, read as UTF-8 lossily).
#[test]
fn regress_data_url_prefix_cut_inside_a_character() {
    assert_eq!(parse_data_url("data\u{e9}"), None);
    assert_eq!(parse_data_url("foo:\u{FFFD}/h:1/p?q"), None);
    assert_eq!(parse_data_url("in\0\u{e9}vis://x"), None);
    assert_eq!(parse_data_url("DATA:,a"), Some(("text/plain;charset=us-ascii".into(), b"a".to_vec())));
}

/// url.rs: a non-special (opaque) host was lower-cased before percent-encoding, so the
/// escapes `encode` writes in upper case came back lower-cased on a second parse: the
/// serialisation did not parse to the same URL. Found as `httcs://b\xc3\xbcpher.exa-ple`.
/// Fixed as the URL standard's opaque-host parser does it: the host is kept as written.
#[test]
fn regress_non_special_host_round_trips() {
    let u = Url::parse("httcs://b\u{fc}pher.exa-ple").unwrap();
    assert_eq!(u.as_str(), "httcs://b%C3%BCpher.exa-ple");
    assert_eq!(Url::parse(u.as_str()).unwrap(), u);
    // Existing escapes and letter case are kept.
    let u = Url::parse("foo://%c3%bc/").unwrap();
    assert_eq!(u.host(), "%c3%bc");
    assert_eq!(Url::parse(u.as_str()).unwrap(), u);
    let u = Url::parse("Foo://ExAmple/").unwrap();
    assert_eq!((u.scheme(), u.host()), ("foo", "ExAmple"));
    assert_eq!(Url::parse(u.as_str()).unwrap(), u);
    let u = Url::parse("foo://B%c3%bc.\u{e9}/").unwrap();
    assert_eq!(u.host(), "B%c3%bc.%C3%A9");
    assert_eq!(Url::parse(u.as_str()).unwrap(), u);
    assert_eq!(Url::parse("foo://a%zZ%4/").unwrap().host(), "a%zZ%4");
    // Special schemes are unchanged: lower-cased, escapes decoded, IDN applied.
    assert_eq!(Url::parse("HTTP://ExAmple/").unwrap().host(), "example");
    let idn = Url::parse("https://B%c3%bc.Example/").unwrap();
    assert!(idn.host().starts_with("xn--") && idn.host().ends_with(".example"));
    assert_eq!(idn.host(), Url::parse("https://b\u{fc}.example/").unwrap().host());
}

/// url.rs `punycode` costs (code points x distinct code points) per label, and the label
/// length was not bounded before it ran: a 4,000-character label took about 64 times as long
/// as a 500-character one. Such a host is over 253 bytes anyway and was rejected after.
#[test]
fn regress_long_idn_label_is_rejected_before_punycode() {
    let label: String = (0..4000).map(|i| char::from_u32(0x4e00 + i).unwrap()).collect();
    assert_eq!(Url::parse(&format!("https://{label}.example/")), Err(UrlError::InvalidHost));
    // Many short labels whose encoding passes 253 bytes: rejected as before.
    let many = "\u{e9}a.".repeat(200);
    assert_eq!(Url::parse(&format!("https://{many}example/")), Err(UrlError::InvalidHost));
    // A normal IDN still works.
    assert_eq!(Url::parse("https://b\u{fc}cher.example/").unwrap().host(), "xn--bcher-kva.example");
}

/// cookies.rs: the `Path` attribute was stored at any length (only name + value were
/// bounded), so 1,000 cookies a partition could each hold a megabyte from `document.cookie`.
/// Now a path over 1,024 bytes is ignored as RFC 6265bis section 5.6 says.
#[test]
fn regress_long_cookie_path_is_ignored() {
    let url = Url::parse("https://www.example.com/dir/page").unwrap();
    let ctx = Ctx { partition: "p", url: &url, cross_site: false, top_level_get: true, now: 0 };
    let mut jar = CookieJar::default();
    jar.store_from_script(&ctx, &format!("a=1; Path=/{}", "x".repeat(1_000_000)));
    jar.store(&ctx, &format!("b=2; Path=/{}", "y".repeat(1023)));
    assert_eq!(jar.count(), 2);
    assert!(jar.held().0 <= 4096 + 1024 + 256, "{} bytes held", jar.held().0);
    // The ignored attribute leaves the default path (/dir); a 1,024-byte path is kept.
    assert_eq!(jar.header_for(&ctx).as_deref(), Some("a=1"));
    let mut jar = CookieJar::default();
    let path = format!("/{}", "z".repeat(1023));
    jar.store(&ctx, &format!("c=3; Path={path}"));
    let deep = Url::parse(&format!("https://www.example.com{path}")).unwrap();
    assert_eq!(jar.header_for(&Ctx { url: &deep, ..ctx }).as_deref(), Some("c=3"));
}

/// cookies.rs: the default path (no `Path` attribute) is the request address's directory,
/// which pages and redirects choose: it was kept at any length. Over 1,024 bytes it is "/".
#[test]
fn regress_long_default_cookie_path_falls_back_to_root() {
    let long = Url::parse(&format!("https://www.example.com/{}/page", "d".repeat(100_000))).unwrap();
    let ctx = Ctx { partition: "p", url: &long, cross_site: false, top_level_get: true, now: 0 };
    let mut jar = CookieJar::default();
    jar.store(&ctx, "a=1");
    assert!(jar.held().0 <= 4096 + 1024 + 256, "{} bytes held", jar.held().0);
    let root = Url::parse("https://www.example.com/").unwrap();
    assert_eq!(jar.header_for(&Ctx { url: &root, ..ctx }).as_deref(), Some("a=1"), "path is /");
    // A directory of exactly 1,024 bytes is still the default path.
    let dir = format!("/{}", "e".repeat(1023));
    let at = Url::parse(&format!("https://www.example.com{dir}/page")).unwrap();
    let mut jar = CookieJar::default();
    jar.store(&Ctx { url: &at, ..ctx }, "b=2");
    assert_eq!(jar.header_for(&Ctx { url: &root, ..ctx }), None);
    let inside = Url::parse(&format!("https://www.example.com{dir}/x")).unwrap();
    assert_eq!(jar.header_for(&Ctx { url: &inside, ..ctx }).as_deref(), Some("b=2"));
}

/// dns.rs: every CNAME was kept, and a 2-byte compression pointer can stand for a 255-byte
/// name: a 56 KB answer held about 1 MB of names (about 18 times the message).
#[test]
fn regress_cname_names_do_not_amplify_a_message() {
    let mut m = vec![0, 0, 0x81, 0x80, 0, 1, 0x0f, 0xa0, 0, 0, 0, 0];
    for _ in 0..4 {
        m.push(63);
        m.extend(std::iter::repeat_n(b'a', 63));
    }
    m.extend_from_slice(&[0, 0, 1, 0, 1]);
    for _ in 0..4000 {
        m.extend_from_slice(&[0xC0, 12, 0, 5, 0, 1, 0, 0, 0, 60, 0, 2, 0xC0, 12]);
    }
    let ans = decode_response(&m, TYPE_A).unwrap();
    let held: usize = ans.cnames.iter().map(String::len).sum();
    assert!(held <= 16 * 256, "{held} bytes of names from a {}-byte message", m.len());
    assert_eq!(ans.cnames.len(), 16);
    // A bad name past the cap is still an error, as before.
    let mut bad = m.clone();
    bad.extend_from_slice(&[0xC0, 12, 0, 5, 0, 1, 0, 0, 0, 60, 0, 2, 0xC0, 0xff]);
    bad[6..8].copy_from_slice(&4001u16.to_be_bytes());
    assert!(decode_response(&bad, TYPE_A).is_err());
}

/// cors.rs: `Access-Control-Expose-Headers` and `-Allow-Headers` lists were searched once per
/// response field / requested name: work grew with the product of two server-chosen counts
/// (2,000 fields against 2,000 names: x40 the time of 250 against 250).
#[test]
fn regress_cors_lists_are_sets() {
    let mut h = Headers::new();
    for i in 0..3000 {
        h.push(format!("x-h{i}"), "v");
    }
    let list: Vec<String> = (0..3000).map(|i| format!("X-H{}", i * 2)).collect();
    h.push("Access-Control-Expose-Headers", list.join(", "));
    h.push("Access-Control-Allow-Headers", list.join(", "));
    h.push("Access-Control-Allow-Origin", "*");
    h.push("Access-Control-Allow-Methods", "PUT");
    let mut f = h.clone();
    filter_response_headers(&mut f, true, false);
    // The even ones are exposed; the access-control fields are not.
    assert_eq!(f.len(), 1500);
    let mut names: Vec<String> = (0..3000).map(|i| format!("x-h{}", i * 2)).collect();
    assert!(preflight_passes(204, &h, "https://a", false, Method::Put, &names));
    names.push("x-h1".into());
    assert!(!preflight_passes(204, &h, "https://a", false, Method::Put, &names));
}
