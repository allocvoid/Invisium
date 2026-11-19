//! Natives for `CompressionStream` / `DecompressionStream` ("deflate", "deflate-raw", "gzip")
//! and `crypto.subtle.digest` (`js/49_compress.js`).
//!
//! Compressing writes DEFLATE "stored" blocks: valid for every reader, without the size gain
//! (pages use these streams to pack state into addresses and to hash it, not to save bytes).
//! It is incremental: each chunk written gives its blocks at once, the end gives the last
//! block and the checksum. Decompressing uses the inflater of the PNG decoder (its work is
//! proportional to the input) and stops at [`MAX_INFLATE`] bytes; while input arrives, what
//! it decodes so far is given out (`inflate_prefix`), and the end checks the whole stream.
//!
//! As the Compression standard says, data after the end of the stream is an error, and so is
//! a gzip stream of several members (only one member is accepted).

use super::natives::{arg, def, Cx, NRes, Native};
use super::natives_canvas::png_decode::{inflate_end, inflate_prefix};
use super::sha;
use invisium_js::{Runtime, Value};
use std::rc::Rc;

/// Most bytes one decompression may make.
pub(crate) const MAX_INFLATE: usize = 128 << 20;

/// Stored blocks for `data`; with `last`, the final block ends the stream.
fn stored(data: &[u8], last: bool, out: &mut Vec<u8>) {
    let mut chunks = data.chunks(65535).peekable();
    if chunks.peek().is_none() {
        if last {
            out.extend_from_slice(&[1, 0, 0, 0xff, 0xff]);
        }
        return;
    }
    while let Some(c) = chunks.next() {
        out.push((last && chunks.peek().is_none()) as u8);
        let len = c.len() as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(c);
    }
}

fn known(format: &str) -> bool {
    matches!(format, "deflate-raw" | "deflate" | "gzip")
}

/// The start of a stream (the header) and the checksum's starting value.
fn start(format: &str, out: &mut Vec<u8>) -> u32 {
    match format {
        "deflate" => {
            out.extend_from_slice(&[0x78, 0x01]);
            1
        }
        "gzip" => {
            out.extend_from_slice(&[0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff]);
            0
        }
        _ => 0,
    }
}

fn sum_update(format: &str, sum: u32, data: &[u8]) -> u32 {
    match format {
        "deflate" => sha::adler32_update(sum, data),
        "gzip" => sha::crc32_update(sum, data),
        _ => 0,
    }
}

/// The end of a stream: the final block and the trailer.
fn finish(format: &str, sum: u32, total: u64, out: &mut Vec<u8>) {
    stored(&[], true, out);
    match format {
        "deflate" => out.extend_from_slice(&sum.to_be_bytes()),
        "gzip" => {
            out.extend_from_slice(&sum.to_le_bytes());
            out.extend_from_slice(&(total as u32).to_le_bytes());
        }
        _ => {}
    }
}

pub(crate) fn compress(format: &str, data: &[u8]) -> Option<Vec<u8>> {
    if !known(format) {
        return None;
    }
    let mut out = Vec::with_capacity(data.len() + data.len() / 65535 * 5 + 32);
    let sum = start(format, &mut out);
    let sum = sum_update(format, sum, data);
    stored(data, false, &mut out);
    finish(format, sum, data.len() as u64, &mut out);
    Some(out)
}

/// Where the DEFLATE data of a stream begins (after its header), or `None` if the header is
/// not valid (or not all there).
fn body_start(format: &str, d: &[u8]) -> Option<usize> {
    match format {
        "deflate-raw" => Some(0),
        "deflate" => {
            let (cmf, flg) = (*d.first()?, *d.get(1)?);
            (cmf & 0x0f == 8 && (u16::from(cmf) << 8 | u16::from(flg)) % 31 == 0 && flg & 0x20 == 0).then_some(2)
        }
        "gzip" => {
            if *d.first()? != 0x1f || *d.get(1)? != 0x8b || *d.get(2)? != 8 {
                return None;
            }
            let flags = *d.get(3)?;
            let mut at = 10usize;
            if flags & 4 != 0 {
                let n = u16::from_le_bytes([*d.get(at)?, *d.get(at + 1)?]) as usize;
                at += 2 + n;
            }
            for bit in [8u8, 16] {
                if flags & bit != 0 {
                    at += d.get(at..)?.iter().position(|&b| b == 0)? + 1;
                }
            }
            if flags & 2 != 0 {
                at += 2;
            }
            (at <= d.len()).then_some(at)
        }
        _ => None,
    }
}

