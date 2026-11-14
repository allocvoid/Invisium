//! Stress: 100+ concurrent requests through `NetService` on one HTTP/2 connection, against a
//! server that behaves like a large site (many small DATA frames interleaved across streams,
//! random pauses, PINGs, its SETTINGS with a 100-stream limit arriving after the first
//! requests). Every request must finish, with the right body, within a deadline.

use crate::h2frame::{self, setting, Frame, FrameReader, PREFACE};
use crate::hpack::{Decoder, Encoder};
use crate::tests_service::{local_cfg, service};
use crate::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc as tmpsc;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next() % n }
    }
}

/// Body byte `off` of request `i`.
fn byte(i: u64, off: usize) -> u8 {
    (i.wrapping_mul(131) as usize).wrapping_add(off.wrapping_mul(7)) as u8
}

/// What the reader half tells the writer half.
enum Msg {
    Req { id: u32, n: u64, size: usize },
    ConnWin(u32),
    StreamWin(u32, u32),
    ClientInitial(u32),
    SettingsAck,
    Reset(u32),
    /// Request body bytes read on a stream: give the client's windows back.
    Credit(u32, u32, bool),
}

/// Request body byte `off` of request `i`.
fn up_byte(i: u64, off: usize) -> u8 {
    (i.wrapping_mul(17) as usize).wrapping_add(off.wrapping_mul(13)) as u8
}

/// Server-side counters shared with the test.
#[derive(Default)]
struct Stats {
    /// Streams the client opened beyond the limit the server announced.
    over_limit: AtomicUsize,
    max_open: AtomicUsize,
    /// Requests (HEADERS) the server read, and responses it finished.
    seen: AtomicUsize,
    answered: AtomicUsize,
    /// Request bodies that arrived wrong.
    bad_bodies: AtomicUsize,
    /// Writer state for the failure message: "conn window, active, blocked on window, unready".
    state: std::sync::Mutex<String>,
}

/// Parses `/r?n=<i>&s=<size>`.
fn parse_path(p: &str) -> (u64, usize, usize) {
    let q = p.split('?').nth(1).unwrap_or("");
    let (mut n, mut s, mut b) = (0, 0, 0);
    for kv in q.split('&') {
        match kv.split_once('=') {
            Some(("n", v)) => n = v.parse().unwrap_or(0),
            Some(("s", v)) => s = v.parse().unwrap_or(0),
            Some(("b", v)) => b = v.parse().unwrap_or(0),
            _ => {}
        }
    }
    (n, s, b)
}

async fn reader(mut rd: impl tokio::io::AsyncRead + Unpin, tx: tmpsc::UnboundedSender<Msg>, stats: Arc<Stats>) {
    let mut pre = [0u8; 24];
    if rd.read_exact(&mut pre).await.is_err() || &pre != PREFACE {
        return;
    }
    let mut fr = FrameReader::new();
    let mut dec = Decoder::new();
    let mut buf = vec![0u8; 16384];
    // Requests whose body is still arriving: (n, response size, expected body length, body).
    let mut uploads: HashMap<u32, (u64, usize, usize, Vec<u8>)> = HashMap::new();
    loop {
        loop {
            match fr.next_frame() {
                Ok(Some(f)) => {
                    let m = match f {
                        Frame::Headers { stream_id, block, end_stream, .. } => {
                            let fields = dec.decode(&block).unwrap_or_default();
                            let path = fields
                                .iter()
                                .find(|f| f.name == b":path")
                                .map(|f| String::from_utf8_lossy(&f.value).into_owned())
                                .unwrap_or_default();
                            let (n, size, b) = parse_path(&path);
                            stats.seen.fetch_add(1, Ordering::SeqCst);
                            if end_stream {
                                Some(Msg::Req { id: stream_id, n, size })
                            } else {
                                uploads.insert(stream_id, (n, size, b, Vec::new()));
                                None
                            }
                        }
                        Frame::Data { stream_id, data, end_stream, flow_len } => {
                            let _ = tx.send(Msg::Credit(stream_id, flow_len, end_stream));
                            let Some(u) = uploads.get_mut(&stream_id) else { continue };
                            u.3.extend_from_slice(&data);
                            if !end_stream {
                                continue;
                            }
                            let (n, size, b, body) = uploads.remove(&stream_id).unwrap();
                            if body.len() != b || body.iter().enumerate().any(|(o, x)| *x != up_byte(n, o)) {
                                stats.bad_bodies.fetch_add(1, Ordering::SeqCst);
                            }
                            Some(Msg::Req { id: stream_id, n, size })
                        }
                        Frame::WindowUpdate { stream_id: 0, increment } => Some(Msg::ConnWin(increment)),
                        Frame::WindowUpdate { stream_id, increment } => Some(Msg::StreamWin(stream_id, increment)),
                        Frame::Settings { ack: false, params } => {
                            let _ = tx.send(Msg::SettingsAck);
                            params.iter().find(|(id, _)| *id == setting::INITIAL_WINDOW_SIZE).map(|&(_, v)| Msg::ClientInitial(v))
                        }
                        Frame::RstStream { stream_id, .. } => {
                            uploads.remove(&stream_id);
                            Some(Msg::Reset(stream_id))
                        }
                        _ => None,
                    };
                    if let Some(m) = m {
                        if tx.send(m).is_err() {
                            return;
                        }
                    }
                }
                Ok(None) => break,
                Err(_) => return,
            }
        }
        match rd.read(&mut buf).await {
            Ok(n) if n > 0 => fr.feed(&buf[..n]),
            _ => return,
        }
    }
}

