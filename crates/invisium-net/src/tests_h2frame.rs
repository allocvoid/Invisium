//! Tests of the HTTP/2 frame reader and writer (NET milestone 3c-1).

use crate::h2frame::{
    self, flag, kind, setting, ErrorCode, Frame, FrameReader, H2Error, Priority, Scope,
};
use crate::hpack;
use crate::tests_h2wire::Rng;

/// A frame as raw bytes, with no checks: the test's own builder.
pub(crate) fn raw(ty: u8, flags: u8, sid: u32, payload: &[u8]) -> Vec<u8> {
    let mut v = (payload.len() as u32).to_be_bytes()[1..].to_vec();
    v.push(ty);
    v.push(flags);
    v.extend_from_slice(&sid.to_be_bytes());
    v.extend_from_slice(payload);
    v
}

/// Everything the reader yields until it needs more bytes or fails the connection.
pub(crate) fn drain(r: &mut FrameReader) -> Vec<Result<Frame, H2Error>> {
    let mut out = Vec::new();
    loop {
        match r.next_frame() {
            Ok(Some(f)) => out.push(Ok(f)),
            Ok(None) => return out,
            Err(e) => {
                out.push(Err(e));
                if e.scope == Scope::Connection {
                    return out;
                }
            }
        }
    }
}

pub(crate) fn read_at_once(bytes: &[u8]) -> Vec<Result<Frame, H2Error>> {
    let mut r = FrameReader::new();
    r.feed(bytes);
    drain(&mut r)
}

pub(crate) fn read_in_chunks(bytes: &[u8], sizes: &mut dyn FnMut() -> usize) -> Vec<Result<Frame, H2Error>> {
    let mut r = FrameReader::new();
    let mut out = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let n = sizes().clamp(1, rest.len());
        r.feed(&rest[..n]);
        rest = &rest[n..];
        let got = drain(&mut r);
        let failed = got.iter().any(|g| matches!(g, Err(e) if e.scope == Scope::Connection));
        out.extend(got);
        if failed {
            break;
        }
    }
    out
}

fn valid_stream() -> (Vec<u8>, Vec<Frame>) {
    let mut b = Vec::new();
    b.extend(raw(kind::DATA, flag::PADDED | flag::END_STREAM, 1, &[2, b'h', b'i', 0, 0]));
    b.extend(raw(
        kind::HEADERS,
        flag::PADDED | flag::PRIORITY,
        3,
        &[1, 0x80, 0, 0, 1, 15, b'a', b'b', 0],
    ));
    b.extend(raw(kind::CONTINUATION, 0, 3, b"cd"));
    b.extend(raw(kind::CONTINUATION, flag::END_HEADERS, 3, b"ef"));
    b.extend(raw(kind::PRIORITY, 0, 5, &[0, 0, 0, 3, 7]));
    b.extend(raw(kind::RST_STREAM, 0, 5, &[0, 0, 0, 8]));
    let settings = [0, 1, 0, 0, 0x10, 0, 0, 5, 0, 0, 0x40, 0, 0, 0x99, 0xff, 0xff, 0xff, 0xff];
    b.extend(raw(kind::SETTINGS, 0, 0, &settings));
    b.extend(raw(kind::SETTINGS, flag::ACK, 0, &[]));
    b.extend(raw(0x42, 0xff, 7, b"zzz"));
    b.extend(raw(kind::PUSH_PROMISE, flag::END_HEADERS | flag::PADDED, 1, &[1, 0, 0, 0, 2, b'x', 0]));
    b.extend(raw(kind::PING, flag::ACK, 0, &[1, 2, 3, 4, 5, 6, 7, 8]));
    b.extend(raw(kind::GOAWAY, 0, 0, &[0x80, 0, 0, 9, 0, 0, 0, 0xb, b'b', b'y']));
    b.extend(raw(kind::WINDOW_UPDATE, 0, 0, &[0x80, 0, 0, 1]));
    b.extend(raw(kind::WINDOW_UPDATE, 0, 1, &[0, 0, 1, 0]));
    b.extend(raw(kind::HEADERS, flag::END_HEADERS | flag::END_STREAM, 0x8000_0007, b"q"));
    let frames = vec![
        Frame::Data { stream_id: 1, data: b"hi".to_vec(), end_stream: true, flow_len: 5 },
        Frame::Headers {
            stream_id: 3,
            block: b"abcdef".to_vec(),
            end_stream: false,
            priority: Some(Priority { dependency: 1, exclusive: true, weight: 15 }),
        },
        Frame::Priority {
            stream_id: 5,
            priority: Priority { dependency: 3, exclusive: false, weight: 7 },
        },
        Frame::RstStream { stream_id: 5, code: ErrorCode::CANCEL },
        Frame::Settings { ack: false, params: vec![(1, 4096), (5, 16384), (0x99, u32::MAX)] },
        Frame::Settings { ack: true, params: vec![] },
        Frame::PushPromise { stream_id: 1, promised_id: 2, block: b"x".to_vec() },
        Frame::Ping { ack: true, data: [1, 2, 3, 4, 5, 6, 7, 8] },
        Frame::GoAway { last_stream_id: 9, code: ErrorCode::ENHANCE_YOUR_CALM, debug: b"by".to_vec() },
        Frame::WindowUpdate { stream_id: 0, increment: 1 },
        Frame::WindowUpdate { stream_id: 1, increment: 256 },
        Frame::Headers { stream_id: 7, block: b"q".to_vec(), end_stream: true, priority: None },
    ];
    (b, frames)
}

