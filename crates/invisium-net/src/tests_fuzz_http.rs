//! Fuzz targets: HTTP/1 response heads and body framing (Content-Length, chunked with
//! extensions and trailers, close-delimited, interim responses), the streaming body reader,
//! proxy replies (HTTP CONNECT, SOCKS5) and the DNS answer reader behind DoH.

use crate::dns::{decode_response, is_nxdomain, TYPE_A, TYPE_AAAA};
use crate::http::{framing, keep_alive, read_final_head, read_response, BodyStream, Reader};
use crate::proxy::{http_connect, socks5_connect};
use crate::tests_fuzz::{assert_scales, local_rt, run, Mutator, Pieces, Rng};
use crate::types::NetError;
use std::time::Duration;

const HEADER_LINES: &[&str] = &[
    "Content-Type: text/html; charset=utf-8", "Connection: close", "Connection: keep-alive",
    "Transfer-Encoding: identity", "Transfer-Encoding: gzip, chunked", "Content-Length: 5, 5",
    "Content-Length: 7", "Set-Cookie: a=b; Path=/", "X-Long: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    "Content-Encoding: gzip", "Location: /next", "Cache-Control: max-age=60", "Bad Name: x",
    " folded", "NoColon", "Upgrade: websocket",
];

fn chunked(rng: &mut Rng, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut rest = body;
    while !rest.is_empty() {
        let n = (1 + rng.size(5000)).min(rest.len());
        let ext = if rng.one_in(4) { ";name=\"v\"" } else { "" };
        let size = if rng.one_in(2) { format!("{n:x}") } else { format!("{n:X}") };
        out.extend_from_slice(format!("{size}{ext}\r\n").as_bytes());
        out.extend_from_slice(&rest[..n]);
        out.extend_from_slice(b"\r\n");
        rest = &rest[n..];
    }
    out.extend_from_slice(b"0\r\n");
    if rng.one_in(3) {
        out.extend_from_slice(b"Trailer-A: 1\r\nTrailer-B: 2\r\n");
    }
    out.extend_from_slice(b"\r\n");
    out
}

