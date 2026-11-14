//! 3c-2: flow control both ways.

use crate::h2client::request;
use crate::h2conn::Limits;
use crate::h2frame::{self, setting, ErrorCode, Frame};
use crate::tests_h2conn::{pair, req, rt, send, tiny, T};
use crate::tests_h2srv::serve_all;
use crate::types::NetError;

fn big(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i * 7 % 251) as u8).collect()
}

#[test]
fn large_bodies_both_ways_with_tiny_windows() {
    rt().block_on(async {
        // The server lets us send 100 bytes per stream at a time, in 16 KiB frames at most.
        let (conn, peer) = pair(tiny(100, 1000), &[(setting::INITIAL_WINDOW_SIZE, 100)]).await;
        let up = big(300_000);
        let down = big(250_000);
        let d2 = down.clone();
        let server = tokio::spawn(serve_all(peer, move |r| {
            assert_eq!(r.body, big(300_000));
            (200, vec![], d2.clone())
        }));
        let (status, _, body) = send(&conn, req("POST", "/big", &up)).await.unwrap();
        assert_eq!(status, 200);
        assert!(body == down, "download intact");
        conn.retire();
        let peer = tokio::time::timeout(T, server).await.unwrap().unwrap();
        let max_data = peer.log.iter().filter_map(|f| match f {
            Frame::Data { data, .. } => Some(data.len()),
            _ => None,
        }).max();
        assert!(max_data.unwrap() <= 100, "the client never exceeded the stream window");
    });
}

#[test]
fn window_change_mid_body_and_larger_frames() {
    rt().block_on(async {
        let (conn, mut peer) = pair(Limits::standard(), &[(setting::INITIAL_WINDOW_SIZE, 1000)]).await;
        peer.auto_window = false;
        let up = big(100_000);
        let c = conn.clone();
        let u2 = up.clone();
        let client = tokio::spawn(async move { send(&c, req("POST", "/w", &u2)).await });
        // The client uses the 1000 bytes it may send, then stops.
        let mut got = 0;
        while got < 1000 {
            if let Frame::Data { data, .. } = peer.frame().await.unwrap() {
                got += data.len();
            }
        }
        assert_eq!(got, 1000);
        // The window goes to -1000, then -100: nothing may be sent until it is positive again.
        let mut out = Vec::new();
        h2frame::write_settings(&mut out, &[(setting::INITIAL_WINDOW_SIZE, 0)]);
        h2frame::write_window_update(&mut out, 1, 900);
        peer.send(&out).await;
        let quiet = tokio::time::timeout(std::time::Duration::from_millis(200), async {
            loop {
                if let Some(Frame::Data { data, .. }) = peer.frame().await {
                    return data.len();
                }
            }
        })
        .await;
        assert!(quiet.is_err(), "DATA sent with a negative window: {quiet:?}");
        // Now a big window and big frames.
        let mut out = Vec::new();
        h2frame::write_settings(&mut out, &[(setting::INITIAL_WINDOW_SIZE, 1 << 20), (setting::MAX_FRAME_SIZE, 40_000)]);
        h2frame::write_window_update(&mut out, 0, 1 << 20);
        peer.allow_frames(40_000);
        peer.send(&out).await;
        let r = peer.request().await.unwrap();
        assert!(r.body == up);
        let total: usize = peer.log.iter().filter_map(|f| match f {
            Frame::Data { data, .. } => Some(data.len()),
            _ => None,
        }).sum();
        assert_eq!(total, up.len());
        let max_frame = peer.log.iter().filter_map(|f| match f {
            Frame::Data { data, .. } => Some(data.len()),
            _ => None,
        }).max().unwrap();
        assert!(max_frame > 16_384 && max_frame <= 40_000, "{max_frame}");
        peer.respond(r.id, 200, &[], b"ok").await;
        let (status, _, body) = client.await.unwrap().unwrap();
        assert_eq!((status, body.as_slice()), (200, &b"ok"[..]));
    });
}

#[test]
fn slow_consumer_does_not_stall_other_streams() {
    rt().block_on(async {
        // Each stream may hold 1000 unread bytes; the connection 4000.
        let (conn, mut peer) = pair(tiny(1000, 4000), &[]).await;
        let slow = request(conn.try_reserve().unwrap(), req("GET", "/slow", b""), T);
        let server = tokio::spawn(async move {
            let a = peer.request().await.unwrap();
            peer.headers(a.id, &[(":status", "200")], false).await;
            // As much of A as the windows allow: 1000 bytes, then it must stop.
            assert!(peer.data(a.id, &[b'a'; 1000], false).await);
            let b = peer.request().await.unwrap();
            assert!(peer.respond(b.id, 200, &[], &big(50_000)).await, "B finished while A was not read");
            assert!(peer.data(a.id, &big(20_000), true).await);
            peer
        });
        let (status, _, mut slow_body) = slow.await.unwrap();
        assert_eq!(status, 200);
        let (s2, _, fast) = send(&conn, req("GET", "/fast", b"")).await.unwrap();
        assert_eq!((s2, fast), (200, big(50_000)));
        // Now the slow consumer reads its body.
        let mut n = 0;
        while let Some(p) = slow_body.next().await.unwrap() {
            n += p.len();
        }
        assert_eq!(n, 21_000);
        let peer = tokio::time::timeout(T, server).await.unwrap().unwrap();
        assert!(peer.resets.is_empty());
    });
}

#[test]
fn data_beyond_the_stream_window_fails_that_stream_only() {
    rt().block_on(async {
        let (conn, mut peer) = pair(tiny(1000, 1_000_000), &[]).await;
        let c = conn.clone();
        let client = tokio::spawn(async move { send(&c, req("GET", "/over", b"")).await });
        let r = peer.request().await.unwrap();
        // The server acknowledged our SETTINGS before this, so the window is 1000.
        peer.headers(r.id, &[(":status", "200")], false).await;
        let mut out = Vec::new();
        h2frame::write_data(&mut out, r.id, &[0u8; 1500], false, 16_384);
        peer.send(&out).await;
        let res = client.await.unwrap();
        assert!(matches!(res, Err(crate::h2conn::Fail::Error(NetError::Protocol(_)))), "{res:?}");
        peer.until(T, |f| matches!(f, Frame::RstStream { code: ErrorCode::FLOW_CONTROL_ERROR, .. })).await.unwrap();
        // The connection still works.
        let c = conn.clone();
        let next = tokio::spawn(async move { send(&c, req("GET", "/after", b"")).await });
        let r = peer.request().await.unwrap();
        peer.respond(r.id, 200, &[], b"fine").await;
        assert_eq!(next.await.unwrap().unwrap().2, b"fine");
    });
}
