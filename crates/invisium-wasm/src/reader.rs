//! A bounds-checked byte reader with strict LEB128 (binary format section 5.2).

use crate::error::{Error, Result};

/// Reads a slice of the module; `base` is the slice's offset in the whole module, so errors
/// carry absolute offsets.
#[derive(Clone)]
pub(crate) struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
    base: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(data: &'a [u8], base: usize) -> Reader<'a> {
        Reader { data, pos: 0, base }
    }

    /// Absolute offset of the next byte.
    pub(crate) fn offset(&self) -> usize {
        self.base.saturating_add(self.pos)
    }

    pub(crate) fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.remaining() == 0
    }

    fn eof(&self) -> Error {
        Error::malformed(self.offset(), "unexpected end of data")
    }

    pub(crate) fn peek(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    pub(crate) fn u8(&mut self) -> Result<u8> {
        let b = self.data.get(self.pos).copied().ok_or_else(|| self.eof())?;
        self.pos += 1;
        Ok(b)
    }

    pub(crate) fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).ok_or_else(|| self.eof())?;
        let s = self.data.get(self.pos..end).ok_or_else(|| self.eof())?;
        self.pos = end;
        Ok(s)
    }

    /// A sub-reader over the next `n` bytes, which this reader skips.
    pub(crate) fn sub(&mut self, n: usize) -> Result<Reader<'a>> {
        let base = self.offset();
        let data = self.bytes(n)?;
        Ok(Reader::new(data, base))
    }

    /// The bytes from `start` (a position from [`Reader::pos`]) to the current position.
    pub(crate) fn slice_from(&self, start: usize) -> &'a [u8] {
        self.data.get(start..self.pos).unwrap_or(&[])
    }

    pub(crate) fn pos(&self) -> usize {
        self.pos
    }

    fn unsigned(&mut self, bits: u32) -> Result<u64> {
        let start = self.offset();
        let mut result: u64 = 0;
        let mut shift: u32 = 0;
        loop {
            let b = self.u8()?;
            if shift + 7 >= bits {
                // Last byte the type allows: no continuation and no bits beyond `bits`.
                let used = bits - shift;
                let unused_mask = 0x7Fu8 & !((1u8 << used) - 1);
                if b & 0x80 != 0 {
                    return Err(Error::malformed(start, "integer representation too long"));
                }
                if b & unused_mask != 0 {
                    return Err(Error::malformed(start, "integer too large"));
                }
            }
            result |= u64::from(b & 0x7F) << shift;
            if b & 0x80 == 0 {
                return Ok(result);
            }
            shift += 7;
        }
    }

    fn signed(&mut self, bits: u32) -> Result<i64> {
        let start = self.offset();
        let mut result: i64 = 0;
        let mut shift: u32 = 0;
        loop {
            let b = self.u8()?;
            if shift + 7 >= bits {
                let used = bits - shift;
                // The sign bit and every unused bit above it must agree.
                let mask = 0x7Fu8 & !((1u8 << (used - 1)) - 1);
                if b & 0x80 != 0 {
                    return Err(Error::malformed(start, "integer representation too long"));
                }
                let v = b & mask;
                if v != 0 && v != mask {
                    return Err(Error::malformed(start, "integer too large"));
                }
            }
            result |= i64::from(b & 0x7F) << shift;
            shift += 7;
            if b & 0x80 == 0 {
                if shift < 64 && b & 0x40 != 0 {
                    result |= -1i64 << shift;
                }
                return Ok(result);
            }
        }
    }

    pub(crate) fn u32(&mut self) -> Result<u32> {
        // `unsigned(32)` never yields more than 32 bits.
        Ok(u32::try_from(self.unsigned(32)?).unwrap_or(u32::MAX))
    }

    pub(crate) fn s32(&mut self) -> Result<i32> {
        Ok(i32::try_from(self.signed(32)?).unwrap_or(0))
    }

    pub(crate) fn s33(&mut self) -> Result<i64> {
        self.signed(33)
    }

    pub(crate) fn s64(&mut self) -> Result<i64> {
        self.signed(64)
    }

    pub(crate) fn f32_bits(&mut self) -> Result<u32> {
        let b = self.bytes(4)?;
        let mut a = [0u8; 4];
        a.copy_from_slice(b);
        Ok(u32::from_le_bytes(a))
    }

    pub(crate) fn f64_bits(&mut self) -> Result<u64> {
        let b = self.bytes(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(b);
        Ok(u64::from_le_bytes(a))
    }

    /// A vector count, checked against the bytes left (each element takes at least
    /// `min_elem_bytes`) and against a limit, before anything is allocated for it.
    pub(crate) fn count(&mut self, min_elem_bytes: usize, limit: u32, what: &str) -> Result<u32> {
        let at = self.offset();
        let n = self.u32()?;
        if n > limit {
            return Err(Error::limit(at, format!("too many {what}: {n} (limit {limit})")));
        }
        let need = (n as usize).checked_mul(min_elem_bytes.max(1));
        if need.is_none_or(|need| need > self.remaining()) {
            return Err(Error::malformed(at, format!("{what} count {n} exceeds the bytes left")));
        }
        Ok(n)
    }

    /// A name: a byte vector that must be UTF-8.
    pub(crate) fn name(&mut self) -> Result<String> {
        let at = self.offset();
        let len = self.u32()? as usize;
        let b = self.bytes(len)?;
        match std::str::from_utf8(b) {
            Ok(s) => Ok(s.to_owned()),
            Err(_) => Err(Error::malformed(at, "malformed UTF-8 encoding in a name")),
        }
    }
}
