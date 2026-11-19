//! A PNG decoder for `createImageBitmap(blob)` where there is no document whose image loads
//! could decode a picture (a worker): every PNG form (all colour types and bit depths,
//! palettes, `tRNS` transparency, Adam7 interlacing), into straight-alpha RGBA8. Pictures of
//! other formats are not decoded here. Bounded: the pixels must fit `max_bytes`, and inflating
//! stops at the exact size the header announces, so a small file cannot expand without limit.

/// Most pixels on one side.
const MAX_SIDE: u32 = 65_536;

/// `(width, height, RGBA8 pixels)`, or `None` for anything that is not a well-formed PNG or
/// would need more than `max_bytes` of pixels.
pub(crate) fn decode(data: &[u8], max_bytes: u64) -> Option<(u32, u32, Vec<u8>)> {
    const SIG: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
    if data.get(..8)? != SIG {
        return None;
    }
    let mut at = 8;
    let mut head: Option<(u32, u32, u8, u8, bool)> = None;
    let mut palette: Vec<[u8; 4]> = Vec::new();
    let mut trns: Vec<u8> = Vec::new();
    let mut idat: Vec<u8> = Vec::new();
    loop {
        let len = u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?) as usize;
        let kind: [u8; 4] = data.get(at + 4..at + 8)?.try_into().ok()?;
        let body = data.get(at + 8..at.checked_add(8)?.checked_add(len)?)?;
        at = at + 12 + len;
        match &kind {
            b"IHDR" => {
                if body.len() != 13 {
                    return None;
                }
                let w = u32::from_be_bytes(body[0..4].try_into().ok()?);
                let h = u32::from_be_bytes(body[4..8].try_into().ok()?);
                let (depth, color, interlace) = (body[8], body[9], body[12]);
                let ok_depth = match color {
                    0 => matches!(depth, 1 | 2 | 4 | 8 | 16),
                    3 => matches!(depth, 1 | 2 | 4 | 8),
                    2 | 4 | 6 => matches!(depth, 8 | 16),
                    _ => false,
                };
                if !ok_depth || body[10] != 0 || body[11] != 0 || interlace > 1 || w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE {
                    return None;
                }
                if (w as u64) * (h as u64) * 4 > max_bytes {
                    return None;
                }
                head = Some((w, h, depth, color, interlace == 1));
            }
            b"PLTE" => {
                if body.len() % 3 != 0 || body.len() > 256 * 3 {
                    return None;
                }
                palette = body.chunks(3).map(|c| [c[0], c[1], c[2], 255]).collect();
            }
            b"tRNS" => trns = body.to_vec(),
            b"IDAT" => {
                head?;
                idat.extend_from_slice(body);
            }
            b"IEND" => break,
            _ => {}
        }
    }
    let (w, h, depth, color, interlaced) = head?;
    if color == 3 {
        if palette.is_empty() {
            return None;
        }
        for (i, a) in trns.iter().enumerate() {
            if let Some(p) = palette.get_mut(i) {
                p[3] = *a;
            }
        }
    }
    let channels: usize = match color {
        0 | 3 => 1,
        2 => 3,
        4 => 2,
        _ => 4,
    };
    let bits = channels * depth as usize;
    let passes: Vec<(usize, usize, usize, usize)> = if interlaced {
        vec![(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)]
    } else {
        vec![(0, 0, 1, 1)]
    };
    let (wu, hu) = (w as usize, h as usize);
    let sub = |p: &(usize, usize, usize, usize)| (wu.saturating_sub(p.0).div_ceil(p.2), hu.saturating_sub(p.1).div_ceil(p.3));
    let (mut want, mut rows) = (0usize, 0u64);
    for p in &passes {
        let (pw, ph) = sub(p);
        if pw > 0 && ph > 0 {
            want = want.checked_add(ph.checked_mul(1 + (pw * bits).div_ceil(8))?)?;
            rows += ph as u64;
        }
    }
    // what is held at once while decoding: the filtered scanlines and the pixels (a 16-bit
    // picture's scanlines are twice its pixels) within twice the bound plus a byte per row
    let held = (want as u64).saturating_add((w as u64) * (h as u64) * 4);
    if held > max_bytes.saturating_mul(2).saturating_add(rows) {
        return None;
    }
    let raw = zlib(&idat, want)?;
    if raw.len() != want {
        return None;
    }
    let mut out = vec![0u8; wu * hu * 4];
    let bpp = bits.div_ceil(8).max(1);
    let mut pos = 0;
    for p in &passes {
        let (pw, ph) = sub(p);
        if pw == 0 || ph == 0 {
            continue;
        }
        let stride = (pw * bits).div_ceil(8);
        let mut prev = vec![0u8; stride];
        let mut row = vec![0u8; stride];
        for y in 0..ph {
            let filter = raw[pos];
            row.copy_from_slice(&raw[pos + 1..pos + 1 + stride]);
            pos += 1 + stride;
            unfilter(filter, &mut row, &prev, bpp)?;
            for x in 0..pw {
                let px = pixel(&row, x, depth, color, &palette, &trns);
                let (ox, oy) = (p.0 + x * p.2, p.1 + y * p.3);
                let at = (oy * wu + ox) * 4;
                out[at..at + 4].copy_from_slice(&px);
            }
            std::mem::swap(&mut prev, &mut row);
        }
    }
    Some((w, h, out))
}

