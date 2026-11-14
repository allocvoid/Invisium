//! The request side of an HTTP/2 connection: a handle that requests share, the conversion of
//! the request head the HTTP/1.1 path builds into an HTTP/2 header list, response field
//! checks, and a body reader that gives the stream's window back as the body is taken.

use crate::connect::{ConnGuard, Io};
use crate::h2conn::{Cmd, Driver, Event, Fail, Limits, Shared, MAX_STREAMS};
use crate::hpack::HeaderField;
use crate::types::{Headers, NetError, Route};
use crate::url::Url;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

/// One request as HTTP/2 sends it.
#[derive(Debug)]
pub(crate) struct H2Request {
    pub fields: Vec<(Vec<u8>, Vec<u8>)>,
    pub body: Vec<u8>,
    pub head_request: bool,
}

/// Request fields HTTP/2 forbids (RFC 9113 section 8.2.2), never sent.
const CONNECTION_SPECIFIC: [&str; 6] = ["host", "connection", "keep-alive", "proxy-connection", "transfer-encoding", "upgrade"];

fn proto(msg: &str) -> NetError {
    NetError::Protocol(msg.to_string())
}

/// Turns the HTTP/1.1 request bytes built by `policy::build_request` into the HTTP/2 form:
/// `:method`, `:authority`, `:scheme`, `:path`, then the same fields in the same order,
/// lower-cased, without the connection-specific ones.
pub(crate) fn from_h1(head: &[u8], url: &Url, head_request: bool) -> Result<H2Request, NetError> {
    let end = head.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(|| proto("request head without end"))?;
    let text = std::str::from_utf8(&head[..end]).map_err(|_| proto("request head not UTF-8"))?;
    let mut lines = text.split("\r\n");
    let line = lines.next().unwrap_or("");
    let mut parts = line.split(' ');
    let (method, target) = match (parts.next(), parts.next()) {
        (Some(m), Some(t)) if !m.is_empty() && !t.is_empty() => (m, t),
        _ => return Err(proto("malformed request line")),
    };
    let mut fields: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    let mut authority = None;
    let mut rest = Vec::new();
    for l in lines {
        let (n, v) = l.split_once(':').ok_or_else(|| proto("malformed request header"))?;
        let name = n.trim().to_ascii_lowercase();
        let value = v.trim_matches(|c| c == ' ' || c == '\t');
        if name == "host" {
            authority.get_or_insert_with(|| value.to_string());
        }
        if CONNECTION_SPECIFIC.contains(&name.as_str()) || (name == "te" && !value.eq_ignore_ascii_case("trailers")) {
            continue;
        }
        rest.push((name.into_bytes(), value.as_bytes().to_vec()));
    }
    let authority = authority.unwrap_or_else(|| url.host_port());
    fields.push((b":method".to_vec(), method.as_bytes().to_vec()));
    fields.push((b":authority".to_vec(), authority.into_bytes()));
    fields.push((b":scheme".to_vec(), url.scheme().as_bytes().to_vec()));
    fields.push((b":path".to_vec(), target.as_bytes().to_vec()));
    fields.extend(rest);
    Ok(H2Request { fields, body: head[end + 4..].to_vec(), head_request })
}

fn is_tchar(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
}

