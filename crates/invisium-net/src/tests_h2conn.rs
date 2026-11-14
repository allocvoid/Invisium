//! 3c-2: the HTTP/2 connection task driven over an in-memory pipe against the test server.

use crate::h2client::{request, H2Conn, H2Request};
use crate::h2conn::{Fail, Limits};
use crate::h2frame::{setting, ErrorCode, Frame};
use crate::tests_h2srv::{serve_all, Peer, TestReq};
use crate::types::{Headers, NetError, Route};
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::DuplexStream;

pub(crate) const T: Duration = Duration::from_secs(5);

pub(crate) fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap()
}

pub(crate) fn tiny(window: u32, conn: u32) -> Limits {
    Limits { initial_window: window, conn_window: conn, idle_close: Duration::from_secs(60) }
}

/// A client connection and the server end, handshake done on the server side.
pub(crate) async fn pair(limits: Limits, settings: &[(u16, u32)]) -> (Arc<H2Conn>, Peer<DuplexStream>) {
    let (c, s) = tokio::io::duplex(1 << 16);
    let conn = H2Conn::start(Box::new(c), limits, Arc::new(AtomicU64::new(0)), None, Route::Direct, false, 0);
    let peer = Peer::accept(s, settings).await.expect("client preface");
    (conn, peer)
}

pub(crate) fn req(method: &str, path: &str, body: &[u8]) -> H2Request {
    let f = |n: &str, v: &str| (n.as_bytes().to_vec(), v.as_bytes().to_vec());
    H2Request {
        fields: vec![f(":method", method), f(":authority", "example.test"), f(":scheme", "https"), f(":path", path)],
        body: body.to_vec(),
        head_request: method == "HEAD",
    }
}

pub(crate) async fn send(conn: &Arc<H2Conn>, r: H2Request) -> Result<(u16, Headers, Vec<u8>), Fail> {
    let slot = conn.try_reserve().ok_or(Fail::Unprocessed)?;
    let (status, headers, body) = request(slot, r, T).await?;
    let body = body.collect(1 << 26).await.map_err(Fail::Error)?;
    Ok((status, headers, body))
}

pub(crate) fn echo(r: &TestReq) -> (u16, Vec<(String, String)>, Vec<u8>) {
    let body = format!("{} {} {}", r.get(":method").unwrap_or(""), r.path(), r.body.len()).into_bytes();
    (200, vec![("content-type".into(), "text/plain".into())], body)
}

#[test]
fn one_get() {
    rt().block_on(async {
        let (conn, peer) = pair(Limits::standard(), &[]).await;
        let server = tokio::spawn(serve_all(peer, echo));
        let (status, headers, body) = send(&conn, req("GET", "/one", b"")).await.unwrap();
        assert_eq!((status, headers.get("content-type"), body.as_slice()), (200, Some("text/plain"), &b"GET /one 0"[..]));
        conn.retire();
        let peer = tokio::time::timeout(T, server).await.unwrap().unwrap();
        // The observable start of the connection, in order.
        assert!(matches!(&peer.log[0], Frame::Settings { ack: false, params } if params == &[
            (setting::HEADER_TABLE_SIZE, 4096),
            (setting::ENABLE_PUSH, 0),
            (setting::INITIAL_WINDOW_SIZE, 6_291_456),
            (setting::MAX_HEADER_LIST_SIZE, 65_536),
        ]));
        assert_eq!(peer.log[1], Frame::WindowUpdate { stream_id: 0, increment: 15_663_105 });
        let first = peer.log.iter().find(|f| matches!(f, Frame::Headers { .. })).unwrap();
        assert!(matches!(first, Frame::Headers { stream_id: 1, end_stream: true, priority: None, .. }));
        assert!(!peer.log.iter().any(|f| matches!(f, Frame::Priority { .. })));
        assert_eq!(peer.goaway, Some(ErrorCode::NO_ERROR), "a retired idle connection says goodbye");
    });
}

#[test]
fn fifty_requests_at_once_share_the_connection() {
    rt().block_on(async {
        let (conn, peer) = pair(Limits::standard(), &[]).await;
        let server = tokio::spawn(serve_all(peer, echo));
        let mut tasks = Vec::new();
        for i in 0..50 {
            let c = conn.clone();
            let body = vec![b'x'; i * 100];
            tasks.push(tokio::spawn(async move { send(&c, req("POST", &format!("/r{i}"), &body)).await }));
        }
        for (i, t) in tasks.into_iter().enumerate() {
            let (status, _, body) = t.await.unwrap().unwrap();
            assert_eq!(status, 200);
            assert_eq!(String::from_utf8(body).unwrap(), format!("POST /r{i} {}", i * 100));
        }
        conn.retire();
        let peer = tokio::time::timeout(T, server).await.unwrap().unwrap();
        let ids: Vec<u32> = peer.log.iter().filter_map(|f| match f {
            Frame::Headers { stream_id, .. } => Some(*stream_id),
            _ => None,
        }).collect();
        assert_eq!(ids.len(), 50);
        assert!(ids.iter().all(|id| id % 2 == 1));
    });
}

#[test]
fn request_fields_keep_their_order_and_the_body_arrives() {
    rt().block_on(async {
        let (conn, peer) = pair(Limits::standard(), &[]).await;
        let server = tokio::spawn(async move {
            let mut peer = peer;
            let r = peer.request().await.unwrap();
            peer.respond(r.id, 201, &[], b"").await;
            r
        });
        let (status, _, body) = send(&conn, req("POST", "/up", b"hello")).await.unwrap();
        assert_eq!((status, body.len()), (201, 0));
        let r = server.await.unwrap();
        let names: Vec<&str> = r.fields.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, [":method", ":authority", ":scheme", ":path"]);
        assert_eq!(r.body, b"hello");
    });
}

pub(crate) fn is_err(r: &Result<(u16, Headers, Vec<u8>), Fail>) -> bool {
    matches!(r, Err(Fail::Error(NetError::Protocol(_))))
}