/// A whole stream decompressed; `None` if it is not valid, has data after its end, or makes
/// more than `MAX_INFLATE` bytes.
pub(crate) fn decompress(format: &str, d: &[u8]) -> Option<Vec<u8>> {
    let at = body_start(format, d)?;
    let (out, used) = inflate_end(&d[at..], MAX_INFLATE)?;
    let rest = &d[at + used..];
    match format {
        "deflate-raw" => rest.is_empty().then_some(out),
        "deflate" => (rest.len() == 4 && sha::adler32(&out) == u32::from_be_bytes(rest.try_into().ok()?)).then_some(out),
        _ => {
            if rest.len() != 8 {
                return None;
            }
            let crc = u32::from_le_bytes(rest[..4].try_into().ok()?);
            let size = u32::from_le_bytes(rest[4..].try_into().ok()?);
            (sha::crc32(&out) == crc && size == out.len() as u32).then_some(out)
        }
    }
}

/// What the start `d` of a stream decodes to so far; `None` if it is already not valid.
pub(crate) fn decompress_prefix(format: &str, d: &[u8]) -> Option<Vec<u8>> {
    match body_start(format, d) {
        Some(at) => inflate_prefix(&d[at..], MAX_INFLATE),
        None => {
            // a header not all there yet decodes to nothing so far
            let so_far = match format {
                "gzip" => d.iter().zip([0x1f, 0x8b, 8]).all(|(a, b)| *a == b),
                "deflate" => d.len() < 2,
                _ => false,
            };
            so_far.then(Vec::new)
        }
    }
}

/// `compressBytes(format, bytes, decompress)` → an ArrayBuffer, or null if the format is not
/// known or the data is not valid (a whole stream).
fn n_compress(rt: &mut Runtime, _cx: &Cx, args: &[Value]) -> NRes {
    let format = rt.to_string_lossy(arg(args, 0));
    let back = rt.to_boolean(arg(args, 2));
    let out = rt.with_bytes(arg(args, 1), |b| if back { decompress(&format, b) } else { compress(&format, b) }).flatten();
    Ok(match out {
        Some(v) => rt.array_buffer(&v),
        None => Value::Null,
    })
}

/// `compressPart(format, bytes | null, first, sum, total)` → [ArrayBuffer, sum]: the output for
/// one chunk written to a compression stream (`first`: the header goes first), or with `bytes`
/// null the end of the stream. `sum` is the running checksum, `total` the bytes written in all.
fn n_compress_part(rt: &mut Runtime, _cx: &Cx, args: &[Value]) -> NRes {
    let format = rt.to_string_lossy(arg(args, 0));
    if !known(&format) {
        return Ok(Value::Null);
    }
    let first = rt.to_boolean(arg(args, 2));
    let mut sum = rt.to_number(arg(args, 3)) as u32;
    let total = rt.to_number(arg(args, 4)).max(0.0) as u64;
    let mut out = Vec::new();
    if first {
        sum = start(&format, &mut out);
    }
    match arg(args, 1) {
        Value::Null | Value::Undefined => finish(&format, sum, total, &mut out),
        v => {
            let got = rt.with_bytes(v, |b| {
                let s = sum_update(&format, sum, b);
                stored(b, false, &mut out);
                s
            });
            sum = got.unwrap_or(sum);
        }
    }
    let buf = rt.array_buffer(&out);
    Ok(rt.array(&[buf, Value::Number(sum as f64)]))
}

