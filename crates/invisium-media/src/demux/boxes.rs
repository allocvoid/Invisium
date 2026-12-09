//! Reading ISO BMFF boxes from bytes we do not trust: every read is bounds-checked and every
//! size field is checked against what is really there.

use crate::api::{ByteSource, MediaError, Read};

pub(crate) fn mal(what: &str) -> MediaError {
    MediaError::Malformed(what.to_string())
}

/// A cursor over a byte slice; every read past the end is an error, never a panic.
pub(crate) struct R<'a> {
    d: &'a [u8],
    p: usize,
}

impl<'a> R<'a> {
    pub fn new(d: &'a [u8]) -> Self {
        R { d, p: 0 }
    }
    pub fn left(&self) -> usize {
        self.d.len() - self.p
    }
    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8], MediaError> {
        if n > self.left() {
            return Err(mal("box shorter than its fields"));
        }
        let s = &self.d[self.p..self.p + n];
        self.p += n;
        Ok(s)
    }
    pub fn skip(&mut self, n: usize) -> Result<(), MediaError> {
        self.bytes(n).map(|_| ())
    }
    pub fn rest(&mut self) -> &'a [u8] {
        let s = &self.d[self.p..];
        self.p = self.d.len();
        s
    }
    pub fn u8(&mut self) -> Result<u8, MediaError> {
        Ok(self.bytes(1)?[0])
    }
    pub fn u16(&mut self) -> Result<u16, MediaError> {
        let b = self.bytes(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }
    pub fn u32(&mut self) -> Result<u32, MediaError> {
        let b = self.bytes(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
    pub fn u64(&mut self) -> Result<u64, MediaError> {
        let hi = self.u32()? as u64;
        let lo = self.u32()? as u64;
        Ok(hi << 32 | lo)
    }
    /// Version and flags of a full box.
    pub fn full(&mut self) -> Result<(u8, u32), MediaError> {
        let v = self.u32()?;
        Ok(((v >> 24) as u8, v & 0xff_ffff))
    }
}

/// The child boxes inside a box's payload: (type, payload). A size that lies is an error.
pub(crate) fn children(d: &[u8]) -> Children<'_> {
    Children { d, p: 0, failed: false }
}

pub(crate) struct Children<'a> {
    d: &'a [u8],
    p: usize,
    failed: bool,
}

impl<'a> Iterator for Children<'a> {
    type Item = Result<([u8; 4], &'a [u8]), MediaError>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.failed || self.p >= self.d.len() {
            return None;
        }
        let rest = &self.d[self.p..];
        match parse_header(rest, Some(rest.len() as u64)) {
            Ok(Some(h)) if h.size <= rest.len() as u64 => {
                let size = h.size as usize;
                let body = &rest[h.header as usize..size];
                self.p += size;
                Some(Ok((h.kind, body)))
            }
            Ok(_) => {
                self.failed = true;
                Some(Err(mal("child box larger than its parent")))
            }
            Err(e) => {
                self.failed = true;
                Some(Err(e))
            }
        }
    }
}

/// The first child of that type, if any. Broken siblings are an error.
pub(crate) fn find<'a>(d: &'a [u8], kind: &[u8; 4]) -> Result<Option<&'a [u8]>, MediaError> {
    for c in children(d) {
        let (k, body) = c?;
        if &k == kind {
            return Ok(Some(body));
        }
    }
    Ok(None)
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Header {
    pub kind: [u8; 4],
    /// Bytes of the header itself (8 or 16).
    pub header: u64,
    /// The whole box, header included.
    pub size: u64,
}

/// Parse a box header from the start of `b`. `Ok(None)`: `b` is too short to hold it.
/// `room` is how many bytes are left in the parent (or file) from here, when known; a size of
/// zero means "to the end" and needs it.
pub(crate) fn parse_header(b: &[u8], room: Option<u64>) -> Result<Option<Header>, MediaError> {
    if b.len() < 8 {
        return Ok(None);
    }
    let size32 = u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as u64;
    let kind = [b[4], b[5], b[6], b[7]];
    let (header, size) = match size32 {
        1 => {
            if b.len() < 16 {
                return Ok(None);
            }
            let mut s = [0u8; 8];
            s.copy_from_slice(&b[8..16]);
            (16, u64::from_be_bytes(s))
        }
        0 => match room {
            Some(r) => (8, r),
            None => return Err(MediaError::Unsupported("box to the end of a stream of unknown length".into())),
        },
        s => (8, s),
    };
    if size < header {
        return Err(mal("box size smaller than its header"));
    }
    Ok(Some(Header { kind, header, size }))
}

/// What fetching bytes from a source gave.
pub(crate) enum Got {
    Data(Vec<u8>),
    Pending,
    /// The source ended before that many bytes.
    End(Vec<u8>),
}

/// Read exactly `len` bytes at `pos` (the caller bounds `len`).
pub(crate) fn fetch(src: &mut dyn ByteSource, pos: u64, len: usize) -> Got {
    // A claim past the known end is not allocated for.
    if let Some(total) = src.len() {
        if pos.saturating_add(len as u64) > total {
            return Got::End(Vec::new());
        }
    }
    let mut buf = vec![0u8; len];
    let mut have = 0usize;
    while have < len {
        let at = match pos.checked_add(have as u64) {
            Some(a) => a,
            None => {
                buf.truncate(have);
                return Got::End(buf);
            }
        };
        match src.read_at(at, &mut buf[have..]) {
            Read::Bytes(n) if n > 0 => have += n.min(len - have),
            Read::Bytes(_) | Read::End => {
                buf.truncate(have);
                return Got::End(buf);
            }
            Read::Pending => return Got::Pending,
        }
    }
    Got::Data(buf)
}