struct Active {
    id: u32,
    n: u64,
    size: usize,
    sent: usize,
    head_sent: bool,
    window: i64,
    /// The server "thinks" until then before answering.
    ready: tokio::time::Instant,
}

impl Active {
    fn sendable(&self, now: tokio::time::Instant, conn_window: i64) -> bool {
        self.ready <= now && (!self.head_sent || self.sent == self.size || (self.window > 0 && conn_window > 0))
    }
}

/// The writer half: answers every request, interleaving small DATA frames across streams.
async fn writer(mut wr: impl tokio::io::AsyncWrite + Unpin, mut rx: tmpsc::UnboundedReceiver<Msg>, seed: u64, stats: Arc<Stats>) {
    let mut rng = Rng(seed | 1);
    let think = 1 + rng.below(80);
    let mut enc = Encoder::new();
    let mut out = Vec::new();
    h2frame::write_settings(&mut out, &[(setting::MAX_FRAME_SIZE, 16_384)]);
    if !put(&mut wr, &out).await {
        return;
    }
    out.clear();
    let mut conn_window: i64 = 65_535;
    let mut initial: i64 = 65_535;
    let mut active: Vec<Active> = Vec::new();
    let mut extra_window: HashMap<u32, i64> = HashMap::new();
    let mut limit_sent = false;
    let mut frames = 0u64;
    loop {
        // Take everything the reader has, waiting only when there is nothing to send.
        loop {
            let now = tokio::time::Instant::now();
            let sendable = active.iter().any(|a| a.sendable(now, conn_window));
            let wake = active.iter().filter(|a| a.ready > now).map(|a| a.ready).min();
            if let Ok(mut st) = stats.state.lock() {
                let blocked = active.iter().filter(|a| a.head_sent && a.sent < a.size && a.window <= 0).count();
                let unready = active.iter().filter(|a| a.ready > now).count();
                *st = format!("seen {}, answered {}, conn window {conn_window}, active {}, stream window 0: {blocked}, thinking {unready}, sendable {sendable}", stats.seen.load(Ordering::SeqCst), stats.answered.load(Ordering::SeqCst), active.len());
            }
            let m = if sendable {
                match rx.try_recv() {
                    Ok(m) => m,
                    Err(tmpsc::error::TryRecvError::Empty) => break,
                    Err(_) => return,
                }
            } else {
                if !out.is_empty() {
                    if !put(&mut wr, &out).await {
                        return;
                    }
                    out.clear();
                }
                let at = wake.unwrap_or(now + Duration::from_secs(3600));
                tokio::select! {
                    m = rx.recv() => match m {
                        Some(m) => m,
                        None => return,
                    },
                    _ = tokio::time::sleep_until(at) => continue,
                }
            };
            match m {
                Msg::Req { id, n, size } => {
                    let window = initial + extra_window.remove(&id).unwrap_or(0);
                    let ready = tokio::time::Instant::now() + Duration::from_millis(rng.below(think));
                    active.push(Active { id, n, size, sent: 0, head_sent: false, window, ready });
                    let open = active.len();
                    stats.max_open.fetch_max(open, Ordering::SeqCst);
                    if limit_sent && open > 100 {
                        stats.over_limit.fetch_add(1, Ordering::SeqCst);
                    }
                    if !limit_sent {
                        // The real limit arrives after the first requests.
                        limit_sent = true;
                        h2frame::write_settings(&mut out, &[(setting::MAX_CONCURRENT_STREAMS, 100), (setting::INITIAL_WINDOW_SIZE, 1 << 20)]);
                    }
                }
                Msg::ConnWin(i) => conn_window += i64::from(i),
                Msg::StreamWin(id, i) => match active.iter_mut().find(|a| a.id == id) {
                    Some(a) => a.window += i64::from(i),
                    None => *extra_window.entry(id).or_insert(0) += i64::from(i),
                },
                Msg::ClientInitial(v) => {
                    let d = i64::from(v) - initial;
                    initial = i64::from(v);
                    active.iter_mut().for_each(|a| a.window += d);
                }
                Msg::SettingsAck => h2frame::write_settings_ack(&mut out),
                Msg::Reset(id) => active.retain(|a| a.id != id),
                Msg::Credit(id, n, end) => {
                    if n > 0 {
                        h2frame::write_window_update(&mut out, 0, n);
                        if !end {
                            h2frame::write_window_update(&mut out, id, n);
                        }
                    }
                }
            }
        }
        // One frame on a random stream that can take one.
        let now = tokio::time::Instant::now();
        let ready: Vec<usize> = (0..active.len()).filter(|&k| active[k].sendable(now, conn_window)).collect();
        let k = ready[rng.below(ready.len() as u64) as usize];
        let a = &mut active[k];
        if !a.head_sent {
            let len = a.size.to_string();
            let mut fields: Vec<(&[u8], &[u8])> = vec![(b":status", b"200"), (b"content-type", b"application/octet-stream")];
            if a.n.is_multiple_of(2) {
                fields.push((b"content-length", len.as_bytes()));
            }
            let mut block = Vec::new();
            enc.encode(&fields, &mut block);
            h2frame::write_headers(&mut out, a.id, &block, a.size == 0, 16_384);
            a.head_sent = true;
            if a.size == 0 {
                active.swap_remove(k);
                stats.answered.fetch_add(1, Ordering::SeqCst);
            }
        } else if a.sent == a.size {
            h2frame::write_data(&mut out, a.id, &[], true, 16_384);
            active.swap_remove(k);
            stats.answered.fetch_add(1, Ordering::SeqCst);
        } else if a.window > 0 && conn_window > 0 {
            let cap = if rng.below(8) == 0 { 16_384 } else { 1 + rng.below(3000) as usize };
            let m = cap.min(a.size - a.sent).min(a.window as usize).min(conn_window as usize);
            let body: Vec<u8> = (a.sent..a.sent + m).map(|o| byte(a.n, o)).collect();
            a.sent += m;
            a.window -= m as i64;
            conn_window -= m as i64;
            // Most streams end with the last DATA frame, some with an empty one after it.
            let end = a.sent == a.size && !a.n.is_multiple_of(3);
            h2frame::write_data(&mut out, a.id, &body, end, 16_384);
            if end {
                active.swap_remove(k);
                stats.answered.fetch_add(1, Ordering::SeqCst);
            }
        }
        frames += 1;
        if frames.is_multiple_of(37) {
            h2frame::write_ping(&mut out, frames.to_be_bytes(), false);
        }
        if out.len() > 8192 || rng.below(16) == 0 {
            if !put(&mut wr, &out).await {
                return;
            }
            out.clear();
            match rng.below(64) {
                0..=3 => tokio::time::sleep(Duration::from_millis(1 + rng.below(3))).await,
                4..=12 => tokio::task::yield_now().await,
                _ => {}
            }
        }
    }
}

