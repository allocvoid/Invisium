//! 3c-2: control frames, GOAWAY, resets, cancel, timeouts and malformed responses.

use crate::h2client::{request, H2Conn};
use crate::h2conn::{Fail, Limits};
use crate::h2frame::{self, setting, ErrorCode, Frame};
use crate::tests_h2conn::{is_err, pair, req, rt, send, tiny, T};
use crate::tests_h2srv::push_promise;
use crate::types::{NetError, Route};
use std::time::Duration;

#[test]
fn ping_answered_and_settings_acknowledged() {
    rt().block_on(async {
        let (_conn, mut peer) = pair(Limits::standard(), &[]).await;
        let mut out = Vec::new();
        h2frame::write_ping(&mut out, *b"12345678", false);
        peer.send(&out).await;
        let f = peer.until(T, |f| matches!(f, Frame::Ping { .. })).await.unwrap();
        assert_eq!(f, Frame::Ping { ack: true, data: *b"12345678" });
        assert!(peer.log.iter().any(|f| matches!(f, Frame::Settings { ack: true, .. })));
    });
}

#[test]
fn control_frame_flood_ends_the_connection() {
    rt().block_on(async {
        let (conn, mut peer) = pair(Limits::standard(), &[]).await;
        let c = conn.clone();
        let client = tokio::spawn(async move { send(&c, req("GET", "/", b"")).await });
        peer.request().await.unwrap();
        // 200,000 PINGs without reading a single answer.
        let mut out = Vec::new();
        for i in 0..200_000u64 {
            h2frame::write_ping(&mut out, i.to_be_bytes(), false);
        }
        let (mut rd, mut wr) = tokio::io::split(peer.io);
        let writer = tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            let _ = wr.write_all(&out).await;
        });
        let res = tokio::time::timeout(T, client).await.unwrap().unwrap();
        assert!(is_err(&res), "{res:?}");
        // Somewhere in what the client sent: GOAWAY(ENHANCE_YOUR_CALM).
        let mut all = Vec::new();
        use tokio::io::AsyncReadExt;
        let _ = tokio::time::timeout(T, rd.read_to_end(&mut all)).await;
        let mut r = h2frame::FrameReader::new();
        r.feed(&all);
        let mut calm = false;
        while let Ok(Some(f)) = r.next_frame() {
            calm |= matches!(f, Frame::GoAway { code: ErrorCode::ENHANCE_YOUR_CALM, .. });
        }
        assert!(calm);
        assert!(conn.try_reserve().is_none());
        writer.abort();
    });
}

#[test]
fn push_promise_is_a_connection_error() {
    rt().block_on(async {
        let (conn, mut peer) = pair(Limits::standard(), &[]).await;
        let c = conn.clone();
        let client = tokio::spawn(async move { send(&c, req("GET", "/", b"")).await });
        let r = peer.request().await.unwrap();
        let block = peer.header_block(&[(":method", "GET"), (":path", "/pushed"), (":scheme", "https"), (":authority", "x")]);
        peer.send(&push_promise(r.id, 2, &block)).await;
        assert!(is_err(&client.await.unwrap()));
        let f = peer.until(T, |f| matches!(f, Frame::GoAway { .. })).await.unwrap();
        assert!(matches!(f, Frame::GoAway { code: ErrorCode::PROTOCOL_ERROR, .. }));
    });
}

#[test]
fn goaway_mid_flight_fails_only_the_unprocessed_streams() {
    rt().block_on(async {
        let (conn, mut peer) = pair(Limits::standard(), &[]).await;
        let (c1, c2) = (conn.clone(), conn.clone());
        let first = tokio::spawn(async move { send(&c1, req("GET", "/1", b"")).await });
        let a = peer.request().await.unwrap();
        let second = tokio::spawn(async move { send(&c2, req("GET", "/2", b"")).await });
        let b = peer.request().await.unwrap();
        assert_eq!((a.id, b.id), (1, 3));
        let mut out = Vec::new();
        h2frame::write_goaway(&mut out, a.id, ErrorCode::NO_ERROR, b"");
        peer.send(&out).await;
        let res = tokio::time::timeout(T, second).await.unwrap().unwrap();
        assert!(matches!(res, Err(Fail::Unprocessed)), "{res:?}");
        assert!(conn.try_reserve().is_none(), "no new streams after GOAWAY");
        peer.respond(a.id, 200, &[], b"done").await;
        assert_eq!(first.await.unwrap().unwrap().2, b"done");
        // With its last stream done the client closes the connection.
        assert!(peer.until(T, |f| matches!(f, Frame::GoAway { .. })).await.is_some());
    });
}

