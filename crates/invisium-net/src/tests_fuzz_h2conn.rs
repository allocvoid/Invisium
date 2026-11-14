//! Fuzz target: the HTTP/2 connection task (stream and connection state, flow control,
//! SETTINGS, PING, GOAWAY, RST_STREAM, PUSH_PROMISE, trailers) against mutated server scripts.
//! Every request ends within its idle timeout, the task ends, nothing panics, and no body
//! passes the cap it was collected with.

use crate::h2client::{request, H2Conn};
use crate::h2conn::Limits;
use crate::h2frame::{self, flag, kind, setting, ErrorCode};
use crate::hpack::Encoder;
use crate::tests_fuzz::{run_bounded, Mutator, Rng};
use crate::tests_h2conn::{req, rt, tiny};
use crate::types::Route;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const IDLE: Duration = Duration::from_millis(60);
const HANG: Duration = Duration::from_secs(10);
const BODY_CAP: usize = 256 * 1024;

fn raw(ty: u8, flags: u8, sid: u32, payload: &[u8]) -> Vec<u8> {
    let mut v = (payload.len() as u32).to_be_bytes()[1..].to_vec();
    v.extend_from_slice(&[ty, flags]);
    v.extend_from_slice(&sid.to_be_bytes());
    v.extend_from_slice(payload);
    v
}

/// A valid server answer to streams 1, 3 and 5 (in a random order and interleaving).
fn script(rng: &mut Rng) -> Vec<u8> {
    let mut enc = Encoder::new();
    let mut out = Vec::new();
    h2frame::write_settings(&mut out, &[(setting::MAX_CONCURRENT_STREAMS, 100), (setting::INITIAL_WINDOW_SIZE, 1 << 20)]);
    h2frame::write_settings_ack(&mut out);
    let mut order = vec![1u32, 3, 5];
    if rng.one_in(2) {
        order.reverse();
    }
    for sid in order {
        let len = rng.size(70_000);
        let body = rng.bytes(len);
        let cl = len.to_string();
        let mut fields: Vec<(&[u8], &[u8])> = vec![(b":status", b"200"), (b"content-type", b"text/plain")];
        if rng.one_in(2) {
            fields.push((b"content-length", cl.as_bytes()));
        }
        let mut block = Vec::new();
        enc.encode(&fields, &mut block);
        h2frame::write_headers(&mut out, sid, &block, false, *rng.pick(&[16_384, 7]));
        let trailers = rng.one_in(3);
        h2frame::write_data(&mut out, sid, &body, !trailers, 16_384);
        if rng.one_in(3) {
            h2frame::write_ping(&mut out, [9; 8], false);
            h2frame::write_window_update(&mut out, 0, 1000);
        }
        if trailers {
            let mut t = Vec::new();
            enc.encode(&[(b"x-checksum", b"abc")], &mut t);
            h2frame::write_headers(&mut out, sid, &t, true, 16_384);
        }
    }
    if rng.one_in(4) {
        let mut p = 2u32.to_be_bytes().to_vec();
        p.push(0x82);
        out.extend(raw(kind::PUSH_PROMISE, flag::END_HEADERS, 1, &p));
    }
    if rng.one_in(3) {
        h2frame::write_goaway(&mut out, 5, ErrorCode::NO_ERROR, b"done");
    }
    out
}

/// One connection against the server bytes `input[1..]`; `input[0]` picks the limits.
async fn one(input: Vec<u8>) -> Result<(), String> {
    let knob = input.first().copied().unwrap_or(0);
    let bytes = input.get(1..).unwrap_or(&[]).to_vec();
    let (c, s) = tokio::io::duplex(1 << 16);
    let limits = if knob & 1 == 0 { Limits::standard() } else { tiny(100, 1000) };
    let keep_open = knob & 0x0e == 0;
    let (conn, task) = H2Conn::spawn(Box::new(c), limits, Arc::new(AtomicU64::new(0)), None, Route::Direct, false, 0);
    let mut reqs = Vec::new();
    for (m, body) in [("GET", &b""[..]), ("POST", &b"0123456789"[..]), ("HEAD", &b""[..])] {
        let Some(slot) = conn.try_reserve() else { continue };
        reqs.push(tokio::spawn(async move {
            let (_, _, body) = request(slot, req(m, "/", body), IDLE).await.map_err(|_| ())?;
            body.collect(BODY_CAP).await.map_err(|_| ())
        }));
    }
    let opened = reqs.len();
    let (mut rd, mut wr) = tokio::io::split(s);
    let server = tokio::spawn(async move {
        let _ = tokio::time::timeout(Duration::from_secs(2), async {
            let mut pre = [0u8; 24];
            rd.read_exact(&mut pre).await.ok()?;
            let mut fr = h2frame::FrameReader::new();
            let (mut seen, mut buf) = (0, vec![0u8; 4096]);
            while seen < opened {
                let n = rd.read(&mut buf).await.ok().filter(|&n| n > 0)?;
                fr.feed(&buf[..n]);
                while let Ok(Some(f)) = fr.next_frame() {
                    seen += usize::from(matches!(f, h2frame::Frame::Headers { .. }));
                }
            }
            Some(())
        })
        .await;
        let drain = tokio::spawn(async move {
            let mut buf = vec![0u8; 1 << 16];
            while matches!(rd.read(&mut buf).await, Ok(n) if n > 0) {}
        });
        let _ = wr.write_all(&bytes).await;
        if keep_open {
            tokio::time::sleep(IDLE * 2).await;
        }
        drop(wr);
        drain.abort();
    });
    let mut problem = None;
    for r in reqs {
        match tokio::time::timeout(HANG, r).await {
            Err(_) => problem = Some("a request hung".to_string()),
            Ok(Err(e)) if e.is_panic() => problem = Some("a request task panicked".to_string()),
            Ok(Ok(Ok(body))) if body.len() > BODY_CAP => problem = Some(format!("body {} over cap", body.len())),
            _ => {}
        }
    }
    conn.retire();
    let _ = server.await;
    drop(conn);
    match tokio::time::timeout(HANG, task).await {
        Err(_) => problem = Some("the connection task hung".to_string()),
        Ok(Err(e)) if e.is_panic() => problem = Some("the connection task panicked".to_string()),
        _ => {}
    }
    problem.map_or(Ok(()), Err)
}

#[test]
fn fuzz_h2_connection() {
    let m = Mutator { lens: &[0, 16_384, 16_385, 65_535, 0x7fff_ffff, 0x8000_0000], max_len: 300_000 };
    let rt = rt();
    run_bounded(
        "h2conn",
        150,
        30,
        |_| HANG * 3,
        &mut |rng| {
            let (a, b) = (script(rng), script(rng));
            let mut input = vec![rng.next() as u8];
            input.extend(if rng.one_in(8) { a } else { m.mutate(rng, &a, &b) });
            input
        },
        &mut |input| {
            if let Err(e) = rt.block_on(one(input.to_vec())) {
                panic!("{e}");
            }
        },
    );
}
