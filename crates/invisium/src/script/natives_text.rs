//! `TextDecoder` and `TextEncoder.encodeInto` (the Encoding standard): UTF-8, UTF-16LE,
//! UTF-16BE and windows-1252, with `fatal` and streaming. The objects are in `js/47_misc.js`.
//!
//! Input is read in place (`with_bytes`, no script runs meanwhile); the bytes a streaming
//! call kept are joined to the next input one character at a time, never by copying the
//! input. The text is bounded BEFORE decoding (`MAX_OUTPUT`).

use super::natives::{arg, def, Cx, NRes, Native};
use invisium_js::{Runtime, Value};
use std::rc::Rc;

/// The most text one `decode` call may build, in bytes of its UTF-8 form: an input whose
/// worst case is larger is refused before any work (`RangeError`).
const MAX_OUTPUT: usize = 128 << 20;

#[derive(Clone, Copy, PartialEq)]
enum Enc {
    Utf8,
    Utf16Le,
    Utf16Be,
    Win1252,
    XUserDefined,
}

/// windows-1252 bytes 0x80..=0x9F (the rest map to the same code point).
const WIN1252: [u16; 32] = [
    0x20AC, 0x0081, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0x008D, 0x017D, 0x008F,
    0x0090, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0x009D, 0x017E, 0x0178,
];

/// The most text (UTF-8 bytes) `n` input bytes can become: every UTF-8 byte may be a
/// U+FFFD (3 bytes), every 2 UTF-16 bytes one BMP character (at most 3), and a
/// windows-1252 byte at most U+20AC (3).
fn output_bound(enc: Enc, n: usize) -> usize {
    match enc {
        Enc::Utf16Le | Enc::Utf16Be => (n / 2 + 1).saturating_mul(3),
        Enc::Utf8 | Enc::Win1252 | Enc::XUserDefined => n.saturating_mul(3),
    }
}

/// Malformed input while `fatal`.
struct Malformed;

/// One step of a decoder at the start of `t`: the character (or `None` for one U+FFFD) and
/// the bytes it took; `None` if `t` ends inside a character.
type Step = Option<(Option<char>, usize)>;

fn utf8_step(t: &[u8]) -> Step {
    let w = &t[..t.len().min(4)];
    match std::str::from_utf8(w) {
        Ok(s) => s.chars().next().map(|c| (Some(c), c.len_utf8())),
        Err(e) if e.valid_up_to() > 0 => {
            let s = std::str::from_utf8(&w[..e.valid_up_to()]).unwrap_or("");
            s.chars().next().map(|c| (Some(c), c.len_utf8()))
        }
        Err(e) => e.error_len().map(|n| (None, n)),
    }
}

fn utf16_step(t: &[u8], be: bool) -> Step {
    let unit = |i: usize| if be { u16::from_be_bytes([t[i], t[i + 1]]) } else { u16::from_le_bytes([t[i], t[i + 1]]) };
    if t.len() < 2 {
        return None;
    }
    let u = unit(0);
    match u {
        0xD800..=0xDBFF => {
            if t.len() < 4 {
                return None;
            }
            let v = unit(2);
            if (0xDC00..=0xDFFF).contains(&v) {
                Some((char::from_u32(0x10000 + (((u as u32) - 0xD800) << 10) + ((v as u32) - 0xDC00)), 4))
            } else {
                Some((None, 2))
            }
        }
        0xDC00..=0xDFFF => Some((None, 2)),
        _ => Some((char::from_u32(u as u32), 2)),
    }
}

/// Decodes `pending` (what the last streaming call kept) followed by `b`; with `stream`, an
/// incomplete sequence at the end is handed back instead.
fn decode(enc: Enc, pending: &[u8], b: &[u8], fatal: bool, stream: bool) -> Result<(String, Vec<u8>), Malformed> {
    let mut out = String::with_capacity(b.len().min(MAX_OUTPUT) + 4);
    let be = enc == Enc::Utf16Be;
    let rest = |out: String, r: &[u8]| match enc {
        Enc::Utf8 => utf8(out, r, fatal, stream),
        Enc::Utf16Le | Enc::Utf16Be => utf16(out, r, be, fatal, stream),
        Enc::Win1252 => Ok((win1252(out, r), Vec::new())),
        Enc::XUserDefined => Ok((super::text_xud::decode_into(out, r), Vec::new())),
    };
    if pending.is_empty() || enc == Enc::Win1252 || enc == Enc::XUserDefined {
        return rest(out, b);
    }
    // finish the characters that began in `pending` with the first bytes of `b` (a window
    // of at most 7 bytes decides any character that starts in `pending`)
    let mut t = pending.to_vec();
    t.extend_from_slice(&b[..b.len().min(4)]);
    let mut pos = 0;
    while pos < pending.len() {
        let step = if enc == Enc::Utf8 { utf8_step(&t[pos..]) } else { utf16_step(&t[pos..], be) };
        match step {
            Some((c, n)) => {
                match c {
                    Some(c) => out.push(c),
                    None if fatal => return Err(Malformed),
                    None => out.push('\u{FFFD}'),
                }
                pos += n;
            }
            // `t` ends inside a character, so `t` holds all of `b`
            None => return rest(out, &t[pos..]),
        }
    }
    rest(out, &b[pos - pending.len()..])
}

fn win1252(mut out: String, b: &[u8]) -> String {
    out.extend(b.iter().map(|&x| if (0x80..0xa0).contains(&x) { char::from_u32(WIN1252[x as usize - 0x80] as u32).unwrap_or('\u{FFFD}') } else { x as char }));
    out
}

