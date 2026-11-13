//! Tests of the HTTP/2 wire layer: Huffman, HPACK and frames (NET milestone 3c-1).

use crate::hpack::{self, Decoder, HeaderField, HpackError};
use crate::huffman::{self, HuffmanError};

/// Parses hex with optional whitespace.
pub(crate) fn hex(s: &str) -> Vec<u8> {
    let digits: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    assert!(digits.len().is_multiple_of(2), "odd hex");
    digits
        .chunks(2)
        .map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).unwrap())
        .collect()
}

/// Small deterministic generator (xorshift64*), so failures reproduce.
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    pub(crate) fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    pub(crate) fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next() % n as u64) as usize
        }
    }
    pub(crate) fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }
}

// ---------------------------------------------------------------- Huffman

#[test]
fn huffman_table_is_canonical_and_complete() {
    // Appendix B is a canonical code: sorted by (length, symbol), each code is the previous
    // code plus one, shifted left by the growth in length. Every typo breaks this chain.
    let mut syms: Vec<usize> = (0..257).collect();
    syms.sort_by_key(|&s| (huffman::TABLE[s].1, s));
    let mut next: u64 = 0;
    let mut prev_len = huffman::TABLE[syms[0]].1;
    for &s in &syms {
        let (code, len) = huffman::TABLE[s];
        next <<= len - prev_len;
        assert_eq!(u64::from(code), next, "symbol {s}");
        next += 1;
        prev_len = len;
    }
    // Complete (Kraft sum exactly one): the counter ran off the end of 30-bit codes.
    assert_eq!(prev_len, 30);
    assert_eq!(next, 1 << 30);
    assert_eq!(huffman::TABLE[256], (0x3fff_ffff, 30));
}

#[test]
fn huffman_appendix_c_strings() {
    let cases: &[(&str, &str)] = &[
        ("www.example.com", "f1e3 c2e5 f23a 6ba0 ab90 f4ff"),
        ("no-cache", "a8eb 1064 9cbf"),
        ("custom-key", "25a8 49e9 5ba9 7d7f"),
        ("custom-value", "25a8 49e9 5bb8 e8b4 bf"),
        ("302", "6402"),
        ("307", "640e ff"),
        ("private", "aec3 771a 4b"),
        ("Mon, 21 Oct 2013 20:13:21 GMT", "d07a be94 1054 d444 a820 0595 040b 8166 e082 a62d 1bff"),
        ("Mon, 21 Oct 2013 20:13:22 GMT", "d07a be94 1054 d444 a820 0595 040b 8166 e084 a62d 1bff"),
        ("https://www.example.com", "9d29 ad17 1863 c78f 0b97 c8e9 ae82 ae43 d3"),
        ("gzip", "9bd9 ab"),
        (
            "foo=ASDJKHQKBZXOQWEOPIUAXQWEOIU; max-age=3600; version=1",
            "94e7 821d d7f2 e6c7 b335 dfdf cd5b 3960 d5af 2708 7f36 72c1 ab27 0fb5 291f 9587 \
             3160 65c0 03ed 4ee5 b106 3d50 07",
        ),
    ];
    for &(text, coded) in cases {
        let coded = hex(coded);
        let mut out = Vec::new();
        huffman::encode(text.as_bytes(), &mut out);
        assert_eq!(out, coded, "encode {text}");
        assert_eq!(huffman::encoded_len(text.as_bytes()), coded.len());
        let mut back = Vec::new();
        huffman::decode(&coded, &mut back).unwrap();
        assert_eq!(back, text.as_bytes(), "decode {text}");
    }
}

#[test]
fn huffman_round_trips_every_byte() {
    for b in 0..=255u8 {
        for n in 1..=3 {
            let input = vec![b; n];
            let mut coded = Vec::new();
            huffman::encode(&input, &mut coded);
            let mut back = Vec::new();
            huffman::decode(&coded, &mut back).unwrap();
            assert_eq!(back, input, "byte {b} x{n}");
        }
    }
    let all: Vec<u8> = (0..=255u8).chain((0..=255u8).rev()).collect();
    let mut coded = Vec::new();
    huffman::encode(&all, &mut coded);
    assert_eq!(coded.len(), huffman::encoded_len(&all));
    let mut back = Vec::new();
    huffman::decode(&coded, &mut back).unwrap();
    assert_eq!(back, all);
}

