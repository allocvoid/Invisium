//! Fuzz targets: header-value parsers (cache control, content type, content disposition and
//! the file name it yields, CORS, frame-ancestors / X-Frame-Options, content codings) and the
//! body decoders (gzip, deflate zlib/raw, brotli) with their output cap.

use crate::cache::freshness;
use crate::cors::{cors_check, filter_response_headers, preflight_passes, unsafe_header_names};
use crate::decode::decode_body;
use crate::filename::{is_attachment, sanitize, suggested};
use crate::framing::allowed;
use crate::http::parse_content_type;
use crate::tests_fuzz::{assert_scales, run, Mutator, Rng};
use crate::types::{Headers, Method, NetError};
use crate::url::Url;
use std::io::Write;

const LINES: &[&str] = &[
    "Cache-Control: max-age=\"60\", no-transform", "Cache-Control: no-store", "Vary: Accept-Encoding, *",
    "Content-Type: text/html; charset=\"UTF-8\"; x=y", "Content-Disposition: attachment; filename=\"a\\\"b.pdf\"; filename*=UTF-8''%E2%80%AEfdp.exe",
    "Content-Disposition: inline; filename=con.txt", "Content-Disposition: attachment; filename*=iso-8859-1'en'%A3.txt",
    "Access-Control-Allow-Origin: https://a.example", "Access-Control-Allow-Credentials: true",
    "Access-Control-Allow-Methods: PUT, *", "Access-Control-Allow-Headers: x-a, authorization, *",
    "Access-Control-Expose-Headers: x-b, *", "X-Frame-Options: SAMEORIGIN, DENY",
    "Content-Security-Policy: default-src 'self'; frame-ancestors 'self' https://*.a.example:* http: 'none', frame-ancestors *",
    "Content-Encoding: gzip, br", "Set-Cookie: a=1", "X-B: 2",
];

fn headers_of(text: &str) -> Headers {
    let mut h = Headers::new();
    for line in text.split('\n') {
        if let Some((n, v)) = line.split_once(':') {
            h.push(n.trim(), v.trim());
        }
    }
    h
}

