//! A test HTTP/2 server that speaks frame by frame with the 3c-1 reader and writer, over any
//! stream (an in-memory pipe or a loopback socket, with prior knowledge).

use crate::h2frame::{self, kind, setting, ErrorCode, Frame, FrameReader, PREFACE};
use crate::hpack::{Decoder, Encoder};
use std::collections::{HashMap, VecDeque};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

#[derive(Clone, Debug)]
pub(crate) struct TestReq {
    pub id: u32,
    pub fields: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl TestReq {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.fields.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }
    pub fn path(&self) -> &str {
        self.get(":path").unwrap_or("")
    }
}

pub(crate) struct Peer<S> {
    pub io: S,
    rd: FrameReader,
    dec: Decoder,
    pub enc: Encoder,
    /// Every frame the client sent, in order (raw view for constant checks).
    pub log: Vec<Frame>,
    pub client_settings: Vec<(u16, u32)>,
    pub(crate) conn_window: i64,
    initial: i64,
    windows: HashMap<u32, i64>,
    partial: HashMap<u32, TestReq>,
    ready: VecDeque<TestReq>,
    pub resets: Vec<(u32, ErrorCode)>,
    pub goaway: Option<ErrorCode>,
    /// Give the client's send windows back as its DATA arrives.
    pub auto_window: bool,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Peer<S> {
    /// Reads the client preface and sends our SETTINGS.
    pub async fn accept(mut io: S, settings: &[(u16, u32)]) -> Option<Peer<S>> {
        let mut pre = [0u8; 24];
        io.read_exact(&mut pre).await.ok()?;
        assert_eq!(&pre, PREFACE);
        let mut out = Vec::new();
        h2frame::write_settings(&mut out, settings);
        io.write_all(&out).await.ok()?;
        Some(Peer {
            io,
            rd: FrameReader::new(),
            dec: Decoder::new(),
            enc: Encoder::new(),
            log: Vec::new(),
            client_settings: Vec::new(),
            conn_window: 65_535,
            initial: 65_535,
            windows: HashMap::new(),
            partial: HashMap::new(),
            ready: VecDeque::new(),
            resets: Vec::new(),
            goaway: None,
            auto_window: true,
        })
    }

    /// Our reader accepts frames up to `n` (we advertised it).
    pub fn allow_frames(&mut self, n: u32) {
        self.rd.set_max_frame_size(n);
    }

    pub async fn send(&mut self, bytes: &[u8]) -> bool {
        self.io.write_all(bytes).await.is_ok() && self.io.flush().await.is_ok()
    }

    /// The next frame from the client, with flow-control bookkeeping; `None` on EOF/error.
    pub async fn frame(&mut self) -> Option<Frame> {
        loop {
            match self.rd.next_frame() {
                Ok(Some(f)) => {
                    self.track(&f).await;
                    self.log.push(f.clone());
                    return Some(f);
                }
                Ok(None) => {}
                Err(_) => return None,
            }
            let mut buf = [0u8; 16384];
            let n = self.io.read(&mut buf).await.ok()?;
            if n == 0 {
                return None;
            }
            self.rd.feed(&buf[..n]);
        }
    }

    async fn track(&mut self, f: &Frame) {
        match f {
            Frame::Settings { ack: false, params } => {
                for &(id, v) in params {
                    if id == setting::INITIAL_WINDOW_SIZE {
                        let d = i64::from(v) - self.initial;
                        self.initial = i64::from(v);
                        self.windows.values_mut().for_each(|w| *w += d);
                    }
                }
                self.client_settings.extend_from_slice(params);
                let mut out = Vec::new();
                h2frame::write_settings_ack(&mut out);
                self.send(&out).await;
            }
            Frame::WindowUpdate { stream_id: 0, increment } => self.conn_window += i64::from(*increment),
            Frame::WindowUpdate { stream_id, increment } => {
                *self.windows.entry(*stream_id).or_insert(self.initial) += i64::from(*increment);
            }
            Frame::Headers { stream_id, block, end_stream, .. } => {
                let fields = self.dec.decode(block).unwrap_or_default();
                let fields = fields
                    .into_iter()
                    .map(|f| (String::from_utf8_lossy(&f.name).into_owned(), String::from_utf8_lossy(&f.value).into_owned()))
                    .collect();
                self.windows.entry(*stream_id).or_insert(self.initial);
                let r = TestReq { id: *stream_id, fields, body: Vec::new() };
                if *end_stream {
                    self.ready.push_back(r);
                } else {
                    self.partial.insert(*stream_id, r);
                }
            }
            Frame::Data { stream_id, data, end_stream, flow_len } => {
                if self.auto_window && *flow_len > 0 {
                    let mut out = Vec::new();
                    h2frame::write_window_update(&mut out, 0, *flow_len);
                    if !*end_stream {
                        h2frame::write_window_update(&mut out, *stream_id, *flow_len);
                    }
                    self.send(&out).await;
                }
                if let Some(r) = self.partial.get_mut(stream_id) {
                    r.body.extend_from_slice(data);
                }
                if *end_stream {
                    if let Some(r) = self.partial.remove(stream_id) {
                        self.ready.push_back(r);
                    }
                }
            }
            Frame::RstStream { stream_id, code } => {
                self.resets.push((*stream_id, *code));
                self.partial.remove(stream_id);
            }
            Frame::GoAway { code, .. } => self.goaway = Some(*code),
            _ => {}
        }
    }

    /// The next complete request (headers and body), `None` when the client is gone.
    pub async fn request(&mut self) -> Option<TestReq> {
        loop {
            if let Some(r) = self.ready.pop_front() {
                return Some(r);
            }
            self.frame().await?;
        }
    }

    /// Reads frames until `pred` holds for one, for up to `d`.
    pub async fn until(&mut self, d: Duration, mut pred: impl FnMut(&Frame) -> bool) -> Option<Frame> {
        tokio::time::timeout(d, async {
            loop {
                let f = self.frame().await?;
                if pred(&f) {
                    return Some(f);
                }
            }
        })
        .await
        .ok()
        .flatten()
    }

    pub fn header_block(&mut self, fields: &[(&str, &str)]) -> Vec<u8> {
        let list: Vec<(&[u8], &[u8])> = fields.iter().map(|(n, v)| (n.as_bytes(), v.as_bytes())).collect();
        let mut block = Vec::new();
        self.enc.encode(&list, &mut block);
        block
    }

    pub async fn headers(&mut self, id: u32, fields: &[(&str, &str)], end: bool) -> bool {
        let block = self.header_block(fields);
        let mut out = Vec::new();
        h2frame::write_headers(&mut out, id, &block, end, 16_384);
        self.send(&out).await
    }

    /// Sends `body` on `id` within the client's windows, waiting for WINDOW_UPDATEs as needed.
    pub async fn data(&mut self, id: u32, body: &[u8], end: bool) -> bool {
        let mut sent = 0;
        loop {
            let w = *self.windows.entry(id).or_insert(self.initial);
            let n = (body.len() - sent).min(w.max(0) as usize).min(self.conn_window.max(0) as usize).min(16_384);
            if n > 0 || sent == body.len() {
                let last = sent + n == body.len();
                let mut out = Vec::new();
                h2frame::write_data(&mut out, id, &body[sent..sent + n], end && last, 16_384);
                if !self.send(&out).await {
                    return false;
                }
                sent += n;
                *self.windows.entry(id).or_insert(0) -= n as i64;
                self.conn_window -= n as i64;
                if last {
                    return true;
                }
                continue;
            }
            if self.resets.iter().any(|(s, _)| *s == id) {
                return false;
            }
            if self.frame().await.is_none() {
                return false;
            }
        }
    }

    /// A whole response: `:status`, the fields, then the body (with END_STREAM).
    pub async fn respond(&mut self, id: u32, status: u16, fields: &[(&str, &str)], body: &[u8]) -> bool {
        let st = status.to_string();
        let mut all = vec![(":status", st.as_str())];
        all.extend_from_slice(fields);
        if !self.headers(id, &all, body.is_empty()).await {
            return false;
        }
        body.is_empty() || self.data(id, body, true).await
    }
}

/// Raw frame bytes (for frames the 3c-1 writer does not make: PUSH_PROMISE, odd flags).
pub(crate) fn raw_frame(ty: u8, flags: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
    let mut v = (payload.len() as u32).to_be_bytes()[1..].to_vec();
    v.push(ty);
    v.push(flags);
    v.extend_from_slice(&stream.to_be_bytes());
    v.extend_from_slice(payload);
    v
}

pub(crate) fn push_promise(stream: u32, promised: u32, block: &[u8]) -> Vec<u8> {
    let mut p = promised.to_be_bytes().to_vec();
    p.extend_from_slice(block);
    raw_frame(kind::PUSH_PROMISE, h2frame::flag::END_HEADERS, stream, &p)
}

/// Serves every request with `handler(req) -> (status, fields, body)`, one task per stream
/// order: requests are answered in the order they complete.
pub(crate) async fn serve_all<S: AsyncRead + AsyncWrite + Unpin>(
    mut peer: Peer<S>,
    handler: impl Fn(&TestReq) -> (u16, Vec<(String, String)>, Vec<u8>),
) -> Peer<S> {
    while let Some(r) = peer.request().await {
        let (status, fields, body) = handler(&r);
        let f: Vec<(&str, &str)> = fields.iter().map(|(n, v)| (n.as_str(), v.as_str())).collect();
        if !peer.respond(r.id, status, &f, &body).await {
            break;
        }
    }
    peer
}