/// Checks a decoded response (or trailer) field list: pseudo-headers first and only
/// `:status`, names lower-case tokens, no connection-specific fields, no CR/LF/NUL in values.
pub(crate) fn response_fields(fields: &[HeaderField], trailers: bool) -> Result<(Option<u16>, Headers), &'static str> {
    let mut status = None;
    let mut regular = false;
    let mut headers = Headers::new();
    for f in fields {
        if f.name.first() == Some(&b':') {
            if regular {
                return Err("pseudo-header after a regular field");
            }
            if trailers || f.name != b":status" {
                return Err("unexpected pseudo-header");
            }
            if status.is_some() {
                return Err("duplicate :status");
            }
            let v = &f.value;
            if v.len() != 3 || !v.iter().all(u8::is_ascii_digit) {
                return Err("malformed :status");
            }
            let s = v.iter().fold(0u16, |a, d| a * 10 + u16::from(d - b'0'));
            if s < 100 {
                return Err("malformed :status");
            }
            status = Some(s);
            continue;
        }
        regular = true;
        if f.name.is_empty() || !f.name.iter().all(|&b| is_tchar(b)) {
            return Err("invalid field name");
        }
        if f.name.iter().any(u8::is_ascii_uppercase) {
            return Err("uppercase field name");
        }
        let name = String::from_utf8_lossy(&f.name).into_owned();
        if CONNECTION_SPECIFIC[1..].contains(&name.as_str()) || name == "te" {
            return Err("connection-specific field");
        }
        if f.value.iter().any(|&b| b == 0 || b == b'\r' || b == b'\n') {
            return Err("invalid field value");
        }
        let value = String::from_utf8_lossy(&f.value);
        headers.push(name, value.trim_matches(|c| c == ' ' || c == '\t').to_string());
    }
    Ok((status, headers))
}

pub(crate) fn content_length_of(headers: &Headers) -> Result<Option<u64>, NetError> {
    crate::http::content_length(headers)
}

/// A shared HTTP/2 connection. Requests reserve a stream slot, then open a stream on it.
pub(crate) struct H2Conn {
    cmds: UnboundedSender<Cmd>,
    shared: Arc<Shared>,
    next_token: AtomicU64,
    pub route: Route,
    pub local_peer: bool,
    pub generation: u64,
}

/// A reserved stream (counted against the connection's limit until dropped).
pub(crate) struct Slot {
    conn: Arc<H2Conn>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.conn.shared.reserved.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A connection task not started yet: requests opened before `launch` leave in the same
/// first write as the preface and our SETTINGS.
pub(crate) struct Launch {
    driver: Driver,
    io: Box<dyn Io>,
    rx: UnboundedReceiver<Cmd>,
    guard: Option<ConnGuard>,
}

impl Launch {
    pub(crate) fn launch(self) -> tokio::task::JoinHandle<()> {
        tokio::spawn(self.driver.run(self.io, self.rx, self.guard))
    }
}

impl H2Conn {
    /// The handle and its task, not started. `guard` keeps the connection counted as open
    /// until the task ends.
    pub(crate) fn new(
        io: Box<dyn Io>,
        limits: Limits,
        bytes: Arc<AtomicU64>,
        guard: Option<ConnGuard>,
        route: Route,
        local_peer: bool,
        generation: u64,
    ) -> (Arc<H2Conn>, Launch) {
        let shared = Arc::new(Shared {
            reserved: AtomicUsize::new(0),
            max: AtomicUsize::new(MAX_STREAMS),
            closing: AtomicBool::new(false),
            dead: AtomicBool::new(false),
            last_rx: Mutex::new(Instant::now()),
            debug_id: if crate::netdebug::on() { crate::netdebug::conn_id() } else { 0 },
        });
        let (tx, rx) = mpsc::unbounded_channel();
        let driver = Driver::new(limits, shared.clone(), bytes);
        let conn = Arc::new(H2Conn { cmds: tx, shared, next_token: AtomicU64::new(1), route, local_peer, generation });
        (conn, Launch { driver, io, rx, guard })
    }

    /// `new`, started on the current runtime.
    #[cfg(test)]
    pub(crate) fn start(
        io: Box<dyn Io>,
        limits: Limits,
        bytes: Arc<AtomicU64>,
        guard: Option<ConnGuard>,
        route: Route,
        local_peer: bool,
        generation: u64,
    ) -> Arc<H2Conn> {
        Self::spawn(io, limits, bytes, guard, route, local_peer, generation).0
    }

    /// `start`, also returning the task (tests check it never panics).
    #[cfg(test)]
    pub(crate) fn spawn(
        io: Box<dyn Io>,
        limits: Limits,
        bytes: Arc<AtomicU64>,
        guard: Option<ConnGuard>,
        route: Route,
        local_peer: bool,
        generation: u64,
    ) -> (Arc<H2Conn>, tokio::task::JoinHandle<()>) {
        let (conn, launch) = Self::new(io, limits, bytes, guard, route, local_peer, generation);
        (conn, launch.launch())
    }