#[test]
fn each_reset_code_reaches_only_its_request() {
    rt().block_on(async {
        let (conn, mut peer) = pair(Limits::standard(), &[]).await;
        let codes = [ErrorCode::REFUSED_STREAM, ErrorCode::HTTP_1_1_REQUIRED, ErrorCode::INTERNAL_ERROR, ErrorCode::CANCEL];
        for code in codes {
            let c = conn.clone();
            let client = tokio::spawn(async move { send(&c, req("GET", "/", b"")).await });
            let r = peer.request().await.unwrap();
            let mut out = Vec::new();
            h2frame::write_rst_stream(&mut out, r.id, code);
            peer.send(&out).await;
            let res = client.await.unwrap();
            match code {
                ErrorCode::REFUSED_STREAM => assert!(matches!(res, Err(Fail::Refused)), "{res:?}"),
                ErrorCode::HTTP_1_1_REQUIRED => assert!(matches!(res, Err(Fail::Http11Required)), "{res:?}"),
                _ => assert!(is_err(&res), "{res:?}"),
            }
        }
        let c = conn.clone();
        let client = tokio::spawn(async move { send(&c, req("GET", "/ok", b"")).await });
        let r = peer.request().await.unwrap();
        peer.respond(r.id, 200, &[], b"alive").await;
        assert_eq!(client.await.unwrap().unwrap().2, b"alive");
    });
}

#[test]
fn cancel_mid_body_then_another_request_on_the_same_connection() {
    rt().block_on(async {
        let (conn, mut peer) = pair(tiny(60_000, 60_000), &[]).await;
        let c = conn.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let client = tokio::spawn(async move {
            let (_, _, mut body) = request(c.try_reserve().unwrap(), req("GET", "/a", b""), T).await.unwrap();
            let _ = body.next().await.unwrap();
            rx.await.unwrap();
            drop(body); // cancel with most of the window unread
        });
        let a = peer.request().await.unwrap();
        peer.headers(a.id, &[(":status", "200")], false).await;
        assert!(peer.data(a.id, &vec![1u8; 60_000], false).await);
        tx.send(()).unwrap();
        client.await.unwrap();
        peer.until(T, |f| matches!(f, Frame::RstStream { code: ErrorCode::CANCEL, .. })).await.unwrap();
        // Late DATA for the cancelled stream (sent before the server saw the reset).
        let mut out = Vec::new();
        h2frame::write_data(&mut out, a.id, &[2u8; 3000], false, 16_384);
        peer.send(&out).await;
        // These bytes count against the connection window like any other: the peer's own
        // book-keeping must know, or it later sends 3000 bytes more than the client allows.
        peer.conn_window -= 3000;
        // A second body that only fits if the cancelled one's bytes were given back.
        let c = conn.clone();
        let next = tokio::spawn(async move { send(&c, req("GET", "/b", b"")).await });
        let b = peer.request().await.unwrap();
        assert!(peer.respond(b.id, 200, &[], &vec![3u8; 120_000]).await);
        let (status, _, body) = tokio::time::timeout(T, next).await.unwrap().unwrap().unwrap();
        assert_eq!((status, body.len()), (200, 120_000));
    });
}

#[test]
fn a_silent_server_times_out_and_the_connection_takes_no_new_requests() {
    rt().block_on(async {
        let (conn, mut peer) = pair(Limits::standard(), &[]).await;
        let c = conn.clone();
        let client = tokio::spawn(async move {
            request(c.try_reserve().unwrap(), req("GET", "/", b""), Duration::from_millis(300)).await.map(|_| ())
        });
        peer.request().await.unwrap();
        let res = tokio::time::timeout(T, client).await.unwrap().unwrap();
        assert!(matches!(res, Err(Fail::Error(NetError::Timeout))), "{res:?}");
        assert!(conn.try_reserve().is_none());
        peer.until(T, |f| matches!(f, Frame::RstStream { code: ErrorCode::CANCEL, .. })).await.unwrap();
    });
}

