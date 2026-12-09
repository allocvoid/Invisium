//! `BodyTarget::Stream`: pieces with credit, back-pressure, cancel, and the same request path
//! as `fetch` (privnet, cookies, referrer), against local listeners.

use crate::tests_cors::reply;
use crate::tests_service::*;
use crate::*;
use std::io::Write;
use std::net::TcpListener;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::Duration;

fn pattern(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i % 251) as u8).collect()
}

/// Starts a streamed fetch; returns the reader and the channel `done` answers on.
fn stream(svc: &NetService, req: Request, credit: u64) -> (BodyReader, mpsc::Receiver<Result<Response, NetError>>, RequestHandle) {
    let (sink, reader) = body_stream(credit);
    let (tx, rx) = mpsc::channel();
    let handle = svc.fetch_with(req, move |_| BodyTarget::Stream(sink), move |r| {
        let _ = tx.send(r);
    });
    (reader, rx, handle)
}

/// Reads to the end, giving back the credit of every piece taken.
fn drain(reader: &BodyReader) -> (Vec<u8>, StreamChunk) {
    let mut out = Vec::new();
    loop {
        match reader.recv_timeout(Duration::from_secs(10)).expect("stream stalled") {
            StreamChunk::Data(d) => {
                reader.credit(d.len() as u64);
                out.extend_from_slice(&d);
            }
            last => return (out, last),
        }
    }
}

#[test]
fn a_streamed_body_arrives_whole_in_pieces_beyond_the_body_cap() {
    let body = Arc::new(pattern(3 * 1024 * 1024 + 7));
    let b = body.clone();
    let srv = serve(move |_| {
        let mut out = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", b.len()).into_bytes();
        out.extend_from_slice(&b);
        out
    });
    // A cap smaller than the body: a stream is not under it.
    let svc = service(NetConfig { max_body_bytes: 1024 * 1024, ..local_cfg() });
    let (reader, rx, _h) = stream(&svc, get(&srv.url("127.0.0.1", "/v")), 64 * 1024);
    let (got, last) = drain(&reader);
    assert_eq!(last, StreamChunk::End);
    assert!(got == *body, "body differs ({} bytes)", got.len());
    let resp = rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
    assert_eq!(resp.status, 200);
    assert!(resp.body.is_empty());
}

/// A server that writes `total` bytes in 16 KiB blocks and counts what the socket accepted.
fn counting_server(total: u64) -> (u16, Arc<AtomicU64>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let written = Arc::new(AtomicU64::new(0));
    let w = written.clone();
    thread::spawn(move || {
        let Ok((mut s, _)) = l.accept() else { return };
        let _ = read_head(&mut s);
        let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {total}\r\n\r\n").as_bytes());
        let block = vec![7u8; 16 * 1024];
        while w.load(Ordering::Relaxed) < total {
            if s.write_all(&block).is_err() {
                return;
            }
            w.fetch_add(block.len() as u64, Ordering::Relaxed);
        }
    });
    (port, written)
}

#[test]
fn without_credit_the_server_stalls_and_cancel_ends_the_request() {
    const TOTAL: u64 = 64 * 1024 * 1024;
    let (port, written) = counting_server(TOTAL);
    let svc = service(local_cfg());
    let (reader, rx, _h) = stream(&svc, get(&format!("http://127.0.0.1:{port}/big")), 64 * 1024);
    // Take what comes without giving any credit back.
    let mut received = 0u64;
    while let Some(StreamChunk::Data(d)) = reader.recv_timeout(Duration::from_millis(700)) {
        received += d.len() as u64;
    }
    // At most the credit plus one read of the connection.
    assert!((64 * 1024..=64 * 1024 + 256 * 1024).contains(&received), "received {received}");
    assert_eq!(reader.credit_left(), 0);
    let stalled = written.load(Ordering::Relaxed);
    // The client side above is exact. The server's own stall is visible only when nothing
    // between them buffers: filtering software on some machines (this one included) proxies
    // loopback HTTP and takes the whole response itself.
    if stalled >= TOTAL {
        println!("server-side stall not observable: something between server and client took all {TOTAL} bytes");
    } else {
        assert!(stalled < TOTAL / 2, "the server wrote {stalled} of {TOTAL} without credit");
    }
    // More credit lets more through.
    reader.credit(256 * 1024);
    let mut more = 0u64;
    while more < 256 * 1024 {
        match reader.recv_timeout(Duration::from_secs(10)).unwrap() {
            StreamChunk::Data(d) => more += d.len() as u64,
            other => panic!("unexpected {other:?}"),
        }
    }
    reader.cancel();
    assert_eq!(rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap_err(), NetError::Cancelled);
    assert_eq!(drain_last(&reader), StreamChunk::Failed(NetError::Cancelled));
}

