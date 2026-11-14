//! 3c-2 hostile servers: seeded random and mutated frame sequences against a client with
//! requests in flight. Every request ends (response or error) within its timeout; the
//! connection task never panics and never hangs.

use crate::h2client::{request, H2Conn};
use crate::h2conn::Limits;
use crate::h2frame::{self, kind, setting, ErrorCode};
use crate::hpack::Encoder;
use crate::tests_h2conn::{req, rt, tiny};
use crate::tests_h2srv::{push_promise, raw_frame};
use crate::types::Route;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const RUNS: u64 = 20_000;
const IDLE: Duration = Duration::from_millis(150);
/// Far above IDLE: a request still running after this hangs.
const HANG: Duration = Duration::from_secs(10);

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    fn some(&mut self, max: u64) -> Vec<u8> {
        let n = self.below(max) as usize;
        self.bytes(n)
    }
    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }
}

/// A plausible server frame, sometimes a broken one.
fn frame(rng: &mut Rng, enc: &mut Encoder) -> Vec<u8> {
    let sid = [1u32, 3, 5, 7, 2, 0, 99][rng.below(7) as usize];
    let mut out = Vec::new();
    match rng.below(16) {
        0 | 1 => {
            let status = ["200", "204", "304", "100", "101", "404", "2x", ""][rng.below(8) as usize];
            let mut fields: Vec<(&[u8], &[u8])> = vec![(b":status", status.as_bytes())];
            match rng.below(6) {
                0 => fields.push((b"content-length", b"5")),
                1 => fields.push((b"Content-Type", b"x")),
                2 => fields.insert(0, (b"server", b"x")),
                3 => fields.push((b"connection", b"close")),
                _ => fields.push((b"content-type", b"text/plain")),
            }
            let mut block = Vec::new();
            enc.encode(&fields, &mut block);
            if rng.below(8) == 0 {
                block = rng.some(40);
            }
            let end = rng.below(3) == 0;
            let max = [16_384, 5, 1][rng.below(3) as usize];
            h2frame::write_headers(&mut out, sid, &block, end, max);
        }
        2..=4 => {
            let len = [0, 1, 5, 100, 20_000, 70_000][rng.below(6) as usize];
            h2frame::write_data(&mut out, sid, &rng.bytes(len), rng.below(3) == 0, 16_384);
        }
        5 => h2frame::write_settings(&mut out, &[(setting::INITIAL_WINDOW_SIZE, rng.next() as u32 >> rng.below(32)), (setting::MAX_FRAME_SIZE, rng.next() as u32 >> rng.below(32)), (setting::MAX_CONCURRENT_STREAMS, rng.below(3) as u32)]),
        6 => h2frame::write_settings_ack(&mut out),
        7 => h2frame::write_ping(&mut out, [7; 8], rng.below(2) == 0),
        8 => h2frame::write_window_update(&mut out, sid, rng.next() as u32 >> rng.below(32)),
        9 => h2frame::write_rst_stream(&mut out, sid, ErrorCode(rng.below(15) as u32)),
        10 => h2frame::write_goaway(&mut out, rng.below(8) as u32, ErrorCode(rng.below(15) as u32), b"bye"),
        11 => out = push_promise(sid, 2 + 2 * rng.below(3) as u32, &[0x82]),
        12 => out = raw_frame(kind::CONTINUATION, rng.below(256) as u8, sid, &rng.some(30)),
        13 => out = raw_frame(kind::PRIORITY, 0, sid, &rng.bytes(5)),
        14 => out = raw_frame(rng.below(256) as u8, rng.below(256) as u8, sid, &rng.some(50)),
        _ => {
            for _ in 0..rng.below(2000) {
                h2frame::write_ping(&mut out, [1; 8], false);
            }
        }
    }
    out
}

/// What the server sends in one run: usually a valid start, then frames, then mutations.
fn script(rng: &mut Rng) -> Vec<u8> {
    let mut enc = Encoder::new();
    let mut out = Vec::new();
    if rng.below(10) != 0 {
        h2frame::write_settings(&mut out, &[(setting::MAX_CONCURRENT_STREAMS, 100)]);
    }
    for _ in 0..rng.below(12) {
        out.extend(frame(rng, &mut enc));
    }
    match rng.below(4) {
        0 if !out.is_empty() => {
            for _ in 0..=rng.below(8) {
                let i = rng.below(out.len() as u64) as usize;
                out[i] = rng.next() as u8;
            }
        }
        1 => out.truncate(rng.below(out.len() as u64 + 1) as usize),
        2 => out.extend(rng.some(200)),
        _ => {}
    }
    out
}

static ANSWERED: AtomicUsize = AtomicUsize::new(0);

async fn one_run(seed: u64, panics: Arc<AtomicUsize>, hangs: Arc<AtomicUsize>) {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let (c, s) = tokio::io::duplex(1 << 16);
    let limits = if rng.below(2) == 0 { Limits::standard() } else { tiny(100, 1000) };
    let (conn, task) = H2Conn::spawn(Box::new(c), limits, Arc::new(AtomicU64::new(0)), None, Route::Direct, false, 0);
    let mut reqs = Vec::new();
    for (m, body) in [("GET", &b""[..]), ("POST", &b"0123456789"[..]), ("HEAD", &b""[..])] {
        let Some(slot) = conn.try_reserve() else { continue };
        reqs.push(tokio::spawn(async move {
            let (_, _, body) = request(slot, req(m, "/", body), IDLE).await.map_err(|_| ())?;
            body.collect(1 << 20).await.map_err(|_| ())
        }));
    }
    let bytes = script(&mut rng);
    let keep_open = rng.below(4) == 0;
    let (mut rd, mut wr) = tokio::io::split(s);
    let opened = reqs.len();
    let server = tokio::spawn(async move {
        // Like a real server, answer only once the requests were sent.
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
    for r in reqs {
        match tokio::time::timeout(HANG, r).await {
            Err(_) => {
                hangs.fetch_add(1, Ordering::SeqCst);
            }
            Ok(Err(e)) if e.is_panic() => {
                panics.fetch_add(1, Ordering::SeqCst);
            }
            Ok(Ok(Ok(_))) => {
                ANSWERED.fetch_add(1, Ordering::SeqCst);
            }
            _ => {}
        }
    }
    conn.retire();
    let _ = server.await;
    drop(conn);
    match tokio::time::timeout(HANG, task).await {
        Err(_) => {
            hangs.fetch_add(1, Ordering::SeqCst);
        }
        Ok(Err(e)) if e.is_panic() => {
            panics.fetch_add(1, Ordering::SeqCst);
        }
        _ => {}
    }
}

#[test]
fn hostile_servers_never_panic_or_hang_a_request() {
    rt().block_on(async {
        let (panics, hangs) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let mut seed = 0;
        while seed < RUNS {
            let batch: Vec<_> = (seed..(seed + 1000).min(RUNS))
                .map(|s| tokio::spawn(one_run(s, panics.clone(), hangs.clone())))
                .collect();
            for b in batch {
                b.await.unwrap();
            }
            seed += 1000;
        }
        assert_eq!(panics.load(Ordering::SeqCst), 0, "panics");
        assert_eq!(hangs.load(Ordering::SeqCst), 0, "hangs");
        // The generator is not all noise: some requests do get complete responses.
        assert!(ANSWERED.load(Ordering::SeqCst) >= 50, "{}", ANSWERED.load(Ordering::SeqCst));
    });
}
