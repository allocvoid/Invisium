//! The HTTP/2 connection task (RFC 9113): owns the socket, the frame reader and both HPACK
//! contexts, and multiplexes the streams of the requests that share the connection. Requests
//! talk to it through `h2client`. Everything the server can observe (settings, window sizes,
//! frame order) is fixed: it does not depend on the machine, the run or hash ordering.

use crate::connect::{ConnGuard, Io};
use crate::h2frame::{self, setting, ErrorCode, Frame, FrameReader, H2Error, Scope, MAX_WINDOW};
use crate::h2client::{content_length_of, lock_inbox, response_fields, H2Request, SharedInbox};
use crate::hpack::Decoder;
use crate::hpack::Encoder;
use crate::netdebug::{self, netlog};
use crate::types::{Headers, NetError};
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

/// At most this many concurrent streams of ours, whatever the peer allows.
pub(crate) const MAX_STREAMS: usize = 100;
pub(crate) const HEADER_TABLE_SIZE: u32 = 4096;
/// Per stream. Memory is bounded by the connection window below, since body bytes are given
/// back to it only as the request takes them. Trade-off (the same mainstream browsers make):
/// three streams whose bodies nobody reads hold 3 x 6 MiB > 15 MiB, which exhausts the
/// connection window and stalls the other streams of the connection until they are read or
/// cancelled.
pub(crate) const INITIAL_WINDOW_SIZE: u32 = 6_291_456;
pub(crate) const MAX_HEADER_LIST_SIZE: u32 = 65_536;
/// The connection receive window after our one WINDOW_UPDATE (15,663,105) on stream 0. See
/// `INITIAL_WINDOW_SIZE` for what it means for unread streams.
pub(crate) const CONNECTION_WINDOW: u32 = 15_728_640;
const DEFAULT_WINDOW: u32 = 65_535;
const READ_CHUNK: usize = 16 * 1024;
/// New DATA frames are only produced while less than this is waiting to be written.
const WRITE_HIGH: usize = 64 * 1024;
/// Replies (SETTINGS and PING acknowledgements) the peer may make us queue without reading.
const MAX_PENDING_CONTROL: usize = 1024;
const MAX_INTERIM: usize = 16;

/// The receive windows and the idle close. Fixed in production (`Limits::standard`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    pub initial_window: u32,
    pub conn_window: u32,
    pub idle_close: Duration,
}

impl Limits {
    pub(crate) fn standard() -> Limits {
        Limits {
            initial_window: INITIAL_WINDOW_SIZE,
            conn_window: CONNECTION_WINDOW,
            idle_close: crate::pool::IDLE_TIMEOUT,
        }
    }

    /// Our SETTINGS, in this order.
    pub(crate) fn settings(&self) -> [(u16, u32); 4] {
        [
            (setting::HEADER_TABLE_SIZE, HEADER_TABLE_SIZE),
            (setting::ENABLE_PUSH, 0),
            (setting::INITIAL_WINDOW_SIZE, self.initial_window),
            (setting::MAX_HEADER_LIST_SIZE, MAX_HEADER_LIST_SIZE),
        ]
    }
}

/// What a stream tells the request that opened it.
#[derive(Debug)]
pub(crate) enum Event {
    Head { status: u16, headers: Headers },
    /// Body bytes are waiting in the stream's inbox (at most one such event is queued).
    Data,
    End,
    Fail(Fail),
}

/// Why a stream ended without a complete response.
#[derive(Clone, Debug)]
pub(crate) enum Fail {
    /// Never processed by the server (above a GOAWAY's last stream id, or not opened because
    /// the connection was going away): safe to send again.
    Unprocessed,
    /// RST_STREAM(REFUSED_STREAM): not processed, safe to send again.
    Refused,
    /// RST_STREAM(HTTP_1_1_REQUIRED).
    Http11Required,
    /// The connection ended before this stream got a response head.
    Lost,
    Error(NetError),
}