    /// Takes new streams (not going away, not closed, its task still running).
    pub(crate) fn usable(&self) -> bool {
        !self.shared.closing.load(Ordering::SeqCst) && !self.dead()
    }

    /// The task ended (or panicked, or was dropped): nothing more goes over this connection.
    pub(crate) fn dead(&self) -> bool {
        self.shared.dead.load(Ordering::SeqCst) || self.cmds.is_closed()
    }

    /// The task is over, socket and open-connection count included (`dead` turns true
    /// earlier, while the last frames may still be going out).
    pub(crate) fn ended(&self) -> bool {
        self.cmds.is_closed()
    }

    /// A stream slot, if the connection takes new streams and has one free.
    pub(crate) fn try_reserve(self: &Arc<Self>) -> Option<Slot> {
        if !self.usable() {
            return None;
        }
        let max = self.shared.max.load(Ordering::SeqCst).min(MAX_STREAMS);
        let r = &self.shared.reserved;
        let mut cur = r.load(Ordering::SeqCst);
        loop {
            if cur >= max {
                return None;
            }
            match r.compare_exchange(cur, cur + 1, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => return Some(Slot { conn: self.clone() }),
                Err(now) => cur = now,
            }
        }
    }

    /// The connection's number in `INVIS_NET_DEBUG` lines.
    pub(crate) fn debug_id(&self) -> u64 {
        self.shared.debug_id
    }

    /// No new streams; the connection closes when its streams are done.
    pub(crate) fn retire(&self) {
        self.shared.closing.store(true, Ordering::SeqCst);
        let _ = self.cmds.send(Cmd::Retire);
    }

    fn silent_for(&self, d: Duration) -> bool {
        self.shared.last_rx.lock().map(|t| t.elapsed() >= d).unwrap_or(true)
    }
}

/// Body bytes of one stream that arrived and were not taken yet. The connection task
/// appends, the request takes everything at once: memory is the unread bytes (bounded by
/// the stream window) plus a constant, however the server cuts its DATA frames.
#[derive(Default)]
pub(crate) struct Inbox {
    pub bytes: std::collections::VecDeque<u8>,
    /// An `Event::Data` wake-up is in the stream's queue and not received yet: at most one.
    pub wake_queued: bool,
    /// The request is gone: the task gives arriving bytes back at once.
    pub closed: bool,
}

pub(crate) type SharedInbox = Arc<Mutex<Inbox>>;

pub(crate) fn lock_inbox(i: &SharedInbox) -> std::sync::MutexGuard<'_, Inbox> {
    i.lock().unwrap_or_else(|e| e.into_inner())
}

/// A stream whose request was handed to the connection task; its head not read yet.
pub(crate) struct Pending(H2Body);

/// Hands `req` to the connection task on a reserved stream (nothing is awaited).
pub(crate) fn open(slot: Slot, req: H2Request, idle: Duration) -> Result<Pending, Fail> {
    let conn = slot.conn.clone();
    let token = conn.next_token.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = mpsc::unbounded_channel();
    let inbox = SharedInbox::default();
    let body = H2Body { rx, inbox: inbox.clone(), token, conn: conn.clone(), _slot: slot, idle, cur: Vec::new(), ended: false, done: false };
    conn.cmds.send(Cmd::Open { token, req, events: tx, inbox }).map_err(|_| Fail::Unprocessed)?;
    Ok(Pending(body))
}

impl Pending {
    /// Waits for the response head; each wait for the server is bounded by `idle`.
    pub(crate) async fn head(self) -> Result<(u16, Headers, H2Body), Fail> {
        let mut body = self.0;
        match body.recv().await? {
            Event::Head { status, headers } => Ok((status, headers, body)),
            Event::Fail(f) => {
                body.done = true;
                Err(f)
            }
            _ => Err(Fail::Error(proto("HTTP/2 stream event out of order"))),
        }
    }
}

