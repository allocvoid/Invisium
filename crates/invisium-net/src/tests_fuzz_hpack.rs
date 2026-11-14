//! Fuzz targets: HPACK decoder (with the HTTP/2 response field checks behind it), HPACK
//! encode/decode round trip, Huffman decoding and round trip.

use crate::h2client::{content_length_of, response_fields};
use crate::hpack::{Decoder, Encoder, HeaderField};
use crate::huffman;
use crate::tests_fuzz::{assert_scales, run, Mutator, Rng};

const NAMES: &[&[u8]] = &[
    b":status", b"content-length", b"content-type", b"set-cookie", b"cookie", b"authorization",
    b"location", b"cache-control", b"x-custom", b"date", b"", b"Upper", b"te", b"connection",
];

fn random_list(rng: &mut Rng) -> Vec<(Vec<u8>, Vec<u8>)> {
    (0..rng.size(20))
        .map(|_| {
            let name = if rng.one_in(4) {
                let n = 1 + rng.size(30);
                (0..n).map(|_| b'a' + rng.below(26) as u8).collect()
            } else {
                rng.pick(NAMES).to_vec()
            };
            let most = if rng.one_in(20) { 5000 } else { 40 };
            let n = rng.size(most);
            let value = if rng.one_in(2) { rng.bytes(n) } else { (0..n).map(|_| b' ' + rng.below(95) as u8).collect() };
            (name, value)
        })
        .collect()
}

fn encode_blocks(rng: &mut Rng) -> Vec<Vec<u8>> {
    let mut enc = Encoder::new();
    enc.set_huffman(rng.one_in(2));
    (0..1 + rng.below(4))
        .map(|_| {
            if rng.one_in(4) {
                enc.set_peer_table_size(rng.below(5000) as u32);
            }
            let list = random_list(rng);
            let refs: Vec<(&[u8], &[u8])> = list.iter().map(|(n, v)| (n.as_slice(), v.as_slice())).collect();
            let mut out = Vec::new();
            enc.encode(&refs, &mut out);
            out
        })
        .collect()
}

/// Blocks framed as [u16 length][bytes]; a bad prefix leaves the rest as one block.
fn frame_blocks(blocks: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for b in blocks {
        out.extend_from_slice(&(b.len().min(0xffff) as u16).to_be_bytes());
        out.extend_from_slice(&b[..b.len().min(0xffff)]);
    }
    out
}

fn split_blocks(mut input: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    while input.len() >= 2 {
        let n = usize::from(u16::from_be_bytes([input[0], input[1]]));
        let rest = &input[2..];
        let take = n.min(rest.len());
        out.push(&rest[..take]);
        input = &rest[take..];
    }
    out
}

fn list_size(fields: &[HeaderField]) -> usize {
    fields.iter().map(|f| f.name.len() + f.value.len() + 32).sum()
}

#[test]
fn fuzz_hpack_decoder() {
    let m = Mutator { lens: &[4096, 4097, 0x7f, 0x80, 0xffff_ffff], max_len: 100_000 };
    run(
        "hpack",
        3000,
        1,
        |rng| {
            let mut blocks = encode_blocks(rng);
            if !rng.one_in(10) {
                let i = rng.below(blocks.len());
                let other = blocks[rng.below(blocks.len())].clone();
                blocks[i] = m.mutate(rng, &blocks[i], &other);
            }
            let mut input = vec![rng.next() as u8];
            input.extend(frame_blocks(&blocks));
            input
        },
        |input| {
            let knob = input.first().copied().unwrap_or(0);
            let table = [4096usize, 0, 100, 65_536][usize::from(knob & 3)];
            let list = [64 * 1024usize, 0, 200, 1 << 20][usize::from(knob >> 2 & 3)];
            let mut dec = Decoder::with_limits(table, list);
            for block in split_blocks(input.get(1..).unwrap_or(&[])) {
                let r = dec.decode(block);
                assert!(dec.table().size() <= table, "table {} over {table}", dec.table().size());
                assert!(dec.table().size() <= dec.table().max_size());
                let Ok(fields) = r else {
                    if r.as_ref().is_err_and(|e| e.is_connection_error()) {
                        break; // the connection ends; the table is out of sync
                    }
                    continue;
                };
                assert!(list_size(&fields) <= list, "list {} over {list}", list_size(&fields));
                for trailers in [false, true] {
                    if let Ok((_, headers)) = response_fields(&fields, trailers) {
                        let _ = content_length_of(&headers);
                    }
                }
            }
        },
    );
}

