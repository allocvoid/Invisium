//! 3c-3: DNS over HTTPS on HTTP/2, against a loopback TLS resolver (test CA).

use crate::connect::test_tls_configs;
use crate::dns::{TYPE_A, TYPE_AAAA};
use crate::doh::Resolver;
use crate::tests_h2srv::{Peer, TestReq};
use crate::tests_h2tls::{acceptor, Offers};
use crate::*;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const T: Duration = Duration::from_secs(5);
const ANSWER: Ipv4Addr = Ipv4Addr::LOCALHOST;

/// A DNS answer to `query`: A -> 127.0.0.1 (TTL 60), anything else: no records.
fn dns_answer(query: &[u8]) -> Vec<u8> {
    let qtype = query.len().checked_sub(4).and_then(|i| query.get(i..i + 2)).map_or(0, |b| u16::from_be_bytes([b[0], b[1]]));
    let a = qtype == TYPE_A;
    let mut m = query.get(..2).unwrap_or(&[0, 0]).to_vec();
    m.extend_from_slice(&[0x81, 0x80, 0, 1, 0, u8::from(a), 0, 0, 0, 0]);
    m.extend_from_slice(query.get(12..).unwrap_or(&[]));
    if a {
        m.extend_from_slice(&[0xC0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
        m.extend_from_slice(&ANSWER.octets());
    }
    m
}

/// What a connection does with the requests it gets.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Answer,
    /// Connection 0 answers its first request, then closes on the second.
    DieOnSecond,
}

struct Resolver2 {
    addr: SocketAddr,
    accepted: Arc<AtomicUsize>,
    offers: Offers,
    /// (connection number, request) for every HTTP/2 request.
    requests: Arc<Mutex<Vec<(usize, TestReq)>>>,
}

/// A loopback TLS server for name `tls.test`: DoH (POST /dns-query) and pages (anything else),
/// over HTTP/2 when `pick_h2`, else HTTP/1.1 with one request per connection.
fn resolver_server(pick_h2: bool, mode: Mode) -> Resolver2 {
    let (acceptor, offers) = acceptor(pick_h2);
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.set_nonblocking(true).unwrap();
    let addr = l.local_addr().unwrap();
    let accepted = Arc::new(AtomicUsize::new(0));
    let requests: Arc<Mutex<Vec<(usize, TestReq)>>> = Arc::default();
    let (acc2, req2) = (accepted.clone(), requests.clone());
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        rt.block_on(async move {
            let l = tokio::net::TcpListener::from_std(l).unwrap();
            while let Ok((s, _)) = l.accept().await {
                let n = acc2.fetch_add(1, Ordering::SeqCst);
                let (acceptor, requests) = (acceptor.clone(), req2.clone());
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(s).await else { return };
                    if tls.get_ref().1.alpn_protocol() != Some(b"h2") {
                        let mut buf = Vec::new();
                        let mut b = [0u8; 1024];
                        // Head, then the Content-Length body (the client closes nothing first).
                        loop {
                            let Ok(k) = tls.read(&mut b).await else { return };
                            if k == 0 {
                                return;
                            }
                            buf.extend_from_slice(&b[..k]);
                            let Some(end) = buf.windows(4).position(|w| w == [13, 10, 13, 10]) else { continue };
                            let head = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
                            let len: usize = head.split("content-length: ").nth(1).and_then(|v| v.split_whitespace().next()?.parse().ok()).unwrap_or(0);
                            if buf.len() >= end + 4 + len {
                                let body = dns_answer(&buf[end + 4..end + 4 + len]);
                                let mut resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/dns-message\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).into_bytes();
                                resp.extend_from_slice(&body);
                                let _ = tls.write_all(&resp).await;
                                let _ = tls.shutdown().await;
                                return;
                            }
                        }
                    }
                    let Some(mut peer) = Peer::accept(tls, &[]).await else { return };
                    let mut served = 0;
                    while let Some(r) = peer.request().await {
                        requests.lock().unwrap().push((n, r.clone()));
                        if mode == Mode::DieOnSecond && n == 0 && served == 1 {
                            return; // the connection dies with the query unanswered
                        }
                        served += 1;
                        if r.path() == "/dns-query" {
                            let body = dns_answer(&r.body);
                            peer.respond(r.id, 200, &[("content-type", "application/dns-message")], &body).await;
                        } else {
                            peer.respond(r.id, 200, &[], b"page").await;
                        }
                    }
                });
            }
        });
    });
    Resolver2 { addr, accepted, offers, requests }
}

fn strict() -> DnsMode {
    DnsMode::Doh { provider: DohProvider::Cloudflare, strict: true }
}

/// A resolver whose provider is `srv`, and the DoH TLS configuration for `http2`.
fn resolver(srv: &Resolver2, http2: bool) -> (Resolver, Arc<rustls::ClientConfig>) {
    let r = Resolver::default();
    *r.wire.endpoint.lock().unwrap() = Some((srv.addr, "tls.test"));
    let (h1, h2) = test_tls_configs();
    (r, if http2 { h2 } else { h1 })
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap()
}

