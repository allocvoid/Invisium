//! A small JSON reader for import maps: objects keep their keys in order (a repeated key keeps
//! its first place and takes the last value, as `JSON.parse` does); everything that is not an
//! object or a string is kept only as "something else". Nesting and size are bounded.

use std::collections::HashMap;

pub(crate) enum Json {
    Obj(Vec<(String, Json)>),
    Str(String),
    Other,
}

const MAX_DEPTH: u32 = 64;
/// The error when a text has more object members than allowed.
pub(crate) const TOO_MANY: &str = "too many entries";

struct Reader<'a> {
    s: &'a [u8],
    i: usize,
    /// Object members read so far, and how many the caller allows in the whole text.
    members: usize,
    max_members: usize,
}

impl Reader<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }

    fn eat(&mut self, b: u8) -> bool {
        self.ws();
        if self.s.get(self.i) == Some(&b) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn value(&mut self, depth: u32) -> Result<Json, String> {
        if depth > MAX_DEPTH {
            return Err("nested too deeply".into());
        }
        self.ws();
        match self.s.get(self.i) {
            Some(b'{') => {
                self.i += 1;
                let mut out: Vec<(String, Json)> = Vec::new();
                let mut index: HashMap<String, usize> = HashMap::new();
                if self.eat(b'}') {
                    return Ok(Json::Obj(out));
                }
                loop {
                    // stop at the limit, before any more work (sorting, resolving) is done
                    self.members += 1;
                    if self.members > self.max_members {
                        return Err(TOO_MANY.into());
                    }
                    self.ws();
                    let k = self.string()?;
                    if !self.eat(b':') {
                        return Err("expected ':'".into());
                    }
                    let v = self.value(depth + 1)?;
                    match index.get(&k) {
                        Some(&at) => out[at].1 = v,
                        None => {
                            index.insert(k.clone(), out.len());
                            out.push((k, v));
                        }
                    }
                    if self.eat(b',') {
                        continue;
                    }
                    if self.eat(b'}') {
                        return Ok(Json::Obj(out));
                    }
                    return Err("expected ',' or '}'".into());
                }
            }
            Some(b'[') => {
                self.i += 1;
                if self.eat(b']') {
                    return Ok(Json::Other);
                }
                loop {
                    self.value(depth + 1)?;
                    if self.eat(b',') {
                        continue;
                    }
                    if self.eat(b']') {
                        return Ok(Json::Other);
                    }
                    return Err("expected ',' or ']'".into());
                }
            }
            Some(b'"') => Ok(Json::Str(self.string()?)),
            Some(b't') => self.word("true"),
            Some(b'f') => self.word("false"),
            Some(b'n') => self.word("null"),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => Err("unexpected token".into()),
        }
    }

    fn word(&mut self, w: &str) -> Result<Json, String> {
        if self.s[self.i..].starts_with(w.as_bytes()) {
            self.i += w.len();
            Ok(Json::Other)
        } else {
            Err("unexpected token".into())
        }
    }

    fn number(&mut self) -> Result<Json, String> {
        let start = self.i;
        if self.s.get(self.i) == Some(&b'-') {
            self.i += 1;
        }
        let digits = |r: &mut Self| {
            let d = r.i;
            while r.s.get(r.i).is_some_and(u8::is_ascii_digit) {
                r.i += 1;
            }
            r.i - d
        };
        let int_start = self.i;
        let n = digits(self);
        if n == 0 || (n > 1 && self.s[int_start] == b'0') {
            return Err("bad number".into());
        }
        if self.s.get(self.i) == Some(&b'.') {
            self.i += 1;
            if digits(self) == 0 {
                return Err("bad number".into());
            }
        }
        if matches!(self.s.get(self.i), Some(b'e' | b'E')) {
            self.i += 1;
            if matches!(self.s.get(self.i), Some(b'+' | b'-')) {
                self.i += 1;
            }
            if digits(self) == 0 {
                return Err("bad number".into());
            }
        }
        debug_assert!(self.i > start);
        Ok(Json::Other)
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let h = self.s.get(self.i..self.i + 4).ok_or("bad escape")?;
        let h = std::str::from_utf8(h).map_err(|_| "bad escape")?;
        let v = u32::from_str_radix(h, 16).map_err(|_| "bad escape")?;
        self.i += 4;
        Ok(v)
    }

    fn string(&mut self) -> Result<String, String> {
        if self.s.get(self.i) != Some(&b'"') {
            return Err("expected a string".into());
        }
        self.i += 1;
        let mut out: Vec<u8> = Vec::new();
        loop {
            let Some(&c) = self.s.get(self.i) else { return Err("unterminated string".into()) };
            self.i += 1;
            match c {
                b'"' => break,
                b'\\' => {
                    let Some(&e) = self.s.get(self.i) else { return Err("bad escape".into()) };
                    self.i += 1;
                    let ch = match e {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let hi = self.hex4()?;
                            let mut cp = hi;
                            if (0xD800..0xDC00).contains(&hi) && self.s.get(self.i..self.i + 2) == Some(b"\\u") {
                                let save = self.i;
                                self.i += 2;
                                let lo = self.hex4()?;
                                if (0xDC00..0xE000).contains(&lo) {
                                    cp = 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00);
                                } else {
                                    self.i = save;
                                }
                            }
                            char::from_u32(cp).unwrap_or('\u{FFFD}')
                        }
                        _ => return Err("bad escape".into()),
                    };
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
                0..=0x1f => return Err("control character in string".into()),
                _ => out.push(c),
            }
        }
        String::from_utf8(out).map_err(|_| "invalid text".into())
    }
}

/// Parses a whole JSON text with at most `max_members` object members in all.
pub(crate) fn parse(text: &str, max_members: usize) -> Result<Json, String> {
    let mut r = Reader { s: text.as_bytes(), i: 0, members: 0, max_members };
    let v = r.value(0)?;
    r.ws();
    if r.i != r.s.len() {
        return Err("unexpected text after the value".into());
    }
    Ok(v)
}