/// A suggested download name: one safe path component, or "" from `sanitize`.
fn assert_safe_name(n: &str) {
    if n.is_empty() {
        return;
    }
    assert!(n.len() <= 150, "name of {} bytes", n.len());
    assert!(!n.chars().any(|c| c.is_control() || "/\\:*?\"<>|".contains(c)), "unsafe character in {n:?}");
    assert!(!n.chars().any(|c| matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200B}'..='\u{200F}' | '\u{FEFF}')), "format character in {n:?}");
    assert!(!n.starts_with(['.', ' ']) && !n.ends_with(['.', ' ']) && n.trim() == n, "untrimmed {n:?}");
    assert!(n != "." && n != "..");
    let stem = n.split('.').next().unwrap_or("").trim_end().to_lowercase();
    let reserved = ["con", "prn", "aux", "nul", "conin$", "conout$"].contains(&stem.as_str())
        || ["com", "lpt"].iter().any(|p| stem.strip_prefix(p).is_some_and(|d| matches!(d, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")));
    assert!(!reserved, "device name {n:?}");
}

fn check_headers(input: &[u8]) {
    let knob = input.first().copied().unwrap_or(0);
    let text = String::from_utf8_lossy(input.get(1..).unwrap_or(&[]));
    let h = headers_of(&text);
    let status = [200u16, 204, 404, 301, 500, 206][usize::from(knob % 6)];
    let _ = freshness(status, &h);
    for (_, v) in h.iter() {
        let (essence, charset) = parse_content_type(v);
        assert!(essence.len() <= v.len() && charset.map_or(0, |c| c.len()) <= v.len());
        assert_safe_name(&sanitize(v));
    }
    let _ = is_attachment(&h);
    for url in ["https://a.example/files/report.pdf", "https://a.example/", "https://a.example/a%2F..%5Ccon"] {
        let name = suggested(&h, &Url::parse(url).unwrap());
        assert!(!name.is_empty());
        assert_safe_name(&name);
    }
    let names: Vec<(String, String)> = h.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect();
    let unsafe_names = unsafe_header_names(&names);
    for include in [false, true] {
        let _ = cors_check(&h, "https://a.example", include);
        for m in [Method::Get, Method::Put, Method::Delete] {
            let _ = preflight_passes(status, &h, "https://a.example", include, m, &unsafe_names);
        }
        for cross in [false, true] {
            let mut f = h.clone();
            filter_response_headers(&mut f, cross, include);
            assert!(f.len() <= h.len());
            assert!(f.get("set-cookie").is_none());
        }
    }
    let resp = Url::parse("https://b.example:8443/frame").unwrap();
    for top in ["https://a.example/", "https://x.a.example:8443/", "http://b.example/"] {
        let _ = allowed(&h, &resp, Some(&Url::parse(top).unwrap()));
    }
    let _ = allowed(&h, &resp, None);
    match decode_body(Vec::new(), &h, 1000) {
        Ok(b) => assert!(b.is_empty()),
        Err(NetError::Protocol(_)) => {}
        Err(e) => panic!("unexpected {e:?}"),
    }
}

#[test]
fn fuzz_header_values() {
    let m = Mutator { lens: &[], max_len: 30_000 };
    run(
        "headers",
        4000,
        1,
        |rng| {
            let pick = |rng: &mut Rng| -> Vec<u8> { (0..1 + rng.below(8)).map(|_| *rng.pick(LINES)).collect::<Vec<_>>().join("\n").into_bytes() };
            let (a, b) = (pick(rng), pick(rng));
            let mut input = vec![rng.next() as u8];
            input.extend(if rng.one_in(10) { a } else { m.mutate(rng, &a, &b) });
            input
        },
        check_headers,
    );
}

#[test]
fn cors_header_work_is_linear() {
    // Many exposed / allowed names against many response fields.
    let build = |n: usize| {
        let mut h = Headers::new();
        for i in 0..n {
            h.push(format!("x-h{i}"), "v");
        }
        let list: Vec<String> = (0..n).map(|i| format!("x-e{i}")).collect();
        h.push("Access-Control-Expose-Headers", list.join(","));
        h.push("Access-Control-Allow-Headers", list.join(","));
        h.push("Access-Control-Allow-Origin", "*");
        let unsafe_names: Vec<String> = (0..n).map(|i| format!("x-u{i}")).collect();
        (h, unsafe_names)
    };
    let (small, large) = (build(1000), build(8000));
    assert_scales("expose-headers filtering", 1, 24.0, |k| {
        let mut h = if k == 1 { small.0.clone() } else { large.0.clone() };
        filter_response_headers(&mut h, true, true);
    });
    assert_scales("preflight allowed headers", 1, 24.0, |k| {
        let (h, names) = if k == 1 { &small } else { &large };
        let _ = preflight_passes(200, h, "https://a", false, Method::Put, names);
    });
}

/// An uncompressed brotli stream (one meta-block of at most 65,536 bytes, then the last
/// empty one), written by hand: the crate has a brotli decoder but no encoder.
fn brotli_stored(data: &[u8]) -> Vec<u8> {
    let data = &data[..data.len().min(65_536)];
    if data.is_empty() {
        return vec![0x06]; // WBITS 16, ISLAST, ISLASTEMPTY
    }
    let m = data.len() as u32 - 1;
    let mut out = vec![((m & 0xF) << 4) as u8, ((m >> 4) & 0xFF) as u8, (((m >> 12) & 0xF) | 0x10) as u8];
    out.extend_from_slice(data);
    out.push(0x03);
    out
}

const CODINGS: &[&str] = &["gzip", "deflate", "br", "x-gzip", "identity", "gzip, gzip", "deflate, br", "zstd", "gzip,gzip,gzip,gzip,gzip"];

fn encode(coding: &str, data: &[u8], raw_deflate: bool) -> Vec<u8> {
    use flate2::write::{DeflateEncoder, GzEncoder, ZlibEncoder};
    use flate2::Compression;
    let c = Compression::fast();
    match coding {
        "gzip" | "x-gzip" => {
            let mut e = GzEncoder::new(Vec::new(), c);
            e.write_all(data).unwrap();
            e.finish().unwrap()
        }
        "deflate" if raw_deflate => {
            let mut e = DeflateEncoder::new(Vec::new(), c);
            e.write_all(data).unwrap();
            e.finish().unwrap()
        }
        "deflate" => {
            let mut e = ZlibEncoder::new(Vec::new(), c);
            e.write_all(data).unwrap();
            e.finish().unwrap()
        }
        "br" => brotli_stored(data),
        _ => data.to_vec(),
    }
}

#[test]
fn brotli_sample_is_valid() {
    let mut h = Headers::new();
    h.push("Content-Encoding", "br");
    assert_eq!(decode_body(brotli_stored(b"hello"), &h, 100).unwrap(), b"hello");
}

fn check_body(input: &[u8]) {
    let knob = input.first().copied().unwrap_or(0);
    let max = [1usize << 20, 0, 1000, 70_000][usize::from(knob & 3)];
    let mut h = Headers::new();
    h.push("Content-Encoding", CODINGS[usize::from(knob >> 2) % CODINGS.len()]);
    match decode_body(input.get(1..).unwrap_or(&[]).to_vec(), &h, max) {
        Ok(out) => assert!(out.len() <= max || CODINGS[usize::from(knob >> 2) % CODINGS.len()] == "identity", "{} bytes over cap {max}", out.len()),
        Err(NetError::Protocol(_) | NetError::TooLarge) => {}
        Err(e) => panic!("unexpected {e:?}"),
    }
}

#[test]
fn fuzz_body_decoders() {
    let m = Mutator { lens: &[0xffff, 0xffff_ffff], max_len: 300_000 };
    run(
        "body",
        1500,
        1,
        |rng| {
            let i = rng.below(CODINGS.len());
            let n = rng.size(50_000);
            let plain = if rng.one_in(2) { vec![b'z'; n * 8] } else { rng.bytes(n) };
            let mut body = plain;
            for c in CODINGS[i].split(',').map(str::trim) {
                body = encode(c, &body, rng.one_in(2));
            }
            if !rng.one_in(6) {
                let other = body.clone();
                body = m.mutate(rng, &body, &other);
            }
            let max_pick = rng.below(4) as u8;
            let mut input = vec![(i as u8) << 2 | max_pick];
            input.extend(body);
            input
        },
        check_body,
    );
}