pub(crate) enum Cmd {
    Open { token: u64, req: H2Request, events: UnboundedSender<Event>, inbox: SharedInbox },
    /// The request took `n` body bytes: the windows may be replenished.
    Consumed { token: u64, n: usize },
    /// The request is gone; `unconsumed` body bytes it received were never taken.
    Cancel { token: u64, unconsumed: usize },
    Retire,
}

/// State the requests read without asking the task.
pub(crate) struct Shared {
    /// Streams reserved by requests (see `h2client::Slot`).
    pub reserved: AtomicUsize,
    /// The peer's MAX_CONCURRENT_STREAMS, capped at ours.
    pub max: AtomicUsize,
    /// No new streams: GOAWAY received, retired, or failing.
    pub closing: AtomicBool,
    pub dead: AtomicBool,
    pub last_rx: Mutex<Instant>,
    /// Number in `INVIS_NET_DEBUG` lines (0 when debugging is off).
    pub debug_id: u64,
}

struct Stream {
    token: u64,
    events: UnboundedSender<Event>,
    inbox: SharedInbox,
    send_window: i64,
    body: Vec<u8>,
    sent: usize,
    local_done: bool,
    recv_window: i64,
    unacked: u64,
    got_head: bool,
    interim: usize,
    head_request: bool,
    no_body: bool,
    expected: Option<u64>,
    received: u64,
    opened: Instant,
    /// Last frame from the server on this stream (debug status lines).
    last: Instant,
    /// A body is waiting for the peer's window (logged once per blocking).
    send_blocked: bool,
}

type Queued = (u64, H2Request, UnboundedSender<Event>, SharedInbox);

/// Marks the connection dead however `run` ends: returned, panicked, or dropped (aborted),
/// so the pool never hands it out again.
struct DeadOnDrop(Arc<Shared>);

impl Drop for DeadOnDrop {
    fn drop(&mut self) {
        self.0.closing.store(true, Ordering::SeqCst);
        self.0.dead.store(true, Ordering::SeqCst);
    }
}

pub(crate) struct Driver {
    reader: FrameReader,
    dec: Decoder,
    enc: Encoder,
    out: Vec<u8>,
    need_flush: bool,
    pending_control: usize,
    streams: BTreeMap<u32, Stream>,
    queue: VecDeque<Queued>,
    next_id: u32,
    peer_settings_seen: bool,
    peer_max_frame: u32,
    peer_initial: i64,
    conn_send: i64,
    conn_recv: i64,
    conn_unacked: u64,
    settings_acked: bool,
    closing: bool,
    /// The server sent GOAWAY: streams it kept may have been processed, never replay them.
    goaway_seen: bool,
    limits: Limits,
    shared: Arc<Shared>,
    bytes: Arc<AtomicU64>,
    idle_since: Instant,
    /// Streams wait for the stream limit (logged once per blocking).
    limit_blocked: bool,
}

fn conn_err(code: ErrorCode, reason: &'static str) -> H2Error {
    H2Error::conn(code, reason)
}

impl Driver {
    pub(crate) fn new(limits: Limits, shared: Arc<Shared>, bytes: Arc<AtomicU64>) -> Driver {
        let mut out = Vec::new();
        h2frame::write_preface(&mut out);
        h2frame::write_settings(&mut out, &limits.settings());
        if limits.conn_window > DEFAULT_WINDOW {
            h2frame::write_window_update(&mut out, 0, limits.conn_window - DEFAULT_WINDOW);
        }
        Driver {
            reader: FrameReader::with_header_block_limit(MAX_HEADER_LIST_SIZE as usize),
            dec: Decoder::with_limits(HEADER_TABLE_SIZE as usize, MAX_HEADER_LIST_SIZE as usize),
            enc: Encoder::new(),
            out,
            need_flush: true,
            pending_control: 0,
            streams: BTreeMap::new(),
            queue: VecDeque::new(),
            next_id: 1,
            peer_settings_seen: false,
            peer_max_frame: h2frame::DEFAULT_MAX_FRAME_SIZE,
            peer_initial: i64::from(DEFAULT_WINDOW),
            conn_send: i64::from(DEFAULT_WINDOW),
            conn_recv: i64::from(limits.conn_window.max(DEFAULT_WINDOW)),
            conn_unacked: 0,
            settings_acked: false,
            closing: false,
            goaway_seen: false,
            limits,
            shared,
            bytes,
            idle_since: Instant::now(),
            limit_blocked: false,
        }
    }

