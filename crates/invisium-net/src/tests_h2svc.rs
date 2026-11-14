//! 3c-2 through `NetService`: HTTP/2 on loopback sockets with prior knowledge standing in for
//! a server that picks `h2` in the TLS handshake (there is no TLS test server).

use crate::h2frame::{self, ErrorCode, Frame};
use crate::tests_h2srv::{Peer, TestReq};
use crate::tests_service::{fetch, get, local_cfg, read_head, service, serve, ok};
use crate::*;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpStream;

type Script = Arc<dyn Fn(usize, TcpStream) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

pub(crate) struct H2Server {
    pub port: u16,
    pub accepted: Arc<AtomicUsize>,
    pub requests: Arc<Mutex<Vec<TestReq>>>,
}

/// A loopback listener; connection number `n` (from 0) is handed to `script(n, socket)`.
fn listen(script: Script) -> H2Server {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.set_nonblocking(true).unwrap();
    let port = l.local_addr().unwrap().port();
    let accepted = Arc::new(AtomicUsize::new(0));
    let a2 = accepted.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        rt.block_on(async move {
            let l = tokio::net::TcpListener::from_std(l).unwrap();
            while let Ok((s, _)) = l.accept().await {
                let n = a2.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(script(n, s));
            }
        });
    });
    H2Server { port, accepted, requests: Arc::default() }
}

/// Every connection speaks HTTP/2 and answers each request with `handler`, recording it.
fn h2_server(handler: impl Fn(&TestReq) -> (u16, Vec<(String, String)>, Vec<u8>) + Send + Sync + 'static) -> H2Server {
    let requests: Arc<Mutex<Vec<TestReq>>> = Arc::default();
    let (r2, handler) = (requests.clone(), Arc::new(handler));
    let mut srv = listen(Arc::new(move |_, s| {
        let (requests, handler) = (r2.clone(), handler.clone());
        Box::pin(async move {
            let Some(mut peer) = Peer::accept(s, &[]).await else { return };
            while let Some(r) = peer.request().await {
                requests.lock().unwrap().push(r.clone());
                let (status, fields, body) = handler(&r);
                let f: Vec<(&str, &str)> = fields.iter().map(|(n, v)| (n.as_str(), v.as_str())).collect();
                if !peer.respond(r.id, status, &f, &body).await {
                    break;
                }
            }
        })
    }));
    srv.requests = requests;
    srv
}

fn plain(body: &str) -> (u16, Vec<(String, String)>, Vec<u8>) {
    (200, vec![("content-type".into(), "text/plain".into())], body.as_bytes().to_vec())
}

fn h2_service(cfg: NetConfig) -> NetService {
    let svc = service(cfg);
    svc.h2_prior_knowledge(true);
    svc
}

fn url(port: u16, host: &str, path: &str) -> String {
    format!("http://{host}:{port}{path}")
}

#[test]
fn a_get_over_http2_fills_the_ordinary_response() {
    let srv = h2_server(|r| plain(&format!("hello {}", r.path())));
    let svc = h2_service(local_cfg());
    let r = fetch(&svc, get(&url(srv.port, "127.0.0.1", "/x?q=1"))).unwrap();
    assert_eq!((r.status, r.body.as_slice(), r.mime.as_str()), (200, &b"hello /x?q=1"[..], "text/plain"));
    assert_eq!(r.via, Route::Direct);
    assert!(svc.stats().bytes_received > 0);
    // Pseudo-headers first, then the HTTP/1.1 order minus host and connection.
    let req = srv.requests.lock().unwrap()[0].clone();
    let names: Vec<&str> = req.fields.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        [":method", ":authority", ":scheme", ":path", "user-agent", "accept", "accept-language", "accept-encoding", "dnt", "sec-gpc"]
    );
    assert_eq!(req.get(":authority"), Some(format!("127.0.0.1:{}", srv.port).as_str()));
}