#[test]
fn interim_responses_skipped_and_trailers_dropped() {
    rt().block_on(async {
        let (conn, mut peer) = pair(Limits::standard(), &[]).await;
        let c = conn.clone();
        let client = tokio::spawn(async move { send(&c, req("GET", "/", b"")).await });
        let r = peer.request().await.unwrap();
        peer.headers(r.id, &[(":status", "100")], false).await;
        peer.headers(r.id, &[(":status", "103"), ("link", "</a>")], false).await;
        peer.headers(r.id, &[(":status", "200"), ("content-length", "4")], false).await;
        peer.data(r.id, b"body", false).await;
        peer.headers(r.id, &[("x-trailer", "dropped")], true).await;
        let (status, headers, body) = client.await.unwrap().unwrap();
        assert_eq!((status, body.as_slice(), headers.get("x-trailer")), (200, &b"body"[..], None));
    });
}

/// One malformed response: the request fails with a protocol error, the stream is reset
/// with PROTOCOL_ERROR, and the connection keeps working.
/// Steps of a response: header fields (none: no HEADERS frame), DATA, END_STREAM.
type Steps = Vec<(Vec<(&'static str, &'static str)>, Option<&'static [u8]>, bool)>;

async fn malformed(script: Steps, data_first: bool) {
    let (conn, mut peer) = pair(Limits::standard(), &[]).await;
    let c = conn.clone();
    let client = tokio::spawn(async move { send(&c, req("GET", "/", b"")).await });
    let r = peer.request().await.unwrap();
    if data_first {
        let mut out = Vec::new();
        h2frame::write_data(&mut out, r.id, b"early", false, 16_384);
        peer.send(&out).await;
    }
    for (fields, data, end) in script {
        if !fields.is_empty() {
            peer.headers(r.id, &fields, end && data.is_none()).await;
        }
        if let Some(d) = data {
            let mut out = Vec::new();
            h2frame::write_data(&mut out, r.id, d, end, 16_384);
            peer.send(&out).await;
        }
    }
    let res = tokio::time::timeout(T, client).await.unwrap().unwrap();
    assert!(is_err(&res), "{res:?}");
    peer.until(T, |f| matches!(f, Frame::RstStream { code: ErrorCode::PROTOCOL_ERROR, .. })).await.unwrap();
    let c = conn.clone();
    let next = tokio::spawn(async move { send(&c, req("GET", "/next", b"")).await });
    let r = peer.request().await.unwrap();
    peer.respond(r.id, 200, &[], b"ok").await;
    assert_eq!(next.await.unwrap().unwrap().2, b"ok");
}

#[test]
fn each_malformed_response_is_a_stream_error() {
    rt().block_on(async {
        let ok = vec![(":status", "200")];
        malformed(vec![(vec![("server", "x")], None, true)], false).await; // missing :status
        malformed(vec![(vec![("server", "x"), (":status", "200")], None, true)], false).await;
        malformed(vec![(vec![(":status", "200"), ("Server", "x")], None, true)], false).await;
        malformed(vec![(vec![(":status", "200"), ("connection", "close")], None, true)], false).await;
        malformed(vec![(vec![(":status", "200"), ("transfer-encoding", "chunked")], None, true)], false).await;
        malformed(vec![(vec![(":status", "200"), (":path", "/")], None, true)], false).await;
        malformed(vec![(vec![(":status", "2x0")], None, true)], false).await;
        malformed(vec![(vec![(":status", "200"), ("content-length", "10")], Some(b"short"), true)], false).await;
        malformed(vec![(vec![(":status", "200"), ("content-length", "2")], Some(b"too long"), true)], false).await;
        malformed(vec![(vec![(":status", "200"), ("content-length", "1, 2")], None, true)], false).await;
        malformed(vec![(vec![(":status", "204")], Some(b"x"), true)], false).await;
        malformed(vec![(ok.clone(), None, false), (vec![("x", "y")], None, false)], false).await; // HEADERS after head
        malformed(vec![(ok.clone(), None, false), (vec![(":status", "200")], None, true)], false).await; // pseudo in trailers
        malformed(vec![(vec![(":status", "100")], None, true)], false).await; // 1xx ending the stream
        malformed(vec![(vec![(":status", "101")], None, true)], false).await;
        malformed(vec![(ok, None, true)], true).await; // DATA before the head
    });
}

#[test]
fn one_byte_frames_cost_their_bytes_not_a_queue_entry_each() {
    rt().block_on(async {
        // A 4096-byte stream window filled one byte per DATA frame; nobody reads the body.
        let (conn, mut peer) = pair(tiny(4096, 1 << 20), &[]).await;
        let c = conn.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let client = tokio::spawn(async move {
            let (_, _, body) = request(c.try_reserve().unwrap(), req("GET", "/", b""), T).await.unwrap();
            let _ = tx.send(body);
        });
        let r = peer.request().await.unwrap();
        peer.headers(r.id, &[(":status", "200")], false).await;
        for i in 0..4096usize {
            assert!(peer.data(r.id, &[(i % 251) as u8], false).await);
        }
        // A PING sent after the frames is answered after the client took them all in.
        let mut out = Vec::new();
        h2frame::write_ping(&mut out, *b"syncsync", false);
        peer.send(&out).await;
        peer.until(T, |f| matches!(f, Frame::Ping { ack: true, .. })).await.unwrap();
        client.await.unwrap();
        let mut body = rx.await.unwrap();
        let (events, bytes) = body.backlog();
        assert_eq!(bytes, 4096, "every byte buffered once");
        assert!(events <= 1, "{events} queued events for 4096 frames");
        peer.data(r.id, b"", true).await;
        let (mut got, mut pieces) = (Vec::new(), 0);
        while let Some(p) = body.next().await.unwrap() {
            got.extend_from_slice(p);
            pieces += 1;
        }
        assert_eq!(got.len(), 4096);
        assert!(got.iter().enumerate().all(|(i, &b)| b == (i % 251) as u8));
        assert!(pieces <= 3, "{pieces}");
    });
}

#[test]
fn first_request_leaves_with_the_preface_in_one_write() {
    rt().block_on(async {
        use tokio::io::AsyncReadExt;
        for _ in 0..50 {
            let (c, mut s) = tokio::io::duplex(1 << 16);
            let (conn, launch) = H2Conn::new(Box::new(c), Limits::standard(), Default::default(), None, Route::Direct, false, 0);
            let pending = crate::h2client::open(conn.try_reserve().unwrap(), req("GET", "/", b""), T).unwrap();
            let _task = launch.launch();
            let mut buf = vec![0u8; 1 << 16];
            let n = s.read(&mut buf).await.unwrap();
            assert_eq!(&buf[..24], crate::h2frame::PREFACE);
            let mut r = h2frame::FrameReader::new();
            r.feed(&buf[24..n]);
            let mut kinds = Vec::new();
            while let Ok(Some(f)) = r.next_frame() {
                kinds.push(match f {
                    Frame::Settings { .. } => "SETTINGS",
                    Frame::WindowUpdate { .. } => "WINDOW_UPDATE",
                    Frame::Headers { .. } => "HEADERS",
                    _ => "other",
                });
            }
            assert_eq!(kinds, ["SETTINGS", "WINDOW_UPDATE", "HEADERS"]);
            drop(pending);
        }
    });
}

/// Placeholder stream id in test frames: replaced by the request's stream.
const ON_REQUEST: u32 = 0xEE;
const MAX: u32 = (1 << 31) - 1;

/// What the client answers to `frames` from the server with one request in flight: its
/// GOAWAY code, or 0x100 + its RST_STREAM code; and whether the request failed.
async fn answer_to(frames: Vec<u8>) -> (Option<ErrorCode>, bool) {
    let (conn, mut peer) = pair(Limits::standard(), &[]).await;
    let c = conn.clone();
    let client = tokio::spawn(async move { send(&c, req("GET", "/", b"")).await });
    let r = peer.request().await.unwrap();
    let mut frames = frames;
    if frames.len() >= 9 && frames[5..9] == ON_REQUEST.to_be_bytes() {
        frames[5..9].copy_from_slice(&r.id.to_be_bytes());
    }
    peer.send(&frames).await;
    let failed = is_err(&tokio::time::timeout(T, client).await.unwrap().unwrap());
    let code = match peer.until(T, |f| matches!(f, Frame::GoAway { .. } | Frame::RstStream { .. })).await {
        Some(Frame::GoAway { code, .. }) => Some(code),
        Some(Frame::RstStream { code, .. }) => Some(ErrorCode(0x100 + code.0)),
        _ => None,
    };
    (code, failed)
}

fn wu(stream: u32, inc: u32) -> Vec<u8> {
    let mut out = Vec::new();
    h2frame::write_window_update(&mut out, stream, inc);
    out
}

#[test]
fn window_overflows_and_even_stream_ids_are_errors() {
    rt().block_on(async {
        let flow = ErrorCode::FLOW_CONTROL_ERROR;
        // Connection send window 65,535 + 2^31-1: connection error.
        assert_eq!(answer_to(wu(0, MAX)).await, (Some(flow), true));
        // Stream send window 65,535 + 2^31-1: that stream is reset.
        assert_eq!(answer_to(wu(ON_REQUEST, MAX)).await, (Some(ErrorCode(0x100 + flow.0)), true));
        // A stream window at 2^31-1, then INITIAL_WINDOW_SIZE raised by one: connection error.
        let mut frames = wu(ON_REQUEST, MAX - 65_535);
        h2frame::write_settings(&mut frames, &[(setting::INITIAL_WINDOW_SIZE, 65_536)]);
        assert_eq!(answer_to(frames).await, (Some(flow), true));
        // HEADERS and DATA on even (server-initiated) stream ids.
        let mut block = Vec::new();
        crate::hpack::Encoder::new().encode(&[(b":status", b"200")], &mut block);
        let mut frames = Vec::new();
        h2frame::write_headers(&mut frames, 2, &block, true, 16_384);
        assert_eq!(answer_to(frames).await, (Some(ErrorCode::PROTOCOL_ERROR), true));
        let mut frames = Vec::new();
        h2frame::write_data(&mut frames, 4, b"x", true, 16_384);
        assert_eq!(answer_to(frames).await, (Some(ErrorCode::PROTOCOL_ERROR), true));
    });
}

#[test]
fn max_concurrent_streams_zero_gives_no_stream() {
    rt().block_on(async {
        let (conn, mut peer) = pair(Limits::standard(), &[(setting::MAX_CONCURRENT_STREAMS, 0)]).await;
        // Once the client acknowledged it, the setting is in force.
        peer.until(T, |f| matches!(f, Frame::Settings { ack: true, .. })).await.unwrap();
        assert!(conn.try_reserve().is_none());
        // The connection is going away (no streams left to end): it says GOAWAY and closes.
        peer.until(T, |f| matches!(f, Frame::GoAway { .. })).await.unwrap();
        let start = std::time::Instant::now();
        while !conn.ended() {
            assert!(start.elapsed() < T, "the connection with limit 0 stayed open");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(conn.dead() && conn.try_reserve().is_none());
    });
}

#[test]
fn max_concurrent_streams_zero_retires_after_the_first_stream() {
    rt().block_on(async {
        let (conn, mut peer) = pair(Limits::standard(), &[]).await;
        // The first request goes out before the peer's limit of 0 arrives.
        let slot = conn.try_reserve().unwrap();
        let pending = crate::h2client::open(slot, req("GET", "/", b""), T).unwrap();
        let r = peer.request().await.unwrap();
        let mut out = Vec::new();
        h2frame::write_settings(&mut out, &[(setting::MAX_CONCURRENT_STREAMS, 0)]);
        peer.send(&out).await;
        let start = std::time::Instant::now();
        while conn.usable() {
            assert!(start.elapsed() < T, "the limit of 0 was never applied");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(conn.try_reserve().is_none(), "closing, not \"usable\"");
        assert!(!conn.dead(), "its stream is still open");
        peer.respond(r.id, 200, &[], b"ok").await;
        let (status, _, body) = pending.head().await.unwrap();
        assert_eq!((status, body.collect(1024).await.unwrap()), (200, b"ok".to_vec()));
        let start = std::time::Instant::now();
        while !conn.ended() {
            assert!(start.elapsed() < T, "retired connection stayed open");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
}

#[test]
fn a_task_that_ends_abnormally_is_never_handed_out() {
    rt().block_on(async {
        let (c, _s) = tokio::io::duplex(1 << 16);
        let (conn, task) = H2Conn::spawn(Box::new(c), Limits::standard(), Default::default(), None, Route::Direct, false, 0);
        let pool = crate::pool::Pool::default();
        let url = crate::url::Url::parse("https://a.test/").unwrap();
        let key = crate::connect::pool_key(&url, &Default::default(), "");
        pool.h2_put(key.clone(), conn.clone());
        assert!(pool.h2_slot(&key, 0).is_some());
        task.abort();
        let _ = task.await;
        assert!(conn.dead() && conn.try_reserve().is_none());
        assert!(pool.h2_slot(&key, 0).is_none(), "the aborted connection left the pool");
        assert!(matches!(pool.h2_turn(&key), crate::pool::Turn::Dial(_)), "the next request dials anew");
    });
}