    /// The task: runs until the connection is closed, then fails what is left.
    pub(crate) async fn run(mut self, io: Box<dyn Io>, mut cmds: UnboundedReceiver<Cmd>, guard: Option<ConnGuard>) {
        let _dead = DeadOnDrop(self.shared.clone());
        // Requests handed over before the task started go out with the preface.
        while let Ok(c) = cmds.try_recv() {
            self.on_cmd(c);
        }
        let (mut rd, mut wr) = tokio::io::split(io);
        let mut buf = vec![0u8; READ_CHUNK];
        let mut lost = false;
        let dbg = netdebug::on();
        let mut status_at = tokio::time::Instant::now() + Duration::from_secs(2);
        let mut why = "closed";
        loop {
            self.open_queued();
            self.pump_bodies();
            if self.closing && self.streams.is_empty() && self.queue.is_empty() {
                h2frame::write_goaway(&mut self.out, 0, ErrorCode::NO_ERROR, b"");
                break;
            }
            let idle = (self.streams.is_empty() && self.queue.is_empty())
                .then(|| tokio::time::Instant::from_std(self.idle_since + self.limits.idle_close));
            let can_write = !self.out.is_empty() || self.need_flush;
            let status = (dbg && !(self.streams.is_empty() && self.queue.is_empty())).then_some(status_at);
            tokio::select! {
                r = rd.read(&mut buf) => match r {
                    Ok(n) if n > 0 => {
                        if let Err(e) = self.on_bytes(&buf[..n]) {
                            netlog!("h2 #{} connection error: {}", self.shared.debug_id, e.reason);
                            self.fail_connection(e);
                            why = "connection error";
                            break;
                        }
                    }
                    _ => {
                        lost = true;
                        why = "socket closed by the peer or failed";
                        break;
                    }
                },
                w = write_step(&mut wr, &self.out), if can_write => match w {
                    Ok(0) if !self.out.is_empty() => {
                        lost = true;
                        break;
                    }
                    Ok(n) => {
                        self.out.drain(..n.min(self.out.len()));
                        self.need_flush = n > 0 || !self.out.is_empty();
                        if self.out.is_empty() {
                            self.pending_control = 0;
                        }
                    }
                    Err(_) => {
                        lost = true;
                        break;
                    }
                },
                c = cmds.recv() => match c {
                    Some(c) => self.on_cmd(c),
                    None => self.closing = true,
                },
                _ = sleep_until(idle), if idle.is_some() => {
                    h2frame::write_goaway(&mut self.out, 0, ErrorCode::NO_ERROR, b"");
                    why = "idle";
                    break;
                }
                _ = sleep_until(status), if status.is_some() => {
                    self.log_status();
                    status_at = tokio::time::Instant::now() + Duration::from_secs(2);
                }
            }
        }
        netlog!(
            "h2 #{} ends ({why}): {} streams open, {} queued",
            self.shared.debug_id,
            self.streams.len(),
            self.queue.len()
        );
        self.shared.closing.store(true, Ordering::SeqCst);
        self.shared.dead.store(true, Ordering::SeqCst);
        self.fail_all(lost);
        if !lost && !self.out.is_empty() {
            let out = std::mem::take(&mut self.out);
            let _ = tokio::time::timeout(Duration::from_secs(1), async {
                let _ = wr.write_all(&out).await;
                let _ = wr.flush().await;
                let _ = wr.shutdown().await;
            })
            .await;
        }
        drop(guard);
    }

    fn fail_all(&mut self, lost: bool) {
        for (_, s) in std::mem::take(&mut self.streams) {
            let fail = if s.got_head || !lost || self.goaway_seen {
                Fail::Error(NetError::Protocol("HTTP/2 connection closed".into()))
            } else {
                Fail::Lost
            };
            let _ = s.events.send(Event::Fail(fail));
        }
        for (_, _, events, _) in std::mem::take(&mut self.queue) {
            let _ = events.send(Event::Fail(Fail::Unprocessed));
        }
    }