#[test]
fn fifty_fetches_at_once_open_one_connection() {
    let srv = h2_server(|r| plain(r.path()));
    let svc = h2_service(local_cfg());
    let (tx, rx) = mpsc::channel();
    for i in 0..50 {
        let tx = tx.clone();
        svc.fetch(get(&url(srv.port, "127.0.0.1", &format!("/n{i}"))), move |r| tx.send((i, r)).unwrap());
    }
    for _ in 0..50 {
        let (i, r) = rx.recv_timeout(Duration::from_secs(30)).unwrap();
        assert_eq!(r.unwrap().body, format!("/n{i}").into_bytes());
    }
    assert_eq!(srv.accepted.load(Ordering::SeqCst), 1);
    assert_eq!((svc.stats().open_connections, svc.h2_connections()), (1, 1));
}

#[test]
fn different_pool_keys_never_share_a_connection_and_resets_close_them() {
    let srv = h2_server(|r| plain(r.path()));
    let svc = h2_service(local_cfg());
    for host in ["site-a.test", "site-b.test", "site-a.test", "site-b.test"] {
        fetch(&svc, get(&url(srv.port, host, "/"))).unwrap();
    }
    assert_eq!(srv.accepted.load(Ordering::SeqCst), 2, "one connection per origin");
    let hosts: Vec<String> = srv.requests.lock().unwrap().iter().map(|r| r.get(":authority").unwrap().to_string()).collect();
    assert_eq!(hosts.len(), 4);
    svc.clear_site_data();
    let start = std::time::Instant::now();
    while svc.stats().open_connections > 0 {
        assert!(start.elapsed() < Duration::from_secs(5), "reset did not close the HTTP/2 connections");
        std::thread::sleep(Duration::from_millis(10));
    }
    fetch(&svc, get(&url(srv.port, "site-a.test", "/"))).unwrap();
    assert_eq!(srv.accepted.load(Ordering::SeqCst), 3, "a new generation dials anew");
}

#[test]
fn http2_off_and_server_picking_http11_use_the_http11_path() {
    let srv = serve(|_| ok("one-one"));
    for off in [true, false] {
        let svc = if off {
            h2_service(NetConfig { http2: false, ..local_cfg() })
        } else {
            let svc = service(local_cfg());
            svc.h2_prior_knowledge(false); // offered, but the server picks http/1.1
            svc
        };
        let (tx, rx) = mpsc::channel();
        for _ in 0..5 {
            let tx = tx.clone();
            svc.fetch(get(&srv.url("127.0.0.1", "/")), move |r| tx.send(r).unwrap());
        }
        for _ in 0..5 {
            assert_eq!(rx.recv_timeout(Duration::from_secs(30)).unwrap().unwrap().body, b"one-one");
        }
        assert_eq!(svc.h2_connections(), 0);
    }
    assert!(srv.heads().iter().all(|h| h.starts_with("GET / HTTP/1.1\r\n")));
}

#[test]
fn goaway_mid_flight_retries_the_unprocessed_request_on_a_new_connection() {
    let srv = listen(Arc::new(|n, s| {
        Box::pin(async move {
            let Some(mut peer) = Peer::accept(s, &[]).await else { return };
            if n == 0 {
                let a = peer.request().await.unwrap();
                let b = peer.request().await.unwrap();
                let mut out = Vec::new();
                h2frame::write_goaway(&mut out, a.id.min(b.id), ErrorCode::NO_ERROR, b"");
                peer.send(&out).await;
                let first = if a.id < b.id { a } else { b };
                peer.respond(first.id, 200, &[], first.path().as_bytes()).await;
                let _ = peer.until(Duration::from_secs(5), |f| matches!(f, Frame::GoAway { .. })).await;
            } else {
                while let Some(r) = peer.request().await {
                    let p = r.path().to_string();
                    peer.respond(r.id, 200, &[], p.as_bytes()).await;
                }
            }
        })
    }));
    let svc = h2_service(local_cfg());
    // The first request opens the connection; the second rides on it.
    let (tx, rx) = mpsc::channel();
    for p in ["/a", "/b"] {
        let tx = tx.clone();
        svc.fetch(get(&url(srv.port, "127.0.0.1", p)), move |r| tx.send(r).unwrap());
    }
    let mut bodies: Vec<Vec<u8>> = (0..2).map(|_| rx.recv_timeout(Duration::from_secs(30)).unwrap().unwrap().body).collect();
    bodies.sort();
    assert_eq!(bodies, [b"/a".to_vec(), b"/b".to_vec()]);
    assert_eq!(srv.accepted.load(Ordering::SeqCst), 2);
}