fn drain_last(reader: &BodyReader) -> StreamChunk {
    loop {
        match reader.recv_timeout(Duration::from_secs(10)).expect("no end") {
            StreamChunk::Data(_) => continue,
            last => return last,
        }
    }
}

#[test]
fn dropping_the_reader_cancels() {
    let (port, _written) = counting_server(64 * 1024 * 1024);
    let svc = service(local_cfg());
    let (reader, rx, _h) = stream(&svc, get(&format!("http://127.0.0.1:{port}/big")), 16 * 1024);
    assert!(matches!(reader.recv_timeout(Duration::from_secs(10)), Some(StreamChunk::Data(_))));
    drop(reader);
    assert_eq!(rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap_err(), NetError::Cancelled);
}

#[test]
fn a_streamed_request_is_refused_a_redirect_into_the_local_network() {
    let local = serve(|_| reply("200 OK", &[], "local"));
    let p = local.port;
    let bounce = serve(move |_| reply("302 Found", &[("Location", &format!("http://127.0.0.1:{p}/secret"))], ""));
    let svc = service(local_cfg());
    let page = format!("http://site-a.test:{p}/");
    let (reader, rx, _h) = stream(&svc, sub(&bounce.url("site-b.test", "/v"), &page, ResourceKind::Media), 1 << 20);
    assert_eq!(rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap_err(), NetError::Blocked(BlockReason::PrivateNetwork));
    assert_eq!(drain_last(&reader), StreamChunk::Failed(NetError::Cancelled));
    assert_eq!(bounce.heads().len(), 1);
    assert!(local.heads().is_empty());
}

/// The head a request puts on the wire, minus nothing: `fetch` and a stream must send the same.
#[test]
fn a_streamed_request_sends_what_fetch_sends() {
    let srv = serve(|h| {
        if path_of(h) == "/set" {
            reply("200 OK", &[("Set-Cookie", "id=1; Path=/")], "ok")
        } else {
            reply("200 OK", &[], "media")
        }
    });
    let svc = service(local_cfg());
    let page = srv.url("site-a.test", "/page");
    assert!(fetch(&svc, get(&srv.url("site-a.test", "/set"))).is_ok());
    let make = || {
        let mut r = sub(&srv.url("site-a.test", "/v"), &page, ResourceKind::Media);
        r.referrer = Some(Url::parse(&page).unwrap());
        r
    };
    assert_eq!(fetch(&svc, make()).unwrap().body, b"media");
    let (reader, rx, _h) = stream(&svc, make(), 1 << 20);
    let (got, last) = drain(&reader);
    assert_eq!((got.as_slice(), last), (&b"media"[..], StreamChunk::End));
    assert!(rx.recv_timeout(Duration::from_secs(10)).unwrap().is_ok());
    let heads = srv.heads();
    let n = heads.len();
    assert_eq!(heads[n - 1], heads[n - 2], "stream and fetch sent different heads");
    assert!(heads[n - 1].contains("Cookie: id=1"), "{}", heads[n - 1]);
    assert!(heads[n - 1].contains("Referer: "), "{}", heads[n - 1]);
}

#[test]
fn a_content_encoded_body_is_not_streamed() {
    let srv = serve(|_| reply("200 OK", &[("Content-Encoding", "gzip")], "xx"));
    let svc = service(local_cfg());
    let (reader, rx, _h) = stream(&svc, get(&srv.url("127.0.0.1", "/v")), 1 << 20);
    let r = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    // (filtering software on some machines decodes loopback HTTP and drops the header)
    if let Ok(resp) = &r {
        if resp.headers.get("content-encoding").is_none() {
            println!("skipped: the Content-Encoding header was removed between server and client");
            return;
        }
    }
    assert!(matches!(r, Err(NetError::Protocol(_))), "{r:?}");
    assert!(matches!(drain_last(&reader), StreamChunk::Failed(NetError::Protocol(_))));
}

/// Serves 1000 bytes; `/honour` answers ranges, `/ignore` always sends all, `/lie` sends a
/// `206` for another range than asked, `/plain206` a `206` to anything.
fn range_server() -> Server {
    serve(|h| {
        let body = pattern(1000);
        let asked = h
            .lines()
            .find_map(|l| l.strip_prefix("Range: bytes="))
            .and_then(|r| r.trim().split_once('-'))
            .map(|(a, b)| (a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap_or(999)));
        let part = |a: usize, b: usize| {
            let mut out = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {a}-{b}/1000\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                b - a + 1
            )
            .into_bytes();
            out.extend_from_slice(&body[a..=b]);
            out
        };
        let whole = || {
            let mut out = b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nCache-Control: max-age=600\r\nConnection: close\r\n\r\n".to_vec();
            out.extend_from_slice(&body);
            out
        };
        match (path_of(h), asked) {
            ("/honour", Some((a, b))) => part(a, b),
            ("/lie", Some((a, b))) => part(a / 2, b / 2),
            ("/plain206", _) => part(0, 9),
            _ => whole(),
        }
    })
}