#[test]
fn huffman_rejects_bad_strings() {
    let mut out = Vec::new();
    assert_eq!(huffman::decode(&[0xff; 4], &mut out), Err(HuffmanError::EosInString));
    out.clear();
    // 'a' (00011) then eleven one bits of padding.
    assert_eq!(huffman::decode(&[0x1f, 0xff], &mut out), Err(HuffmanError::PaddingTooLong));
    out.clear();
    // '0' (00000) then three zero bits of padding.
    assert_eq!(huffman::decode(&[0x00], &mut out), Err(HuffmanError::InvalidPadding));
    out.clear();
    assert_eq!(huffman::decode(&[], &mut out), Ok(()));
    assert!(out.is_empty());
}

#[test]
fn huffman_random_input_never_panics() {
    let mut rng = Rng::new(7);
    for _ in 0..20_000 {
        let n = rng.below(40);
        let input = rng.bytes(n);
        let mut out = Vec::new();
        let _ = huffman::decode(&input, &mut out);
        assert!(out.len() <= input.len() * 8 / 5 + 1);
    }
}

// ---------------------------------------------------------------- HPACK decoder

fn fields(list: &[(&str, &str)]) -> Vec<HeaderField> {
    list.iter()
        .map(|&(n, v)| HeaderField {
            name: n.as_bytes().to_vec(),
            value: v.as_bytes().to_vec(),
            never_indexed: false,
        })
        .collect()
}

fn table_of(t: &hpack::DynamicTable) -> Vec<(String, String)> {
    (0..t.len())
        .map(|i| {
            let (n, v) = t.get(i).unwrap();
            (String::from_utf8_lossy(n).into_owned(), String::from_utf8_lossy(v).into_owned())
        })
        .collect()
}

fn owned(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter().map(|&(n, v)| (n.to_string(), v.to_string())).collect()
}

#[test]
fn hpack_integer_examples_c1() {
    let mut pos = 0;
    assert_eq!(hpack::decode_int(&[0x0a], &mut pos, 5), Ok(10));
    let mut pos = 0;
    assert_eq!(hpack::decode_int(&[0x1f, 0x9a, 0x0a], &mut pos, 5), Ok(1337));
    assert_eq!(pos, 3);
    let mut pos = 0;
    assert_eq!(hpack::decode_int(&[0x2a], &mut pos, 8), Ok(42));
    let mut pos = 0;
    assert_eq!(hpack::decode_int(&[0x1f, 0x9a], &mut pos, 5), Err(HpackError::Truncated));
    let mut pos = 0;
    let long = [0x1f, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01];
    assert_eq!(hpack::decode_int(&long, &mut pos, 5), Err(HpackError::IntegerOverflow));
    let mut pos = 0;
    let zeros = [0x1f, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x00];
    assert_eq!(hpack::decode_int(&zeros, &mut pos, 5), Err(HpackError::IntegerOverflow));
}

#[test]
fn hpack_decode_c2_literals() {
    let mut d = Decoder::new();
    let got = d.decode(&hex("400a 6375 7374 6f6d 2d6b 6579 0d63 7573 746f 6d2d 6865 6164 6572"));
    assert_eq!(got.unwrap(), fields(&[("custom-key", "custom-header")]));
    assert_eq!(table_of(d.table()), owned(&[("custom-key", "custom-header")]));
    assert_eq!(d.table().size(), 55);

    let mut d = Decoder::new();
    let got = d.decode(&hex("040c 2f73 616d 706c 652f 7061 7468")).unwrap();
    assert_eq!(got, fields(&[(":path", "/sample/path")]));
    assert_eq!(d.table().len(), 0);

    let mut d = Decoder::new();
    let got = d.decode(&hex("1008 7061 7373 776f 7264 0673 6563 7265 74")).unwrap();
    let mut want = fields(&[("password", "secret")]);
    want[0].never_indexed = true;
    assert_eq!(got, want);
    assert_eq!(d.table().len(), 0);

    let mut d = Decoder::new();
    assert_eq!(d.decode(&[0x82]).unwrap(), fields(&[(":method", "GET")]));
    assert_eq!(d.table().len(), 0);
}

pub(crate) const C3: [&str; 3] = [
    "8286 8441 0f77 7777 2e65 7861 6d70 6c65 2e63 6f6d",
    "8286 84be 5808 6e6f 2d63 6163 6865",
    "8287 85bf 400a 6375 7374 6f6d 2d6b 6579 0c63 7573 746f 6d2d 7661 6c75 65",
];
pub(crate) const C4: [&str; 3] = [
    "8286 8441 8cf1 e3c2 e5f2 3a6b a0ab 90f4 ff",
    "8286 84be 5886 a8eb 1064 9cbf",
    "8287 85bf 4088 25a8 49e9 5ba9 7d7f 8925 a849 e95b b8e8 b4bf",
];

