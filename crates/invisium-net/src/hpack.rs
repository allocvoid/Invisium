//! HPACK header compression (RFC 7541): static and dynamic tables, decoder and encoder.
#![allow(dead_code)]

use std::collections::VecDeque;

use crate::huffman::{self, HuffmanError};

/// The dynamic table size we advertise (SETTINGS_HEADER_TABLE_SIZE is left at its default).
pub(crate) const ADVERTISED_TABLE_SIZE: usize = 4096;
/// Default bound on a decoded header list: names + values + 32 per field.
pub(crate) const DEFAULT_MAX_HEADER_LIST: usize = 64 * 1024;
/// Largest integer the decoder accepts; anything larger is an overflow error.
const MAX_INT: u64 = u32::MAX as u64;
/// RFC 7541 section 4.1: per-entry overhead.
const ENTRY_OVERHEAD: usize = 32;

pub(crate) const STATIC_TABLE: [(&str, &str); 61] = [
    (":authority", ""),
    (":method", "GET"),
    (":method", "POST"),
    (":path", "/"),
    (":path", "/index.html"),
    (":scheme", "http"),
    (":scheme", "https"),
    (":status", "200"),
    (":status", "204"),
    (":status", "206"),
    (":status", "304"),
    (":status", "400"),
    (":status", "404"),
    (":status", "500"),
    ("accept-charset", ""),
    ("accept-encoding", "gzip, deflate"),
    ("accept-language", ""),
    ("accept-ranges", ""),
    ("accept", ""),
    ("access-control-allow-origin", ""),
    ("age", ""),
    ("allow", ""),
    ("authorization", ""),
    ("cache-control", ""),
    ("content-disposition", ""),
    ("content-encoding", ""),
    ("content-language", ""),
    ("content-length", ""),
    ("content-location", ""),
    ("content-range", ""),
    ("content-type", ""),
    ("cookie", ""),
    ("date", ""),
    ("etag", ""),
    ("expect", ""),
    ("expires", ""),
    ("from", ""),
    ("host", ""),
    ("if-match", ""),
    ("if-modified-since", ""),
    ("if-none-match", ""),
    ("if-range", ""),
    ("if-unmodified-since", ""),
    ("last-modified", ""),
    ("link", ""),
    ("location", ""),
    ("max-forwards", ""),
    ("proxy-authenticate", ""),
    ("proxy-authorization", ""),
    ("range", ""),
    ("referer", ""),
    ("refresh", ""),
    ("retry-after", ""),
    ("server", ""),
    ("set-cookie", ""),
    ("strict-transport-security", ""),
    ("transfer-encoding", ""),
    ("user-agent", ""),
    ("vary", ""),
    ("via", ""),
    ("www-authenticate", ""),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HpackError {
    /// The block ended inside a representation.
    Truncated,
    /// An integer larger than the decoder accepts.
    IntegerOverflow,
    /// Index 0 or past the end of the static + dynamic table.
    InvalidIndex,
    Huffman(HuffmanError),
    /// A dynamic table size update after the first field, or more than two of them.
    TableSizeUpdateMisplaced,
    /// A dynamic table size update above what we advertised.
    TableSizeTooLarge,
    /// The decoded list passed the limit. The table stayed in sync, so this ends only the
    /// stream; every other error ends the connection with COMPRESSION_ERROR.
    HeaderListTooLarge,
}

impl From<HuffmanError> for HpackError {
    fn from(e: HuffmanError) -> Self {
        HpackError::Huffman(e)
    }
}

impl HpackError {
    pub(crate) fn is_connection_error(&self) -> bool {
        !matches!(self, HpackError::HeaderListTooLarge)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HeaderField {
    pub(crate) name: Vec<u8>,
    pub(crate) value: Vec<u8>,
    /// Sent in the "never indexed" form; must keep that form if forwarded.
    pub(crate) never_indexed: bool,
}

fn entry_size(name: &[u8], value: &[u8]) -> usize {
    name.len().saturating_add(value.len()).saturating_add(ENTRY_OVERHEAD)
}

/// The dynamic table: newest entry first, sized as in RFC 7541 section 4.1.
#[derive(Debug)]
pub(crate) struct DynamicTable {
    entries: VecDeque<(Vec<u8>, Vec<u8>)>,
    size: usize,
    max_size: usize,
}

impl DynamicTable {
    pub(crate) fn new(max_size: usize) -> Self {
        DynamicTable { entries: VecDeque::new(), size: 0, max_size }
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn size(&self) -> usize {
        self.size
    }

    pub(crate) fn max_size(&self) -> usize {
        self.max_size
    }

    /// Entry `i`, 0 being the newest (HPACK index 62).
    pub(crate) fn get(&self, i: usize) -> Option<(&[u8], &[u8])> {
        self.entries.get(i).map(|(n, v)| (n.as_slice(), v.as_slice()))
    }

    pub(crate) fn set_max_size(&mut self, max: usize) {
        self.max_size = max;
        self.evict_to(max);
    }

    fn evict_to(&mut self, limit: usize) {
        while self.size > limit {
            match self.entries.pop_back() {
                Some((n, v)) => self.size = self.size.saturating_sub(entry_size(&n, &v)),
                None => {
                    self.size = 0;
                    break;
                }
            }
        }
    }

    pub(crate) fn insert(&mut self, name: Vec<u8>, value: Vec<u8>) {
        let sz = entry_size(&name, &value);
        if sz > self.max_size {
            self.entries.clear();
            self.size = 0;
            return;
        }
        self.evict_to(self.max_size - sz);
        self.entries.push_front((name, value));
        self.size += sz;
    }

    fn find(&self, name: &[u8], value: &[u8]) -> (Option<usize>, Option<usize>) {
        let mut name_only = None;
        for (i, (n, v)) in self.entries.iter().enumerate() {
            if n.as_slice() == name {
                if v.as_slice() == value {
                    return (Some(i), Some(i));
                }
                name_only.get_or_insert(i);
            }
        }
        (None, name_only)
    }
}

/// Decodes an integer with an N-bit prefix (RFC 7541 section 5.1), `prefix_bits` in 1..=8.
pub(crate) fn decode_int(
    input: &[u8],
    pos: &mut usize,
    prefix_bits: u32,
) -> Result<u64, HpackError> {
    let first = *input.get(*pos).ok_or(HpackError::Truncated)?;
    *pos += 1;
    let mask = 0xffu8 >> (8 - prefix_bits);
    let mut value = u64::from(first & mask);
    if value < u64::from(mask) {
        return Ok(value);
    }
    let mut shift = 0u32;
    loop {
        let b = *input.get(*pos).ok_or(HpackError::Truncated)?;
        *pos += 1;
        value += u64::from(b & 0x7f) << shift;
        if value > MAX_INT {
            return Err(HpackError::IntegerOverflow);
        }
        if b & 0x80 == 0 {
            return Ok(value);
        }
        shift += 7;
        if shift > 28 {
            return Err(HpackError::IntegerOverflow);
        }
    }
}

fn decode_len(input: &[u8], pos: &mut usize, prefix_bits: u32) -> Result<usize, HpackError> {
    usize::try_from(decode_int(input, pos, prefix_bits)?).map_err(|_| HpackError::IntegerOverflow)
}

/// Reads a string literal. The bytes are sliced out of the block before anything is
/// allocated, so a declared length can never reserve memory the peer did not send.
fn decode_string(input: &[u8], pos: &mut usize) -> Result<Vec<u8>, HpackError> {
    let first = *input.get(*pos).ok_or(HpackError::Truncated)?;
    let len = decode_len(input, pos, 7)?;
    let end = pos.checked_add(len).ok_or(HpackError::Truncated)?;
    let raw = input.get(*pos..end).ok_or(HpackError::Truncated)?;
    *pos = end;
    let mut out = Vec::new();
    if first & 0x80 != 0 {
        huffman::decode(raw, &mut out)?;
    } else {
        out.extend_from_slice(raw);
    }
    Ok(out)
}

fn lookup(table: &DynamicTable, index: usize) -> Result<(&[u8], &[u8]), HpackError> {
    if index == 0 {
        return Err(HpackError::InvalidIndex);
    }
    if let Some(&(n, v)) = STATIC_TABLE.get(index - 1) {
        return Ok((n.as_bytes(), v.as_bytes()));
    }
    table.get(index - 1 - STATIC_TABLE.len()).ok_or(HpackError::InvalidIndex)
}

/// Collects decoded fields while keeping the running list size under the limit. Once the
/// limit is passed it drops everything and stores nothing more.
struct ListSink {
    fields: Vec<HeaderField>,
    size: usize,
    max: usize,
    over: bool,
}

impl ListSink {
    /// Counts a field; returns whether it should be stored.
    fn admit(&mut self, name_len: usize, value_len: usize) -> bool {
        self.size = self
            .size
            .saturating_add(name_len)
            .saturating_add(value_len)
            .saturating_add(ENTRY_OVERHEAD);
        if self.size > self.max {
            self.over = true;
            self.fields = Vec::new();
        }
        !self.over
    }
}

/// Decoder for one connection's incoming header blocks.
#[derive(Debug)]
pub(crate) struct Decoder {
    table: DynamicTable,
    /// The table size we advertised; size updates above it are errors.
    max_table_size: usize,
    max_list_size: usize,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder {
    pub(crate) fn new() -> Self {
        Self::with_limits(ADVERTISED_TABLE_SIZE, DEFAULT_MAX_HEADER_LIST)
    }

    pub(crate) fn with_limits(max_table_size: usize, max_list_size: usize) -> Self {
        Decoder { table: DynamicTable::new(max_table_size), max_table_size, max_list_size }
    }

    pub(crate) fn table(&self) -> &DynamicTable {
        &self.table
    }

    pub(crate) fn max_list_size(&self) -> usize {
        self.max_list_size
    }

    /// Decodes one complete header block.
    pub(crate) fn decode(&mut self, block: &[u8]) -> Result<Vec<HeaderField>, HpackError> {
        let mut sink =
            ListSink { fields: Vec::new(), size: 0, max: self.max_list_size, over: false };
        let mut pos = 0usize;
        let mut at_start = true;
        let mut updates = 0u32;
        while let Some(&b) = block.get(pos) {
            if b & 0x80 != 0 {
                let index = decode_len(block, &mut pos, 7)?;
                let (n, v) = lookup(&self.table, index)?;
                if sink.admit(n.len(), v.len()) {
                    sink.fields.push(HeaderField {
                        name: n.to_vec(),
                        value: v.to_vec(),
                        never_indexed: false,
                    });
                }
            } else if b & 0x40 != 0 {
                let (name, value) = self.read_literal(block, &mut pos, 6)?;
                if sink.admit(name.len(), value.len()) {
                    sink.fields.push(HeaderField {
                        name: name.clone(),
                        value: value.clone(),
                        never_indexed: false,
                    });
                }
                self.table.insert(name, value);
            } else if b & 0x20 != 0 {
                updates += 1;
                if !at_start || updates > 2 {
                    return Err(HpackError::TableSizeUpdateMisplaced);
                }
                let size = decode_len(block, &mut pos, 5)?;
                if size > self.max_table_size {
                    return Err(HpackError::TableSizeTooLarge);
                }
                self.table.set_max_size(size);
                continue;
            } else {
                let never_indexed = b & 0x10 != 0;
                let (name, value) = self.read_literal(block, &mut pos, 4)?;
                if sink.admit(name.len(), value.len()) {
                    sink.fields.push(HeaderField { name, value, never_indexed });
                }
            }
            at_start = false;
        }
        if sink.over {
            return Err(HpackError::HeaderListTooLarge);
        }
        Ok(sink.fields)
    }

    fn read_literal(
        &self,
        block: &[u8],
        pos: &mut usize,
        prefix_bits: u32,
    ) -> Result<(Vec<u8>, Vec<u8>), HpackError> {
        let index = decode_len(block, pos, prefix_bits)?;
        let name = if index == 0 {
            decode_string(block, pos)?
        } else {
            lookup(&self.table, index)?.0.to_vec()
        };
        let value = decode_string(block, pos)?;
        Ok((name, value))
    }
}

/// Encodes an integer with an N-bit prefix; `first` carries the representation's high bits.
pub(crate) fn encode_int(out: &mut Vec<u8>, first: u8, prefix_bits: u32, value: usize) {
    let max = (1usize << prefix_bits) - 1;
    if value < max {
        out.push(first | value as u8);
        return;
    }
    out.push(first | max as u8);
    let mut rest = value - max;
    while rest >= 0x80 {
        out.push((rest & 0x7f) as u8 | 0x80);
        rest >>= 7;
    }
    out.push(rest as u8);
}

/// Fields whose values are credentials: always sent in the "never indexed" form.
fn is_sensitive(name: &[u8]) -> bool {
    [&b"cookie"[..], b"authorization", b"proxy-authorization"]
        .iter()
        .any(|s| name.eq_ignore_ascii_case(s))
}

/// Encoder for one connection's outgoing (request) header blocks. Deterministic: the same
/// sequence of inputs gives the same bytes on every machine.
#[derive(Debug)]
pub(crate) struct Encoder {
    table: DynamicTable,
    /// Smallest and final size since the last block, to be signalled at the next block.
    pending: Option<(usize, usize)>,
    use_huffman: bool,
}

impl Default for Encoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Encoder {
    /// The peer's table starts at the protocol default of 4,096.
    pub(crate) fn new() -> Self {
        Encoder { table: DynamicTable::new(4096), pending: None, use_huffman: true }
    }

    /// Off only to reproduce the RFC's plain examples; on by default (used when shorter).
    pub(crate) fn set_huffman(&mut self, on: bool) {
        self.use_huffman = on;
    }

    pub(crate) fn table(&self) -> &DynamicTable {
        &self.table
    }

    /// The peer's SETTINGS_HEADER_TABLE_SIZE. We never use more than 4,096 of it.
    pub(crate) fn set_peer_table_size(&mut self, peer: u32) {
        let size = usize::try_from(peer).unwrap_or(usize::MAX).min(4096);
        let current = self.table.max_size();
        self.pending = match self.pending {
            Some((min, _)) => Some((min.min(size), size)),
            None if size != current => Some((size.min(current), size)),
            None => None,
        };
    }

    fn write_string(&self, out: &mut Vec<u8>, s: &[u8]) {
        let huff_len = huffman::encoded_len(s);
        if self.use_huffman && huff_len < s.len() {
            encode_int(out, 0x80, 7, huff_len);
            huffman::encode(s, out);
        } else {
            encode_int(out, 0x00, 7, s.len());
            out.extend_from_slice(s);
        }
    }

    /// Index of an exact match and of a name-only match, static table first.
    fn find(&self, name: &[u8], value: &[u8]) -> (Option<usize>, Option<usize>) {
        let mut name_index = None;
        for (i, &(n, v)) in STATIC_TABLE.iter().enumerate() {
            if n.as_bytes() == name {
                if v.as_bytes() == value {
                    return (Some(i + 1), Some(i + 1));
                }
                name_index.get_or_insert(i + 1);
            }
        }
        let (exact, by_name) = self.table.find(name, value);
        let dynamic = STATIC_TABLE.len() + 1;
        if let Some(i) = exact {
            return (Some(dynamic + i), name_index.or(Some(dynamic + i)));
        }
        (None, name_index.or(by_name.map(|i| dynamic + i)))
    }

    /// Appends one header block for `fields` (names lower-case, as HTTP/2 requires).
    pub(crate) fn encode(&mut self, fields: &[(&[u8], &[u8])], out: &mut Vec<u8>) {
        if let Some((min, last)) = self.pending.take() {
            if min < last {
                encode_int(out, 0x20, 5, min);
                self.table.set_max_size(min);
            }
            encode_int(out, 0x20, 5, last);
            self.table.set_max_size(last);
        }
        for &(name, value) in fields {
            if is_sensitive(name) {
                let (_, by_name) = self.find(name, &[]);
                self.write_literal(out, 0x10, 4, by_name, name, value);
                continue;
            }
            let (exact, by_name) = self.find(name, value);
            if let Some(index) = exact {
                encode_int(out, 0x80, 7, index);
            } else if entry_size(name, value) > self.table.max_size() {
                // Indexing would only flush the table.
                self.write_literal(out, 0x00, 4, by_name, name, value);
            } else {
                self.write_literal(out, 0x40, 6, by_name, name, value);
                self.table.insert(name.to_vec(), value.to_vec());
            }
        }
    }

    fn write_literal(
        &self,
        out: &mut Vec<u8>,
        first: u8,
        prefix_bits: u32,
        name_index: Option<usize>,
        name: &[u8],
        value: &[u8],
    ) {
        match name_index {
            Some(i) => encode_int(out, first, prefix_bits, i),
            None => {
                out.push(first);
                self.write_string(out, name);
            }
        }
        self.write_string(out, value);
    }
}