    /// Debug status of a busy connection (every 2 s while streams are open or waiting).
    fn log_status(&self) {
        let quiet: Vec<String> = self
            .streams
            .iter()
            .filter(|(_, s)| s.last.elapsed() >= Duration::from_secs(2))
            .take(12)
            .map(|(id, s)| {
                let what = if s.got_head { "body" } else { "head" };
                format!("{id}:{what}:{}s", s.last.elapsed().as_secs())
            })
            .collect();
        let last_rx = self.shared.last_rx.lock().map(|t| t.elapsed().as_millis()).unwrap_or(0);
        netlog!(
            "h2 #{} status: {} open (limit {}), {} queued, receive window {}, send window {}, unsent {} bytes, last read {} ms ago, waiting >2s (stream:state:quiet) {:?}",
            self.shared.debug_id,
            self.streams.len(),
            self.shared.max.load(Ordering::SeqCst),
            self.queue.len(),
            self.conn_recv,
            self.conn_send,
            self.out.len(),
            last_rx,
            quiet
        );
    }

    /// A connection error of ours: GOAWAY with its code, then every stream fails.
    fn fail_connection(&mut self, e: H2Error) {
        h2frame::write_goaway(&mut self.out, 0, e.code, b"");
        for (_, s) in std::mem::take(&mut self.streams) {
            let msg = format!("HTTP/2 connection error: {}", e.reason);
            let _ = s.events.send(Event::Fail(Fail::Error(NetError::Protocol(msg))));
        }
    }

    fn on_cmd(&mut self, c: Cmd) {
        match c {
            Cmd::Open { token, req, events, inbox } => self.queue.push_back((token, req, events, inbox)),
            Cmd::Consumed { token, n } => {
                self.release_conn(n as u64);
                if let Some(id) = self.id_of(token) {
                    self.release_stream(id, n as u64);
                }
            }
            Cmd::Cancel { token, unconsumed } => {
                self.release_conn(unconsumed as u64);
                self.queue.retain(|(t, ..)| *t != token);
                if let Some(id) = self.id_of(token) {
                    netlog!("h2 #{} stream {id} cancelled by its request", self.shared.debug_id);
                    h2frame::write_rst_stream(&mut self.out, id, ErrorCode::CANCEL);
                    self.remove(id);
                }
            }
            Cmd::Retire => self.closing = true,
        }
    }

    fn id_of(&self, token: u64) -> Option<u32> {
        self.streams.iter().find(|(_, s)| s.token == token).map(|(id, _)| *id)
    }

    fn remove(&mut self, id: u32) {
        self.streams.remove(&id);
        if self.streams.is_empty() {
            self.idle_since = Instant::now();
        }
    }

    fn effective_initial(&self) -> i64 {
        let ours = i64::from(self.limits.initial_window);
        if self.settings_acked { ours } else { ours.max(i64::from(DEFAULT_WINDOW)) }
    }

    fn open_queued(&mut self) {
        while let Some((token, req, events, inbox)) = self.queue.pop_front() {
            if events.is_closed() {
                continue;
            }
            if self.closing || self.next_id > MAX_WINDOW {
                self.closing = true;
                self.shared.closing.store(true, Ordering::SeqCst);
                let _ = events.send(Event::Fail(Fail::Unprocessed));
                continue;
            }
            let max = self.shared.max.load(Ordering::SeqCst).min(MAX_STREAMS);
            if self.streams.len() >= max {
                self.queue.push_front((token, req, events, inbox));
                if !self.limit_blocked {
                    self.limit_blocked = true;
                    netlog!("h2 #{} at the stream limit ({max}): {} requests wait", self.shared.debug_id, self.queue.len());
                }
                return;
            }
            self.limit_blocked = false;
            let id = self.next_id;
            self.next_id += 2;
            let fields: Vec<(&[u8], &[u8])> = req.fields.iter().map(|(n, v)| (n.as_slice(), v.as_slice())).collect();
            let mut block = Vec::new();
            self.enc.encode(&fields, &mut block);
            let local_done = req.body.is_empty();
            h2frame::write_headers(&mut self.out, id, &block, local_done, self.peer_max_frame);
            self.streams.insert(
                id,
                Stream {
                    token,
                    events,
                    inbox,
                    send_window: self.peer_initial,
                    body: req.body,
                    sent: 0,
                    local_done,
                    recv_window: self.effective_initial(),
                    unacked: 0,
                    got_head: false,
                    interim: 0,
                    head_request: req.head_request,
                    no_body: req.head_request,
                    expected: None,
                    received: 0,
                    opened: Instant::now(),
                    last: Instant::now(),
                    send_blocked: false,
                },
            );
            netlog!("h2 #{} open stream {id} ({}/{max} open, {} queued)", self.shared.debug_id, self.streams.len(), self.queue.len());
        }
    }

