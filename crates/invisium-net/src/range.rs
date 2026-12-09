//! `Range` requests (RFC 9110 section 14): the header on the way out (`ByteRange::header`,
//! added to `Request.headers`), and the answer checked on the way back. `service::run` calls
//! `check_response` for every request, so a `206` is never served (or cached) as the whole
//! resource and a `206` whose `Content-Range` does not match what was asked for is refused.

use crate::types::{Headers, NetError};

/// An inclusive byte range, `Range: bytes=start-end` (`end` `None`: to the end).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ByteRange {
    pub start: u64,
    pub end: Option<u64>,
}

/// What a response to a range request delivers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RangeReply {
    /// `206`: exactly bytes `start..=end` of a resource of `total` bytes (`None`: not known).
    Partial { start: u64, end: u64, total: Option<u64> },
    /// `200`: the server ignored the range and sends the whole resource from byte 0.
    Whole { length: Option<u64> },
    /// `416`: nothing at that offset (`total`: the resource's size, if the server said).
    Unsatisfiable { total: Option<u64> },
}

impl ByteRange {
    /// The request header asking for this range.
    pub fn header(&self) -> (String, String) {
        let end = self.end.map(|e| e.to_string()).unwrap_or_default();
        ("Range".to_string(), format!("bytes={}-{end}", self.start))
    }

    /// The single range of a `Range` header value of the form `bytes=a-` or `bytes=a-b`.
    fn parse(value: &str) -> Option<ByteRange> {
        let v = value.trim();
        v.get(..6).filter(|p| p.eq_ignore_ascii_case("bytes="))?;
        let (a, b) = v[6..].trim().split_once('-')?;
        let start = num(a)?;
        let end = if b.trim().is_empty() { None } else { Some(num(b)?) };
        (end.is_none_or(|e| e >= start)).then_some(ByteRange { start, end })
    }
}