fn unfilter(filter: u8, row: &mut [u8], prev: &[u8], bpp: usize) -> Option<()> {
    for i in 0..row.len() {
        let a = if i >= bpp { row[i - bpp] as i16 } else { 0 };
        let b = prev[i] as i16;
        let c = if i >= bpp { prev[i - bpp] as i16 } else { 0 };
        let add = match filter {
            0 => 0,
            1 => a,
            2 => b,
            3 => (a + b) / 2,
            4 => {
                let p = a + b - c;
                let (pa, pb, pc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
                if pa <= pb && pa <= pc {
                    a
                } else if pb <= pc {
                    b
                } else {
                    c
                }
            }
            _ => return None,
        };
        row[i] = row[i].wrapping_add(add as u8);
    }
    Some(())
}

/// Sample `i` (of `depth` bits) of a row.
fn sample(row: &[u8], i: usize, depth: u8) -> u16 {
    match depth {
        16 => u16::from_be_bytes([row[i * 2], row[i * 2 + 1]]),
        8 => row[i] as u16,
        d => {
            let per = 8 / d as usize;
            let byte = row[i / per];
            let shift = 8 - d as usize * (i % per + 1);
            ((byte >> shift) & ((1u16 << d) - 1) as u8) as u16
        }
    }
}

fn pixel(row: &[u8], x: usize, depth: u8, color: u8, palette: &[[u8; 4]], trns: &[u8]) -> [u8; 4] {
    let max = ((1u32 << depth) - 1) as u16;
    let to8 = |v: u16| -> u8 { ((v as u32 * 255 + max as u32 / 2) / max as u32) as u8 };
    let key = |i: usize| trns.get(i * 2..i * 2 + 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
    match color {
        0 => {
            let v = sample(row, x, depth);
            let a = if key(0) == Some(v) { 0 } else { 255 };
            let g = to8(v);
            [g, g, g, a]
        }
        3 => palette.get(sample(row, x, depth) as usize).copied().unwrap_or([0, 0, 0, 0]),
        2 => {
            let (r, g, b) = (sample(row, x * 3, depth), sample(row, x * 3 + 1, depth), sample(row, x * 3 + 2, depth));
            let a = if key(0) == Some(r) && key(1) == Some(g) && key(2) == Some(b) { 0 } else { 255 };
            [to8(r), to8(g), to8(b), a]
        }
        4 => {
            let g = to8(sample(row, x * 2, depth));
            [g, g, g, to8(sample(row, x * 2 + 1, depth))]
        }
        _ => [to8(sample(row, x * 4, depth)), to8(sample(row, x * 4 + 1, depth)), to8(sample(row, x * 4 + 2, depth)), to8(sample(row, x * 4 + 3, depth))],
    }
}

/// A zlib stream inflated to at most `limit` bytes (more is an error).
fn zlib(d: &[u8], limit: usize) -> Option<Vec<u8>> {
    let (cmf, flg) = (*d.first()?, *d.get(1)?);
    if cmf & 0x0f != 8 || ((cmf as u16) << 8 | flg as u16) % 31 != 0 || flg & 0x20 != 0 {
        return None;
    }
    inflate(&d[2..], limit)
}

struct Bits<'a> {
    d: &'a [u8],
    pos: usize,
    /// a read went past the end of `d` (the stream may only be cut short)
    eof: bool,
}

impl Bits<'_> {
    fn bit(&mut self) -> Option<u32> {
        let Some(&byte) = self.d.get(self.pos / 8) else {
            self.eof = true;
            return None;
        };
        let b = (byte >> (self.pos % 8)) & 1;
        self.pos += 1;
        Some(b as u32)
    }
    fn bits(&mut self, n: u32) -> Option<u32> {
        let mut v = 0;
        for i in 0..n {
            v |= self.bit()? << i;
        }
        Some(v)
    }
}