    /// DATA frames for request bodies, within both send windows, lowest stream first.
    fn pump_bodies(&mut self) {
        let max_frame = i64::from(self.peer_max_frame);
        for (&id, s) in self.streams.iter_mut() {
            while !s.local_done && self.out.len() < WRITE_HIGH {
                let left = (s.body.len() - s.sent) as i64;
                let n = left.min(s.send_window).min(self.conn_send).min(max_frame);
                if n <= 0 && left > 0 {
                    if !s.send_blocked {
                        s.send_blocked = true;
                        netlog!(
                            "h2 #{} stream {id}: request body waits for the server's window (stream {}, connection {})",
                            self.shared.debug_id,
                            s.send_window,
                            self.conn_send
                        );
                    }
                    break;
                }
                s.send_blocked = false;
                let n = n.max(0) as usize;
                let end = s.sent + n == s.body.len();
                h2frame::write_data(&mut self.out, id, &s.body[s.sent..s.sent + n], end, self.peer_max_frame);
                s.sent += n;
                s.send_window -= n as i64;
                self.conn_send -= n as i64;
                if end {
                    s.local_done = true;
                    s.body = Vec::new();
                    s.sent = 0;
                }
            }
        }
    }

    fn release_conn(&mut self, n: u64) {
        self.conn_unacked += n;
        if self.conn_unacked > 0 && self.conn_unacked >= u64::from(self.limits.conn_window / 2) {
            let inc = self.conn_unacked.min(u64::from(MAX_WINDOW)) as u32;
            h2frame::write_window_update(&mut self.out, 0, inc);
            netlog!("h2 #{} connection WINDOW_UPDATE +{inc} (window was {})", self.shared.debug_id, self.conn_recv);
            self.conn_recv += i64::from(inc);
            self.conn_unacked -= u64::from(inc);
        }
    }

    fn release_stream(&mut self, id: u32, n: u64) {
        let half = u64::from(self.limits.initial_window / 2).max(1);
        let Some(s) = self.streams.get_mut(&id) else { return };
        s.unacked += n;
        if s.unacked >= half {
            let inc = s.unacked.min(u64::from(MAX_WINDOW)) as u32;
            h2frame::write_window_update(&mut self.out, id, inc);
            s.recv_window += i64::from(inc);
            s.unacked -= u64::from(inc);
        }
    }

    /// A reply the peer caused. A peer that keeps causing them without reading ends the
    /// connection instead of growing our queue.
    fn control_reply(&mut self) -> Result<(), H2Error> {
        if !self.out.is_empty() {
            self.pending_control += 1;
        }
        if self.pending_control > MAX_PENDING_CONTROL {
            return Err(conn_err(ErrorCode::ENHANCE_YOUR_CALM, "control frame flood"));
        }
        Ok(())
    }

    fn on_bytes(&mut self, data: &[u8]) -> Result<(), H2Error> {
        self.bytes.fetch_add(data.len() as u64, Ordering::Relaxed);
        if let Ok(mut t) = self.shared.last_rx.lock() {
            *t = Instant::now();
        }
        self.reader.feed(data);
        loop {
            match self.reader.next_frame() {
                Ok(None) => return Ok(()),
                Ok(Some(f)) => {
                    if !self.peer_settings_seen && !matches!(f, Frame::Settings { ack: false, .. }) {
                        return Err(conn_err(ErrorCode::PROTOCOL_ERROR, "server preface is not SETTINGS"));
                    }
                    self.on_frame(f)?;
                }
                Err(e) => match e.scope {
                    Scope::Connection => return Err(e),
                    Scope::Stream(id) => self.stream_error(id, e.code, e.reason),
                },
            }
        }
    }