fn sensitive(name: &[u8]) -> bool {
    [&b"cookie"[..], b"authorization", b"proxy-authorization"].iter().any(|s| name.eq_ignore_ascii_case(s))
}

#[test]
fn fuzz_hpack_round_trip() {
    run(
        "hpack-roundtrip",
        2000,
        1,
        |rng| rng.next().to_be_bytes().to_vec(),
        |input| {
            let mut rng = Rng::new(u64::from_be_bytes(input.try_into().unwrap()));
            let mut enc = Encoder::new();
            enc.set_huffman(rng.one_in(2));
            let mut dec = Decoder::with_limits(4096, usize::MAX);
            for _ in 0..1 + rng.below(6) {
                if rng.one_in(3) {
                    enc.set_peer_table_size(rng.below(6000) as u32);
                }
                let list = random_list(&mut rng);
                let refs: Vec<(&[u8], &[u8])> = list.iter().map(|(n, v)| (n.as_slice(), v.as_slice())).collect();
                let mut block = Vec::new();
                enc.encode(&refs, &mut block);
                let got = dec.decode(&block).expect("encoder output decodes");
                assert_eq!(got.len(), list.len());
                for (f, (n, v)) in got.iter().zip(&list) {
                    assert!(&f.name == n && &f.value == v, "field differs");
                    assert_eq!(f.never_indexed, sensitive(n));
                }
                // Both ends keep identical tables.
                assert_eq!(dec.table().len(), enc.table().len());
                assert_eq!(dec.table().size(), enc.table().size());
            }
        },
    );
}

#[test]
fn fuzz_huffman() {
    let m = Mutator { lens: &[], max_len: 20_000 };
    run(
        "huffman",
        5000,
        1,
        |rng| {
            let n = rng.size(3000);
            let plain = rng.bytes(n);
            match rng.below(3) {
                0 => plain,
                _ => {
                    let mut enc = Vec::new();
                    huffman::encode(&plain, &mut enc);
                    m.mutate(rng, &enc, &plain)
                }
            }
        },
        |input| {
            // Decoding: no panic, and the shortest code is 5 bits.
            let mut out = Vec::new();
            if huffman::decode(input, &mut out).is_ok() {
                assert!(out.len() <= input.len() * 8 / 5, "{} symbols from {} bytes", out.len(), input.len());
            }
            // Round trip of the input taken as plain text.
            let mut enc = Vec::new();
            huffman::encode(input, &mut enc);
            assert_eq!(enc.len(), huffman::encoded_len(input));
            let mut back = Vec::new();
            huffman::decode(&enc, &mut back).expect("encoder output decodes");
            assert!(back == input, "round trip differs");
        },
    );
}

#[test]
fn hpack_decoding_work_is_linear() {
    // Literal fields with incremental indexing churn the dynamic table on every field.
    let block = |n: usize| {
        let mut b = Vec::with_capacity(n * 6);
        for i in 0..n {
            b.extend_from_slice(&[0x40, 0x02, b'a' + (i % 26) as u8, b'b', 0x01, b'v']);
        }
        b
    };
    let (small, large) = (block(5_000), block(40_000));
    assert_scales("hpack table churn", 1, 24.0, |k| {
        let mut d = Decoder::with_limits(4096, usize::MAX);
        let _ = d.decode(if k == 1 { &small } else { &large });
    });
}