/// A loopback HTTP/2 server (prior knowledge) running the stress writer per connection.
fn stress_server(seed: u64, tls: bool) -> (u16, Arc<Stats>, Arc<AtomicUsize>) {
    let acceptor = crate::tests_h2tls::acceptor(true).0;
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.set_nonblocking(true).unwrap();
    let port = l.local_addr().unwrap().port();
    let stats = Arc::new(Stats::default());
    let accepted = Arc::new(AtomicUsize::new(0));
    let (s2, a2) = (stats.clone(), accepted.clone());
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        rt.block_on(async move {
            let l = tokio::net::TcpListener::from_std(l).unwrap();
            while let Ok((s, _)) = l.accept().await {
                let n = a2.fetch_add(1, Ordering::SeqCst) as u64;
                let _ = s.set_nodelay(true);
                let (tx, rx) = tmpsc::unbounded_channel();
                let (seed, stats) = (seed.wrapping_add(n * 7919), s2.clone());
                if tls {
                    let acceptor = acceptor.clone();
                    tokio::spawn(async move {
                        let Ok(t) = acceptor.accept(s).await else { return };
                        let (rd, wr) = tokio::io::split(t);
                        tokio::spawn(reader(rd, tx, stats.clone()));
                        writer(wr, rx, seed, stats).await;
                    });
                } else {
                    let (rd, wr) = TcpStream::into_split(s);
                    tokio::spawn(reader(rd, tx, stats.clone()));
                    tokio::spawn(writer(wr, rx, seed, stats));
                }
            }
        });
    });
    (port, stats, accepted)
}

