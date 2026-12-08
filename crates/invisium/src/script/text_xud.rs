//! The `x-user-defined` encoding (Encoding standard): bytes 0x00..=0x7F are ASCII, bytes
//! 0x80..=0xFF become U+F780..=U+F7FF. Every byte is one character and nothing is lost, so
//! pages read binary responses through text with it (`charset=x-user-defined` on the
//! response or in `XMLHttpRequest.overrideMimeType`, then `charCodeAt(i) & 0xFF`).
//! No byte order mark is looked for: a body that starts with EF BB BF keeps those bytes.

/// The label as the natives receive it (trimmed, lower case).
pub(crate) const LABEL: &str = "x-user-defined";

/// Appends the characters of `bytes` to `out`.
pub(crate) fn decode_into(mut out: String, bytes: &[u8]) -> String {
    out.reserve(bytes.len());
    for &b in bytes {
        out.push(if b < 0x80 { b as char } else { char::from_u32(0xF780 + (b as u32 - 0x80)).unwrap_or('\u{FFFD}') });
    }
    out
}

pub(crate) fn decode(bytes: &[u8]) -> String {
    decode_into(String::new(), bytes)
}