#[test]
fn frames_every_type_parses() {
    let (bytes, frames) = valid_stream();
    let want: Vec<Result<Frame, H2Error>> = frames.into_iter().map(Ok).collect();
    assert_eq!(read_at_once(&bytes), want);
}

#[test]
fn frames_same_whatever_the_chunking() {
    let (bytes, _) = valid_stream();
    let whole = read_at_once(&bytes);
    assert_eq!(read_in_chunks(&bytes, &mut || 1), whole);
    for seed in 1..50u64 {
        let mut rng = Rng::new(seed);
        assert_eq!(read_in_chunks(&bytes, &mut || 1 + rng.below(40)), whole, "seed {seed}");
    }
}

fn err_of(bytes: &[u8]) -> H2Error {
    match read_at_once(bytes).into_iter().find_map(|r| r.err()) {
        Some(e) => e,
        None => panic!("no error for {bytes:02x?}"),
    }
}

#[test]
fn frames_each_rule_reports_scope_and_code() {
    use ErrorCode as E;
    let c = Scope::Connection;
    let mut too_big = raw(kind::DATA, 0, 1, &[]);
    too_big[..3].copy_from_slice(&[0x00, 0x40, 0x01]); // 16,385, no payload needed
    let headers_open = raw(kind::HEADERS, 0, 1, b"a");
    let cases: Vec<(Vec<u8>, Scope, ErrorCode)> = vec![
        (too_big, c, E::FRAME_SIZE_ERROR),
        (raw(kind::DATA, flag::PADDED, 1, &[5, 1, 2, 3, 4]), c, E::PROTOCOL_ERROR),
        (raw(kind::DATA, flag::PADDED, 1, &[]), c, E::FRAME_SIZE_ERROR),
        (raw(kind::DATA, 0, 0, b"x"), c, E::PROTOCOL_ERROR),
        (raw(kind::HEADERS, flag::END_HEADERS, 0, b"x"), c, E::PROTOCOL_ERROR),
        (raw(kind::HEADERS, flag::PRIORITY, 1, &[0, 0, 0, 2]), c, E::FRAME_SIZE_ERROR),
        (raw(kind::HEADERS, flag::PRIORITY | flag::END_HEADERS, 1, &[0, 0, 0, 1, 9]), c, E::PROTOCOL_ERROR),
        (raw(kind::HEADERS, flag::PADDED, 1, &[3, 1, 2]), c, E::PROTOCOL_ERROR),
        (raw(kind::PRIORITY, 0, 0, &[0, 0, 0, 1, 1]), c, E::PROTOCOL_ERROR),
        (raw(kind::PRIORITY, 0, 3, &[0, 0, 0, 1]), Scope::Stream(3), E::FRAME_SIZE_ERROR),
        (raw(kind::PRIORITY, 0, 3, &[0, 0, 0, 3, 1]), Scope::Stream(3), E::PROTOCOL_ERROR),
        (raw(kind::RST_STREAM, 0, 1, &[0, 0, 8]), c, E::FRAME_SIZE_ERROR),
        (raw(kind::RST_STREAM, 0, 0, &[0, 0, 0, 8]), c, E::PROTOCOL_ERROR),
        (raw(kind::SETTINGS, 0, 0, &[0, 1, 0, 0, 0]), c, E::FRAME_SIZE_ERROR),
        (raw(kind::SETTINGS, flag::ACK, 0, &[0, 1, 0, 0, 0, 0]), c, E::FRAME_SIZE_ERROR),
        (raw(kind::SETTINGS, 0, 1, &[]), c, E::PROTOCOL_ERROR),
        (raw(kind::SETTINGS, 0, 0, &[0, 2, 0, 0, 0, 2]), c, E::PROTOCOL_ERROR),
        (raw(kind::SETTINGS, 0, 0, &[0, 8, 0, 0, 0, 2]), c, E::PROTOCOL_ERROR),
        (raw(kind::SETTINGS, 0, 0, &[0, 4, 0x80, 0, 0, 0]), c, E::FLOW_CONTROL_ERROR),
        (raw(kind::SETTINGS, 0, 0, &[0, 5, 0, 0, 0x3f, 0xff]), c, E::PROTOCOL_ERROR),
        (raw(kind::SETTINGS, 0, 0, &[0, 5, 1, 0, 0, 0]), c, E::PROTOCOL_ERROR),
        (raw(kind::PUSH_PROMISE, flag::END_HEADERS, 0, &[0, 0, 0, 2]), c, E::PROTOCOL_ERROR),
        (raw(kind::PUSH_PROMISE, flag::END_HEADERS, 1, &[0, 0, 2]), c, E::FRAME_SIZE_ERROR),
        (raw(kind::PUSH_PROMISE, flag::END_HEADERS, 1, &[0x80, 0, 0, 0]), c, E::PROTOCOL_ERROR),
        (raw(kind::PING, 0, 0, &[0; 7]), c, E::FRAME_SIZE_ERROR),
        (raw(kind::PING, 0, 0, &[0; 9]), c, E::FRAME_SIZE_ERROR),
        (raw(kind::PING, 0, 1, &[0; 8]), c, E::PROTOCOL_ERROR),
        (raw(kind::GOAWAY, 0, 0, &[0; 7]), c, E::FRAME_SIZE_ERROR),
        (raw(kind::GOAWAY, 0, 1, &[0; 8]), c, E::PROTOCOL_ERROR),
        (raw(kind::WINDOW_UPDATE, 0, 0, &[0, 0, 0, 0, 1]), c, E::FRAME_SIZE_ERROR),
        (raw(kind::WINDOW_UPDATE, 0, 0, &[0x80, 0, 0, 0]), c, E::PROTOCOL_ERROR),
        (raw(kind::WINDOW_UPDATE, 0, 3, &[0, 0, 0, 0]), Scope::Stream(3), E::PROTOCOL_ERROR),
        (raw(kind::CONTINUATION, flag::END_HEADERS, 0, b"x"), c, E::PROTOCOL_ERROR),
        (raw(kind::CONTINUATION, flag::END_HEADERS, 1, b"x"), c, E::PROTOCOL_ERROR),
        ([headers_open.clone(), raw(kind::DATA, 0, 1, b"x")].concat(), c, E::PROTOCOL_ERROR),
        ([headers_open.clone(), raw(kind::CONTINUATION, 4, 3, b"x")].concat(), c, E::PROTOCOL_ERROR),
        ([headers_open.clone(), raw(0x42, 0, 1, b"x")].concat(), c, E::PROTOCOL_ERROR),
    ];
    for (i, (bytes, scope, code)) in cases.iter().enumerate() {
        let e = err_of(bytes);
        assert_eq!((e.scope, e.code), (*scope, *code), "case {i}: {}", e.reason);
    }
    // Padding exactly filling the payload is legal.
    let ok = read_at_once(&raw(kind::DATA, flag::PADDED, 1, &[4, 1, 2, 3, 4]));
    assert_eq!(ok, vec![Ok(Frame::Data { stream_id: 1, data: vec![], end_stream: false, flow_len: 5 })]);
    assert_eq!(setting::MAX_FRAME_SIZE, 5);
}