fn alpn(list: &[&str]) -> Vec<Vec<u8>> {
    list.iter().map(|p| p.as_bytes().to_vec()).collect()
}

#[test]
fn a_lookup_over_http2_with_the_fixed_request() {
    let srv = resolver_server(true, Mode::Answer);
    let (r, tls) = resolver(&srv, true);
    let addrs = rt().block_on(r.resolve(&tls, strict(), "one.example", 443, T)).unwrap();
    assert_eq!(addrs, [SocketAddr::new(IpAddr::V4(ANSWER), 443)]);
    assert_eq!(srv.accepted.load(Ordering::SeqCst), 1, "A and AAAA on one connection");
    assert_eq!(*srv.offers.lock().unwrap(), vec![alpn(&["h2", "http/1.1"])]);
    let reqs = srv.requests.lock().unwrap();
    assert_eq!(reqs.len(), 2);
    let (_, q) = &reqs[0];
    let fields: Vec<(&str, &str)> = q.fields.iter().map(|(n, v)| (n.as_str(), v.as_str())).collect();
    let len = q.body.len().to_string();
    assert_eq!(
        fields,
        [
            (":method", "POST"),
            (":authority", "tls.test"),
            (":scheme", "https"),
            (":path", "/dns-query"),
            ("accept", "application/dns-message"),
            ("content-type", "application/dns-message"),
            ("content-length", len.as_str()),
        ]
    );
    // The query is the same wire format as before: id 0, RD, one question, type A then AAAA.
    assert_eq!(q.body[..4], [0, 0, 1, 0]);
    let qtype = |b: &[u8]| u16::from_be_bytes([b[b.len() - 4], b[b.len() - 3]]);
    assert_eq!((qtype(&reqs[0].1.body), qtype(&reqs[1].1.body)), (TYPE_A, TYPE_AAAA));
}

#[test]
fn twenty_concurrent_lookups_share_one_connection() {
    let srv = resolver_server(true, Mode::Answer);
    let (r, tls) = resolver(&srv, true);
    let (r, tls) = (Arc::new(r), Arc::new(tls));
    rt().block_on(async {
        let tasks: Vec<_> = (0..20)
            .map(|i| {
                let (r, tls) = (r.clone(), tls.clone());
                tokio::spawn(async move { r.resolve(&tls, strict(), &format!("n{i}.example"), 443, T).await })
            })
            .collect();
        for t in tasks {
            assert!(t.await.unwrap().is_ok());
        }
    });
    assert_eq!(srv.accepted.load(Ordering::SeqCst), 1);
    assert_eq!(srv.requests.lock().unwrap().len(), 40);
}

#[test]
fn resolver_picking_http11_and_http2_off_work_as_before() {
    // With HTTP/2 off the server selects nothing: a server limited to h2 rejects the handshake.
    for (pick_h2, http2) in [(false, true), (false, false)] {
        let srv = resolver_server(pick_h2, Mode::Answer);
        let (r, tls) = resolver(&srv, http2);
        let addrs = rt().block_on(r.resolve(&tls, strict(), "two.example", 443, T)).unwrap();
        assert_eq!(addrs, [SocketAddr::new(IpAddr::V4(ANSWER), 443)]);
        // One connection per query, as before.
        assert_eq!(srv.accepted.load(Ordering::SeqCst), 2);
        assert!(srv.requests.lock().unwrap().is_empty(), "no HTTP/2 request");
        let want = if http2 { alpn(&["h2", "http/1.1"]) } else { alpn(&["http/1.1"]) };
        assert_eq!(srv.offers.lock().unwrap()[0], want);
    }
}

#[test]
fn a_connection_that_dies_mid_lookup_is_replaced() {
    let srv = resolver_server(true, Mode::DieOnSecond);
    let (r, tls) = resolver(&srv, true);
    let rt = rt();
    // A answered, then the connection dies on AAAA: that query is asked again on a new one.
    let first = rt.block_on(r.resolve(&tls, strict(), "three.example", 443, T));
    assert_eq!(first.unwrap(), [SocketAddr::new(IpAddr::V4(ANSWER), 443)]);
    let next = rt.block_on(r.resolve(&tls, strict(), "four.example", 443, T));
    assert!(next.is_ok(), "{next:?}");
    assert_eq!(srv.accepted.load(Ordering::SeqCst), 2);
}

#[test]
fn doh_and_page_fetches_to_the_same_name_never_share_a_connection() {
    let srv = resolver_server(true, Mode::Answer);
    let cfg = NetConfig { dns: strict(), ..NetConfig::default() };
    let svc = NetService::with_test_root(cfg);
    svc.set_doh_endpoint(srv.addr, "tls.test");
    // `tls.test` is resolved over DoH (to 127.0.0.1), then fetched from the same server.
    let page = crate::tests_service::fetch(&svc, Request::get(Url::parse(&format!("https://tls.test:{}/page", srv.addr.port())).unwrap(), ResourceKind::Document));
    assert_eq!(page.unwrap().body, b"page");
    assert_eq!(srv.accepted.load(Ordering::SeqCst), 2, "one DoH connection, one page connection");
    let reqs = srv.requests.lock().unwrap();
    let conn_of = |p: &str| reqs.iter().filter(|(_, r)| r.path() == p).map(|(n, _)| *n).collect::<Vec<_>>();
    let (doh, pages) = (conn_of("/dns-query"), conn_of("/page"));
    assert_eq!(doh.len(), 2);
    assert!(pages.len() == 1 && !doh.contains(&pages[0]), "{doh:?} {pages:?}");
    assert_eq!(svc.h2_connections(), 1, "only the page connection is in the pool");
}

