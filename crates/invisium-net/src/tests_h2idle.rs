//! One request at a time on an otherwise idle HTTP/2 connection, against a server that reads
//! slowly through a small socket buffer (so our writes hit Pending), in the shapes real pages
//! use: small POST bodies, responses that wait for our SETTINGS ack or PING reply, and bodies
//! that need our WINDOW_UPDATEs. Each request must finish at once; plain and TLS.

use crate::h2frame::{self, setting, Frame};
use crate::tests_h2srv::Peer;
use crate::tests_service::{local_cfg, service};
use crate::*;
use std::io;
use std::pin::Pin;
use std::sync::mpsc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// Reads at most 61 bytes at a time and yields every other read.
struct Slow<S> {
    io: S,
    flip: bool,
}

impl<S: AsyncRead + Unpin> AsyncRead for Slow<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        self.flip = !self.flip;
        if self.flip {
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        let n = buf.remaining().min(61);
        let mut tmp = vec![0u8; n];
        let mut small = ReadBuf::new(&mut tmp);
        match Pin::new(&mut self.io).poll_read(cx, &mut small) {
            Poll::Ready(Ok(())) => {
                buf.put_slice(small.filled());
                Poll::Ready(Ok(()))
            }
            other => other,
        }
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Slow<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, b: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.io).poll_write(cx, b)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

/// Answers by the request's path: `/post` echoes the body length, `/settings` and `/ping`
/// first wait for our ACK, `/big?n=<bytes>` sends a body of that size.
async fn serve<S: AsyncRead + AsyncWrite + Unpin>(io: S) {
    let Some(mut peer) = Peer::accept(io, &[(setting::MAX_CONCURRENT_STREAMS, 100)]).await else { return };
    while let Some(r) = peer.request().await {
        let path = r.path().to_string();
        let body = if path.starts_with("/post") {
            r.body.len().to_string().into_bytes()
        } else if path.starts_with("/settings") || path.starts_with("/ping") {
            let mut out = Vec::new();
            let settings = path.starts_with("/settings");
            if settings {
                h2frame::write_settings(&mut out, &[(setting::INITIAL_WINDOW_SIZE, 1 << 20)]);
            } else {
                h2frame::write_ping(&mut out, [7; 8], false);
            }
            if !peer.send(&out).await {
                return;
            }
            let acked = peer
                .until(Duration::from_secs(10), |f| match f {
                    Frame::Settings { ack, .. } => *ack && settings,
                    Frame::Ping { ack, .. } => *ack && !settings,
                    _ => false,
                })
                .await;
            if acked.is_none() {
                return;
            }
            b"acked".to_vec()
        } else {
            let n: usize = path.split("n=").nth(1).and_then(|v| v.parse().ok()).unwrap_or(0);
            vec![b'x'; n]
        };
        if !peer.respond(r.id, 200, &[], &body).await {
            return;
        }
    }
}

/// A listener whose accepted sockets have a small receive buffer.
fn server(tls: bool) -> u16 {
    let sock = tokio::net::TcpSocket::new_v4().unwrap();
    sock.set_recv_buffer_size(4096).unwrap();
    sock.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let std_sock = {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let _g = rt.enter();
        sock.listen(64).unwrap().into_std().unwrap()
    };
    let port = std_sock.local_addr().unwrap().port();
    let acceptor = crate::tests_h2tls::acceptor(true).0;
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        rt.block_on(async move {
            let l = tokio::net::TcpListener::from_std(std_sock).unwrap();
            while let Ok((s, _)) = l.accept().await {
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    if tls {
                        if let Ok(t) = acceptor.accept(s).await {
                            serve(Slow { io: t, flip: false }).await;
                        }
                    } else {
                        serve(Slow { io: s, flip: false }).await;
                    }
                });
            }
        });
    });
    port
}

