//! HTTP/2 frames (RFC 9113 sections 4 and 6): a reader fed arbitrary chunks of bytes, and a
//! writer for the frames a client sends. Every check that needs only one frame (plus the
//! CONTINUATION sequence) is done here; stream and connection state is left to the caller.
#![allow(dead_code)]

use crate::hpack::{HpackError, DEFAULT_MAX_HEADER_LIST};

pub(crate) const PREFACE: &[u8; 24] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
pub(crate) const FRAME_HEADER_LEN: usize = 9;
pub(crate) const DEFAULT_MAX_FRAME_SIZE: u32 = 16_384;
pub(crate) const MAX_MAX_FRAME_SIZE: u32 = (1 << 24) - 1;
pub(crate) const MAX_WINDOW: u32 = (1 << 31) - 1;
const STREAM_MASK: u32 = 0x7fff_ffff;

pub(crate) mod kind {
    pub(crate) const DATA: u8 = 0x0;
    pub(crate) const HEADERS: u8 = 0x1;
    pub(crate) const PRIORITY: u8 = 0x2;
    pub(crate) const RST_STREAM: u8 = 0x3;
    pub(crate) const SETTINGS: u8 = 0x4;
    pub(crate) const PUSH_PROMISE: u8 = 0x5;
    pub(crate) const PING: u8 = 0x6;
    pub(crate) const GOAWAY: u8 = 0x7;
    pub(crate) const WINDOW_UPDATE: u8 = 0x8;
    pub(crate) const CONTINUATION: u8 = 0x9;
}

pub(crate) mod flag {
    pub(crate) const END_STREAM: u8 = 0x1;
    pub(crate) const ACK: u8 = 0x1;
    pub(crate) const END_HEADERS: u8 = 0x4;
    pub(crate) const PADDED: u8 = 0x8;
    pub(crate) const PRIORITY: u8 = 0x20;
}

pub(crate) mod setting {
    pub(crate) const HEADER_TABLE_SIZE: u16 = 0x1;
    pub(crate) const ENABLE_PUSH: u16 = 0x2;
    pub(crate) const MAX_CONCURRENT_STREAMS: u16 = 0x3;
    pub(crate) const INITIAL_WINDOW_SIZE: u16 = 0x4;
    pub(crate) const MAX_FRAME_SIZE: u16 = 0x5;
    pub(crate) const MAX_HEADER_LIST_SIZE: u16 = 0x6;
    pub(crate) const ENABLE_CONNECT_PROTOCOL: u16 = 0x8;
}

/// An HTTP/2 error code (RFC 9113 section 7). Unknown codes from the peer are kept as is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ErrorCode(pub(crate) u32);

impl ErrorCode {
    pub(crate) const NO_ERROR: ErrorCode = ErrorCode(0x0);
    pub(crate) const PROTOCOL_ERROR: ErrorCode = ErrorCode(0x1);
    pub(crate) const INTERNAL_ERROR: ErrorCode = ErrorCode(0x2);
    pub(crate) const FLOW_CONTROL_ERROR: ErrorCode = ErrorCode(0x3);
    pub(crate) const SETTINGS_TIMEOUT: ErrorCode = ErrorCode(0x4);
    pub(crate) const STREAM_CLOSED: ErrorCode = ErrorCode(0x5);
    pub(crate) const FRAME_SIZE_ERROR: ErrorCode = ErrorCode(0x6);
    pub(crate) const REFUSED_STREAM: ErrorCode = ErrorCode(0x7);
    pub(crate) const CANCEL: ErrorCode = ErrorCode(0x8);
    pub(crate) const COMPRESSION_ERROR: ErrorCode = ErrorCode(0x9);
    pub(crate) const CONNECT_ERROR: ErrorCode = ErrorCode(0xa);
    pub(crate) const ENHANCE_YOUR_CALM: ErrorCode = ErrorCode(0xb);
    pub(crate) const INADEQUATE_SECURITY: ErrorCode = ErrorCode(0xc);
    pub(crate) const HTTP_1_1_REQUIRED: ErrorCode = ErrorCode(0xd);
}