fn utf8(mut out: String, b: &[u8], fatal: bool, stream: bool) -> Result<(String, Vec<u8>), Malformed> {
    // Rust replaces maximal subparts, as the Encoding standard's decoder does
    let mut rest = b;
    loop {
        match std::str::from_utf8(rest) {
            Ok(s) => {
                out.push_str(s);
                return Ok((out, Vec::new()));
            }
            Err(e) => {
                let valid = e.valid_up_to();
                out.push_str(std::str::from_utf8(&rest[..valid]).unwrap_or(""));
                match e.error_len() {
                    Some(n) => {
                        if fatal {
                            return Err(Malformed);
                        }
                        out.push('\u{FFFD}');
                        rest = &rest[valid + n..];
                    }
                    None if stream => return Ok((out, rest[valid..].to_vec())),
                    None if fatal => return Err(Malformed),
                    None => {
                        out.push('\u{FFFD}');
                        return Ok((out, Vec::new()));
                    }
                }
            }
        }
    }
}

fn utf16(mut out: String, b: &[u8], be: bool, fatal: bool, stream: bool) -> Result<(String, Vec<u8>), Malformed> {
    let mut i = 0;
    while i + 1 < b.len() {
        match utf16_step(&b[i..], be) {
            Some((c, n)) => {
                match c {
                    Some(c) => out.push(c),
                    None if fatal => return Err(Malformed),
                    None => out.push('\u{FFFD}'),
                }
                i += n;
            }
            // a lead surrogate at the end: it may be completed by the next chunk
            None if stream => return Ok((out, b[i..].to_vec())),
            None if fatal => return Err(Malformed),
            None => {
                out.push('\u{FFFD}');
                i += 2;
            }
        }
    }
    if i < b.len() {
        if stream {
            return Ok((out, b[i..].to_vec()));
        }
        if fatal {
            return Err(Malformed);
        }
        out.push('\u{FFFD}');
    }
    Ok((out, Vec::new()))
}

/// `textDecode(input, encoding, fatal, stream, pending, dropBOM)`: `[text, pending bytes or
/// null, whether any text came out]`. `input` is undefined or a buffer source (a detached
/// one reads as empty); `pending` is what the last streaming call kept (an ArrayBuffer) or
/// undefined; with `dropBOM` a byte order mark that starts the text is left out.
fn n_text_decode(rt: &mut Runtime, _cx: &Cx, args: &[Value]) -> NRes {
    let enc = match rt.to_string_lossy(arg(args, 1)).as_str() {
        "utf-16le" => Enc::Utf16Le,
        "utf-16be" => Enc::Utf16Be,
        "windows-1252" => Enc::Win1252,
        super::text_xud::LABEL => Enc::XUserDefined,
        _ => Enc::Utf8,
    };
    let fatal = rt.to_boolean(arg(args, 2));
    let stream = rt.to_boolean(arg(args, 3));
    // at most 3 bytes (an incomplete character), made by this file
    let pending = match arg(args, 4) {
        Value::Undefined | Value::Null => Vec::new(),
        p => rt.with_bytes(p, |b| b[..b.len().min(4)].to_vec()).unwrap_or_default(),
    };
    let drop_bom = rt.to_boolean(arg(args, 5));
    let input = arg(args, 0);
    let run = |b: &[u8]| {
        if output_bound(enc, b.len().saturating_add(pending.len())) > MAX_OUTPUT {
            return None;
        }
        Some(decode(enc, &pending, b, fatal, stream))
    };
    let r = match input {
        Value::Undefined => run(&[][..]),
        v => match rt.with_bytes(v, &run) {
            Some(r) => r,
            None if rt.is_detached(v) => run(&[][..]),
            None => return Err(rt.throw_error("TypeError", "The provided value is not of type '(ArrayBuffer or ArrayBufferView)'")),
        },
    };
    let (text, rest) = match r {
        None => return Err(rt.throw_error("RangeError", "TextDecoder.decode(): the text would be larger than 128 MiB")),
        Some(Err(_)) => return Err(rt.throw_error("TypeError", "The encoded data was not valid.")),
        Some(Ok(x)) => x,
    };
    let produced = !text.is_empty();
    let shown = if drop_bom { text.strip_prefix('\u{FEFF}').unwrap_or(&text) } else { &text };
    let s = rt.string(shown);
    let p = if rest.is_empty() { Value::Null } else { rt.array_buffer(&rest) };
    Ok(rt.array(&[s, p, Value::Bool(produced)]))
}

/// `textEncodeInto(text, view)`: writes as many whole UTF-8 characters of `text` as fit into
/// the view; `[code units read, bytes written]`. The caller passes only the part of the
/// source that can fit (one byte at least per code unit).
fn n_text_encode_into(rt: &mut Runtime, _cx: &Cx, args: &[Value]) -> NRes {
    let text = rt.to_string_lossy(arg(args, 0));
    let r = rt.with_bytes_mut(arg(args, 1), |dest| {
        let (mut read, mut written) = (0usize, 0usize);
        for c in text.chars() {
            let n = c.len_utf8();
            if written + n > dest.len() {
                break;
            }
            c.encode_utf8(&mut dest[written..written + n]);
            written += n;
            read += c.len_utf16();
        }
        (read, written)
    });
    let (read, written) = r.unwrap_or((0, 0));
    Ok(rt.array(&[Value::Number(read as f64), Value::Number(written as f64)]))
}

pub(crate) fn install(rt: &mut Runtime, n: Value, cx: &Rc<Cx>) {
    let table: &[(&str, u32, Native)] = &[("textDecode", 6, n_text_decode), ("textEncodeInto", 2, n_text_encode_into)];
    for &(name, arity, f) in table {
        def(rt, n, cx, name, arity, f);
    }
}
