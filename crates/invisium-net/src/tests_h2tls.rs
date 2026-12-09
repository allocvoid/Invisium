//! 3c-2 through the real ALPN path: a loopback TLS server (rustls, test certificate for
//! `tls.test` signed by a test CA that only `NetService::with_test_root` trusts).

use crate::tests_h2srv::Peer;
use crate::tests_service::fetch;
use crate::*;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub(crate) type Offers = Arc<Mutex<Vec<Vec<Vec<u8>>>>>;

/// Serves the test certificate and records the ALPN list of every ClientHello.
#[derive(Debug)]
struct Recorder {
    key: Arc<CertifiedKey>,
    offers: Offers,
}

impl ResolvesServerCert for Recorder {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let offered = hello.alpn().map(|it| it.map(<[u8]>::to_vec).collect()).unwrap_or_default();
        self.offers.lock().unwrap().push(offered);
        Some(self.key.clone())
    }
}

struct TlsServer {
    port: u16,
    offers: Offers,
    h2_conns: Arc<AtomicUsize>,
}

/// The test certificate's acceptor: selects `h2` when `pick_h2` and the client offers it,
/// else no protocol at all. Records every ClientHello's ALPN list.
pub(crate) fn acceptor(pick_h2: bool) -> (tokio_rustls::TlsAcceptor, Offers) {
    let leaf = CertificateDer::from(include_bytes!("testdata/test-leaf.der").to_vec());
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(include_bytes!("testdata/test-leaf-key.der").to_vec()));
    let signer = rustls::crypto::ring::sign::any_supported_type(&key).unwrap();
    let offers = Offers::default();
    let resolver = Recorder { key: Arc::new(CertifiedKey::new(vec![leaf], signer)), offers: offers.clone() };
    let mut cfg = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(resolver));
    cfg.alpn_protocols = if pick_h2 { vec![b"h2".to_vec()] } else { Vec::new() };
    (tokio_rustls::TlsAcceptor::from(Arc::new(cfg)), offers)
}

/// A TLS server that selects `h2` when `pick_h2` and the client offers it, else no protocol
/// at all (then it answers HTTP/1.1).
fn tls_server(pick_h2: bool) -> TlsServer {
    let (acceptor, offers) = acceptor(pick_h2);
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.set_nonblocking(true).unwrap();
    let port = l.local_addr().unwrap().port();
    let h2_conns = Arc::new(AtomicUsize::new(0));
    let h2c = h2_conns.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        rt.block_on(async move {
            let l = tokio::net::TcpListener::from_std(l).unwrap();
            while let Ok((s, _)) = l.accept().await {
                let (acceptor, h2c) = (acceptor.clone(), h2c.clone());
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(s).await else { return };
                    if tls.get_ref().1.alpn_protocol() == Some(b"h2") {
                        h2c.fetch_add(1, Ordering::SeqCst);
                        let Some(mut peer) = Peer::accept(tls, &[]).await else { return };
                        while let Some(r) = peer.request().await {
                            peer.respond(r.id, 200, &[], b"over h2").await;
                        }
                        return;
                    }
                    let mut head = Vec::new();
                    let mut b = [0u8; 1];
                    while !head.ends_with(b"\r\n\r\n") && head.len() < 65536 {
                        if !matches!(tls.read(&mut b).await, Ok(1)) {
                            return;
                        }
                        head.push(b[0]);
                    }
                    let body = "over http/1.1";
                    let resp = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    let _ = tls.write_all(resp.as_bytes()).await;
                    let _ = tls.shutdown().await;
                });
            }
        });
    });
    TlsServer { port, offers, h2_conns }
}

fn tls_service(http2: bool) -> NetService {
    let svc = NetService::with_test_root(NetConfig { http2, ..NetConfig::default() });
    svc.map_public_host("tls.test", IpAddr::V4(Ipv4Addr::LOCALHOST));
    svc
}

fn get(srv: &TlsServer) -> Request {
    Request::get(Url::parse(&format!("https://tls.test:{}/", srv.port)).unwrap(), ResourceKind::Document)
}

fn alpn(list: &[&str]) -> Vec<Vec<u8>> {
    list.iter().map(|p| p.as_bytes().to_vec()).collect()
}

#[test]
fn server_selecting_h2_gets_http2() {
    let srv = tls_server(true);
    let svc = tls_service(true);
    for _ in 0..3 {
        assert_eq!(fetch(&svc, get(&srv)).unwrap().body, b"over h2");
    }
    assert_eq!((srv.h2_conns.load(Ordering::SeqCst), svc.h2_connections()), (1, 1));
    assert_eq!(*srv.offers.lock().unwrap(), vec![alpn(&["h2", "http/1.1"])]);
}

#[test]
fn server_selecting_nothing_gets_http11() {
    let srv = tls_server(false);
    let svc = tls_service(true);
    assert_eq!(fetch(&svc, get(&srv)).unwrap().body, b"over http/1.1");
    assert_eq!((srv.h2_conns.load(Ordering::SeqCst), svc.h2_connections()), (0, 0));
    assert_eq!(srv.offers.lock().unwrap()[0], alpn(&["h2", "http/1.1"]));
}

#[test]
fn http2_off_and_websockets_offer_only_http11() {
    // A server that selects nothing, so it accepts any offer and the offer can be read.
    let srv = tls_server(false);
    let svc = tls_service(false);
    assert_eq!(fetch(&svc, get(&srv)).unwrap().body, b"over http/1.1");
    assert_eq!(srv.h2_conns.load(Ordering::SeqCst), 0);
    // A WebSocket with HTTP/2 on: the handshake fails (no WebSocket server), the offer counts.
    let svc = tls_service(true);
    let ws = WsRequest {
        url: Url::parse(&format!("wss://tls.test:{}/ws", srv.port)).unwrap(),
        protocols: Vec::new(),
        top_level: Url::parse("https://tls.test/").unwrap(),
        initiator: None,
        top_local: false,
        initiator_local: false,
        foreign_ancestor: false,
    };
    let _handle = svc.websocket(ws, |_| {});
    let start = Instant::now();
    while srv.offers.lock().unwrap().len() < 2 {
        assert!(start.elapsed() < Duration::from_secs(10), "the WebSocket never reached the server");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(*srv.offers.lock().unwrap(), vec![alpn(&["http/1.1"]), alpn(&["http/1.1"])]);
}

#[test]
fn tls_configurations_offer_exactly_their_protocols() {
    assert_eq!(crate::connect::tls_config().alpn_protocols, alpn(&["http/1.1"]));
    assert_eq!(crate::connect::tls_config_h2().alpn_protocols, alpn(&["h2", "http/1.1"]));
    // The configuration WebSocket and DoH use offers HTTP/1.1 only; the dialer they get has
    // no fetch configuration.
    let svc = NetService::new(NetConfig::default());
    let (base, fetch_h2, dialer_has_h2) = svc.alpn_offers();
    assert_eq!((base, fetch_h2, dialer_has_h2), (alpn(&["http/1.1"]), alpn(&["h2", "http/1.1"]), false));
}
