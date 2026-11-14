//! Fuzz targets: the HTTP/2 frame reader (padding, priority, CONTINUATION joining, limits)
//! and the frame writer / reader round trip.

use crate::h2frame::{self, flag, kind, setting, ErrorCode, Frame, FrameReader, Scope};
use crate::hpack::Encoder;
use crate::tests_fuzz::{run, Mutator, Rng};

fn raw(ty: u8, flags: u8, sid: u32, payload: &[u8]) -> Vec<u8> {
    let mut v = (payload.len() as u32).to_be_bytes()[1..].to_vec();
    v.push(ty);
    v.push(flags);
    v.extend_from_slice(&sid.to_be_bytes());
    v.extend_from_slice(payload);
    v
}

fn padded(rng: &mut Rng, body: &[u8]) -> Vec<u8> {
    let pad = rng.below(20);
    let mut p = vec![pad as u8];
    p.extend_from_slice(body);
    p.extend(std::iter::repeat_n(0, pad));
    p
}

/// A plausible stream of server frames, valid as written.
fn frames_sample(rng: &mut Rng) -> Vec<u8> {
    let mut out = Vec::new();
    let mut enc = Encoder::new();
    for _ in 0..1 + rng.below(8) {
        let sid = *rng.pick(&[1u32, 3, 5, 0x7fff_ffff]);
        match rng.below(12) {
            0 => {
                let mut block = Vec::new();
                enc.encode(&[(b":status", b"200"), (b"content-type", b"text/html")], &mut block);
                h2frame::write_headers(&mut out, sid, &block, rng.one_in(2), *rng.pick(&[16_384, 5, 1]));
            }
            1 => {
                let n = rng.size(40_000);
                h2frame::write_data(&mut out, sid, &rng.bytes(n), rng.one_in(2), 16_384);
            }
            2 => {
                let n = rng.size(100);
                let body = padded(rng, &rng.clone().bytes(n));
                out.extend(raw(kind::DATA, flag::PADDED, sid, &body));
            }
            3 => {
                let mut p = vec![0, 0, 0, 3, 15];
                p.extend_from_slice(&[0x88]);
                let body = padded(rng, &p);
                out.extend(raw(kind::HEADERS, flag::PADDED | flag::PRIORITY | flag::END_HEADERS, sid, &body));
            }
            4 => h2frame::write_settings(&mut out, &[(setting::MAX_FRAME_SIZE, 16_384), (setting::INITIAL_WINDOW_SIZE, 65_535), (0x99, 7)]),
            5 => h2frame::write_settings_ack(&mut out),
            6 => h2frame::write_ping(&mut out, [1, 2, 3, 4, 5, 6, 7, 8], rng.one_in(2)),
            7 => h2frame::write_window_update(&mut out, *rng.pick(&[0, sid]), 1 + rng.below(1 << 20) as u32),
            8 => h2frame::write_rst_stream(&mut out, sid, ErrorCode::CANCEL),
            9 => h2frame::write_goaway(&mut out, sid, ErrorCode::NO_ERROR, b"debug"),
            10 => {
                let mut p = 2u32.to_be_bytes().to_vec();
                p.push(0x82);
                out.extend(raw(kind::PUSH_PROMISE, flag::END_HEADERS, sid, &p));
            }
            _ => out.extend(raw(0xfa, 0xff, sid, &[1, 2, 3])),
        }
    }
    out
}

const H2_LENS: &[u64] = &[16_384, 16_385, 65_535, 65_536, (1 << 24) - 1, 0x7fff_ffff, 0x8000_0000];

#[test]
fn fuzz_h2_frame_reader() {
    let m = Mutator { lens: H2_LENS, max_len: 200_000 };
    run(
        "h2frame",
        3000,
        1,
        |rng| {
            let (a, b) = (frames_sample(rng), frames_sample(rng));
            if rng.one_in(10) { a } else { m.mutate(rng, &a, &b) }
        },
        |input| {
            // The first byte picks the reader's limits and the chunking, so a replay is exact.
            let knob = input.first().copied().unwrap_or(0);
            let limit = [64 * 1024, 100, 0, 16_384][usize::from(knob & 3)];
            let mut r = FrameReader::with_header_block_limit(limit);
            if knob & 4 != 0 {
                r.set_max_frame_size(u32::MAX);
            }
            let max_frame = r.max_frame_size() as usize;
            let step = [usize::MAX, 1, 7, 4096][usize::from(knob >> 3 & 3)];
            let mut frames = 0usize;
            let mut failed = None;
            for chunk in input.chunks(step.min(input.len().max(1))) {
                r.feed(chunk);
                assert!(r.buffered() <= input.len(), "buffered more than was fed");
                loop {
                    match r.next_frame() {
                        Ok(None) => break,
                        Ok(Some(f)) => {
                            frames += 1;
                            match &f {
                                Frame::Data { data, flow_len, .. } => {
                                    assert!(data.len() <= max_frame && *flow_len as usize <= max_frame);
                                    assert!(data.len() <= *flow_len as usize);
                                }
                                Frame::Headers { block, .. } | Frame::PushPromise { block, .. } => {
                                    assert!(block.len() <= limit, "header block {} over {limit}", block.len());
                                }
                                Frame::GoAway { debug, .. } => assert!(debug.len() <= max_frame),
                                Frame::Settings { params, .. } => assert!(params.len() * 6 <= max_frame),
                                Frame::WindowUpdate { increment, .. } => {
                                    assert!(*increment >= 1 && *increment <= h2frame::MAX_WINDOW)
                                }
                                _ => {}
                            }
                        }
                        Err(e) => {
                            frames += 1;
                            if e.scope == Scope::Connection {
                                failed = Some(e);
                                break;
                            }
                        }
                    }
                    // Every result consumes at least one 9-byte frame header.
                    assert!(frames <= input.len() / 9 + 1, "more results than frames");
                }
                if let Some(e) = failed {
                    // A failed reader stays failed and ignores what follows.
                    assert_eq!(r.next_frame(), Err(e));
                    r.feed(&[0; 64]);
                    assert_eq!(r.next_frame(), Err(e));
                    break;
                }
            }
        },
    );
}