#[test]
fn frames_stream_error_keeps_reader_connection_error_poisons() {
    let mut r = FrameReader::new();
    r.feed(&raw(kind::PRIORITY, 0, 3, &[0, 0, 0, 1]));
    r.feed(&raw(kind::PING, 0, 0, &[0; 8]));
    assert_eq!(r.next_frame().unwrap_err().scope, Scope::Stream(3));
    assert_eq!(r.next_frame(), Ok(Some(Frame::Ping { ack: false, data: [0; 8] })));
    r.feed(&raw(kind::PING, 0, 1, &[0; 8]));
    let e = r.next_frame().unwrap_err();
    assert_eq!(e.scope, Scope::Connection);
    r.feed(&raw(kind::PING, 0, 0, &[0; 8]));
    assert_eq!(r.next_frame(), Err(e));
    assert_eq!(r.buffered(), 0);
}

#[test]
fn frames_max_frame_size_in_force() {
    let big = raw(kind::DATA, 0, 1, &vec![7; 16_384]);
    assert!(matches!(read_at_once(&big)[..], [Ok(Frame::Data { .. })]));
    let bigger = raw(kind::DATA, 0, 1, &vec![7; 20_000]);
    assert_eq!(err_of(&bigger).code, ErrorCode::FRAME_SIZE_ERROR);
    let mut r = FrameReader::new();
    r.set_max_frame_size(20_000);
    r.feed(&bigger);
    assert!(matches!(r.next_frame(), Ok(Some(Frame::Data { .. }))));
    r.set_max_frame_size(u32::MAX);
    assert_eq!(r.max_frame_size(), (1 << 24) - 1);
    r.set_max_frame_size(1);
    assert_eq!(r.max_frame_size(), 16_384);
}