pub(crate) fn request_lists() -> [Vec<(&'static str, &'static str)>; 3] {
    let base = [(":method", "GET"), (":scheme", "http"), (":path", "/")];
    let auth = (":authority", "www.example.com");
    let mut r1 = base.to_vec();
    r1.push(auth);
    let mut r2 = r1.clone();
    r2.push(("cache-control", "no-cache"));
    let r3 = vec![
        (":method", "GET"),
        (":scheme", "https"),
        (":path", "/index.html"),
        auth,
        ("custom-key", "custom-value"),
    ];
    [r1, r2, r3]
}

pub(crate) fn request_tables() -> [Vec<(String, String)>; 3] {
    let t1 = owned(&[(":authority", "www.example.com")]);
    let t2 = owned(&[("cache-control", "no-cache"), (":authority", "www.example.com")]);
    let t3 = owned(&[
        ("custom-key", "custom-value"),
        ("cache-control", "no-cache"),
        (":authority", "www.example.com"),
    ]);
    [t1, t2, t3]
}

#[test]
fn hpack_decode_c3_c4_requests() {
    for blocks in [C3, C4] {
        let mut d = Decoder::new();
        let lists = request_lists();
        let tables = request_tables();
        let sizes = [57, 110, 164];
        for i in 0..3 {
            assert_eq!(d.decode(&hex(blocks[i])).unwrap(), fields(&lists[i]), "request {i}");
            assert_eq!(table_of(d.table()), tables[i]);
            assert_eq!(d.table().size(), sizes[i]);
        }
    }
}

const DATE1: &str = "Mon, 21 Oct 2013 20:13:21 GMT";
const DATE2: &str = "Mon, 21 Oct 2013 20:13:22 GMT";
const LOC: &str = "https://www.example.com";
const COOKIE: &str = "foo=ASDJKHQKBZXOQWEOPIUAXQWEOIU; max-age=3600; version=1";

#[test]
fn hpack_decode_c5_c6_responses_with_eviction() {
    let c5 = [
        "4803 3330 3258 0770 7269 7661 7465 611d 4d6f 6e2c 2032 3120 4f63 7420 3230 3133 \
         2032 303a 3133 3a32 3120 474d 546e 1768 7474 7073 3a2f 2f77 7777 2e65 7861 6d70 \
         6c65 2e63 6f6d",
        "4803 3330 37c1 c0bf",
        "88c1 611d 4d6f 6e2c 2032 3120 4f63 7420 3230 3133 2032 303a 3133 3a32 3220 474d \
         54c0 5a04 677a 6970 7738 666f 6f3d 4153 444a 4b48 514b 425a 584f 5157 454f 5049 \
         5541 5851 5745 4f49 553b 206d 6178 2d61 6765 3d33 3630 303b 2076 6572 7369 6f6e \
         3d31",
    ];
    let c6 = [
        "4882 6402 5885 aec3 771a 4b61 96d0 7abe 9410 54d4 44a8 2005 9504 0b81 66e0 82a6 \
         2d1b ff6e 919d 29ad 1718 63c7 8f0b 97c8 e9ae 82ae 43d3",
        "4883 640e ffc1 c0bf",
        "88c1 6196 d07a be94 1054 d444 a820 0595 040b 8166 e084 a62d 1bff c05a 839b d9ab \
         77ad 94e7 821d d7f2 e6c7 b335 dfdf cd5b 3960 d5af 2708 7f36 72c1 ab27 0fb5 291f \
         9587 3160 65c0 03ed 4ee5 b106 3d50 07",
    ];
    let lists = [
        vec![(":status", "302"), ("cache-control", "private"), ("date", DATE1), ("location", LOC)],
        vec![(":status", "307"), ("cache-control", "private"), ("date", DATE1), ("location", LOC)],
        vec![
            (":status", "200"),
            ("cache-control", "private"),
            ("date", DATE2),
            ("location", LOC),
            ("content-encoding", "gzip"),
            ("set-cookie", COOKIE),
        ],
    ];
    let tables = [
        owned(&[("location", LOC), ("date", DATE1), ("cache-control", "private"), (":status", "302")]),
        owned(&[(":status", "307"), ("location", LOC), ("date", DATE1), ("cache-control", "private")]),
        owned(&[("set-cookie", COOKIE), ("content-encoding", "gzip"), ("date", DATE2)]),
    ];
    let sizes = [222, 222, 215];
    for blocks in [c5, c6] {
        let mut d = Decoder::with_limits(256, hpack::DEFAULT_MAX_HEADER_LIST);
        for i in 0..3 {
            assert_eq!(d.decode(&hex(blocks[i])).unwrap(), fields(&lists[i]), "response {i}");
            assert_eq!(table_of(d.table()), tables[i], "table after {i}");
            assert_eq!(d.table().size(), sizes[i]);
        }
    }
}