/// One round: `count` fetches at once; returns how many were still pending at the deadline.
fn round(seed: u64, count: u64, deadline: Duration, tls: bool) -> Result<(), String> {
    let (port, stats, accepted) = stress_server(seed, tls);
    let svc = if tls {
        let svc = NetService::with_test_root(NetConfig::default());
        svc.map_public_host("tls.test", std::net::IpAddr::from([127, 0, 0, 1]));
        svc
    } else {
        let svc = service(local_cfg());
        svc.h2_prior_knowledge(true);
        svc
    };
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let (tx, rx) = mpsc::channel();
    let start = Instant::now();
    let mut handles = Vec::new();
    let mut cancels = Vec::new();
    for i in 0..count {
        let size = match rng.below(4) {
            0 => rng.below(2000),
            1 => rng.below(300_000),
            _ => rng.below(60_000),
        } as usize;
        let slow = rng.below(4) == 0;
        let cancel = rng.below(40) == 0;
        let big = rng.below(4) == 0;
        let upload = if rng.below(5) == 0 { 1 + rng.below(if big { 200_000 } else { 5000 }) as usize } else { 0 };
        let url = if tls {
            format!("https://tls.test:{port}/r?n={i}&s={size}&b={upload}")
        } else {
            format!("http://127.0.0.1:{port}/r?n={i}&s={size}&b={upload}")
        };
        let tx = tx.clone();
        let mut req = Request::get(Url::parse(&url).unwrap(), ResourceKind::Other);
        if upload > 0 {
            req.method = Method::Post;
            req.body = Some((0..upload).map(|o| up_byte(i, o)).collect());
        }
        handles.push(svc.fetch(req, move |r| {
            if slow {
                // A slow consumer on the network runtime's thread.
                std::thread::sleep(Duration::from_millis(2));
            }
            let _ = tx.send((i, size, r));
        }));
        if cancel {
            cancels.push(handles.len() - 1);
        }
        if rng.below(8) == 0 {
            std::thread::sleep(Duration::from_millis(rng.below(3)));
        }
    }
    for k in cancels {
        handles[k].cancel();
    }
    let mut done = 0;
    let mut finished_at = Vec::new();
    while done < count {
        let left = deadline.saturating_sub(start.elapsed());
        let (i, size, r) = rx.recv_timeout(left).map_err(|_| {
            format!(
                "seed {seed}: {} of {count} requests pending after {deadline:?} (connections {}, max open streams {}, last server state: {})",
                count - done,
                accepted.load(Ordering::SeqCst),
                stats.max_open.load(Ordering::SeqCst),
                stats.state.lock().unwrap()
            )
        })?;
        done += 1;
        finished_at.push(start.elapsed());
        let r = match r {
            Err(NetError::Cancelled) => continue,
            r => r.map_err(|e| format!("seed {seed}: request {i} failed: {e:?} after {:?}; last server state: {}", start.elapsed(), stats.state.lock().unwrap()))?,
        };
        if r.body.len() != size || r.body.iter().enumerate().any(|(o, b)| *b != byte(i, o)) {
            return Err(format!("seed {seed}: request {i} body wrong ({} of {size} bytes)", r.body.len()));
        }
    }
    if std::env::var("INVIS_H2_STRESS_TIME").is_ok() {
        let total = start.elapsed();
        let half = finished_at[finished_at.len() / 2];
        eprintln!("seed {seed}: {total:?} (median request done at {:.0}%), connections {}, max open streams {}", 100.0 * half.as_secs_f64() / total.as_secs_f64(), accepted.load(Ordering::SeqCst), stats.max_open.load(Ordering::SeqCst));
    }
    let bad = stats.bad_bodies.load(Ordering::SeqCst);
    if bad > 0 {
        return Err(format!("seed {seed}: {bad} request bodies arrived wrong"));
    }
    let over = stats.over_limit.load(Ordering::SeqCst);
    if over > 0 {
        return Err(format!("seed {seed}: {over} streams opened beyond the server's limit"));
    }
    Ok(())
}

#[test]
fn one_hundred_and_twenty_requests_on_a_busy_connection_all_finish() {
    let rounds: u64 = std::env::var("INVIS_H2_STRESS_ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(20);
    for seed in 1..=rounds {
        if let Err(e) = round(seed, 120, Duration::from_secs(20), false) {
            panic!("{e}");
        }
    }
}

#[test]
fn one_hundred_and_twenty_requests_over_tls_all_finish() {
    let rounds: u64 = std::env::var("INVIS_H2_STRESS_ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(10);
    let first: u64 = std::env::var("INVIS_H2_STRESS_SEED").ok().and_then(|v| v.parse().ok()).unwrap_or(1001);
    for seed in first..first + rounds {
        if let Err(e) = round(seed, 120, Duration::from_secs(20), true) {
            panic!("{e}");
        }
    }
}

/// Writes and flushes (TLS keeps encrypted bytes until flushed when the socket is busy).
async fn put(wr: &mut (impl tokio::io::AsyncWrite + Unpin), out: &[u8]) -> bool {
    wr.write_all(out).await.is_ok() && wr.flush().await.is_ok()
}