#[test]
fn frames_endless_continuation_is_an_error_not_memory() {
    let mut r = FrameReader::with_header_block_limit(1000);
    r.feed(&raw(kind::HEADERS, 0, 1, &[b'h'; 100]));
    let mut result = Ok(None);
    for _ in 0..100 {
        r.feed(&raw(kind::CONTINUATION, 0, 1, &[b'c'; 100]));
        result = r.next_frame();
        if result.is_err() {
            break;
        }
        assert!(r.in_header_block());
    }
    let e = result.unwrap_err();
    assert_eq!((e.scope, e.code), (Scope::Connection, ErrorCode::ENHANCE_YOUR_CALM));
    // A single HEADERS frame above the limit is refused the same way.
    let mut r = FrameReader::with_header_block_limit(10);
    r.feed(&raw(kind::HEADERS, flag::END_HEADERS, 1, &[0; 11]));
    assert_eq!(r.next_frame().unwrap_err().code, ErrorCode::ENHANCE_YOUR_CALM);
    // Empty frames never reach the size limit, so one that keeps the block open is refused.
    let mut r = FrameReader::with_header_block_limit(1000);
    r.feed(&raw(kind::HEADERS, 0, 1, &[b'h'; 10]));
    assert!(matches!(r.next_frame(), Ok(None)));
    r.feed(&raw(kind::CONTINUATION, 0, 1, &[]));
    let e = r.next_frame().unwrap_err();
    assert_eq!((e.scope, e.code), (Scope::Connection, ErrorCode::ENHANCE_YOUR_CALM));
    // An empty one that ends the block is harmless.
    let mut r = FrameReader::with_header_block_limit(1000);
    r.feed(&raw(kind::HEADERS, 0, 1, &[b'h'; 10]));
    r.feed(&raw(kind::CONTINUATION, flag::END_HEADERS, 1, &[]));
    assert!(matches!(r.next_frame(), Ok(Some(_))));
}