/// Every frame the writer produces reads back as the same frame.
#[test]
fn fuzz_h2_frame_round_trip() {
    run(
        "h2frame-roundtrip",
        3000,
        1,
        |rng| rng.next().to_be_bytes().to_vec(),
        |input| {
            let mut rng = Rng::new(u64::from_be_bytes(input.try_into().unwrap()));
            let mut out = Vec::new();
            let mut want = Vec::new();
            let peer_max = *rng.pick(&[0u32, 1, 16_384, 20_000, u32::MAX]);
            let sid = 1 + 2 * rng.below(1000) as u32;
            for _ in 0..1 + rng.below(6) {
                match rng.below(7) {
                    0 => {
                        let n = rng.size(70_000);
                        let data = rng.bytes(n);
                        let end = rng.one_in(2);
                        h2frame::write_data(&mut out, sid, &data, end, peer_max);
                        want.push(("data", data, end));
                    }
                    1 => {
                        let n = rng.size(40_000);
                        let block = rng.bytes(n);
                        let end = rng.one_in(2);
                        h2frame::write_headers(&mut out, sid, &block, end, peer_max);
                        want.push(("headers", block, end));
                    }
                    2 => {
                        let params: Vec<(u16, u32)> = (0..rng.size(3000))
                            .map(|_| (*rng.pick(&[1u16, 3, 6, 0x77]), rng.next() as u32))
                            .collect();
                        h2frame::write_settings(&mut out, &params);
                        let kept = params.len().min(16_384 / 6);
                        let bytes: Vec<u8> = params[..kept].iter().flat_map(|&(i, v)| [i.to_be_bytes().to_vec(), v.to_be_bytes().to_vec()].concat()).collect();
                        want.push(("settings", bytes, false));
                    }
                    3 => {
                        let inc = rng.next() as u32;
                        h2frame::write_window_update(&mut out, sid, inc);
                        want.push(("window", inc.clamp(1, h2frame::MAX_WINDOW).to_be_bytes().to_vec(), false));
                    }
                    4 => {
                        let d = rng.bytes(8);
                        h2frame::write_ping(&mut out, d.clone().try_into().unwrap(), false);
                        want.push(("ping", d, false));
                    }
                    5 => {
                        let n = rng.size(20_000);
                        let debug = rng.bytes(n);
                        h2frame::write_goaway(&mut out, sid, ErrorCode(7), &debug);
                        want.push(("goaway", debug[..debug.len().min(16_384 - 8)].to_vec(), false));
                    }
                    _ => {
                        let code = rng.next() as u32;
                        h2frame::write_rst_stream(&mut out, sid, ErrorCode(code));
                        want.push(("rst", code.to_be_bytes().to_vec(), false));
                    }
                }
            }
            let mut r = FrameReader::with_header_block_limit(1 << 20);
            r.set_max_frame_size(peer_max);
            r.feed(&out);
            let mut got: Vec<(&str, Vec<u8>, bool)> = Vec::new();
            while let Some(f) = r.next_frame().expect("writer output must read back") {
                let item = match f {
                    Frame::Data { data, end_stream, stream_id, .. } => {
                        assert_eq!(stream_id, sid);
                        if let Some(last) = got.last_mut().filter(|l| l.0 == "data" && !l.2) {
                            last.1.extend_from_slice(&data);
                            last.2 = end_stream;
                            continue;
                        }
                        ("data", data, end_stream)
                    }
                    Frame::Headers { block, end_stream, .. } => ("headers", block, end_stream),
                    Frame::Settings { params, ack: false } => {
                        ("settings", params.iter().flat_map(|&(i, v)| [i.to_be_bytes().to_vec(), v.to_be_bytes().to_vec()].concat()).collect(), false)
                    }
                    Frame::WindowUpdate { increment, .. } => ("window", increment.to_be_bytes().to_vec(), false),
                    Frame::Ping { data, ack: false } => ("ping", data.to_vec(), false),
                    Frame::GoAway { debug, last_stream_id, .. } => {
                        assert_eq!(last_stream_id, sid);
                        ("goaway", debug, false)
                    }
                    Frame::RstStream { code, .. } => ("rst", code.0.to_be_bytes().to_vec(), false),
                    other => panic!("unexpected frame {other:?}"),
                };
                got.push(item);
            }
            assert_eq!(r.buffered(), 0);
            // Data written without END_STREAM followed by more data merges; compare likewise.
            let mut merged: Vec<(&str, Vec<u8>, bool)> = Vec::new();
            for w in want {
                if let Some(last) = merged.last_mut().filter(|l| l.0 == "data" && !l.2 && w.0 == "data") {
                    last.1.extend_from_slice(&w.1);
                    last.2 = w.2;
                    continue;
                }
                merged.push(w);
            }
            assert!(got == merged, "round trip differs");
        },
    );
}