/// Whether an error ends the whole connection (GOAWAY) or one stream (RST_STREAM).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scope {
    Connection,
    Stream(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct H2Error {
    pub(crate) scope: Scope,
    pub(crate) code: ErrorCode,
    pub(crate) reason: &'static str,
}

impl H2Error {
    pub(crate) fn conn(code: ErrorCode, reason: &'static str) -> Self {
        H2Error { scope: Scope::Connection, code, reason }
    }

    pub(crate) fn stream(id: u32, code: ErrorCode, reason: &'static str) -> Self {
        H2Error { scope: Scope::Stream(id), code, reason }
    }

    /// Maps a header block decoding error on `stream_id` to its HTTP/2 error.
    pub(crate) fn from_hpack(e: &HpackError, stream_id: u32) -> Self {
        if e.is_connection_error() {
            H2Error::conn(ErrorCode::COMPRESSION_ERROR, "header block decoding failed")
        } else {
            H2Error::stream(stream_id, ErrorCode::PROTOCOL_ERROR, "header list too large")
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Priority {
    pub(crate) dependency: u32,
    pub(crate) exclusive: bool,
    /// As sent: the weight minus one.
    pub(crate) weight: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Frame {
    /// `flow_len` is the whole payload length, padding included: what flow control counts.
    Data { stream_id: u32, data: Vec<u8>, end_stream: bool, flow_len: u32 },
    /// A complete header block: CONTINUATION frames are already joined.
    Headers { stream_id: u32, block: Vec<u8>, end_stream: bool, priority: Option<Priority> },
    Priority { stream_id: u32, priority: Priority },
    RstStream { stream_id: u32, code: ErrorCode },
    Settings { ack: bool, params: Vec<(u16, u32)> },
    /// A complete header block, as for `Headers`.
    PushPromise { stream_id: u32, promised_id: u32, block: Vec<u8> },
    Ping { ack: bool, data: [u8; 8] },
    GoAway { last_stream_id: u32, code: ErrorCode, debug: Vec<u8> },
    WindowUpdate { stream_id: u32, increment: u32 },
}

/// One frame as parsed on its own, before CONTINUATION joining.
enum Raw {
    Done(Frame),
    BlockStart { frame: Frame, end_headers: bool },
    Continuation { end_headers: bool },
    Skip,
}

fn be32(p: &[u8], at: usize) -> Option<u32> {
    let bytes: [u8; 4] = p.get(at..at + 4)?.try_into().ok()?;
    Some(u32::from_be_bytes(bytes))
}

fn conn(code: ErrorCode, reason: &'static str) -> H2Error {
    H2Error::conn(code, reason)
}

fn strip_padding(flags: u8, p: &[u8]) -> Result<&[u8], H2Error> {
    if flags & flag::PADDED == 0 {
        return Ok(p);
    }
    let (&pad, rest) =
        p.split_first().ok_or(conn(ErrorCode::FRAME_SIZE_ERROR, "padded frame too short"))?;
    let keep = rest
        .len()
        .checked_sub(usize::from(pad))
        .ok_or(conn(ErrorCode::PROTOCOL_ERROR, "padding longer than payload"))?;
    rest.get(..keep).ok_or(conn(ErrorCode::PROTOCOL_ERROR, "padding longer than payload"))
}

fn parse_priority(p: &[u8]) -> Option<Priority> {
    let word = be32(p, 0)?;
    Some(Priority {
        dependency: word & STREAM_MASK,
        exclusive: word & !STREAM_MASK != 0,
        weight: *p.get(4)?,
    })
}

fn check_setting(id: u16, value: u32) -> Result<(), H2Error> {
    match id {
        setting::ENABLE_PUSH | setting::ENABLE_CONNECT_PROTOCOL if value > 1 => {
            Err(conn(ErrorCode::PROTOCOL_ERROR, "boolean setting not 0 or 1"))
        }
        setting::INITIAL_WINDOW_SIZE if value > MAX_WINDOW => {
            Err(conn(ErrorCode::FLOW_CONTROL_ERROR, "initial window size above 2^31-1"))
        }
        setting::MAX_FRAME_SIZE
            if !(DEFAULT_MAX_FRAME_SIZE..=MAX_MAX_FRAME_SIZE).contains(&value) =>
        {
            Err(conn(ErrorCode::PROTOCOL_ERROR, "max frame size out of range"))
        }
        _ => Ok(()),
    }
}

/// Parses one frame's payload. `p` is exactly the payload; nothing here allocates more
/// than the bytes already received.
fn parse(ty: u8, flags: u8, sid: u32, p: &[u8]) -> Result<Raw, H2Error> {
    use ErrorCode as E;
    let on_zero = |what: &'static str| conn(E::PROTOCOL_ERROR, what);
    match ty {
        kind::DATA => {
            if sid == 0 {
                return Err(on_zero("DATA on stream 0"));
            }
            let data = strip_padding(flags, p)?.to_vec();
            let end_stream = flags & flag::END_STREAM != 0;
            Ok(Raw::Done(Frame::Data { stream_id: sid, data, end_stream, flow_len: p.len() as u32 }))
        }
        kind::HEADERS => {
            if sid == 0 {
                return Err(on_zero("HEADERS on stream 0"));
            }
            let mut body = strip_padding(flags, p)?;
            let mut priority = None;
            if flags & flag::PRIORITY != 0 {
                let pr = parse_priority(body)
                    .ok_or(conn(E::FRAME_SIZE_ERROR, "HEADERS too short for priority"))?;
                // A stream error would desynchronise HPACK, so this ends the connection.
                if pr.dependency == sid {
                    return Err(conn(E::PROTOCOL_ERROR, "stream depends on itself"));
                }
                priority = Some(pr);
                body = body.get(5..).unwrap_or(&[]);
            }
            let frame = Frame::Headers {
                stream_id: sid,
                block: body.to_vec(),
                end_stream: flags & flag::END_STREAM != 0,
                priority,
            };
            Ok(Raw::BlockStart { frame, end_headers: flags & flag::END_HEADERS != 0 })
        }
        kind::PRIORITY => {
            if sid == 0 {
                return Err(on_zero("PRIORITY on stream 0"));
            }
            if p.len() != 5 {
                return Err(H2Error::stream(sid, E::FRAME_SIZE_ERROR, "PRIORITY not 5 bytes"));
            }
            let priority = parse_priority(p)
                .ok_or(H2Error::stream(sid, E::FRAME_SIZE_ERROR, "PRIORITY not 5 bytes"))?;
            if priority.dependency == sid {
                return Err(H2Error::stream(sid, E::PROTOCOL_ERROR, "stream depends on itself"));
            }
            Ok(Raw::Done(Frame::Priority { stream_id: sid, priority }))
        }
        kind::RST_STREAM => {
            if sid == 0 {
                return Err(on_zero("RST_STREAM on stream 0"));
            }
            match (p.len(), be32(p, 0)) {
                (4, Some(code)) => {
                    Ok(Raw::Done(Frame::RstStream { stream_id: sid, code: ErrorCode(code) }))
                }
                _ => Err(conn(E::FRAME_SIZE_ERROR, "RST_STREAM not 4 bytes")),
            }
        }
        kind::SETTINGS => {
            if sid != 0 {
                return Err(conn(E::PROTOCOL_ERROR, "SETTINGS on a stream"));
            }
            let ack = flags & flag::ACK != 0;
            if ack && !p.is_empty() {
                return Err(conn(E::FRAME_SIZE_ERROR, "SETTINGS acknowledgement with payload"));
            }
            let (entries, rest) = p.as_chunks::<6>();
            if !rest.is_empty() {
                return Err(conn(E::FRAME_SIZE_ERROR, "SETTINGS not a multiple of 6"));
            }
            let mut params = Vec::new();
            for &[a, b, c, d, e, f] in entries {
                let id = u16::from_be_bytes([a, b]);
                let value = u32::from_be_bytes([c, d, e, f]);
                check_setting(id, value)?;
                params.push((id, value));
            }
            Ok(Raw::Done(Frame::Settings { ack, params }))
        }
        kind::PUSH_PROMISE => {
            if sid == 0 {
                return Err(on_zero("PUSH_PROMISE on stream 0"));
            }
            let body = strip_padding(flags, p)?;
            let promised = be32(body, 0)
                .ok_or(conn(E::FRAME_SIZE_ERROR, "PUSH_PROMISE too short"))?
                & STREAM_MASK;
            if promised == 0 {
                return Err(conn(E::PROTOCOL_ERROR, "PUSH_PROMISE of stream 0"));
            }
            let frame = Frame::PushPromise {
                stream_id: sid,
                promised_id: promised,
                block: body.get(4..).unwrap_or(&[]).to_vec(),
            };
            Ok(Raw::BlockStart { frame, end_headers: flags & flag::END_HEADERS != 0 })
        }
        kind::PING => {
            if sid != 0 {
                return Err(conn(E::PROTOCOL_ERROR, "PING on a stream"));
            }
            let data: [u8; 8] =
                p.try_into().map_err(|_| conn(E::FRAME_SIZE_ERROR, "PING not 8 bytes"))?;
            Ok(Raw::Done(Frame::Ping { ack: flags & flag::ACK != 0, data }))
        }
        kind::GOAWAY => {
            if sid != 0 {
                return Err(conn(E::PROTOCOL_ERROR, "GOAWAY on a stream"));
            }
            match (be32(p, 0), be32(p, 4)) {
                (Some(last), Some(code)) => Ok(Raw::Done(Frame::GoAway {
                    last_stream_id: last & STREAM_MASK,
                    code: ErrorCode(code),
                    debug: p.get(8..).unwrap_or(&[]).to_vec(),
                })),
                _ => Err(conn(E::FRAME_SIZE_ERROR, "GOAWAY shorter than 8 bytes")),
            }
        }
        kind::WINDOW_UPDATE => {
            let increment = match (p.len(), be32(p, 0)) {
                (4, Some(word)) => word & STREAM_MASK,
                _ => return Err(conn(E::FRAME_SIZE_ERROR, "WINDOW_UPDATE not 4 bytes")),
            };
            if increment == 0 {
                return Err(if sid == 0 {
                    conn(E::PROTOCOL_ERROR, "zero window increment")
                } else {
                    H2Error::stream(sid, E::PROTOCOL_ERROR, "zero window increment")
                });
            }
            Ok(Raw::Done(Frame::WindowUpdate { stream_id: sid, increment }))
        }
        kind::CONTINUATION => {
            if sid == 0 {
                return Err(on_zero("CONTINUATION on stream 0"));
            }
            Ok(Raw::Continuation { end_headers: flags & flag::END_HEADERS != 0 })
        }
        _ => Ok(Raw::Skip),
    }
}

// ---------------------------------------------------------------- writer

fn write_head(out: &mut Vec<u8>, len: usize, ty: u8, flags: u8, stream_id: u32) {
    let len = (len.min(MAX_MAX_FRAME_SIZE as usize) as u32).to_be_bytes();
    out.extend_from_slice(&len[1..]);
    out.push(ty);
    out.push(flags);
    out.extend_from_slice(&(stream_id & STREAM_MASK).to_be_bytes());
}

fn chunk_size(peer_max_frame_size: u32) -> usize {
    peer_max_frame_size.clamp(DEFAULT_MAX_FRAME_SIZE, MAX_MAX_FRAME_SIZE) as usize
}

/// The client connection preface. Our SETTINGS frame must follow it.
pub(crate) fn write_preface(out: &mut Vec<u8>) {
    out.extend_from_slice(PREFACE);
}

/// A SETTINGS frame. At most what fits in a 16,384-byte frame is written.
pub(crate) fn write_settings(out: &mut Vec<u8>, params: &[(u16, u32)]) {
    let params = params.get(..params.len().min(DEFAULT_MAX_FRAME_SIZE as usize / 6)).unwrap_or(&[]);
    write_head(out, params.len() * 6, kind::SETTINGS, 0, 0);
    for &(id, value) in params {
        out.extend_from_slice(&id.to_be_bytes());
        out.extend_from_slice(&value.to_be_bytes());
    }
}

pub(crate) fn write_settings_ack(out: &mut Vec<u8>) {
    write_head(out, 0, kind::SETTINGS, flag::ACK, 0);
}

/// A header block as HEADERS plus CONTINUATION frames no larger than the peer's frame size.
pub(crate) fn write_headers(
    out: &mut Vec<u8>,
    stream_id: u32,
    block: &[u8],
    end_stream: bool,
    peer_max_frame_size: u32,
) {
    let size = chunk_size(peer_max_frame_size);
    let mut chunks = block.chunks(size).peekable();
    let first = chunks.next().unwrap_or(&[]);
    let mut flags = if end_stream { flag::END_STREAM } else { 0 };
    if chunks.peek().is_none() {
        flags |= flag::END_HEADERS;
    }
    write_head(out, first.len(), kind::HEADERS, flags, stream_id);
    out.extend_from_slice(first);
    while let Some(chunk) = chunks.next() {
        let flags = if chunks.peek().is_none() { flag::END_HEADERS } else { 0 };
        write_head(out, chunk.len(), kind::CONTINUATION, flags, stream_id);
        out.extend_from_slice(chunk);
    }
}

/// DATA frames no larger than the peer's frame size; END_STREAM on the last. Flow control
/// is the caller's job.
pub(crate) fn write_data(
    out: &mut Vec<u8>,
    stream_id: u32,
    data: &[u8],
    end_stream: bool,
    peer_max_frame_size: u32,
) {
    let size = chunk_size(peer_max_frame_size);
    let mut chunks = data.chunks(size).peekable();
    if chunks.peek().is_none() {
        let flags = if end_stream { flag::END_STREAM } else { 0 };
        write_head(out, 0, kind::DATA, flags, stream_id);
        return;
    }
    while let Some(chunk) = chunks.next() {
        let last = chunks.peek().is_none();
        let flags = if end_stream && last { flag::END_STREAM } else { 0 };
        write_head(out, chunk.len(), kind::DATA, flags, stream_id);
        out.extend_from_slice(chunk);
    }
}

/// `increment` is clamped to 1..=2^31-1.
pub(crate) fn write_window_update(out: &mut Vec<u8>, stream_id: u32, increment: u32) {
    write_head(out, 4, kind::WINDOW_UPDATE, 0, stream_id);
    out.extend_from_slice(&increment.clamp(1, MAX_WINDOW).to_be_bytes());
}

pub(crate) fn write_ping(out: &mut Vec<u8>, data: [u8; 8], ack: bool) {
    write_head(out, 8, kind::PING, if ack { flag::ACK } else { 0 }, 0);
    out.extend_from_slice(&data);
}

pub(crate) fn write_rst_stream(out: &mut Vec<u8>, stream_id: u32, code: ErrorCode) {
    write_head(out, 4, kind::RST_STREAM, 0, stream_id);
    out.extend_from_slice(&code.0.to_be_bytes());
}

/// GOAWAY; debug data is cut to fit a 16,384-byte frame.
pub(crate) fn write_goaway(out: &mut Vec<u8>, last_stream_id: u32, code: ErrorCode, debug: &[u8]) {
    let debug = debug.get(..debug.len().min(DEFAULT_MAX_FRAME_SIZE as usize - 8)).unwrap_or(&[]);
    write_head(out, 8 + debug.len(), kind::GOAWAY, 0, 0);
    out.extend_from_slice(&(last_stream_id & STREAM_MASK).to_be_bytes());
    out.extend_from_slice(&code.0.to_be_bytes());
    out.extend_from_slice(debug);
}

// ---------------------------------------------------------------- reader

fn block_of(f: &mut Frame) -> Option<&mut Vec<u8>> {
    match f {
        Frame::Headers { block, .. } | Frame::PushPromise { block, .. } => Some(block),
        _ => None,
    }
}

fn stream_of(f: &Frame) -> u32 {
    match f {
        Frame::Data { stream_id, .. }
        | Frame::Headers { stream_id, .. }
        | Frame::Priority { stream_id, .. }
        | Frame::RstStream { stream_id, .. }
        | Frame::PushPromise { stream_id, .. }
        | Frame::WindowUpdate { stream_id, .. } => *stream_id,
        Frame::Settings { .. } | Frame::Ping { .. } | Frame::GoAway { .. } => 0,
    }
}

/// Turns a byte stream from the peer (after the preface exchange) into frames. Feed it any
/// chunking; it yields the same frames. After a connection error it stays failed.
#[derive(Debug)]
pub(crate) struct FrameReader {
    buf: Vec<u8>,
    start: usize,
    max_frame_size: u32,
    max_header_block: usize,
    /// A HEADERS or PUSH_PROMISE waiting for its CONTINUATION frames.
    pending: Option<Frame>,
    failed: Option<H2Error>,
}

impl Default for FrameReader {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameReader {
    pub(crate) fn new() -> Self {
        Self::with_header_block_limit(DEFAULT_MAX_HEADER_LIST)
    }

    /// `max_header_block` bounds a header block joined from HEADERS + CONTINUATION frames.
    pub(crate) fn with_header_block_limit(max_header_block: usize) -> Self {
        FrameReader {
            buf: Vec::new(),
            start: 0,
            max_frame_size: DEFAULT_MAX_FRAME_SIZE,
            max_header_block,
            pending: None,
            failed: None,
        }
    }

    /// Call once the peer acknowledged our SETTINGS_MAX_FRAME_SIZE. Clamped to the legal range.
    pub(crate) fn set_max_frame_size(&mut self, size: u32) {
        self.max_frame_size = size.clamp(DEFAULT_MAX_FRAME_SIZE, MAX_MAX_FRAME_SIZE);
    }

    pub(crate) fn max_frame_size(&self) -> u32 {
        self.max_frame_size
    }

    /// Bytes received but not yet returned as frames.
    pub(crate) fn buffered(&self) -> usize {
        self.buf.len().saturating_sub(self.start)
    }

    /// Whether a header block is waiting for CONTINUATION frames.
    pub(crate) fn in_header_block(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn feed(&mut self, bytes: &[u8]) {
        if self.failed.is_some() {
            return;
        }
        if self.start > 0 && self.start.saturating_mul(2) >= self.buf.len() {
            self.buf.drain(..self.start.min(self.buf.len()));
            self.start = 0;
        }
        self.buf.extend_from_slice(bytes);
    }

    fn fail(&mut self, code: ErrorCode, reason: &'static str) -> Result<Option<Frame>, H2Error> {
        let e = H2Error::conn(code, reason);
        self.failed = Some(e);
        Err(e)
    }

    /// The next complete frame, `Ok(None)` if more bytes are needed. Unknown frame types are
    /// skipped. A stream-scoped error consumes its frame and the reader stays usable.
    pub(crate) fn next_frame(&mut self) -> Result<Option<Frame>, H2Error> {
        if let Some(e) = self.failed {
            return Err(e);
        }
        loop {
            let avail = self.buf.get(self.start..).unwrap_or(&[]);
            let Some(head) = avail.get(..FRAME_HEADER_LEN) else {
                return Ok(None);
            };
            let len = be32(head, 0).unwrap_or(0) >> 8;
            let ty = head.get(3).copied().unwrap_or(0);
            let flags = head.get(4).copied().unwrap_or(0);
            let sid = be32(head, 5).unwrap_or(0) & STREAM_MASK;
            if len > self.max_frame_size {
                return self.fail(ErrorCode::FRAME_SIZE_ERROR, "frame larger than max frame size");
            }
            let total = FRAME_HEADER_LEN + len as usize;
            let Some(payload) = avail.get(FRAME_HEADER_LEN..total) else {
                return Ok(None);
            };
            if let Some(pending) = &self.pending {
                if ty != kind::CONTINUATION || sid != stream_of(pending) {
                    return self.fail(ErrorCode::PROTOCOL_ERROR, "header block interrupted");
                }
            }
            match parse(ty, flags, sid, payload) {
                Err(e) => {
                    self.start += total;
                    if e.scope == Scope::Connection {
                        self.failed = Some(e);
                    }
                    return Err(e);
                }
                Ok(Raw::Skip) => self.start += total,
                Ok(Raw::Done(frame)) => {
                    self.start += total;
                    return Ok(Some(frame));
                }
                Ok(Raw::BlockStart { mut frame, end_headers }) => {
                    if block_of(&mut frame).is_some_and(|b| b.len() > self.max_header_block) {
                        return self.fail(ErrorCode::ENHANCE_YOUR_CALM, "header block too large");
                    }
                    self.start += total;
                    if end_headers {
                        return Ok(Some(frame));
                    }
                    self.pending = Some(frame);
                }
                Ok(Raw::Continuation { end_headers }) => {
                    let Some(mut frame) = self.pending.take() else {
                        return self.fail(ErrorCode::PROTOCOL_ERROR, "CONTINUATION without HEADERS");
                    };
                    let Some(block) = block_of(&mut frame) else {
                        return self.fail(ErrorCode::INTERNAL_ERROR, "pending frame has no block");
                    };
                    if block.len().saturating_add(payload.len()) > self.max_header_block {
                        return self.fail(ErrorCode::ENHANCE_YOUR_CALM, "header block too large");
                    }
                    // Every frame that keeps the block open must add to it, so the size limit
                    // also bounds how many frames a block can take: empty ones would otherwise
                    // keep the reader busy forever without ever reaching that limit.
                    if payload.is_empty() && !end_headers {
                        return self.fail(ErrorCode::ENHANCE_YOUR_CALM, "empty CONTINUATION frame");
                    }
                    block.extend_from_slice(payload);
                    self.start += total;
                    if end_headers {
                        return Ok(Some(frame));
                    }
                    self.pending = Some(frame);
                }
            }
        }
    }
}