#[test]
fn hpack_decode_errors() {
    let mut d = Decoder::new();
    assert_eq!(d.decode(&[0x80]), Err(HpackError::InvalidIndex));
    assert_eq!(d.decode(&[0xbe]), Err(HpackError::InvalidIndex)); // 62, table empty
    assert_eq!(d.decode(&[0x40, 0x03, b'a']), Err(HpackError::Truncated));
    // Size update after a field, a third one, and one above the advertised size.
    assert_eq!(d.decode(&[0x82, 0x20]), Err(HpackError::TableSizeUpdateMisplaced));
    assert_eq!(d.decode(&[0x20, 0x20, 0x20]), Err(HpackError::TableSizeUpdateMisplaced));
    assert!(d.decode(&[0x20, 0x3f, 0xe1, 0x1f, 0x82]).is_ok()); // 4096 exactly
    assert_eq!(d.decode(&[0x3f, 0xe2, 0x1f]), Err(HpackError::TableSizeTooLarge));
    // Huffman errors inside a literal.
    let eos = [0x00, 0x01, b'a', 0x84, 0xff, 0xff, 0xff, 0xff];
    assert_eq!(d.decode(&eos), Err(HpackError::Huffman(HuffmanError::EosInString)));
    let pad = [0x00, 0x01, b'a', 0x81, 0x00];
    assert_eq!(d.decode(&pad), Err(HpackError::Huffman(HuffmanError::InvalidPadding)));
    assert!(HpackError::Truncated.is_connection_error());
    assert!(!HpackError::HeaderListTooLarge.is_connection_error());
}

#[test]
fn hpack_list_limit_stops_expansion_and_keeps_table_in_sync() {
    // One 4,000-byte entry, then a block of 1-byte references to it.
    let mut d = Decoder::with_limits(4096, 16 * 1024);
    let mut block = vec![0x40, 0x01, b'x', 0x7f, 0xa1, 0x1e]; // value length 127 + 3873
    block.extend(std::iter::repeat_n(b'v', 4000));
    assert_eq!(d.decode(&block).unwrap().len(), 1);
    let refs = vec![0xbe; 1000];
    assert_eq!(d.decode(&refs), Err(HpackError::HeaderListTooLarge));
    // The table is intact: a later block still resolves index 62.
    assert_eq!(d.decode(&[0xbe]).unwrap()[0].value.len(), 4000);
    // An insertion in an over-limit block still updates the table.
    let mut over = vec![0xbe; 10];
    over.extend_from_slice(&[0x40, 0x01, b'y', 0x01, b'z']);
    assert_eq!(d.decode(&over), Err(HpackError::HeaderListTooLarge));
    assert_eq!(d.decode(&[0xbe]).unwrap(), fields(&[("y", "z")]));
}

// ---------------------------------------------------------------- HPACK encoder

fn as_refs<'a>(list: &'a [(&'a str, &'a str)]) -> Vec<(&'a [u8], &'a [u8])> {
    list.iter().map(|&(n, v)| (n.as_bytes(), v.as_bytes())).collect()
}

#[test]
fn hpack_integer_encoding_c1() {
    let mut out = Vec::new();
    hpack::encode_int(&mut out, 0, 5, 10);
    hpack::encode_int(&mut out, 0, 5, 1337);
    hpack::encode_int(&mut out, 0, 8, 42);
    assert_eq!(out, vec![0x0a, 0x1f, 0x9a, 0x0a, 0x2a]);
}

#[test]
fn hpack_encode_c3_c4_requests() {
    for (huffman_on, blocks) in [(false, C3), (true, C4)] {
        let mut e = hpack::Encoder::new();
        e.set_huffman(huffman_on);
        let lists = request_lists();
        let tables = request_tables();
        for i in 0..3 {
            let mut out = Vec::new();
            e.encode(&as_refs(&lists[i]), &mut out);
            assert_eq!(out, hex(blocks[i]), "huffman {huffman_on} request {i}");
            assert_eq!(table_of(e.table()), tables[i]);
        }
    }
}