    /// Ends one stream with RST_STREAM and fails its request.
    fn stream_error(&mut self, id: u32, code: ErrorCode, reason: &'static str) {
        if let Some(s) = self.streams.get(&id) {
            h2frame::write_rst_stream(&mut self.out, id, code);
            netlog!("h2 #{} stream {id} reset by us: {reason}", self.shared.debug_id);
            let msg = format!("HTTP/2 stream error: {reason}");
            let _ = s.events.send(Event::Fail(Fail::Error(NetError::Protocol(msg))));
            self.remove(id);
        }
    }

    /// A frame for a stream we do not have: closed (ignored) or never opened (an error).
    fn unknown_stream(&self, id: u32, what: &'static str) -> Result<(), H2Error> {
        if id % 2 == 1 && id < self.next_id {
            Ok(())
        } else {
            Err(conn_err(ErrorCode::PROTOCOL_ERROR, what))
        }
    }
}

impl Driver {
    fn on_frame(&mut self, f: Frame) -> Result<(), H2Error> {
        match f {
            Frame::Data { stream_id, data, end_stream, flow_len } => self.on_data(stream_id, data, end_stream, flow_len),
            Frame::Headers { stream_id, block, end_stream, .. } => {
                let fields = match self.dec.decode(&block) {
                    Ok(f) => f,
                    Err(e) => {
                        let e = H2Error::from_hpack(&e, stream_id);
                        if e.scope == Scope::Connection {
                            return Err(e);
                        }
                        if !self.streams.contains_key(&stream_id) {
                            return self.unknown_stream(stream_id, "HEADERS on an idle stream");
                        }
                        self.stream_error(stream_id, e.code, e.reason);
                        return Ok(());
                    }
                };
                if !self.streams.contains_key(&stream_id) {
                    return self.unknown_stream(stream_id, "HEADERS on an idle stream");
                }
                self.on_headers(stream_id, &fields, end_stream);
                Ok(())
            }
            Frame::Priority { .. } => Ok(()),
            Frame::RstStream { stream_id, code } => {
                let Some(s) = self.streams.get(&stream_id) else {
                    return self.unknown_stream(stream_id, "RST_STREAM on an idle stream");
                };
                netlog!("h2 #{} stream {stream_id} reset by the server (code {})", self.shared.debug_id, code.0);
                let fail = match code {
                    ErrorCode::REFUSED_STREAM => Fail::Refused,
                    ErrorCode::HTTP_1_1_REQUIRED => Fail::Http11Required,
                    c => Fail::Error(NetError::Protocol(format!("HTTP/2 stream reset by the server (code {})", c.0))),
                };
                let _ = s.events.send(Event::Fail(fail));
                self.remove(stream_id);
                Ok(())
            }
            Frame::Settings { ack: true, .. } => {
                if !self.settings_acked {
                    let delta = i64::from(self.limits.initial_window) - self.effective_initial();
                    self.settings_acked = true;
                    for s in self.streams.values_mut() {
                        s.recv_window += delta;
                    }
                }
                Ok(())
            }
            Frame::Settings { ack: false, params } => {
                self.peer_settings_seen = true;
                netlog!("h2 #{} server SETTINGS {:?}", self.shared.debug_id, params);
                self.control_reply()?;
                for (id, v) in params {
                    self.apply_setting(id, v)?;
                }
                h2frame::write_settings_ack(&mut self.out);
                Ok(())
            }
            Frame::PushPromise { .. } => Err(conn_err(ErrorCode::PROTOCOL_ERROR, "PUSH_PROMISE with push disabled")),
            Frame::Ping { ack: true, .. } => Ok(()),
            Frame::Ping { ack: false, data } => {
                self.control_reply()?;
                h2frame::write_ping(&mut self.out, data, true);
                Ok(())
            }
            Frame::GoAway { last_stream_id, code, .. } => {
                netlog!(
                    "h2 #{} GOAWAY from the server (last stream {last_stream_id}, code {}), {} streams open",
                    self.shared.debug_id,
                    code.0,
                    self.streams.len()
                );
                self.closing = true;
                self.goaway_seen = true;
                self.shared.closing.store(true, Ordering::SeqCst);
                let above: Vec<u32> = self.streams.range(last_stream_id.saturating_add(1)..).map(|(id, _)| *id).collect();
                for id in above {
                    if let Some(s) = self.streams.remove(&id) {
                        let _ = s.events.send(Event::Fail(Fail::Unprocessed));
                    }
                }
                if self.streams.is_empty() {
                    self.idle_since = Instant::now();
                }
                Ok(())
            }
            Frame::WindowUpdate { stream_id: 0, increment } => {
                self.conn_send += i64::from(increment);
                if self.conn_send > i64::from(MAX_WINDOW) {
                    return Err(conn_err(ErrorCode::FLOW_CONTROL_ERROR, "connection window above 2^31-1"));
                }
                Ok(())
            }
            Frame::WindowUpdate { stream_id, increment } => {
                let Some(s) = self.streams.get_mut(&stream_id) else {
                    return self.unknown_stream(stream_id, "WINDOW_UPDATE on an idle stream");
                };
                s.send_window += i64::from(increment);
                if s.send_window > i64::from(MAX_WINDOW) {
                    self.stream_error(stream_id, ErrorCode::FLOW_CONTROL_ERROR, "stream window above 2^31-1");
                }
                Ok(())
            }
        }
    }

