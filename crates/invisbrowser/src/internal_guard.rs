//! Guards on the actions internal pages carry (`invis://settings/set`, `invis://history/clear`,
//! `invis://bookmarks/remove`, ...), in addition to `loader::page_may_open` (only the browser's
//! own pages may open `invis:` addresses):
//!
//! - a per-run token: every action link and form the internal pages generate carries `t=<token>`,
//!   and an action runs only when it matches (compared in constant time). An action address
//!   typed, pasted or replayed from an older run opens the plain page instead. Web content never
//!   sees the token: it cannot load, frame or read an internal page, and those pages run no
//!   script and send no referrer.
//! - addresses from outside the browser (the command line, another program) open the plain
//!   internal page and never run an action (`from_outside`).

use crate::loader::query_param;

/// The query parameter that carries the token.
pub const TOKEN_PARAM: &str = "t";

/// A new token: 32 hex digits (128 bits) from the operating system's generator
/// (`invisium::platform::random`). If the system refuses there is no token worth having and
/// no weaker substitute: the browser stops with a message (`new_token` panics loudly).
pub fn new_token() -> String {
    token_from(invisium::platform::random::bytes(16)).expect("the operating system's random generator failed: no action token can be made")
}

/// The token for 16 random bytes; `None` without them (the generator failed).
fn token_from(bytes: Option<Vec<u8>>) -> Option<String> {
    use std::fmt::Write;
    let bytes = bytes.filter(|b| b.len() == 16)?;
    let mut out = String::with_capacity(32);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    Some(out)
}

/// Equal, in time that depends only on the lengths.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Does the action address `url` carry the run's `token`? Never with an empty token (as in
/// headless runs: there no action runs at all).
pub fn token_ok(url: &str, token: &str) -> bool {
    !token.is_empty() && query_param(url, TOKEN_PARAM).is_some_and(|t| same(t.as_bytes(), token.as_bytes()))
}

/// An address handed to the browser from outside (the command line). An `invis:` address
/// becomes its plain page (`invis://history/clear?range=all` -> `invis://history`); anything
/// else is left as it is.
pub fn from_outside(input: &str) -> String {
    let t = input.trim_start_matches(|c: char| c.is_whitespace() || c.is_control());
    if t.len() < 6 || !t[..6].eq_ignore_ascii_case("invis:") {
        return input.to_string();
    }
    let name: String = t[6..].trim_start_matches('/').chars().take_while(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
    if name.is_empty() {
        "invis://newtab".to_string()
    } else {
        format!("invis://{name}")
    }
}

/// An address as the window may show or copy it (status line, "Copy link address"): an
/// internal page's plain address as it is; an action address, or any other `invis:` address
/// with more than the page's name (it may carry the run's token), never: `None`.
pub fn shown_address(url: &str) -> Option<String> {
    let t = url.trim_start_matches(|c: char| c.is_whitespace() || c.is_control());
    let internal = t.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("invis:"));
    if !internal {
        return Some(url.to_string());
    }
    let plain = from_outside(t);
    plain.eq_ignore_ascii_case(t.trim_end_matches('/')).then_some(plain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_is_32_hex_digits_from_the_system_generator() {
        let t = new_token();
        assert_eq!(t.len(), 32);
        assert!(t.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert_ne!(t, new_token());
        assert_eq!(token_from(Some((0..16).collect())).as_deref(), Some("000102030405060708090a0b0c0d0e0f"));
    }

    #[test]
    fn no_system_randomness_means_no_token() {
        assert_eq!(token_from(None), None);
        assert_eq!(token_from(Some(vec![7; 15])), None);
    }

    #[test]
    fn action_addresses_and_the_token_are_never_shown() {
        assert_eq!(shown_address("https://a.test/?t=1").as_deref(), Some("https://a.test/?t=1"));
        assert_eq!(shown_address("invis://history").as_deref(), Some("invis://history"));
        assert_eq!(shown_address("INVIS://history/").as_deref(), Some("invis://history"));
        for bad in ["invis://settings/set?id=x&value=1&t=0123", "invis://history/clear?range=all&t=ab", "invis://history?q=x", " invis:settings/set?t=1", "invis://bookmarks/remove?url=x"] {
            assert_eq!(shown_address(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_old_hash_key_stretcher_is_gone() {
        let needle = concat!("Random", "State");
        let here = include_str!("internal_guard.rs");
        let tests_at = here.find("#[cfg(test)]").unwrap_or(here.len());
        assert!(!here[..tests_at].contains(needle));
    }
}