/// `open`, then `head`.
#[cfg(test)]
pub(crate) async fn request(slot: Slot, req: H2Request, idle: Duration) -> Result<(u16, Headers, H2Body), Fail> {
    open(slot, req, idle)?.head().await
}

/// The most `H2Body::next` hands out at once (downloads stay in small pieces).
const MAX_PIECE: usize = 32 * 1024;

/// A response body still arriving on its stream.
pub(crate) struct H2Body {
    rx: UnboundedReceiver<Event>,
    inbox: SharedInbox,
    token: u64,
    conn: Arc<H2Conn>,
    _slot: Slot,
    idle: Duration,
    cur: Vec<u8>,
    /// The stream ended; what is left in the inbox is the rest of the body.
    ended: bool,
    done: bool,
}

impl H2Body {
    async fn recv(&mut self) -> Result<Event, Fail> {
        match tokio::time::timeout(self.idle, self.rx.recv()).await {
            Ok(Some(e)) => Ok(e),
            Ok(None) => Err(Fail::Lost),
            Err(_) => {
                // A peer that stopped answering altogether: no new requests on it.
                if self.conn.silent_for(self.idle) {
                    self.conn.retire();
                }
                Err(Fail::Error(NetError::Timeout))
            }
        }
    }

    /// The next piece of the body (what arrived since the last one, at most `MAX_PIECE`),
    /// `None` at its end.
    pub(crate) async fn next(&mut self) -> Result<Option<&[u8]>, NetError> {
        loop {
            if self.done {
                return Ok(None);
            }
            let piece: Vec<u8> = {
                let mut inbox = lock_inbox(&self.inbox);
                let n = inbox.bytes.len().min(MAX_PIECE);
                inbox.bytes.drain(..n).collect()
            };
            if !piece.is_empty() {
                let _ = self.conn.cmds.send(Cmd::Consumed { token: self.token, n: piece.len() });
                self.cur = piece;
                return Ok(Some(&self.cur));
            }
            if self.ended {
                self.done = true;
                return Ok(None);
            }
            match self.recv().await {
                Ok(Event::Data) => lock_inbox(&self.inbox).wake_queued = false,
                Ok(Event::End) => self.ended = true,
                Ok(Event::Fail(f)) | Err(f) => {
                    self.done = true;
                    return Err(fail_error(f));
                }
                Ok(Event::Head { .. }) => {
                    self.done = true;
                    return Err(proto("HTTP/2 stream event out of order"));
                }
            }
        }
    }

    /// The whole body, at most `max` bytes.
    pub(crate) async fn collect(mut self, max: usize) -> Result<Vec<u8>, NetError> {
        let mut out = Vec::new();
        while let Some(piece) = self.next().await? {
            if out.len() + piece.len() > max {
                return Err(NetError::TooLarge);
            }
            out.extend_from_slice(piece);
        }
        Ok(out)
    }

    /// Events waiting in the stream's queue and unread body bytes (tests: memory bound).
    #[cfg(test)]
    pub(crate) fn backlog(&self) -> (usize, usize) {
        (self.rx.len(), lock_inbox(&self.inbox).bytes.len())
    }
}

impl Drop for H2Body {
    fn drop(&mut self) {
        // Closed under the lock, so every byte is given back exactly once: here, or by the
        // task for bytes that arrive later.
        let unconsumed = {
            let mut inbox = lock_inbox(&self.inbox);
            inbox.closed = true;
            std::mem::take(&mut inbox.bytes).len()
        };
        if self.done && unconsumed == 0 {
            return;
        }
        if self.done {
            let _ = self.conn.cmds.send(Cmd::Consumed { token: self.token, n: unconsumed });
        } else {
            let _ = self.conn.cmds.send(Cmd::Cancel { token: self.token, unconsumed });
        }
    }
}

/// The error a request sees for a failed stream that is not retried.
pub(crate) fn fail_error(f: Fail) -> NetError {
    match f {
        Fail::Error(e) => e,
        Fail::Unprocessed | Fail::Refused => proto("HTTP/2 request refused by the server"),
        Fail::Http11Required => proto("server requires HTTP/1.1"),
        Fail::Lost => proto("HTTP/2 connection closed"),
    }
}
