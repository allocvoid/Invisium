//! Registrable-domain (eTLD+1) computation and tracker-host matching over the embedded tables.
//!
//! The public-suffix matcher follows the Public Suffix List algorithm: plain rules, wildcard
//! rules (`*.x`, table `WILDCARD_SUFFIXES` stores `x`) and exception rules (`!y.x`, table
//! `EXCEPTION_RULES` stores `y.x`); an exception beats everything, otherwise the longest
//! matching rule wins, and the implicit `*` rule makes any unknown top-level label a suffix.
//! Matching ignores ASCII case and one trailing dot. Hosts are compared in the form the URL
//! parser stores them (IDNA / punycode `xn--` labels), which is the form the tables use.
//!
//! The embedded list is a subset, so a fail-safe heuristic (`GENERIC_SECOND_LEVEL`) adds
//! `<generic label>.<two-letter country code>` suffixes the list does not know.

use crate::lists::{EXCEPTION_RULES, PUBLIC_SUFFIXES, TRACKERS, WILDCARD_SUFFIXES};
use crate::url::Url;
use std::cmp::Ordering;

/// HEURISTIC, not registry data: second-level labels that country-code registries commonly
/// open for public registration (`com.kw`, `co.tz`, `gov.xx`, `ac.xx` ...). Under a
/// two-letter top-level label that is not in `FLAT_CCTLDS`, `<label>.<cc>` counts as a public
/// suffix even when the embedded list lacks it. This errs towards "is a suffix": a wrong hit
/// only splits one real site into several (e.g. `www.in.gr` and `mail.in.gr` stop being
/// same-site and `in.gr` can no longer be a cookie `Domain=`), it never joins two sites.
/// The explicit tables (and their exception rules) always win over it.
const GENERIC_SECOND_LEVEL: &[&str] = &[
    "ac", "biz", "co", "com", "edu", "firm", "gen", "go", "gob", "gouv", "gov", "govt", "ind",
    "info", "int", "k12", "ltd", "me", "mil", "ne", "net", "nic", "nom", "or", "org", "plc",
    "press", "pro", "res", "sch", "tv", "web",
];

/// Country-code top-level names whose registry is flat (names are registered directly under
/// them, the few structured second levels are listed explicitly), so the heuristic above is
/// not applied there: it would otherwise split large real sites such as `web.<one of these>`.
const FLAT_CCTLDS: &[&str] = &["be", "ch", "de", "dk", "eu", "li", "nl"];

fn is_ip(host: &str) -> bool {
    if host.starts_with('[') || host.contains(':') || host.parse::<std::net::Ipv4Addr>().is_ok() {
        return true;
    }
    // Fail safe: a numeric last label is an IPv4 form (shorthand, hex) that never has a
    // registrable domain; such hosts are matched exactly.
    let last = host.rsplit('.').next().unwrap_or("");
    !last.is_empty() && (last.bytes().all(|b| b.is_ascii_digit()) || last.starts_with("0x") || last.starts_with("0X"))
}

fn label_starts(h: &str) -> Vec<usize> {
    let mut starts = vec![0];
    starts.extend(h.bytes().enumerate().filter(|&(_, b)| b == b'.').map(|(i, _)| i + 1));
    starts
}

/// Byte order of a (lower-case) table entry against `s` with ASCII case folded.
fn cmp_folded(entry: &str, s: &str) -> Ordering {
    entry.bytes().cmp(s.bytes().map(|b| b.to_ascii_lowercase()))
}

fn listed(table: &[&str], s: &str) -> bool {
    table.binary_search_by(|e| cmp_folded(e, s)).is_ok()
}

fn heuristic_suffix(s: &str) -> bool {
    let Some((second, tld)) = s.split_once('.') else { return false };
    tld.len() == 2
        && tld.bytes().all(|b| b.is_ascii_alphabetic())
        && !listed(FLAT_CCTLDS, tld)
        && listed(GENERIC_SECOND_LEVEL, second)
}

/// Index into `starts` of the label where the public suffix of `h` begins.
fn suffix_index(h: &str, starts: &[usize]) -> usize {
    let n = starts.len();
    // Exception rules win: the suffix is the rule minus its leftmost label.
    if let Some(i) = (0..n).find(|&i| listed(EXCEPTION_RULES, &h[starts[i]..])) {
        return (i + 1).min(n - 1);
    }
    // Longest explicit rule (plain, or wildcard `*.x` matching one label before `x`).
    let explicit = (0..n).find(|&i| {
        listed(PUBLIC_SUFFIXES, &h[starts[i]..]) || (i + 1 < n && listed(WILDCARD_SUFFIXES, &h[starts[i + 1]..]))
    });
    // The heuristic only ever adds the two-label `<generic>.<cc>` form.
    let heuristic = (n >= 2 && heuristic_suffix(&h[starts[n - 2]..])).then(|| n - 2);
    match (explicit, heuristic) {
        (Some(e), Some(g)) => e.min(g),
        (Some(e), None) => e,
        (None, Some(g)) => g,
        // Implicit `*` rule: the last label.
        (None, None) => n - 1,
    }
}

/// eTLD+1 of `host`. IP addresses, single-label hosts and hosts that are themselves a public
/// suffix are returned unchanged (without one trailing dot).
pub fn registrable_domain(host: &str) -> &str {
    let h = host.strip_suffix('.').unwrap_or(host);
    if h.is_empty() || is_ip(h) {
        return h;
    }
    let starts = label_starts(h);
    let si = suffix_index(h, &starts);
    if si == 0 {
        return h;
    }
    &h[starts[si - 1]..]
}

/// True when `domain` is a public suffix (listed, matched by a wildcard and not excepted,
/// a bare single-label TLD, or a heuristic `<generic>.<cc>` name).
pub(crate) fn is_public_suffix(domain: &str) -> bool {
    let d = domain.strip_suffix('.').unwrap_or(domain);
    if d.is_empty() {
        return true;
    }
    if is_ip(d) {
        return false;
    }
    suffix_index(d, &label_starts(d)) == 0
}

/// Same registrable domain; IP hosts must match exactly. Host-less URLs are never same-site.
pub fn same_site(a: &Url, b: &Url) -> bool {
    if a.host().is_empty() || b.host().is_empty() {
        return false;
    }
    if is_ip(a.host()) || is_ip(b.host()) {
        return a.host() == b.host();
    }
    registrable_domain(a.host()).eq_ignore_ascii_case(registrable_domain(b.host()))
}

/// True when `host` or any parent domain of it is on the embedded tracker list.
pub(crate) fn is_tracker(host: &str) -> bool {
    let h = host.strip_suffix('.').unwrap_or(host);
    if h.is_empty() || is_ip(h) {
        return false;
    }
    label_starts(h).into_iter().any(|s| listed(TRACKERS, &h[s..]))
}

#[cfg(test)]
#[path = "tests_psl.rs"]
mod tests_psl;