/// `decompressPart(format, bytes)` → what the stream so far decodes to (an ArrayBuffer), or
/// null if it is already not valid.
fn n_decompress_part(rt: &mut Runtime, _cx: &Cx, args: &[Value]) -> NRes {
    let format = rt.to_string_lossy(arg(args, 0));
    let out = rt.with_bytes(arg(args, 1), |b| decompress_prefix(&format, b)).flatten();
    Ok(match out {
        Some(v) => rt.array_buffer(&v),
        None => Value::Null,
    })
}

/// `digestBytes(algorithm, bytes)` → an ArrayBuffer, or null for an algorithm not known.
fn n_digest(rt: &mut Runtime, _cx: &Cx, args: &[Value]) -> NRes {
    let alg = rt.to_string_lossy(arg(args, 0)).to_ascii_uppercase();
    let f: fn(&[u8]) -> Vec<u8> = match alg.as_str() {
        "SHA-1" => sha::sha1,
        "SHA-256" => sha::sha256,
        "SHA-384" => sha::sha384,
        "SHA-512" => sha::sha512,
        _ => return Ok(Value::Null),
    };
    Ok(match rt.with_bytes(arg(args, 1), f) {
        Some(v) => rt.array_buffer(&v),
        None => Value::Null,
    })
}

pub(crate) fn install(rt: &mut Runtime, n: Value, cx: &Rc<Cx>) {
    let table: &[(&str, u32, Native)] = &[
        ("compressBytes", 3, n_compress),
        ("compressPart", 5, n_compress_part),
        ("decompressPart", 2, n_decompress_part),
        ("digestBytes", 2, n_digest),
    ];
    for &(name, arity, f) in table {
        def(rt, n, cx, name, arity, f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_format_round_trips() {
        let big: Vec<u8> = (0..200_000u32).map(|i| (i * 7 % 251) as u8).collect();
        for f in ["deflate-raw", "deflate", "gzip"] {
            for d in [&b""[..], b"hello", &big] {
                let c = compress(f, d).unwrap();
                assert_eq!(decompress(f, &c).as_deref(), Some(d), "{f}");
                // what a stream cut anywhere gives so far is a start of the data
                let cut = &c[..c.len() / 2];
                let part = decompress_prefix(f, cut).unwrap();
                assert!(d.starts_with(&part), "{f}");
                // data after the end is an error
                let mut more = c.clone();
                more.push(0);
                assert_eq!(decompress(f, &more), None, "{f}");
            }
        }
        let mut bad = compress("gzip", b"hello").unwrap();
        let n = bad.len();
        bad[n - 6] ^= 1;
        assert_eq!(decompress("gzip", &bad), None);
        // two gzip members: refused (one member only)
        let mut two = compress("gzip", b"a").unwrap();
        two.extend(compress("gzip", b"b").unwrap());
        assert_eq!(decompress("gzip", &two), None);
        assert_eq!(compress("brotli", b"x"), None);
    }

    #[test]
    fn empty_fixed_blocks_cost_little() {
        // 16 MB of empty fixed blocks (10 bits each: not last, fixed, end of block), then a
        // last one: once rebuilt the codes for every block, tens of seconds
        let mut d = Vec::new();
        let mut acc: u64 = 0;
        let mut nbits = 0;
        let blocks = 16 * 1024 * 1024 * 8 / 10;
        for i in 0..=blocks {
            let last = (i == blocks) as u64;
            // header bits: BFINAL, then BTYPE 01 (low bit first); end-of-block code 0000000
            acc |= (last | (1 << 1)) << nbits;
            nbits += 10;
            while nbits >= 8 {
                d.push(acc as u8);
                acc >>= 8;
                nbits -= 8;
            }
        }
        if nbits > 0 {
            d.push(acc as u8);
        }
        let t = std::time::Instant::now();
        let out = decompress("deflate-raw", &d);
        assert_eq!(out.as_deref(), Some(&[][..]));
        assert!(t.elapsed().as_secs() < 10, "{:?}", t.elapsed());
    }
}