fn ranged(url: &str, r: ByteRange) -> Request {
    let mut req = get(url);
    req.kind = ResourceKind::Media;
    req.headers.push(r.header());
    req
}

#[test]
fn a_range_is_sent_and_its_answer_checked() {
    let srv = range_server();
    let svc = service(local_cfg());
    let asked = ByteRange { start: 200, end: Some(299) };
    // Honoured: the part, streamed, and what `check_range` makes of the head.
    let (sink, reader) = body_stream(1 << 20);
    let (tx, rx) = mpsc::channel();
    let _h = svc.fetch_with(
        ranged(&srv.url("127.0.0.1", "/honour"), asked),
        move |head| {
            let _ = tx.send(check_range(asked, head.status, &head.headers));
            BodyTarget::Stream(sink)
        },
        |_| {},
    );
    assert_eq!(rx.recv_timeout(Duration::from_secs(10)).unwrap(), Ok(RangeReply::Partial { start: 200, end: 299, total: Some(1000) }));
    let (got, last) = drain(&reader);
    assert_eq!((got, last), (pattern(1000)[200..300].to_vec(), StreamChunk::End));
    let head = srv.heads().last().unwrap().clone();
    assert!(head.contains("Range: bytes=200-299\r\n") && head.contains("Accept-Encoding: identity\r\n"), "{head}");
    // Ignored: the whole resource with 200, which the caller recognises.
    let r = fetch(&svc, ranged(&srv.url("127.0.0.1", "/ignore"), asked)).unwrap();
    assert_eq!((r.status, r.body.len()), (200, 1000));
    assert_eq!(check_range(asked, r.status, &r.headers), Ok(RangeReply::Whole { length: Some(1000) }));
    // Lying: a 206 for another range is refused, streamed or not.
    assert!(matches!(fetch(&svc, ranged(&srv.url("127.0.0.1", "/lie"), asked)), Err(NetError::Protocol(_))));
    let (reader, rx, _h) = stream(&svc, ranged(&srv.url("127.0.0.1", "/lie"), asked), 1 << 20);
    assert!(matches!(rx.recv_timeout(Duration::from_secs(10)).unwrap(), Err(NetError::Protocol(_))));
    assert_eq!(drain_last(&reader), StreamChunk::Failed(NetError::Cancelled));
    // A 206 to a request without Range is never served as the whole resource.
    assert!(matches!(fetch(&svc, get(&srv.url("127.0.0.1", "/plain206"))), Err(NetError::Protocol(_))));
}

#[test]
fn a_range_request_neither_uses_nor_fills_the_cache() {
    let srv = range_server();
    let svc = service(local_cfg());
    let page = srv.url("site-a.test", "/");
    let url = srv.url("site-a.test", "/ignore");
    let media = |r: Option<ByteRange>| {
        let mut req = sub(&url, &page, ResourceKind::Media);
        if let Some(r) = r {
            req.headers.push(r.header());
        }
        req
    };
    // a full answer to a range request is not stored ...
    assert_eq!(fetch(&svc, media(Some(ByteRange { start: 10, end: None }))).unwrap().status, 200);
    assert!(!fetch(&svc, media(None)).unwrap().from_cache);
    // ... and a cached whole resource does not answer a range request
    assert!(fetch(&svc, media(None)).unwrap().from_cache);
    assert!(!fetch(&svc, media(Some(ByteRange { start: 10, end: None }))).unwrap().from_cache);
    assert_eq!(srv.heads().len(), 3);
}

#[test]
fn a_suffix_range_206_reaches_a_fetch_unchecked_and_uncached() {
    // (a zip reader asks for the last 22 bytes)
    let srv = serve(|h| {
        if h.contains("Range: bytes=-22\r\n") {
            reply("206 Partial Content", &[("Content-Range", "bytes 978-999/1000"), ("Cache-Control", "max-age=600")], "0123456789012345678901")
        } else {
            reply("200 OK", &[("Cache-Control", "max-age=600")], "whole")
        }
    });
    let svc = service(local_cfg());
    let page = srv.url("site-a.test", "/");
    let url = srv.url("site-a.test", "/a.zip");
    let mut req = sub(&url, &page, ResourceKind::Other);
    req.headers.push(("Range".into(), "bytes=-22".into()));
    let r = fetch(&svc, req).unwrap();
    assert_eq!((r.status, r.body.as_slice()), (206, &b"0123456789012345678901"[..]));
    // the part was not stored as the resource
    let r = fetch(&svc, sub(&url, &page, ResourceKind::Other)).unwrap();
    assert_eq!((r.status, r.body.as_slice(), r.from_cache), (200, &b"whole"[..], false));
    assert_eq!(srv.heads().len(), 2);
}
