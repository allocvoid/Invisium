//! Fuzz target: the WebSocket client against a loopback server that sends a mutated opening
//! handshake answer and mutated frames. Every socket ends with exactly one `Closed` event (the
//! last one), within the closing wait; delivered data never exceeds what was sent.

use crate::tests_fuzz::{run_bounded, Mutator, Rng};
use crate::tests_service::{local_cfg, service};
use crate::tests_ws::{open, ws_request, ws_server, PAGE};
use crate::types::WsEvent;
use crate::wsproto::accept_key;
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Replaced by the server with the accept value for the client's key.
const ACCEPT: &[u8] = b"{ACCEPT}";

fn handshake(rng: &mut Rng) -> Vec<u8> {
    let mut h = b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {ACCEPT}\r\n".to_vec();
    if rng.one_in(4) {
        h.extend_from_slice(rng.pick(&[&b"Set-Cookie: a=1\r\n"[..], b"Sec-WebSocket-Protocol: chat\r\n", b"X: y\r\n"]));
    }
    h.extend_from_slice(b"\r\n");
    h
}

fn frame(out: &mut Vec<u8>, b0: u8, payload: &[u8]) {
    out.push(b0);
    match payload.len() {
        n if n < 126 => out.push(n as u8),
        n if n <= 0xffff => {
            out.push(126);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            out.push(127);
            out.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    out.extend_from_slice(payload);
}

fn frames(rng: &mut Rng) -> Vec<u8> {
    let mut out = Vec::new();
    for _ in 0..rng.size(8) {
        let n = rng.size(70_000);
        match rng.below(6) {
            0 => frame(&mut out, 0x81, "héllo ✓".repeat(1 + n / 10).as_bytes()),
            1 => frame(&mut out, 0x82, &rng.bytes(n)),
            2 => {
                frame(&mut out, 0x01, b"frag");
                frame(&mut out, 0x89, b"ping");
                frame(&mut out, 0x80, b"ment");
            }
            3 => frame(&mut out, 0x8A, b"pong"),
            4 => frame(&mut out, 0x88, &[&3001u16.to_be_bytes()[..], "bye ✓".as_bytes()].concat()),
            _ => frame(&mut out, 0x88, &[]),
        }
    }
    out
}

fn split(input: &[u8]) -> (&[u8], &[u8]) {
    let n = input.get(..2).map_or(0, |b| usize::from(u16::from_be_bytes([b[0], b[1]])));
    let rest = input.get(2..).unwrap_or(&[]);
    rest.split_at(n.min(rest.len()))
}

fn with_accept(hs: &[u8], key_head: &str) -> Vec<u8> {
    let key = crate::tests_cors::hdr(key_head, "Sec-WebSocket-Key").unwrap_or("");
    let accept = accept_key(key).into_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < hs.len() {
        if hs[i..].starts_with(ACCEPT) {
            out.extend_from_slice(&accept);
            i += ACCEPT.len();
        } else {
            out.push(hs[i]);
            i += 1;
        }
    }
    out
}

#[test]
fn fuzz_websocket_client() {
    let m = Mutator { lens: &[125, 126, 127, 0xffff, 0x10000, 16 * 1024 * 1024 + 1, 1 << 63], max_len: 200_000 };
    let current: Arc<Mutex<Vec<u8>>> = Arc::default();
    let serve = current.clone();
    let srv = ws_server(move |mut p, head, _| {
        let input = serve.lock().unwrap().clone();
        let (hs, rest) = split(&input);
        let _ = p.s.write_all(&with_accept(hs, &head));
        let _ = p.s.write_all(rest);
        let _ = p.s.flush();
        // Gone: the client sees the end of the stream after the bytes.
    });
    let svc = service(local_cfg());
    let url = format!("ws://site-a.test:{}/", srv.port);
    run_bounded(
        "websocket",
        60,
        50,
        |_| Duration::from_secs(20),
        &mut |rng| {
            let (mut hs, mut fr) = (handshake(rng), frames(rng));
            match rng.below(4) {
                0 => {}
                1 => hs = m.mutate(rng, &hs, b"HTTP/1.1 200 OK\r\n\r\n"),
                _ => {
                    let other = frames(rng);
                    fr = m.mutate(rng, &fr, &other);
                }
            }
            let mut input = (hs.len().min(0xffff) as u16).to_be_bytes().to_vec();
            input.extend(hs);
            input.extend(fr);
            input
        },
        &mut |input| {
            *current.lock().unwrap() = input.to_vec();
            let (_ws, rx) = open(&svc, ws_request(&url, PAGE));
            let mut delivered = 0usize;
            let mut closed = None;
            loop {
                match rx.recv_timeout(Duration::from_secs(15)) {
                    Err(_) if closed.is_some() => break,
                    Err(_) => panic!("no Closed event within 15 s"),
                    Ok(e) => {
                        assert!(closed.is_none(), "event after Closed: {e:?}");
                        match e {
                            WsEvent::Text(t) => delivered += t.len(),
                            WsEvent::Binary(b) => delivered += b.len(),
                            WsEvent::Closed { code, .. } => closed = Some(code),
                            _ => {}
                        }
                    }
                }
                if closed.is_some() {
                    // Nothing may follow; a short wait is enough to see a stray event.
                    assert!(rx.recv_timeout(Duration::from_millis(20)).is_err(), "event after Closed");
                    break;
                }
            }
            assert!(delivered <= input.len(), "{delivered} bytes delivered from {}", input.len());
        },
    );
}