fn run(tls: bool, rounds: u64) {
    let port = server(tls);
    let svc = if tls {
        let svc = NetService::with_test_root(NetConfig::default());
        svc.map_public_host("tls.test", std::net::IpAddr::from([127, 0, 0, 1]));
        svc
    } else {
        let svc = service(local_cfg());
        svc.h2_prior_knowledge(true);
        svc
    };
    let base = if tls { format!("https://tls.test:{port}") } else { format!("http://127.0.0.1:{port}") };
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    for k in 0..rounds {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let (path, upload, limit) = match k % 4 {
            0 => ("/post".to_string(), 1 + (seed % 2048) as usize, 1),
            1 => ("/settings".to_string(), 0, 1),
            2 => ("/ping".to_string(), 0, 1),
            // Every 40th: more than the connection window, so our WINDOW_UPDATEs are needed.
            _ if k % 40 == 3 => ("/big?n=17000000".to_string(), 0, 10),
            _ => (format!("/big?n={}", seed % 200_000), 0, 1),
        };
        let mut req = Request::get(Url::parse(&format!("{base}{path}")).unwrap(), ResourceKind::Other);
        if upload > 0 {
            req.method = Method::Post;
            req.body = Some(vec![b'u'; upload]);
        }
        let (tx, rx) = mpsc::channel();
        let start = Instant::now();
        svc.fetch(req, move |r| {
            let _ = tx.send(r);
        });
        let r = rx
            .recv_timeout(Duration::from_secs(limit))
            .unwrap_or_else(|_| panic!("round {k} ({path}, tls {tls}): no answer after {limit} s"))
            .unwrap_or_else(|e| panic!("round {k} ({path}): {e:?}"));
        if upload > 0 {
            assert_eq!(r.body, upload.to_string().into_bytes(), "round {k}");
        }
        assert!(start.elapsed() < Duration::from_secs(limit));
        // Let the connection go idle now and then.
        if seed % 8 == 0 {
            std::thread::sleep(Duration::from_millis(seed % 30));
        }
    }
    assert_eq!(svc.h2_connections(), 1, "every request rode the one connection");
}

fn rounds() -> u64 {
    std::env::var("INVIS_H2_IDLE_ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(400)
}

#[test]
fn single_requests_on_an_idle_plain_connection_finish_at_once() {
    run(false, rounds());
}

#[test]
fn single_requests_on_an_idle_tls_connection_finish_at_once() {
    run(true, rounds());
}

/// The stall seen on a real site: embedder callbacks that block (here 4 s each, on as many
/// requests as the runtime has worker threads) must not freeze the other requests' streams.
#[test]
fn blocking_callbacks_do_not_stall_other_requests() {
    let port = server(false);
    let svc = service(local_cfg());
    svc.h2_prior_knowledge(true);
    let base = format!("http://127.0.0.1:{port}");
    let (tx, rx) = mpsc::channel();
    for _ in 0..4 {
        let t = tx.clone();
        let req = Request::get(Url::parse(&format!("{base}/big?n=10")).unwrap(), ResourceKind::Other);
        let head = Request::get(Url::parse(&format!("{base}/big?n=20")).unwrap(), ResourceKind::Other);
        svc.fetch(req, move |_| {
            std::thread::sleep(Duration::from_secs(4));
            let _ = t.send("blocker");
        });
        // `on_head` blocking too.
        let t = tx.clone();
        svc.fetch_with(
            head,
            |_| {
                std::thread::sleep(Duration::from_secs(4));
                BodyTarget::Memory
            },
            move |_| {
                let _ = t.send("blocker");
            },
        );
    }
    std::thread::sleep(Duration::from_millis(300));
    let start = Instant::now();
    let t = tx.clone();
    let req = Request::get(Url::parse(&format!("{base}/big?n=3000000")).unwrap(), ResourceKind::Other);
    svc.fetch(req, move |r| {
        let _ = t.send(if r.is_ok_and(|r| r.body.len() == 3_000_000) { "big" } else { "big failed" });
    });
    loop {
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok("blocker") => continue,
            Ok(what) => {
                assert_eq!(what, "big");
                break;
            }
            Err(_) => panic!("a request stalled while callbacks blocked"),
        }
    }
    assert!(start.elapsed() < Duration::from_secs(2), "took {:?}", start.elapsed());
}