    fn apply_setting(&mut self, id: u16, v: u32) -> Result<(), H2Error> {
        match id {
            setting::HEADER_TABLE_SIZE => self.enc.set_peer_table_size(v),
            setting::MAX_CONCURRENT_STREAMS => {
                let max = usize::try_from(v).unwrap_or(MAX_STREAMS).min(MAX_STREAMS);
                self.shared.max.store(max, Ordering::SeqCst);
                if max == 0 {
                    // A connection that takes no streams is of no use: it closes once the
                    // streams it has end, instead of being held open as "usable".
                    self.closing = true;
                    self.shared.closing.store(true, Ordering::SeqCst);
                }
            }
            setting::INITIAL_WINDOW_SIZE => {
                let delta = i64::from(v) - self.peer_initial;
                self.peer_initial = i64::from(v);
                for s in self.streams.values_mut() {
                    s.send_window += delta;
                    if s.send_window > i64::from(MAX_WINDOW) {
                        return Err(conn_err(ErrorCode::FLOW_CONTROL_ERROR, "stream window above 2^31-1"));
                    }
                }
            }
            setting::MAX_FRAME_SIZE => self.peer_max_frame = v,
            _ => {}
        }
        Ok(())
    }

    fn on_data(&mut self, id: u32, data: Vec<u8>, end_stream: bool, flow_len: u32) -> Result<(), H2Error> {
        let flow = i64::from(flow_len);
        if flow > self.conn_recv {
            return Err(conn_err(ErrorCode::FLOW_CONTROL_ERROR, "DATA beyond the connection window"));
        }
        self.conn_recv -= flow;
        let Some(s) = self.streams.get_mut(&id) else {
            // A stream we closed or reset: counted, then given back at once.
            self.release_conn(u64::from(flow_len));
            return self.unknown_stream(id, "DATA on an idle stream");
        };
        if flow > s.recv_window {
            self.release_conn(u64::from(flow_len));
            self.stream_error(id, ErrorCode::FLOW_CONTROL_ERROR, "DATA beyond the stream window");
            return Ok(());
        }
        s.recv_window -= flow;
        s.last = Instant::now();
        if netdebug::on() && flow > 0 && (s.recv_window <= 0 || self.conn_recv <= 0) {
            netlog!("h2 #{} receive window at zero (stream {id}: {}, connection: {})", self.shared.debug_id, s.recv_window, self.conn_recv);
        }
        let len = data.len() as u64;
        let padding = u64::from(flow_len) - len;
        let error = if !s.got_head {
            Some("DATA before the response head")
        } else if s.no_body && len > 0 {
            Some("body on a response that has none")
        } else {
            s.received += len;
            s.expected.filter(|&e| !s.no_body && s.received > e).map(|_| "body longer than Content-Length")
        };
        if let Some(reason) = error {
            self.release_conn(u64::from(flow_len));
            self.stream_error(id, ErrorCode::PROTOCOL_ERROR, reason);
            return Ok(());
        }
        let mut unclaimed = padding;
        if len > 0 {
            // Appended to the stream's inbox: tiny frames cost their bytes, not an entry each.
            let mut inbox = lock_inbox(&s.inbox);
            if inbox.closed {
                unclaimed += len;
            } else {
                inbox.bytes.extend(data.iter());
                if !inbox.wake_queued && s.events.send(Event::Data).is_ok() {
                    inbox.wake_queued = true;
                }
            }
        }
        if unclaimed > 0 {
            self.release_conn(unclaimed);
            self.release_stream(id, unclaimed);
        }
        if end_stream {
            self.finish_remote(id);
        }
        Ok(())
    }