// ---------------------------------------------------------------- writer

#[test]
fn writer_preface_and_settings_bytes() {
    let mut out = Vec::new();
    h2frame::write_preface(&mut out);
    h2frame::write_settings(
        &mut out,
        &[(setting::ENABLE_PUSH, 0), (setting::INITIAL_WINDOW_SIZE, 65_535)],
    );
    h2frame::write_settings_ack(&mut out);
    let mut want = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n".to_vec();
    want.extend_from_slice(&[0, 0, 12, 4, 0, 0, 0, 0, 0]);
    want.extend_from_slice(&[0, 2, 0, 0, 0, 0, 0, 4, 0, 0, 0xff, 0xff]);
    want.extend_from_slice(&[0, 0, 0, 4, 1, 0, 0, 0, 0]);
    assert_eq!(out, want);
}

#[test]
fn writer_splits_header_blocks_at_peer_frame_size() {
    let block: Vec<u8> = (0..40_000u32).map(|i| i as u8).collect();
    let mut out = Vec::new();
    h2frame::write_headers(&mut out, 5, &block, true, 16_384);
    // HEADERS 16,384 + CONTINUATION 16,384 + CONTINUATION 7,232 (END_HEADERS).
    assert_eq!(&out[..9], &[0, 0x40, 0, kind::HEADERS, flag::END_STREAM, 0, 0, 0, 5]);
    assert_eq!(&out[16_393..16_402], &[0, 0x40, 0, kind::CONTINUATION, 0, 0, 0, 0, 5]);
    assert_eq!(&out[32_786..32_795], &[0, 0x1c, 0x40, kind::CONTINUATION, 4, 0, 0, 0, 5]);
    assert_eq!(out.len(), 40_000 + 27);
    let want = Frame::Headers { stream_id: 5, block, end_stream: true, priority: None };
    assert_eq!(read_at_once(&out), vec![Ok(want)]);
    let mut out = Vec::new();
    h2frame::write_headers(&mut out, 1, &[], false, 0);
    assert_eq!(out, vec![0, 0, 0, kind::HEADERS, flag::END_HEADERS, 0, 0, 0, 1]);
}

/// Writes one random client frame; returns the frames a reader must see for it.
fn write_random(rng: &mut Rng, out: &mut Vec<u8>, peer_max: u32) -> Vec<Frame> {
    let sid = 1 + 2 * rng.below(1000) as u32;
    match rng.below(8) {
        0 => {
            let params: Vec<(u16, u32)> = (0..rng.below(6))
                .map(|_| match rng.below(4) {
                    0 => (setting::ENABLE_PUSH, rng.below(2) as u32),
                    1 => (setting::INITIAL_WINDOW_SIZE, rng.next() as u32 >> 1),
                    2 => (setting::MAX_FRAME_SIZE, 16_384 + rng.below(1 << 20) as u32),
                    _ => (setting::HEADER_TABLE_SIZE, rng.next() as u32),
                })
                .collect();
            h2frame::write_settings(out, &params);
            vec![Frame::Settings { ack: false, params }]
        }
        1 => {
            h2frame::write_settings_ack(out);
            vec![Frame::Settings { ack: true, params: vec![] }]
        }
        2 => {
            let n = rng.below(3) * rng.below(20_000);
            let block = rng.bytes(n);
            let end_stream = rng.below(2) == 0;
            h2frame::write_headers(out, sid, &block, end_stream, peer_max);
            vec![Frame::Headers { stream_id: sid, block, end_stream, priority: None }]
        }
        3 => {
            let n = rng.below(3) * rng.below(25_000);
            let data = rng.bytes(n);
            let end_stream = rng.below(2) == 0;
            h2frame::write_data(out, sid, &data, end_stream, peer_max);
            let size = peer_max as usize;
            let chunks: Vec<&[u8]> = if data.is_empty() { vec![&[]] } else { data.chunks(size).collect() };
            let last = chunks.len() - 1;
            chunks
                .into_iter()
                .enumerate()
                .map(|(i, c)| Frame::Data {
                    stream_id: sid,
                    data: c.to_vec(),
                    end_stream: end_stream && i == last,
                    flow_len: c.len() as u32,
                })
                .collect()
        }
        4 => {
            let increment = rng.next() as u32;
            let stream_id = sid * rng.below(2) as u32;
            h2frame::write_window_update(out, stream_id, increment);
            let increment = increment.clamp(1, (1 << 31) - 1);
            vec![Frame::WindowUpdate { stream_id, increment }]
        }
        5 => {
            let data: [u8; 8] = rng.bytes(8).try_into().unwrap();
            let ack = rng.below(2) == 0;
            h2frame::write_ping(out, data, ack);
            vec![Frame::Ping { ack, data }]
        }
        6 => {
            let code = ErrorCode(rng.below(16) as u32);
            h2frame::write_rst_stream(out, sid, code);
            vec![Frame::RstStream { stream_id: sid, code }]
        }
        _ => {
            let n = rng.below(30);
            let debug = rng.bytes(n);
            let code = ErrorCode(rng.next() as u32);
            h2frame::write_goaway(out, sid, code, &debug);
            vec![Frame::GoAway { last_stream_id: sid, code, debug }]
        }
    }
}