fn num(s: &str) -> Option<u64> {
    let s = s.trim();
    (!s.is_empty() && s.len() <= 19 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten()
}

/// `Content-Range: bytes a-b/total` (or `/*`); `None` for any other form.
fn content_range(v: &str) -> Option<(u64, u64, Option<u64>)> {
    let v = v.trim();
    v.get(..6).filter(|p| p.eq_ignore_ascii_case("bytes "))?;
    let (span, total) = v[6..].trim().split_once('/')?;
    let total = if total.trim() == "*" { None } else { Some(num(total)?) };
    let (a, b) = span.split_once('-')?;
    let (a, b) = (num(a)?, num(b)?);
    (b >= a && total.is_none_or(|t| b < t)).then_some((a, b, total))
}

/// `416`'s `Content-Range: bytes */total`.
fn unsatisfied_total(headers: &Headers) -> Option<u64> {
    let v = headers.get("content-range")?.trim();
    v.get(..6).filter(|p| p.eq_ignore_ascii_case("bytes "))?;
    num(v[6..].trim().strip_prefix("*/")?)
}

fn lying(what: &str) -> NetError {
    NetError::Protocol(format!("partial response: {what}"))
}

/// What the response to a request for `asked` delivers; `Err` for a `206` that does not match
/// what was asked for (another start, more than asked, a length that disagrees, several parts).
pub fn check_range(asked: ByteRange, status: u16, headers: &Headers) -> Result<RangeReply, NetError> {
    let length = headers.get("content-length").and_then(num);
    match status {
        206 => {
            let mut values = headers.get_all("content-range");
            let (Some(v), None) = (values.next(), values.next()) else {
                return Err(lying("no single Content-Range"));
            };
            let (start, end, total) = content_range(v).ok_or_else(|| lying("malformed Content-Range"))?;
            if start != asked.start || asked.end.is_some_and(|e| end > e) {
                return Err(lying("Content-Range is not the range asked for"));
            }
            if length.is_some_and(|n| n != end - start + 1) {
                return Err(lying("Content-Length disagrees with Content-Range"));
            }
            Ok(RangeReply::Partial { start, end, total })
        }
        416 => Ok(RangeReply::Unsatisfiable { total: unsatisfied_total(headers) }),
        _ => Ok(RangeReply::Whole { length }),
    }
}

/// The range a request asks for: `Ok(None)` without a `Range` header, `Err` for one this
/// network stack cannot check the answer to (several ranges, a suffix range, malformed).
fn asked(req_headers: &[(String, String)]) -> Result<Option<ByteRange>, ()> {
    let mut it = req_headers.iter().filter(|(n, _)| n.eq_ignore_ascii_case("range"));
    match (it.next(), it.next()) {
        (None, _) => Ok(None),
        (Some((_, v)), None) => ByteRange::parse(v).map(Some).ok_or(()),
        _ => Err(()),
    }
}

/// Whether a request asks for a range (it then bypasses the cache both ways).
pub(crate) fn asks(req_headers: &[(String, String)]) -> bool {
    req_headers.iter().any(|(n, _)| n.eq_ignore_ascii_case("range"))
}

/// Run on every final response: a `206` to a request without `Range` is refused; one to a
/// single range is accepted only when it matches it. A `206` to a range this stack cannot
/// check (suffix `bytes=-N`, several ranges: a page script's own) passes unchecked for the
/// script to read; it is never cached (`asks` keeps ranged requests out both ways).
pub(crate) fn check_response(req_headers: &[(String, String)], status: u16, headers: &Headers) -> Result<(), NetError> {
    if status != 206 {
        return Ok(());
    }
    match asked(req_headers) {
        Ok(Some(r)) => check_range(r, status, headers).map(|_| ()),
        Ok(None) => Err(lying("206 to a request without Range")),
        Err(()) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(list: &[(&str, &str)]) -> Headers {
        let mut h = Headers::new();
        for (n, v) in list {
            h.push(*n, *v);
        }
        h
    }

    #[test]
    fn range_header_and_parse() {
        let r = ByteRange { start: 100, end: Some(199) };
        assert_eq!(r.header(), ("Range".into(), "bytes=100-199".into()));
        assert_eq!(ByteRange { start: 5, end: None }.header().1, "bytes=5-");
        assert_eq!(ByteRange::parse("bytes=100-199"), Some(r));
        assert_eq!(ByteRange::parse("BYTES= 7-"), Some(ByteRange { start: 7, end: None }));
        for bad in ["bytes=-5", "bytes=9-3", "bytes=1-2,4-5", "items=1-2", "bytes=+1-2", "bytes=99999999999999999999-"] {
            assert_eq!(ByteRange::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn partial_answers_are_checked() {
        let asked = ByteRange { start: 100, end: Some(199) };
        let ok = h(&[("Content-Range", "bytes 100-199/1000"), ("Content-Length", "100")]);
        assert_eq!(check_range(asked, 206, &ok), Ok(RangeReply::Partial { start: 100, end: 199, total: Some(1000) }));
        // a shorter answer than asked is allowed; an unknown total too
        let short = h(&[("Content-Range", "bytes 100-149/*")]);
        assert_eq!(check_range(asked, 206, &short), Ok(RangeReply::Partial { start: 100, end: 149, total: None }));
        for lie in [
            vec![("Content-Range", "bytes 0-99/1000")],
            vec![("Content-Range", "bytes 100-299/1000")],
            vec![("Content-Range", "bytes 100-199/150")],
            vec![("Content-Range", "bytes 100-199/1000"), ("Content-Length", "5000")],
            vec![("Content-Range", "bytes 100-199/1000"), ("Content-Range", "bytes 100-199/1000")],
            vec![("Content-Range", "bytes 199-100/1000")],
            vec![("Content-Range", "items 100-199/1000")],
            vec![],
        ] {
            assert!(check_range(asked, 206, &h(&lie)).is_err(), "{lie:?}");
        }
        assert_eq!(check_range(asked, 200, &h(&[("Content-Length", "1000")])), Ok(RangeReply::Whole { length: Some(1000) }));
        assert_eq!(check_range(asked, 416, &h(&[("Content-Range", "bytes */50")])), Ok(RangeReply::Unsatisfiable { total: Some(50) }));
    }

    #[test]
    fn a_206_needs_a_range_and_a_single_range_is_checked() {
        let cr = h(&[("Content-Range", "bytes 0-9/10")]);
        let range = |v: &str| vec![("Range".to_string(), v.to_string())];
        assert!(check_response(&[], 206, &cr).is_err());
        // ranges this stack cannot check pass through to the script that asked
        assert!(check_response(&range("bytes=0-1,5-6"), 206, &cr).is_ok());
        assert!(check_response(&range("bytes=-22"), 206, &cr).is_ok());
        assert!(check_response(&range("bytes=0-"), 206, &cr).is_ok());
        assert!(check_response(&range("bytes=5-"), 206, &cr).is_err());
        assert!(check_response(&[], 200, &cr).is_ok());
    }
}