    fn on_headers(&mut self, id: u32, fields: &[crate::hpack::HeaderField], end_stream: bool) {
        let Some(s) = self.streams.get_mut(&id) else { return };
        s.last = Instant::now();
        if s.got_head {
            // Trailers: checked, then dropped.
            if !end_stream {
                return self.stream_error(id, ErrorCode::PROTOCOL_ERROR, "HEADERS after the response head");
            }
            if let Err(reason) = response_fields(fields, true) {
                return self.stream_error(id, ErrorCode::PROTOCOL_ERROR, reason);
            }
            return self.finish_remote(id);
        }
        let (status, headers) = match response_fields(fields, false) {
            Ok((Some(status), headers)) => (status, headers),
            Ok((None, _)) => return self.stream_error(id, ErrorCode::PROTOCOL_ERROR, "missing :status"),
            Err(reason) => return self.stream_error(id, ErrorCode::PROTOCOL_ERROR, reason),
        };
        if status == 101 {
            return self.stream_error(id, ErrorCode::PROTOCOL_ERROR, "101 on HTTP/2");
        }
        if (100..200).contains(&status) {
            s.interim += 1;
            if end_stream || s.interim > MAX_INTERIM {
                return self.stream_error(id, ErrorCode::PROTOCOL_ERROR, "bad interim response");
            }
            return;
        }
        let expected = match content_length_of(&headers) {
            Ok(e) => e,
            Err(_) => return self.stream_error(id, ErrorCode::PROTOCOL_ERROR, "invalid Content-Length"),
        };
        s.got_head = true;
        s.no_body = s.head_request || status == 204 || status == 304;
        s.expected = expected;
        let _ = s.events.send(Event::Head { status, headers });
        if end_stream {
            self.finish_remote(id);
        }
    }

    /// The server ended its side of the stream: the response is complete.
    fn finish_remote(&mut self, id: u32) {
        let Some(s) = self.streams.get(&id) else { return };
        if !s.no_body && s.expected.is_some_and(|e| e != s.received) {
            return self.stream_error(id, ErrorCode::PROTOCOL_ERROR, "body shorter than Content-Length");
        }
        netlog!(
            "h2 #{} stream {id} ended after {} ms, {} body bytes",
            self.shared.debug_id,
            s.opened.elapsed().as_millis(),
            s.received
        );
        let _ = s.events.send(Event::End);
        if !s.local_done {
            // The response came before our body was sent: stop sending it.
            h2frame::write_rst_stream(&mut self.out, id, ErrorCode::NO_ERROR);
        }
        self.remove(id);
    }
}

async fn write_step<W:tokio::io::AsyncWrite + Unpin>(wr: &mut W, out: &[u8]) -> std::io::Result<usize> {
    if out.is_empty() {
        wr.flush().await?;
        Ok(0)
    } else {
        wr.write(out).await
    }
}

async fn sleep_until(at: Option<tokio::time::Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}