#[test]
fn refused_is_retried_once_and_http11_required_falls_back() {
    let srv = listen(Arc::new(|n, s| {
        Box::pin(async move {
            match n {
                // Refuses its first stream, then answers.
                0 => {
                    let Some(mut peer) = Peer::accept(s, &[]).await else { return };
                    let r = peer.request().await.unwrap();
                    let mut out = Vec::new();
                    h2frame::write_rst_stream(&mut out, r.id, ErrorCode::REFUSED_STREAM);
                    peer.send(&out).await;
                    let r = peer.request().await.unwrap();
                    if r.path() == "/refused" {
                        peer.respond(r.id, 200, &[], b"second try").await;
                    }
                    // The next request is told to use HTTP/1.1.
                    let r = peer.request().await.unwrap();
                    let mut out = Vec::new();
                    h2frame::write_rst_stream(&mut out, r.id, ErrorCode::HTTP_1_1_REQUIRED);
                    peer.send(&out).await;
                    let _ = peer.until(Duration::from_secs(5), |_| false).await;
                }
                _ => {
                    let mut s = s.into_std().unwrap();
                    s.set_nonblocking(false).unwrap();
                    let head = read_head(&mut s);
                    let body = if head.starts_with("GET /old HTTP/1.1") { "plain old" } else { "?" };
                    use std::io::Write;
                    let _ = s.write_all(&ok(body));
                }
            }
        })
    }));
    let svc = h2_service(local_cfg());
    let r = fetch(&svc, get(&url(srv.port, "127.0.0.1", "/refused"))).unwrap();
    assert_eq!(r.body, b"second try");
    let r = fetch(&svc, get(&url(srv.port, "127.0.0.1", "/old"))).unwrap();
    assert_eq!(r.body, b"plain old");
    assert_eq!(srv.accepted.load(Ordering::SeqCst), 2);
}

