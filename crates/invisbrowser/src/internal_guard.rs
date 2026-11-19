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

/// A new token: 32 hex digits (128 bits).
///
/// Randomness: the application has no direct source of operating-system randomness (its TLS
/// provider's generator is private to the network crate). The standard library's
/// `RandomState` is keyed from the operating system's generator; each block here is that
/// keyed SipHash of a counter under a fresh key, as the engine does for
/// `crypto.getRandomValues` (`natives_env.rs::os_random`). To be replaced by a platform RNG.
pub fn new_token() -> String {
    use std::collections::hash_map::RandomState;
    use std::fmt::Write;
    use std::hash::{BuildHasher, Hasher};
    let mut out = String::with_capacity(32);
    for counter in 0..2u64 {
        let mut h = RandomState::new().build_hasher();
        h.write_u64(counter);
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
        let _ = write!(out, "{:016x}", h.finish());
    }
    out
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