#[test]
fn writer_random_frames_read_back() {
    for seed in 0..40u64 {
        let mut rng = Rng::new(seed);
        let peer_max = if seed % 2 == 0 { 16_384 } else { 20_000 };
        let mut out = Vec::new();
        let mut want = Vec::new();
        for _ in 0..30 {
            want.extend(write_random(&mut rng, &mut out, peer_max).into_iter().map(Ok));
        }
        let mut r = FrameReader::new();
        r.set_max_frame_size(peer_max);
        r.feed(&out);
        assert_eq!(drain(&mut r), want, "seed {seed}");
        let mut r = FrameReader::new();
        r.set_max_frame_size(peer_max);
        let mut got = Vec::new();
        let mut rest = &out[..];
        while !rest.is_empty() {
            let n = (1 + rng.below(3000)).min(rest.len());
            r.feed(&rest[..n]);
            rest = &rest[n..];
            got.extend(drain(&mut r));
        }
        assert_eq!(got, want, "chunked, seed {seed}");
    }
}

// ---------------------------------------------------------------- hostile input

const SMALL_LIST: usize = 1024;
const SMALL_BLOCK: usize = 2048;

fn mutate(rng: &mut Rng, base: &[u8]) -> Vec<u8> {
    let mut v = base.to_vec();
    for _ in 0..1 + rng.below(4) {
        match rng.below(6) {
            0 if !v.is_empty() => {
                let i = rng.below(v.len());
                v[i] ^= 1 << rng.below(8);
            }
            1 if !v.is_empty() => {
                let i = rng.below(v.len());
                v[i] = rng.next() as u8;
            }
            2 => {
                let i = rng.below(v.len() + 1);
                v.insert(i, rng.next() as u8);
            }
            3 if !v.is_empty() => {
                let i = rng.below(v.len());
                v.remove(i);
            }
            4 => {
                let n = rng.below(v.len() + 1);
                v.truncate(n);
            }
            _ => {
                let n = rng.below(16);
                v.extend(rng.bytes(n));
            }
        }
    }
    v
}

/// Decodes a block and checks the bounds the decoder promises.
fn decode_checked(d: &mut hpack::Decoder, block: &[u8]) {
    match d.decode(block) {
        Ok(list) => {
            let size: usize = list.iter().map(|f| f.name.len() + f.value.len() + 32).sum();
            assert!(size <= d.max_list_size(), "list {size} over limit");
        }
        Err(e) => {
            if e.is_connection_error() {
                *d = hpack::Decoder::with_limits(4096, SMALL_LIST);
            }
        }
    }
    assert!(d.table().size() <= 4096);
}

