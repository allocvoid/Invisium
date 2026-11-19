//! Character references: the HTML standard's full table of 2,231 named references (2,125 names,
//! 106 of which also work without `;`), generated into `entities_table.rs`, plus numeric ones.

use super::entities_table::{INDEX, NAMES, VALUES};

/// Longest name in the table (`CounterClockwiseContourIntegral`).
const MAX_NAME: usize = 32;

fn find(name: &[u8]) -> Option<usize> {
    INDEX
        .binary_search_by(|&(ns, _, nl, _)| NAMES.as_bytes()[ns as usize..ns as usize + (nl & 0x7f) as usize].cmp(name))
        .ok()
}

pub(super) fn value(i: usize) -> &'static str {
    let (_, vs, _, vl) = INDEX[i];
    &VALUES[vs as usize..vs as usize + vl as usize]
}

/// The replacement for `&name;` (`name` without the `;`).
pub fn lookup(name: &str) -> Option<&'static str> {
    find(name.as_bytes()).map(value)
}

/// The replacement for `&name` without a `;` (the legacy names only).
pub fn lookup_legacy(name: &str) -> Option<&'static str> {
    find(name.as_bytes()).filter(|&i| INDEX[i].2 & 0x80 != 0).map(value)
}

fn numeric(code: u32) -> char {
    // Windows-1252 remapping for the C1 range, as browsers do.
    const C1: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}',
        '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
    ];
    match code {
        0 => '\u{fffd}',
        0x80..=0x9f => C1[(code - 0x80) as usize],
        _ => char::from_u32(code).unwrap_or('\u{fffd}'),
    }
}

/// Decode character references in `s`. `in_attr` enables the attribute-value rule that leaves
/// `&name` alone when it is followed by `=` or an alphanumeric (so `?a=1&copy=2` survives).
pub fn decode(s: &str, in_attr: bool) -> String {
    super::work::tick(s.len());
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    let mut start = 0;
    while i < bytes.len() {
        if bytes[i] != b'&' {
            i += 1;
            continue;
        }
        out.push_str(&s[start..i]);
        let rest = &bytes[i + 1..];
        let mut consumed = 0; // bytes consumed after '&'
        let mut replacement: Option<String> = None;
        if rest.first() == Some(&b'#') {
            let (radix, digits_start) = match rest.get(1) {
                Some(b'x') | Some(b'X') => (16, 2),
                _ => (10, 1),
            };
            let mut j = digits_start;
            let mut code: u32 = 0;
            while j < rest.len() && (rest[j] as char).is_digit(radix) {
                code = code.saturating_mul(radix).saturating_add((rest[j] as char).to_digit(radix).unwrap());
                j += 1;
            }
            if j > digits_start {
                if rest.get(j) == Some(&b';') {
                    j += 1;
                }
                consumed = j;
                replacement = Some(numeric(code).to_string());
            }
        } else {
            // the standard's longest match: `&name;` with the whole alphanumeric run, else the
            // longest legacy prefix without `;`
            let mut j = 0;
            while j < rest.len() && j <= MAX_NAME && rest[j].is_ascii_alphanumeric() {
                j += 1;
            }
            super::work::tick(j * 8);
            if j > 0 {
                let name = &s[i + 1..i + 1 + j];
                if rest.get(j) == Some(&b';') {
                    if let Some(v) = lookup(name) {
                        consumed = j + 1;
                        replacement = Some(v.to_string());
                    }
                }
                if replacement.is_none() {
                    for len in (2..=j.min(8)).rev() {
                        if let Some(v) = lookup_legacy(&name[..len]) {
                            let next = rest.get(len).copied();
                            let blocked = in_attr && next.map_or(false, |c| c == b'=' || c.is_ascii_alphanumeric());
                            if !blocked {
                                consumed = len;
                                replacement = Some(v.to_string());
                            }
                            break;
                        }
                    }
                }
            }
        }
        match replacement {
            Some(r) => {
                out.push_str(&r);
                i += 1 + consumed;
            }
            None => {
                out.push('&');
                i += 1;
            }
        }
        start = i;
    }
    out.push_str(&s[start..]);
    out
}