fn temp_file(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("invisium-net-h2-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(name);
    let _ = std::fs::remove_file(&p);
    p
}

#[test]
fn download_to_a_file_and_cancel_mid_body_keep_the_connection() {
    let big: Vec<u8> = (0..300_000u32).map(|i| (i % 253) as u8).collect();
    let b2 = big.clone();
    let srv = listen(Arc::new(move |_, s| {
        let big = b2.clone();
        Box::pin(async move {
            let Some(mut peer) = Peer::accept(s, &[]).await else { return };
            while let Some(r) = peer.request().await {
                if r.path() == "/stall" {
                    peer.headers(r.id, &[(":status", "200")], false).await;
                    peer.data(r.id, &[9u8; 30_000], false).await;
                    let id = r.id;
                    let _ = peer.until(Duration::from_secs(10), |f| matches!(f, Frame::RstStream { stream_id, code: ErrorCode::CANCEL } if *stream_id == id)).await;
                    continue;
                }
                let len = big.len().to_string();
                peer.respond(r.id, 200, &[("content-length", len.as_str())], &big).await;
            }
        })
    }));
    let svc = h2_service(local_cfg());
    // A download straight to a file.
    let file = temp_file("h2.bin");
    let (tx, rx) = mpsc::channel();
    let target = file.clone();
    svc.fetch_with(
        get(&url(srv.port, "127.0.0.1", "/file")),
        move |_| BodyTarget::File { path: target, progress: Box::new(|_| {}) },
        move |r| tx.send(r).unwrap(),
    );
    rx.recv_timeout(Duration::from_secs(30)).unwrap().unwrap();
    assert!(std::fs::read(&file).unwrap() == big);
    // A download cancelled mid-body: its partial file is removed, the stream reset.
    let stalled = temp_file("stall.bin");
    let (tx, rx) = mpsc::channel();
    let target = stalled.clone();
    let handle = svc.fetch_with(
        get(&url(srv.port, "127.0.0.1", "/stall")),
        move |_| BodyTarget::File { path: target, progress: Box::new(|_| {}) },
        move |r| tx.send(r).unwrap(),
    );
    let start = std::time::Instant::now();
    while std::fs::metadata(&stalled).map_or(0, |m| m.len()) < 30_000 {
        assert!(start.elapsed() < Duration::from_secs(10), "the partial file never filled");
        std::thread::sleep(Duration::from_millis(10));
    }
    handle.cancel();
    assert!(matches!(rx.recv_timeout(Duration::from_secs(10)).unwrap(), Err(NetError::Cancelled)));
    assert!(!stalled.exists());
    // The same connection serves the next request.
    let r = fetch(&svc, get(&url(srv.port, "127.0.0.1", "/again"))).unwrap();
    assert_eq!(r.body.len(), big.len());
    assert_eq!(srv.accepted.load(Ordering::SeqCst), 1);
}

fn post(url: &str) -> Request {
    let mut r = get(url);
    r.method = Method::Post;
    r.body = Some(b"pay once".to_vec());
    r.headers.push(("Content-Type".into(), "text/plain".into()));
    r
}

/// Connection 0 answers its first request (so it is a pooled, shared connection), then
/// treats the second one as `second` says; later connections answer everything.
fn second_request_server(second: &'static str) -> H2Server {
    listen(Arc::new(move |n, s| {
        Box::pin(async move {
            let Some(mut peer) = Peer::accept(s, &[]).await else { return };
            if n > 0 {
                while let Some(r) = peer.request().await {
                    if second == "goaway-above-everywhere" {
                        let mut out = Vec::new();
                        h2frame::write_goaway(&mut out, 0, ErrorCode::NO_ERROR, b"");
                        peer.send(&out).await;
                        continue;
                    }
                    peer.respond(r.id, 200, &[], b"replayed").await;
                }
                return;
            }
            let r = peer.request().await.unwrap();
            peer.respond(r.id, 200, &[], b"first").await;
            let r = peer.request().await.unwrap();
            let mut out = Vec::new();
            match second {
                // The server says it may have processed the stream, then the connection dies.
                "goaway-at" => h2frame::write_goaway(&mut out, r.id, ErrorCode::NO_ERROR, b""),
                "goaway-above" | "goaway-above-everywhere" => {
                    h2frame::write_goaway(&mut out, r.id - 2, ErrorCode::NO_ERROR, b"")
                }
                _ => {} // "lost": the connection dies without a word
            }
            peer.send(&out).await;
            if second.starts_with("goaway-above") {
                let _ = peer.until(Duration::from_secs(5), |f| matches!(f, Frame::GoAway { .. })).await;
            }
        })
    }))
}

/// The second request's outcome and how many connections the server saw.
fn second_request(second: &'static str, req: impl Fn(&str) -> Request) -> (Result<Response, NetError>, usize) {
    let srv = second_request_server(second);
    let svc = h2_service(local_cfg());
    assert_eq!(fetch(&svc, get(&url(srv.port, "127.0.0.1", "/1"))).unwrap().body, b"first");
    let res = fetch(&svc, req(&url(srv.port, "127.0.0.1", "/2")));
    std::thread::sleep(Duration::from_millis(100)); // a replay would have dialled by now
    (res, srv.accepted.load(Ordering::SeqCst))
}

#[test]
fn replays_only_what_the_server_cannot_have_processed() {
    // At or below GOAWAY's last stream id: possibly processed, never replayed.
    let (res, conns) = second_request("goaway-at", post);
    assert!(matches!(res, Err(NetError::Protocol(_))) && conns == 1, "{res:?} {conns}");
    let (res, conns) = second_request("goaway-at", get);
    assert!(res.is_err() && conns == 1, "{res:?} {conns}");
    // Lost without GOAWAY: a POST is not replayed, a GET is.
    let (res, conns) = second_request("lost", post);
    assert!(matches!(res, Err(NetError::Protocol(_))) && conns == 1, "{res:?} {conns}");
    let (res, conns) = second_request("lost", get);
    assert_eq!((res.unwrap().body, conns), (b"replayed".to_vec(), 2));
    // Above GOAWAY's last stream id: unprocessed, replayed for every method.
    let (res, conns) = second_request("goaway-above", post);
    assert_eq!((res.unwrap().body, conns), (b"replayed".to_vec(), 2));
    // ... but a POST at most once in total; a GET up to its retry limit.
    let (res, conns) = second_request("goaway-above-everywhere", post);
    assert!(res.is_err() && conns == 2, "{res:?} {conns}");
    let (res, conns) = second_request("goaway-above-everywhere", get);
    assert!(res.is_err() && conns == 3, "{res:?} {conns}");
}

#[test]
fn changing_the_http2_switch_closes_pooled_connections() {
    let srv = h2_server(|r| plain(r.path()));
    let svc = h2_service(local_cfg());
    fetch(&svc, get(&url(srv.port, "127.0.0.1", "/"))).unwrap();
    assert_eq!(svc.stats().open_connections, 1);
    svc.set_config(NetConfig { http2: false, ..local_cfg() });
    let start = std::time::Instant::now();
    while svc.stats().open_connections > 0 {
        assert!(start.elapsed() < Duration::from_secs(5), "the HTTP/2 connection stayed open");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_server_allowing_no_streams_gets_at_most_the_per_key_cap_of_connections() {
    use crate::h2frame::setting;
    // Every connection says MAX_CONCURRENT_STREAMS = 0; the first request of each still
    // goes out before that arrives, and is answered.
    let srv = listen(Arc::new(|_, s| {
        Box::pin(async move {
            let Some(mut peer) = Peer::accept(s, &[(setting::MAX_CONCURRENT_STREAMS, 0)]).await else { return };
            while let Some(r) = peer.request().await {
                if !peer.respond(r.id, 200, &[], r.path().as_bytes()).await {
                    break;
                }
            }
        })
    }));
    let timeout = Duration::from_secs(10);
    let svc = h2_service(NetConfig { connect_timeout_ms: timeout.as_millis() as u64, ..local_cfg() });
    let done = std::sync::atomic::AtomicBool::new(false);
    let peak = std::thread::scope(|s| {
        let sampler = s.spawn(|| {
            let mut peak = 0;
            while !done.load(Ordering::SeqCst) {
                peak = peak.max(svc.stats().open_connections);
                std::thread::yield_now();
            }
            peak
        });
        let (tx, rx) = mpsc::channel();
        let start = std::time::Instant::now();
        for i in 0..50 {
            let tx = tx.clone();
            svc.fetch(get(&url(srv.port, "127.0.0.1", &format!("/n{i}"))), move |r| tx.send((i, r, start.elapsed())).unwrap());
        }
        for _ in 0..50 {
            let (i, r, took) = rx.recv_timeout(timeout * 2).expect("a request never ended");
            assert!(took < timeout + Duration::from_secs(2), "request {i} took {took:?}");
            assert_eq!(r.unwrap().body, format!("/n{i}").into_bytes());
        }
        done.store(true, Ordering::SeqCst);
        sampler.join().unwrap()
    });
    assert!((1..=6).contains(&peak), "{peak} connections open at once");
    // The limit-0 connections are retired once their stream ended, not kept "usable".
    assert!(srv.accepted.load(Ordering::SeqCst) <= 50);
    let start = std::time::Instant::now();
    while svc.stats().open_connections > 0 {
        assert!(start.elapsed() < Duration::from_secs(5), "retired connections stayed open");
        std::thread::sleep(Duration::from_millis(10));
    }
}