/// A valid HTTP/1 response, sometimes after interim responses.
pub(crate) fn response(rng: &mut Rng) -> Vec<u8> {
    let mut out = Vec::new();
    for _ in 0..rng.below(3) {
        out.extend_from_slice(rng.pick(&[&b"HTTP/1.1 100 Continue\r\n\r\n"[..], b"HTTP/1.1 103 Early Hints\r\nLink: </a>; rel=preload\r\n\r\n"]));
    }
    let status = *rng.pick(&["HTTP/1.1 200 OK", "HTTP/1.0 404 Not Found", "HTTP/1.1 204 No Content", "HTTP/1.1 304 Not Modified", "HTTP/1.1 101 Switching Protocols", "HTTP/1.1 500"]);
    out.extend_from_slice(status.as_bytes());
    out.extend_from_slice(b"\r\n");
    for _ in 0..rng.size(10) {
        out.extend_from_slice(rng.pick(HEADER_LINES).as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    let n = rng.size(30_000);
    let body = rng.bytes(n);
    match rng.below(3) {
        0 => {
            out.extend_from_slice(format!("Content-Length: {n}\r\n\r\n").as_bytes());
            out.extend_from_slice(&body);
        }
        1 => {
            out.extend_from_slice(b"Transfer-Encoding: chunked\r\n\r\n");
            out.extend(chunked(rng, &body));
        }
        _ => {
            out.extend_from_slice(b"\r\n");
            out.extend_from_slice(&body);
        }
    }
    out
}

const HTTP_LENS: &[u64] = &[0x30, 0x7fff_ffff, 0xffff_ffff_ffff_ffff];

/// `input[0]` picks the read sizes, `input[1]` the body cap and the request kind.
fn check_http(input: &[u8]) {
    let rt = local_rt();
    let (k0, k1) = (input.first().copied().unwrap_or(0), input.get(1).copied().unwrap_or(0));
    let data = input.get(2..).unwrap_or(&[]).to_vec();
    let max = [1usize << 20, 0, 100, 64 * 1024][usize::from(k1 & 3)];
    let head_req = k1 & 4 != 0;
    rt.block_on(async {
        let idle = Duration::from_secs(30);
        // Whole response, collected.
        let mut r = Reader::new(Pieces::new(data.clone(), k0), idle);
        match read_response(&mut r, head_req, max).await {
            Ok(resp) => {
                assert!(resp.body.len() <= max, "body {} over cap {max}", resp.body.len());
                assert!(resp.headers.len() <= 128);
                assert!((200..1000).contains(&resp.status));
                assert!(resp.body.len() <= data.len());
            }
            Err(NetError::Protocol(_) | NetError::TooLarge) => {}
            Err(e) => panic!("unexpected error kind {e:?}"),
        }
        // Head, then the body piece by piece.
        let mut r = Reader::new(Pieces::new(data.clone(), k0.wrapping_add(1)), idle);
        let Ok(head) = read_final_head(&mut r, k1 & 8 != 0).await else { return };
        assert!(head.headers.len() <= 128);
        let Ok(f) = framing(&head, head_req) else { return };
        let _ = keep_alive(&head, f);
        let mut body = BodyStream::new(f);
        let (mut total, mut steps) = (0usize, 0usize);
        while let Ok(Some(piece)) = body.next(&mut r).await {
            assert!(!piece.is_empty(), "empty body piece");
            assert!(piece.len() <= 160 * 1024, "piece of {}", piece.len());
            total += piece.len();
            steps += 1;
            assert!(steps <= data.len() + 1);
        }
        assert!(total <= data.len());
    });
}

#[test]
fn fuzz_http1_response() {
    let m = Mutator { lens: HTTP_LENS, max_len: 200_000 };
    run(
        "http1",
        1500,
        1,
        |rng| {
            let (a, b) = (response(rng), response(rng));
            let mut input = vec![rng.next() as u8, rng.next() as u8];
            input.extend(if rng.one_in(8) { a } else { m.mutate(rng, &a, &b) });
            input
        },
        check_http,
    );
}

#[test]
fn http1_reading_work_is_linear_in_bytes_received() {
    // A body trickled one byte per read must not cost a buffer's worth of work per byte.
    let body = |n: usize| {
        let mut v = format!("HTTP/1.1 200 OK\r\nContent-Length: {n}\r\n\r\n").into_bytes();
        v.extend(std::iter::repeat_n(b'x', n));
        v
    };
    let rt = local_rt();
    assert_scales("one-byte reads", 4000, 24.0, |n| {
        rt.block_on(async {
            // knob 1: one byte per read.
            let mut r = Reader::new(Pieces::new(body(n), 1), Duration::from_secs(30));
            read_response(&mut r, false, 1 << 20).await.unwrap();
        })
    });
    // Many tiny chunks.
    assert_scales("tiny chunks", 2000, 24.0, |n| {
        let mut v = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
        for _ in 0..n {
            v.extend_from_slice(b"1;e=x\r\na\r\n");
        }
        v.extend_from_slice(b"0\r\n\r\n");
        rt.block_on(async {
            let mut r = Reader::new(Pieces::new(v, 0), Duration::from_secs(30));
            read_response(&mut r, false, 1 << 20).await.unwrap();
        })
    });
}

/// A valid answer: question, then CNAMEs and A / AAAA records, names often compressed.
fn dns_answer(rng: &mut Rng) -> Vec<u8> {
    let mut m = vec![0, 0, 0x81, 0x80, 0, 1, 0, 0, 0, 0, 0, 0];
    m.extend_from_slice(b"\x03www\x07example\x03com\x00\x00\x01\x00\x01");
    let mut an = 0u16;
    for _ in 0..rng.size(12) {
        an += 1;
        m.extend_from_slice(&[0xC0, 12]);
        match rng.below(3) {
            0 => m.extend_from_slice(&[0, 5, 0, 1, 0, 0, 1, 44, 0, 2, 0xC0, 16]),
            1 => m.extend_from_slice(&[0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 93, 184, 216, 34]),
            _ => {
                m.extend_from_slice(&[0, 28, 0, 1, 0, 0, 0, 30, 0, 16]);
                m.extend(rng.bytes(16));
            }
        }
    }
    m[6..8].copy_from_slice(&an.to_be_bytes());
    m
}

#[test]
fn fuzz_dns_answers() {
    let m = Mutator { lens: &[12, 0xC00C, 0xFFFF, 0x3FFF], max_len: 70_000 };
    run(
        "dns",
        5000,
        1,
        |rng| {
            let (a, b) = (dns_answer(rng), dns_answer(rng));
            if rng.one_in(8) { a } else { m.mutate(rng, &a, &b) }
        },
        |input| {
            let _ = is_nxdomain(input);
            for qtype in [TYPE_A, TYPE_AAAA] {
                if let Ok(ans) = decode_response(input, qtype) {
                    // What the answer holds stays within a small multiple of the message.
                    let held = ans.addrs.len() * 16 + ans.cnames.iter().map(String::len).sum::<usize>();
                    assert!(held <= 4 * input.len() + 16 * 256, "{held} bytes held from a {}-byte message", input.len());
                }
            }
        },
    );
}

fn check_proxy(input: &[u8]) {
    let rt = local_rt();
    let k0 = input.first().copied().unwrap_or(0);
    let data = input.get(1..).unwrap_or(&[]).to_vec();
    let auth = ("user".to_string(), "pass".to_string());
    rt.block_on(async {
        let a = (k0 & 0x80 != 0).then_some(&auth);
        let mut s = Pieces::new(data.clone(), k0);
        let _ = http_connect(&mut s, "example.com", 443, a).await;
        let mut s = Pieces::new(data, k0);
        let host = if k0 & 0x40 != 0 { "[2001:db8::1]" } else { "example.com" };
        let _ = socks5_connect(&mut s, host, 443, a).await;
    });
}

#[test]
fn fuzz_proxy_replies() {
    let m = Mutator { lens: &[3, 4, 255], max_len: 40_000 };
    run(
        "proxy",
        3000,
        1,
        |rng| {
            let a: Vec<u8> = match rng.below(3) {
                0 => b"HTTP/1.1 200 Connection established\r\nProxy-Agent: x\r\n\r\n".to_vec(),
                1 => b"HTTP/1.0 407 Proxy Authentication Required\n\n".to_vec(),
                _ => [&[5u8, 2, 1, 0, 5, 0, 0, 3, 11][..], b"example.com", &[1, 187]].concat(),
            };
            let b = [&[5u8, 0, 5, 0, 0, 1][..], &[127, 0, 0, 1, 0, 80]].concat();
            let mut input = vec![rng.next() as u8];
            input.extend(if rng.one_in(8) { a } else { m.mutate(rng, &a, &b) });
            input
        },
        check_proxy,
    );
}