fn wait_until(what: &str, cond: impl Fn() -> bool) {
    let start = std::time::Instant::now();
    while !cond() {
        assert!(start.elapsed() < T, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_proxy_change_retires_the_doh_connection_and_cached_answers() {
    let srv = resolver_server(true, Mode::Answer);
    let cfg = NetConfig { dns: strict(), ..NetConfig::default() };
    let svc = NetService::with_test_root(cfg.clone());
    svc.set_doh_endpoint(srv.addr, "tls.test");
    let port = srv.addr.port();
    let page = |p: &str| crate::tests_service::fetch(&svc, Request::get(Url::parse(&format!("https://tls.test:{port}/{p}")).unwrap(), ResourceKind::Document));
    assert_eq!(page("before").unwrap().body, b"page");
    let old = svc.doh_conn().expect("the DoH connection is open");
    let proxies = [
        ProxyConfig::Socks5 { host: "127.0.0.1".into(), port: 9, auth: None },
        ProxyConfig::Http { host: "127.0.0.1".into(), port: 9, auth: None },
        ProxyConfig::Tor,
    ];
    for (i, proxy) in proxies.into_iter().enumerate() {
        svc.set_config(NetConfig { proxy, ..cfg.clone() });
        assert!(svc.doh_conn().is_none(), "retired at the switch");
        if i == 0 {
            wait_until("the old DoH connection to close", || old.ended());
        }
        svc.set_config(cfg.clone());
    }
    // Back to direct: the lookup is asked again (no cached answer) on a new connection.
    assert_eq!(page("after").unwrap().body, b"page");
    let new = svc.doh_conn().expect("a new DoH connection");
    assert!(!Arc::ptr_eq(&old, &new));
    let reqs = srv.requests.lock().unwrap();
    let doh: Vec<usize> = reqs.iter().filter(|(_, r)| r.path() == "/dns-query").map(|(n, _)| *n).collect();
    assert_eq!(doh.len(), 4, "A and AAAA before and after: {doh:?}");
    assert!(doh[0] == doh[1] && doh[2] == doh[3] && doh[0] != doh[2], "{doh:?}");
}

#[test]
fn a_dial_in_flight_across_close_is_never_kept() {
    for pick_h2 in [true, false] {
        let srv = resolver_server(pick_h2, Mode::Answer);
        let (r, tls) = resolver(&srv, true);
        let (r, tls) = (Arc::new(r), Arc::new(tls));
        let rt = rt();
        let (release, hold) = tokio::sync::oneshot::channel();
        *r.wire.hold.lock().unwrap() = Some(hold);
        let q = |name: &'static str| {
            let (r, tls) = (r.clone(), tls.clone());
            async move { r.wire.query(&tls, DohProvider::Cloudflare, name, TYPE_A, T).await }
        };
        let first = rt.spawn(q("held.example"));
        wait_until("the dial to start", || r.wire.dials.load(Ordering::SeqCst) == 1);
        r.wire.close();
        release.send(()).unwrap();
        assert!(rt.block_on(first).unwrap().is_ok(), "the held query is still answered");
        assert!(r.wire.shared_conn().is_none(), "a connection dialled before close() is not kept");
        assert!(!r.wire.h1_only_set(), "nor what the provider spoke on it");
        assert!(rt.block_on(q("next.example")).is_ok());
        assert_eq!((r.wire.dials.load(Ordering::SeqCst), srv.accepted.load(Ordering::SeqCst)), (2, 2), "pick_h2 {pick_h2}");
        if pick_h2 {
            let conns: Vec<usize> = srv.requests.lock().unwrap().iter().map(|(n, _)| *n).collect();
            assert_eq!(conns, [0, 1]);
            assert!(r.wire.shared_conn().is_some());
        } else {
            assert!(r.wire.h1_only_set());
        }
    }
}

#[test]
fn a_reused_connection_that_dies_before_the_stream_opens_is_asked_again() {
    let srv = resolver_server(true, Mode::Answer);
    let (r, tls) = resolver(&srv, true);
    let rt = rt();
    let q = |name| rt.block_on(r.wire.query(&tls, DohProvider::Cloudflare, name, TYPE_A, T));
    assert!(q("one.example").is_ok());
    r.wire.fail_next_open.store(true, Ordering::SeqCst);
    let second = q("two.example");
    assert!(second.is_ok(), "{second:?}");
    assert!(!r.wire.fail_next_open.load(Ordering::SeqCst), "the failure was injected");
    assert_eq!((srv.accepted.load(Ordering::SeqCst), srv.requests.lock().unwrap().len()), (1, 2));
}
