//! Why subresources failed, by class, for `--dump` (counts) and `--console` (addresses).
//!
//! Classes: the HTTP status the server answered with, refused by the browser's policy,
//! a decode error by picture format, too large, timed out, no connection, and other.

use invisium_net::NetError;
use std::collections::BTreeMap;

/// Most failed addresses kept for `--console`.
const MAX_URLS: usize = 200;

/// The picture format the bytes start with (for decode errors).
pub fn sniff(body: &[u8]) -> &'static str {
    let starts = |m: &[u8]| body.starts_with(m);
    if starts(b"\x89PNG") {
        "png"
    } else if starts(b"\xff\xd8\xff") {
        "jpeg"
    } else if starts(b"GIF8") {
        "gif"
    } else if body.len() >= 12 && &body[..4] == b"RIFF" && &body[8..12] == b"WEBP" {
        "webp"
    } else if body.len() >= 12 && &body[4..8] == b"ftyp" && (&body[8..12] == b"avif" || &body[8..12] == b"avis") {
        "avif"
    } else if starts(b"BM") {
        "bmp"
    } else if starts(b"\0\0\x01\0") {
        "ico"
    } else if body.iter().take(512).collect::<Vec<_>>().windows(4).any(|w| w == [&b'<', &b's', &b'v', &b'g']) {
        "svg"
    } else if body.is_empty() {
        "empty body"
    } else {
        "unknown format"
    }
}

/// A picture that could not be decoded: when the server answered with an error status, that
/// status is the reason (the body is most likely an error page, not a picture).
pub fn with_status(e: NetError, status: u16) -> NetError {
    if status >= 400 {
        NetError::Protocol(format!("HTTP {status}"))
    } else {
        e
    }
}

/// A decode error's message, naming the format.
pub fn decode_error(body: &[u8], msg: &str) -> NetError {
    NetError::Protocol(format!("decode {}: {msg}", sniff(body)))
}

/// The class of a failure.
pub fn class_of(e: &NetError) -> String {
    match e {
        NetError::Blocked(r) => format!("refused by policy ({r:?})"),
        NetError::Timeout => "timed out".into(),
        NetError::TooLarge => "too large".into(),
        NetError::Dns(_) | NetError::Connect(_) | NetError::Tls(_) | NetError::Proxy(_) | NetError::Tor(_) => "no connection".into(),
        NetError::Protocol(m) if m.starts_with("HTTP ") => m.clone(),
        NetError::Protocol(m) if m.starts_with("decode ") => {
            let (fmt, why) = m["decode ".len()..].split_once(':').unwrap_or((&m["decode ".len()..], ""));
            if why.to_ascii_lowercase().contains("too large") || why.to_ascii_lowercase().contains("too big") {
                format!("too large to decode ({fmt})")
            } else {
                format!("decode error ({fmt})")
            }
        }
        _ => "other".into(),
    }
}

/// Failures counted by kind of resource and class.
#[derive(Default)]
pub struct Failures {
    counts: BTreeMap<(&'static str, String), u32>,
    urls: Vec<String>,
}

impl Failures {
    pub fn add(&mut self, kind: &'static str, class: String, url: Option<&str>) {
        if let Some(u) = url {
            if self.urls.len() < MAX_URLS {
                self.urls.push(format!("{kind} {class}: {u}"));
            }
        }
        *self.counts.entry((kind, class)).or_insert(0) += 1;
    }

    /// `"image: HTTP 429 x38, decode error (webp) x1"`, or `None` if nothing failed.
    pub fn summary(&self) -> Option<String> {
        if self.counts.is_empty() {
            return None;
        }
        Some(self.counts.iter().map(|((k, c), n)| format!("{k}: {c} x{n}")).collect::<Vec<_>>().join(", "))
    }

    pub fn urls(&self) -> &[String] {
        &self.urls
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_are_classed() {
        assert_eq!(class_of(&with_status(NetError::Protocol("decode unknown format: bad".into()), 429)), "HTTP 429");
        assert_eq!(class_of(&with_status(NetError::Protocol("decode png: bad".into()), 200)), "decode error (png)");
        assert_eq!(class_of(&decode_error(b"RIFF\0\0\0\0WEBPVP8 ", "image too large")), "too large to decode (webp)");
        assert_eq!(class_of(&NetError::Timeout), "timed out");
        assert_eq!(class_of(&NetError::Connect("x".into())), "no connection");
        assert!(class_of(&NetError::Blocked(invisium_net::BlockReason::Tracker)).starts_with("refused by policy"));
        let mut f = Failures::default();
        f.add("image", "HTTP 429".into(), Some("https://example.test/a.jpg"));
        f.add("image", "HTTP 429".into(), None);
        f.add("font", "HTTP 404".into(), None);
        assert_eq!(f.summary().unwrap(), "font: HTTP 404 x1, image: HTTP 429 x2");
        assert_eq!(f.urls(), ["image HTTP 429: https://example.test/a.jpg"]);
    }

    #[cfg(feature = "images")]
    #[test]
    fn an_error_page_instead_of_a_picture_is_its_status() {
        // what a server that limits the rate answers to a picture request
        let body = b"<html><body>Too many requests</body></html>";
        let e = crate::loader::decode_image_bytes(body, "text/html").err().expect("not a picture");
        assert_eq!(class_of(&e), "decode error (unknown format)");
        assert_eq!(class_of(&with_status(e, 429)), "HTTP 429");
    }
}