#[test]
fn hpack_encoder_never_indexes_credentials() {
    let mut e = hpack::Encoder::new();
    e.set_huffman(false);
    let list = [("cookie", "a=b"), ("Authorization", "Basic x"), ("proxy-authorization", "y")];
    let mut out = Vec::new();
    e.encode(&as_refs(&list), &mut out);
    let mut want = vec![0x1f, 0x11, 0x03];
    want.extend_from_slice(b"a=b");
    want.extend_from_slice(&[0x10, 0x0d]);
    want.extend_from_slice(b"Authorization");
    want.push(0x07);
    want.extend_from_slice(b"Basic x");
    want.extend_from_slice(&[0x1f, 0x22, 0x01, b'y']);
    assert_eq!(out, want);
    assert_eq!(e.table().len(), 0);
    let got = Decoder::new().decode(&out).unwrap();
    assert!(got.iter().all(|f| f.never_indexed));
}

#[test]
fn hpack_encoder_signals_table_size_changes() {
    let mut e = hpack::Encoder::new();
    let mut d = Decoder::new();
    let list = [("x-a", "1"), ("x-b", "2")];
    let mut out = Vec::new();
    e.set_peer_table_size(100);
    e.set_peer_table_size(1 << 20); // clamped to 4,096
    e.encode(&as_refs(&list), &mut out);
    assert_eq!(&out[..4], &[0x3f, 0x45, 0x3f, 0xe1]);
    assert_eq!(e.table().max_size(), 4096);
    assert_eq!(d.decode(&out).unwrap(), fields(&list));
    let mut out = Vec::new();
    e.set_peer_table_size(0);
    e.encode(&as_refs(&list), &mut out);
    assert_eq!(out[0], 0x20);
    assert_eq!(e.table().len(), 0);
    assert_eq!(d.decode(&out).unwrap(), fields(&list));
    assert_eq!(d.table().len(), 0);
}

fn random_token(rng: &mut Rng, max: usize) -> Vec<u8> {
    let n = rng.below(max + 1);
    match rng.below(3) {
        0 => (0..n).map(|_| b"abcdefghijklmnopqrstuvwxyz-"[rng.below(27)]).collect(),
        1 => (0..n).map(|_| 0x20 + rng.below(0x5f) as u8).collect(),
        _ => rng.bytes(n),
    }
}

pub(crate) fn random_list(rng: &mut Rng) -> Vec<(Vec<u8>, Vec<u8>)> {
    let common: [(&[u8], &[u8]); 6] = [
        (b":method", b"GET"),
        (b":path", b"/"),
        (b"cookie", b"session=1"),
        (b"accept-encoding", b"gzip, deflate"),
        (b"user-agent", b"Invisium"),
        (b"authorization", b"Bearer t"),
    ];
    (0..rng.below(12))
        .map(|_| {
            if rng.below(3) == 0 {
                let (n, v) = common[rng.below(common.len())];
                (n.to_vec(), v.to_vec())
            } else {
                let n = rng.below(80);
                (random_token(rng, 20), random_token(rng, if n == 0 { 3000 } else { n }))
            }
        })
        .collect()
}

#[test]
fn hpack_random_lists_round_trip() {
    let mut rng = Rng::new(42);
    let mut e = hpack::Encoder::new();
    let mut e2 = hpack::Encoder::new();
    let mut d = Decoder::new();
    for round in 0..3000 {
        if rng.below(50) == 0 {
            let size = rng.below(5000) as u32;
            e.set_peer_table_size(size);
            e2.set_peer_table_size(size);
        }
        let list = random_list(&mut rng);
        let refs: Vec<(&[u8], &[u8])> =
            list.iter().map(|(n, v)| (n.as_slice(), v.as_slice())).collect();
        let mut out = Vec::new();
        e.encode(&refs, &mut out);
        let mut out2 = Vec::new();
        e2.encode(&refs, &mut out2);
        assert_eq!(out, out2, "deterministic at round {round}");
        let got = d.decode(&out).unwrap();
        let pairs: Vec<(Vec<u8>, Vec<u8>)> =
            got.into_iter().map(|f| (f.name, f.value)).collect();
        assert_eq!(pairs, list, "round {round}");
        assert_eq!(d.table().size(), e.table().size());
    }
}