/// A canonical Huffman code: how many codes of each length, and the symbols in code order.
struct Huff {
    count: [u16; 16],
    sym: Vec<u16>,
}

impl Huff {
    fn new(lengths: &[u8]) -> Option<Huff> {
        let mut count = [0u16; 16];
        for &l in lengths {
            if l > 15 {
                return None;
            }
            count[l as usize] += 1;
        }
        count[0] = 0;
        // over-subscribed codes are refused (incomplete ones are allowed)
        let mut left: i32 = 1;
        for &c in count.iter().skip(1) {
            left = left * 2 - c as i32;
            if left < 0 {
                return None;
            }
        }
        let mut offs = [0u16; 16];
        for l in 1..15 {
            offs[l + 1] = offs[l] + count[l];
        }
        let mut sym = vec![0u16; lengths.len()];
        for (s, &l) in lengths.iter().enumerate() {
            if l != 0 {
                sym[offs[l as usize] as usize] = s as u16;
                offs[l as usize] += 1;
            }
        }
        Some(Huff { count, sym })
    }
    fn decode(&self, b: &mut Bits) -> Option<u16> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for len in 1..16 {
            code |= b.bit()? as i32;
            let count = self.count[len] as i32;
            if code - first < count {
                return self.sym.get((index + code - first) as usize).copied();
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        None
    }
}

const LEN_BASE: [u16; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LEN_EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DIST_BASE: [u16; 30] = [1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577];
const DIST_EXTRA: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];

/// Raw DEFLATE data inflated to at most `limit` bytes.
pub(crate) fn inflate(d: &[u8], limit: usize) -> Option<Vec<u8>> {
    inflate_end(d, limit).map(|(out, _)| out)
}

/// Raw DEFLATE data inflated to at most `limit` bytes, and how many bytes of `d` the stream
/// took (what follows is not part of it). The fixed codes are built once per call, so the
/// work is proportional to the input whatever its blocks are (an empty fixed block is 10 bits).
pub(crate) fn inflate_end(d: &[u8], limit: usize) -> Option<(Vec<u8>, usize)> {
    let mut b = Bits { d, pos: 0, eof: false };
    let mut out: Vec<u8> = Vec::with_capacity(limit.min(1 << 20));
    let end = inflate_into(&mut b, limit, &mut out)?;
    Some((out, end))
}

/// What a stream cut short so far gives: its bytes decoded up to where the input ends, or
/// `None` if what is there is not valid.
pub(crate) fn inflate_prefix(d: &[u8], limit: usize) -> Option<Vec<u8>> {
    let mut b = Bits { d, pos: 0, eof: false };
    let mut out = Vec::new();
    match inflate_into(&mut b, limit, &mut out) {
        Some(_) => Some(out),
        None if b.eof => Some(out),
        None => None,
    }
}

fn inflate_into(b: &mut Bits, limit: usize, out: &mut Vec<u8>) -> Option<usize> {
    let d = b.d;
    let fixed = {
        let mut l = [8u8; 288];
        l[144..256].fill(9);
        l[256..280].fill(7);
        (Huff::new(&l)?, Huff::new(&[5u8; 30])?)
    };
    let mut dynamic_codes;
    loop {
        let last = b.bits(1)?;
        match b.bits(2)? {
            0 => {
                b.pos = b.pos.div_ceil(8) * 8;
                let len = b.bits(16)? as usize;
                let nlen = b.bits(16)? as usize;
                if len != !nlen & 0xffff || out.len() + len > limit {
                    return None;
                }
                let at = b.pos / 8;
                let Some(bytes) = d.get(at..at + len) else {
                    // (what is there is still decoded: a stream cut short gives it)
                    out.extend_from_slice(d.get(at..).unwrap_or(&[]));
                    b.eof = true;
                    return None;
                };
                out.extend_from_slice(bytes);
                b.pos += len * 8;
            }
            kind @ (1 | 2) => {
                let (lit, dist) = if kind == 1 {
                    (&fixed.0, &fixed.1)
                } else {
                    dynamic_codes = dynamic(b)?;
                    (&dynamic_codes.0, &dynamic_codes.1)
                };
                loop {
                    let s = lit.decode(b)? as usize;
                    if s < 256 {
                        if out.len() >= limit {
                            return None;
                        }
                        out.push(s as u8);
                    } else if s == 256 {
                        break;
                    } else {
                        let i = s - 257;
                        let len = *LEN_BASE.get(i)? as usize + b.bits(LEN_EXTRA[i] as u32)? as usize;
                        let ds = dist.decode(b)? as usize;
                        let dd = *DIST_BASE.get(ds)? as usize + b.bits(DIST_EXTRA[ds] as u32)? as usize;
                        if dd > out.len() || out.len() + len > limit {
                            return None;
                        }
                        let from = out.len() - dd;
                        for k in 0..len {
                            let v = out[from + k];
                            out.push(v);
                        }
                    }
                }
            }
            _ => return None,
        }
        if last == 1 {
            return Some(b.pos.div_ceil(8));
        }
    }
}

fn dynamic(b: &mut Bits) -> Option<(Huff, Huff)> {
    const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
    let hlit = b.bits(5)? as usize + 257;
    let hdist = b.bits(5)? as usize + 1;
    let hclen = b.bits(4)? as usize + 4;
    if hlit > 286 || hdist > 30 {
        return None;
    }
    let mut cl = [0u8; 19];
    for &o in ORDER.iter().take(hclen) {
        cl[o] = b.bits(3)? as u8;
    }
    let ch = Huff::new(&cl)?;
    let mut lengths = vec![0u8; hlit + hdist];
    let mut i = 0;
    while i < lengths.len() {
        let s = ch.decode(b)?;
        let (v, n) = match s {
            0..=15 => (s as u8, 1),
            16 => (*lengths.get(i.checked_sub(1)?)?, 3 + b.bits(2)? as usize),
            17 => (0, 3 + b.bits(3)? as usize),
            _ => (0, 11 + b.bits(7)? as usize),
        };
        if i + n > lengths.len() {
            return None;
        }
        lengths[i..i + n].fill(v);
        i += n;
    }
    Some((Huff::new(&lengths[..hlit])?, Huff::new(&lengths[hlit..])?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_what_the_encoder_wrote_and_refuses_damage_and_bombs() {
        let px: Vec<u8> = (0..5 * 3 * 4).map(|i| (i * 37 % 256) as u8).collect();
        let png = crate::script::natives_canvas::png::encode(5, 3, &px);
        assert_eq!(decode(&png, 1 << 20), Some((5, 3, px.clone())));
        // too large for the bound, cut short, not a PNG
        assert_eq!(decode(&png, 10), None);
        assert_eq!(decode(&png[..png.len() - 20], 1 << 20), None);
        assert_eq!(decode(b"GIF89a", 1 << 20), None);
        // a stream that inflates past the size the header announces
        let big = vec![0u8; 4096];
        let z = crate::script::natives_canvas::png::encode(32, 32, &big);
        let mut lie = z.clone();
        // IHDR says 1 x 1 now (its CRC is not checked): the data is far longer than that
        lie[16..24].copy_from_slice(&[0, 0, 0, 1, 0, 0, 0, 1]);
        assert_eq!(decode(&lie, 1 << 20), None);
    }

    // Pictures written by another encoder (Python's zlib, by a script of the test author):
    // a 2-bit palette with tRNS and Sub / Paeth filters; 16-bit RGBA, Adam7-interlaced, whose
    // data is one dynamic-Huffman block; 1-bit grey with a transparent key.
    const P1: &[u8] = &[137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 5, 0, 0, 0, 3, 2, 3, 0, 0, 0, 38, 88, 45, 107, 0, 0, 0, 12, 80, 76, 84, 69, 255, 0, 0, 0, 255, 0, 0, 0, 255, 10, 20, 30, 34, 136, 41, 4, 0, 0, 0, 3, 116, 82, 78, 83, 255, 128, 0, 127, 109, 104, 120, 0, 0, 0, 17, 73, 68, 65, 84, 120, 218, 99, 144, 102, 96, 57, 25, 195, 184, 74, 12, 0, 7, 195, 2, 6, 237, 214, 69, 98, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130];
    const E1: &[u8] = &[255, 0, 0, 255, 0, 255, 0, 128, 0, 0, 255, 0, 10, 20, 30, 255, 255, 0, 0, 255, 10, 20, 30, 255, 0, 0, 255, 0, 0, 255, 0, 128, 255, 0, 0, 255, 0, 255, 0, 128, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 10, 20, 30, 255];
    const P2: &[u8] = &[137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 9, 0, 0, 0, 9, 16, 6, 0, 0, 1, 199, 6, 234, 197, 0, 0, 1, 137, 73, 68, 65, 84, 120, 218, 93, 143, 177, 75, 66, 81, 20, 198, 239, 241, 25, 90, 9, 26, 6, 10, 207, 80, 202, 37, 136, 20, 44, 125, 16, 88, 155, 173, 54, 25, 4, 221, 57, 49, 156, 90, 180, 201, 92, 179, 63, 192, 177, 217, 92, 4, 219, 30, 52, 52, 213, 36, 40, 25, 164, 147, 67, 66, 58, 100, 62, 84, 236, 158, 119, 158, 26, 189, 229, 227, 251, 190, 223, 61, 231, 60, 96, 250, 55, 157, 190, 169, 82, 131, 177, 182, 10, 203, 252, 182, 42, 130, 135, 166, 106, 110, 104, 170, 8, 82, 28, 186, 140, 245, 206, 225, 74, 189, 187, 207, 182, 122, 118, 48, 151, 99, 103, 2, 169, 95, 114, 83, 55, 154, 238, 243, 148, 174, 61, 14, 225, 50, 27, 48, 54, 12, 96, 33, 158, 112, 56, 224, 199, 39, 94, 101, 104, 153, 19, 71, 142, 66, 41, 154, 254, 249, 192, 224, 186, 213, 231, 96, 74, 108, 149, 196, 172, 207, 72, 25, 6, 246, 162, 22, 12, 11, 117, 20, 135, 65, 242, 164, 232, 193, 98, 77, 174, 8, 240, 9, 129, 221, 26, 22, 108, 16, 168, 105, 58, 16, 16, 62, 108, 40, 200, 9, 150, 97, 108, 236, 194, 66, 28, 163, 23, 168, 51, 15, 27, 101, 255, 182, 229, 117, 44, 69, 254, 172, 66, 13, 27, 43, 193, 103, 141, 213, 237, 197, 209, 23, 6, 94, 133, 86, 248, 20, 2, 197, 223, 4, 97, 147, 39, 243, 174, 139, 81, 147, 118, 107, 243, 221, 17, 227, 54, 240, 87, 11, 33, 175, 50, 122, 198, 32, 154, 166, 226, 48, 77, 32, 122, 128, 157, 181, 186, 248, 155, 111, 57, 1, 25, 169, 51, 113, 227, 209, 230, 206, 216, 237, 17, 30, 117, 230, 101, 195, 123, 254, 249, 89, 15, 210, 205, 126, 94, 12, 106, 99, 177, 90, 33, 208, 86, 161, 129, 182, 10, 61, 88, 228, 228, 73, 153, 145, 147, 135, 165, 247, 211, 144, 24, 244, 130, 160, 51, 71, 224, 122, 142, 64, 103, 110, 162, 131, 11, 191, 232, 255, 243, 96, 221, 203, 182, 197, 160, 71, 12, 228, 56, 61, 64, 245, 232, 158, 46, 243, 196, 233, 1, 229, 204, 224, 192, 200, 201, 255, 2, 29, 114, 3, 37, 138, 211, 174, 25, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130];
    const E2: &[u8] = &[0, 0, 0, 255, 27, 0, 0, 251, 54, 1, 0, 247, 82, 1, 0, 243, 109, 2, 0, 239, 136, 2, 0, 236, 163, 3, 0, 232, 191, 3, 0, 228, 218, 4, 0, 224, 1, 18, 0, 255, 28, 18, 4, 251, 56, 19, 8, 247, 83, 19, 12, 243, 110, 20, 16, 239, 137, 20, 19, 236, 165, 21, 23, 232, 192, 21, 27, 228, 219, 22, 31, 224, 2, 36, 0, 255, 30, 36, 8, 251, 57, 36, 16, 247, 84, 37, 23, 243, 111, 37, 31, 239, 139, 38, 39, 235, 166, 38, 47, 232, 193, 39, 54, 228, 220, 39, 62, 224, 4, 53, 0, 255, 31, 54, 12, 251, 58, 54, 23, 247, 85, 55, 35, 243, 112, 55, 47, 239, 140, 56, 58, 235, 167, 56, 70, 232, 194, 57, 82, 228, 221, 57, 93, 224, 5, 71, 0, 255, 32, 72, 16, 251, 59, 72, 31, 247, 86, 73, 47, 243, 114, 73, 62, 239, 141, 73, 78, 235, 168, 74, 93, 231, 195, 74, 109, 228, 223, 75, 124, 224, 6, 89, 0, 255, 33, 89, 19, 251, 60, 90, 39, 247, 88, 90, 58, 243, 115, 91, 78, 239, 142, 91, 97, 235, 169, 92, 117, 231, 196, 92, 136, 228, 224, 93, 155, 224, 7, 107, 0, 255, 34, 107, 23, 251, 61, 108, 47, 247, 89, 108, 70, 243, 116, 109, 93, 239, 143, 109, 117, 235, 170, 109, 140, 231, 198, 110, 163, 228, 225, 110, 187, 224, 8, 124, 0, 255, 35, 125, 27, 251, 63, 125, 54, 247, 90, 126, 82, 243, 117, 126, 109, 239, 144, 127, 136, 235, 172, 127, 163, 231, 199, 128, 190, 227, 226, 128, 218, 224, 9, 142, 0, 255, 37, 143, 31, 251, 64, 143, 62, 247, 91, 144, 93, 243, 118, 144, 124, 239, 146, 145, 155, 235, 173, 145, 187, 231, 200, 146, 218, 227, 227, 146, 249, 224];
    const P3: &[u8] = &[137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 10, 0, 0, 0, 2, 1, 0, 0, 0, 0, 73, 26, 112, 125, 0, 0, 0, 2, 116, 82, 78, 83, 0, 1, 1, 148, 253, 174, 0, 0, 0, 14, 73, 68, 65, 84, 120, 218, 99, 8, 117, 96, 88, 213, 0, 0, 4, 131, 1, 192, 253, 251, 79, 217, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130];
    const E3: &[u8] = &[0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 0, 255, 255, 255, 255, 0, 255, 255, 255, 0, 0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 0, 255];

    #[test]
    fn decodes_other_encoders_pictures_of_every_kind() {
        assert_eq!(decode(P1, 1 << 20), Some((5, 3, E1.to_vec())));
        assert_eq!(decode(P2, 1 << 20), Some((9, 9, E2.to_vec())));
        assert_eq!(decode(P3, 1 << 20), Some((10, 2, E3.to_vec())));
    }

    #[test]
    fn the_bound_covers_pixels_and_what_decoding_holds() {
        let px: Vec<u8> = (0..5 * 3 * 4).map(|i| (i * 11 % 256) as u8).collect();
        let png = crate::script::natives_canvas::png::encode(5, 3, &px);
        // exactly at the bound, and one byte less
        assert_eq!(decode(&png, 60), Some((5, 3, px)));
        assert_eq!(decode(&png, 59), None);
        // 9 x 9 16-bit RGBA: 324 bytes of pixels, 648 bytes of samples in its scanlines
        assert_eq!(decode(P2, 324), None);
        assert_eq!(decode(P2, 485), None);
        assert_eq!(decode(P2, 486).map(|d| d.2), Some(E2.to_vec()));
    }

    /// `data` with a chunk of `kind` holding `body` appended (the CRC is not checked: zeros).
    fn chunk(data: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) {
        data.extend_from_slice(&(body.len() as u32).to_be_bytes());
        data.extend_from_slice(kind);
        data.extend_from_slice(body);
        data.extend_from_slice(&[0; 4]);
    }

    #[test]
    fn a_huge_header_with_no_data_returns_nothing() {
        for idat in [&[][..], &[0x78, 0x01, 0x01, 0x00, 0x00, 0xff, 0xff][..]] {
            let mut d = vec![137, 80, 78, 71, 13, 10, 26, 10];
            let mut ihdr = Vec::new();
            ihdr.extend_from_slice(&65536u32.to_be_bytes());
            ihdr.extend_from_slice(&65536u32.to_be_bytes());
            ihdr.extend_from_slice(&[16, 6, 0, 0, 0]);
            chunk(&mut d, b"IHDR", &ihdr);
            chunk(&mut d, b"IDAT", idat);
            chunk(&mut d, b"IEND", &[]);
            // the 32 GiB of pixels are never allocated: inflating stops first
            assert_eq!(decode(&d, u64::MAX), None);
        }
    }

    fn check(d: &[u8]) {
        if let Some((w, h, px)) = decode(d, u64::MAX) {
            assert!(w > 0 && h > 0);
            assert_eq!(px.len() as u64, w as u64 * h as u64 * 4);
        }
    }

    #[test]
    fn damaged_pictures_never_panic() {
        let px: Vec<u8> = (0..7 * 4 * 4).map(|i| (i * 53 % 256) as u8).collect();
        let own = crate::script::natives_canvas::png::encode(7, 4, &px);
        for pic in [P1, P2, P3, &own[..]] {
            for n in 0..=pic.len() {
                check(&pic[..n]);
            }
            let mut d = pic.to_vec();
            for i in 0..d.len() {
                let orig = d[i];
                for v in [0x00, 0xff, orig ^ 0x01, orig ^ 0x80] {
                    d[i] = v;
                    check(&d);
                }
                d[i] = orig;
            }
        }
    }
}