/// Runs bytes through a reader in random chunks, and every header block through HPACK.
fn run_hostile(rng: &mut Rng, bytes: &[u8]) {
    let mut r = FrameReader::with_header_block_limit(SMALL_BLOCK);
    let mut d = hpack::Decoder::with_limits(4096, SMALL_LIST);
    let mut rest = bytes;
    while !rest.is_empty() {
        let n = (1 + rng.below(64)).min(rest.len());
        r.feed(&rest[..n]);
        rest = &rest[n..];
        for got in drain(&mut r) {
            match got {
                Ok(Frame::Headers { block, .. }) | Ok(Frame::PushPromise { block, .. }) => {
                    assert!(block.len() <= SMALL_BLOCK);
                    decode_checked(&mut d, &block);
                }
                Ok(Frame::Data { data, .. }) => assert!(data.len() <= 16_384),
                Ok(_) | Err(_) => {}
            }
        }
        assert!(r.buffered() <= bytes.len());
    }
}

/// Valid client-and-server style streams to truncate and mutate.
fn corpus() -> Vec<Vec<u8>> {
    let (valid, _) = valid_stream();
    let mut out = vec![valid];
    let mut rng = Rng::new(99);
    for _ in 0..4 {
        let mut bytes = Vec::new();
        for _ in 0..8 {
            write_random(&mut rng, &mut bytes, 16_384);
        }
        out.push(bytes);
    }
    let mut e = hpack::Encoder::new();
    let mut bytes = Vec::new();
    for _ in 0..6 {
        let list = crate::tests_h2wire::random_list(&mut rng);
        let refs: Vec<(&[u8], &[u8])> = list.iter().map(|(n, v)| (n.as_slice(), v.as_slice())).collect();
        let mut block = Vec::new();
        e.encode(&refs, &mut block);
        h2frame::write_headers(&mut bytes, 1, &block, false, 16_384);
    }
    out.push(bytes);
    out
}

#[test]
fn hostile_truncation_at_every_length() {
    let mut rng = Rng::new(3);
    for stream in corpus() {
        let full = read_at_once(&stream);
        for cut in 0..stream.len() {
            let got = read_at_once(&stream[..cut]);
            assert!(got.len() <= full.len());
            assert_eq!(got[..], full[..got.len()], "cut at {cut}");
            if cut % 7 == 0 {
                run_hostile(&mut rng, &stream[..cut]);
            }
        }
    }
    let blocks: Vec<Vec<u8>> = crate::tests_h2wire::C4.iter().map(|b| crate::tests_h2wire::hex(b)).collect();
    for (i, block) in blocks.iter().enumerate() {
        for cut in 0..block.len() {
            let mut d = hpack::Decoder::new();
            for earlier in &blocks[..i] {
                d.decode(earlier).unwrap();
            }
            let _ = d.decode(&block[..cut]);
        }
    }
}

#[test]
fn hostile_random_and_mutated_inputs() {
    let corpus = corpus();
    let mut rng = Rng::new(2024);
    let mut runs = 0usize;
    // Frame streams: mutated corpus and pure noise, header blocks decoded with small limits.
    for i in 0..60_000 {
        let input = if i % 4 == 0 {
            let n = rng.below(300);
            rng.bytes(n)
        } else {
            let pick = rng.below(corpus.len());
            mutate(&mut rng, &corpus[pick])
        };
        run_hostile(&mut rng, &input);
        runs += 1;
    }
    // Header blocks straight into one long-lived decoder.
    let mut e = hpack::Encoder::new();
    let mut d = hpack::Decoder::with_limits(4096, SMALL_LIST);
    let mut blocks: Vec<Vec<u8>> = Vec::new();
    for _ in 0..64 {
        let list = crate::tests_h2wire::random_list(&mut rng);
        let refs: Vec<(&[u8], &[u8])> = list.iter().map(|(n, v)| (n.as_slice(), v.as_slice())).collect();
        let mut block = Vec::new();
        e.encode(&refs, &mut block);
        blocks.push(block);
    }
    for i in 0..150_000 {
        let input = if i % 5 == 0 {
            let n = rng.below(64);
            rng.bytes(n)
        } else {
            let pick = rng.below(blocks.len());
            mutate(&mut rng, &blocks[pick])
        };
        decode_checked(&mut d, &input);
        runs += 1;
    }
    assert!(runs >= 200_000);
}
