//! Public-suffix matcher: rule kinds, the generic second-level heuristic and the cookie rule.

use super::{is_public_suffix, registrable_domain, same_site};
use crate::cookies::{CookieJar, Ctx};
use crate::lists::{EXCEPTION_RULES, PUBLIC_SUFFIXES, WILDCARD_SUFFIXES};
use crate::url::Url;

fn site(a: &str, b: &str) -> bool {
    same_site(&Url::parse(a).unwrap(), &Url::parse(b).unwrap())
}

#[test]
fn tables_are_sorted_lower_case_and_unique() {
    for t in [PUBLIC_SUFFIXES, WILDCARD_SUFFIXES, EXCEPTION_RULES] {
        assert!(t.windows(2).all(|w| w[0] < w[1]), "unsorted or duplicate");
        assert!(t.iter().all(|e| !e.bytes().any(|b| b.is_ascii_uppercase())));
    }
}

#[test]
fn unknown_country_second_level_is_a_suffix() {
    assert_eq!(registrable_domain("a.b.com.kw"), "b.com.kw");
    assert_eq!(registrable_domain("evil.com.kw"), "evil.com.kw");
    assert!(!site("https://evil.com.kw/", "https://bank.com.kw/"));
    assert!(site("https://www.bank.com.kw/", "https://login.bank.com.kw/"));
    for s in ["com.kw", "co.tz", "com.qa", "com.gh", "gov.xy", "ac.xy", "edu.zz", "co.ug"] {
        assert!(is_public_suffix(s), "{s}");
        assert_eq!(registrable_domain(&format!("x.{s}")), format!("x.{s}"));
    }
    // The heuristic is only for two-letter top-level names and the generic labels.
    assert_eq!(registrable_domain("a.com.museum"), "com.museum");
    assert_eq!(registrable_domain("a.shop.kw"), "shop.kw");
    // Flat registries are left alone.
    assert_eq!(registrable_domain("mail.web.de"), "web.de");
    assert!(!is_public_suffix("web.de"));
}

#[test]
fn wildcard_and_exception_rules() {
    // *.ck with !www.ck
    assert_eq!(registrable_domain("www.ck"), "www.ck");
    assert_eq!(registrable_domain("a.www.ck"), "www.ck");
    assert!(!is_public_suffix("www.ck"));
    assert!(is_public_suffix("y.ck"));
    assert_eq!(registrable_domain("y.ck"), "y.ck");
    assert_eq!(registrable_domain("x.y.ck"), "x.y.ck");
    assert_eq!(registrable_domain("a.x.y.ck"), "x.y.ck");
    // *.bd, *.np: every second level is a suffix.
    assert_eq!(registrable_domain("shop.com.bd"), "shop.com.bd");
    assert_eq!(registrable_domain("a.shop.anything.np"), "shop.anything.np");
    assert!(!site("https://a.com.bd/", "https://b.com.bd/"));
    // *.kobe.jp with !city.kobe.jp
    assert_eq!(registrable_domain("www.city.kobe.jp"), "city.kobe.jp");
    assert_eq!(registrable_domain("a.b.ward.kobe.jp"), "b.ward.kobe.jp");
    // Wildcard under a private suffix.
    assert_eq!(registrable_domain("a.ec2-1-2-3-4.compute-1.amazonaws.com"), "a.ec2-1-2-3-4.compute-1.amazonaws.com");
}

#[test]
fn common_cases_case_and_trailing_dot() {
    assert_eq!(registrable_domain("a.b.example.co.uk"), "example.co.uk");
    assert_eq!(registrable_domain("www.example.com"), "example.com");
    assert_eq!(registrable_domain("WWW.Example.COM."), "Example.COM");
    assert_eq!(registrable_domain("x.Example.CO.UK"), "Example.CO.UK");
    assert!(is_public_suffix("CO.UK."));
    assert_eq!(registrable_domain("com"), "com");
    assert_eq!(registrable_domain("localhost"), "localhost");
    assert_eq!(registrable_domain("a.unknowntld"), "a.unknowntld");
    // Punycode forms as the URL parser stores them.
    assert_eq!(registrable_domain("www.xn--bcher-kva.example"), "xn--bcher-kva.example");
    assert!(!site("https://a.github.io/", "https://b.github.io/"));
    assert!(site("https://x.a.github.io/", "https://a.github.io/"));
    for s in ["eu.org", "duckdns.org", "myshopify.com", "wixsite.com", "pages.dev", "vercel.app"] {
        assert!(is_public_suffix(s), "{s}");
    }
    assert!(!site("https://a.myshopify.com/", "https://b.myshopify.com/"));
}

#[test]
fn ip_addresses_have_no_registrable_domain() {
    assert_eq!(registrable_domain("127.0.0.1"), "127.0.0.1");
    assert_eq!(registrable_domain("10.0.0.1."), "10.0.0.1");
    assert_eq!(registrable_domain("[::1]"), "[::1]");
    assert!(!site("https://10.0.0.1/", "https://10.0.0.2/"));
    assert!(site("https://10.0.0.1/", "https://10.0.0.1:8080/"));
    assert!(!is_public_suffix("1.2.3.4"));
}

fn stored(host_url: &str, header: &str) -> usize {
    let url = Url::parse(host_url).unwrap();
    let ctx = Ctx { partition: "p", url: &url, cross_site: false, top_level_get: true, now: 0 };
    let mut jar = CookieJar::default();
    jar.store(&ctx, header);
    jar.count()
}

#[test]
fn cookie_domain_on_a_public_suffix_is_refused() {
    assert_eq!(stored("https://evil.com.kw/", "a=1; Domain=com.kw"), 0);
    assert_eq!(stored("https://evil.co.tz/", "a=1; Domain=co.tz"), 0);
    assert_eq!(stored("https://a.b.ck/", "a=1; Domain=b.ck"), 0);
    assert_eq!(stored("https://a.github.io/", "a=1; Domain=github.io"), 0);
    assert_eq!(stored("https://x.myshopify.com/", "a=1; Domain=myshopify.com"), 0);
    // Registrable domains still work.
    assert_eq!(stored("https://www.bank.com.kw/", "a=1; Domain=bank.com.kw"), 1);
    assert_eq!(stored("https://a.www.ck/", "a=1; Domain=www.ck"), 1);
    assert_eq!(stored("https://www.example.co.uk/", "a=1; Domain=example.co.uk"), 1);
}
