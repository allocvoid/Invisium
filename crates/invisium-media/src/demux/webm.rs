//! Our own WebM / Matroska demuxer.
//!
//! Reads EBML through `ByteSource` only. Everything in the file is untrusted: every size is
//! checked against a fixed bound before anything is read for it, buffers grow only with bytes
//! that really arrived, and arithmetic on positions and times is checked or saturating.
//!
//! The walk over the Segment is flat: Cluster (and Segment) are entered, every other element is
//! either understood (Timecode, SimpleBlock, BlockGroup) or skipped by its size. That handles
//! clusters of unknown size for free: the next Cluster (or any level-1 element) simply follows.

use std::collections::{HashMap, VecDeque};

use crate::api::{
    AudioCodec, AudioConfig, ByteSource, Demuxer, MediaError, Micros, Next, Opened, Read, Sample,
    TrackInfo, TrackKind, VideoCodec, VideoConfig,
};

const ID_EBML: u32 = 0x1A45_DFA3;
const ID_DOCTYPE: u32 = 0x4282;
const ID_SEGMENT: u32 = 0x1853_8067;
const ID_SEEKHEAD: u32 = 0x114D_9B74;
const ID_SEEK: u32 = 0x4DBB;
const ID_SEEKID: u32 = 0x53AB;
const ID_SEEKPOS: u32 = 0x53AC;
const ID_INFO: u32 = 0x1549_A966;
const ID_TIMESCALE: u32 = 0x2A_D7B1;
const ID_DURATION: u32 = 0x4489;
const ID_TRACKS: u32 = 0x1654_AE6B;
const ID_TRACKENTRY: u32 = 0xAE;
const ID_TRACKNUMBER: u32 = 0xD7;
const ID_TRACKTYPE: u32 = 0x83;
const ID_CODECID: u32 = 0x86;
const ID_CODECPRIVATE: u32 = 0x63A2;
const ID_DEFAULTDURATION: u32 = 0x23_E383;
const ID_VIDEO: u32 = 0xE0;
const ID_PIXELW: u32 = 0xB0;
const ID_PIXELH: u32 = 0xBA;
const ID_DISPW: u32 = 0x54B0;
const ID_DISPH: u32 = 0x54BA;
const ID_AUDIO: u32 = 0xE1;
const ID_SAMPLINGFREQ: u32 = 0xB5;
const ID_CHANNELS: u32 = 0x9F;
const ID_CONTENTENCODINGS: u32 = 0x6D80;
const ID_CLUSTER: u32 = 0x1F43_B675;
const ID_TIMECODE: u32 = 0xE7;
const ID_SIMPLEBLOCK: u32 = 0xA3;
const ID_BLOCKGROUP: u32 = 0xA0;
const ID_BLOCK: u32 = 0xA1;
const ID_BLOCKDURATION: u32 = 0x9B;
const ID_REFBLOCK: u32 = 0xFB;
const ID_CUES: u32 = 0x1C53_BB6B;
const ID_CUEPOINT: u32 = 0xBB;
const ID_CUETIME: u32 = 0xB3;
const ID_CUETRACKPOS: u32 = 0xB7;
const ID_CUETRACK: u32 = 0xF7;
const ID_CUECLUSTERPOS: u32 = 0xF1;

/// Bounds on what one element may claim before we refuse it.
const MAX_SMALL_BODY: u64 = 1 << 20; // EBML header, Info, SeekHead
const MAX_TRACKS_BODY: u64 = 8 << 20;
const MAX_CUES_BODY: u64 = 16 << 20;
const MAX_BLOCK: u64 = 64 << 20;
/// Samples kept per track while another track is being asked for.
const MAX_QUEUE: usize = 4096;
/// Bytes kept in all queues together before samples of tracks nobody asks for are dropped.
const MAX_QUEUED_BYTES: usize = 256 << 20;
/// Bytes asked of the source in one read while filling a body.
const READ_CHUNK: usize = 64 * 1024;

fn bad(m: &str) -> MediaError {
    MediaError::Malformed(format!("webm: {m}"))
}

/// The outcome of a read that may not be complete yet.
enum Got<T> {
    Ok(T),
    Pending,
    End,
}

// ---------------------------------------------------------------------------------------------
// EBML primitives on slices

fn vint_len(first: u8) -> Option<usize> {
    if first == 0 {
        None
    } else {
        Some(first.leading_zeros() as usize + 1)
    }
}

/// An element id (marker bits kept). `Ok(None)`: the slice is too short.
fn parse_id(b: &[u8]) -> Result<Option<(u32, usize)>, MediaError> {
    let Some(&first) = b.first() else { return Ok(None) };
    let l = vint_len(first).ok_or_else(|| bad("bad id"))?;
    if l > 4 {
        return Err(bad("id longer than 4 bytes"));
    }
    if b.len() < l {
        return Ok(None);
    }
    let v = b[..l].iter().fold(0u32, |v, &x| (v << 8) | x as u32);
    Ok(Some((v, l)))
}

/// A size vint: the value (None = unknown size) and its length. `Ok(None)`: too short.
fn parse_size(b: &[u8]) -> Result<Option<(Option<u64>, usize)>, MediaError> {
    let Some(&first) = b.first() else { return Ok(None) };
    let l = vint_len(first).ok_or_else(|| bad("bad size"))?;
    if b.len() < l {
        return Ok(None);
    }
    let mut v = (first & (0xFFu16 >> l) as u8) as u64;
    for &x in &b[1..l] {
        v = (v << 8) | x as u64;
    }
    let all_ones = (1u64 << (7 * l)) - 1;
    Ok(Some((if v == all_ones { None } else { Some(v) }, l)))
}

#[derive(Clone, Copy, Debug)]
struct Hdr {
    id: u32,
    size: Option<u64>,
    hlen: u64,
}

fn parse_header(b: &[u8]) -> Result<Option<Hdr>, MediaError> {
    let Some((id, il)) = parse_id(b)? else { return Ok(None) };
    let Some((size, sl)) = parse_size(&b[il..])? else { return Ok(None) };
    Ok(Some(Hdr { id, size, hlen: (il + sl) as u64 }))
}

fn read_uint(b: &[u8]) -> Result<u64, MediaError> {
    if b.len() > 8 {
        return Err(bad("integer longer than 8 bytes"));
    }
    Ok(b.iter().fold(0u64, |v, &x| (v << 8) | x as u64))
}

fn read_float(b: &[u8]) -> Option<f64> {
    match b.len() {
        4 => Some(f32::from_be_bytes([b[0], b[1], b[2], b[3]]) as f64),
        8 => {
            let mut a = [0u8; 8];
            a.copy_from_slice(b);
            Some(f64::from_be_bytes(a))
        }
        _ => None,
    }
}

/// Calls `f` for each child of a complete body held in memory.
fn for_each_child(
    b: &[u8],
    mut f: impl FnMut(u32, &[u8]) -> Result<(), MediaError>,
) -> Result<(), MediaError> {
    let mut p = 0usize;
    while p < b.len() {
        let h = parse_header(&b[p..])?.ok_or_else(|| bad("child header cut off"))?;
        let size = h.size.ok_or_else(|| bad("child of unknown size"))?;
        let start = p + h.hlen as usize;
        let rest = (b.len() - start) as u64;
        if size > rest {
            return Err(bad("child larger than its parent"));
        }
        let end = start + size as usize;
        f(h.id, &b[start..end])?;
        p = end;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Reading from the source

/// Reads up to `buf.len()` bytes at `pos`; fewer only at the end of the source.
fn read_some(src: &mut dyn ByteSource, pos: u64, buf: &mut [u8]) -> Got<usize> {
    let mut filled = 0usize;
    while filled < buf.len() {
        let Some(at) = pos.checked_add(filled as u64) else { break };
        match src.read_at(at, &mut buf[filled..]) {
            Read::Bytes(0) => break,
            Read::Bytes(n) => filled += n.min(buf.len() - filled),
            Read::Pending => return Got::Pending,
            Read::End => break,
        }
    }
    Got::Ok(filled)
}

fn read_header_at(src: &mut dyn ByteSource, pos: u64) -> Result<Got<Hdr>, MediaError> {
    let mut buf = [0u8; 12];
    let mut n = 0usize;
    while n < buf.len() {
        let Some(at) = pos.checked_add(n as u64) else { break };
        match src.read_at(at, &mut buf[n..]) {
            Read::Bytes(0) | Read::End => break,
            Read::Bytes(k) => n += k.min(buf.len() - n),
            // A header shorter than 12 bytes may already be complete.
            Read::Pending => {
                return Ok(match parse_header(&buf[..n])? {
                    Some(h) => Got::Ok(h),
                    None => Got::Pending,
                })
            }
        }
    }
    match parse_header(&buf[..n])? {
        Some(h) => Ok(Got::Ok(h)),
        // Too few bytes before the end: a truncated file ends here.
        None => Ok(Got::End),
    }
}

/// A body being filled. Grows only with bytes that arrived, so a lying size costs nothing,
/// and keeps what it has across `Pending`.
struct Fetch {
    pos: u64,
    want: usize,
    buf: Vec<u8>,
}

impl Fetch {
    fn new(pos: u64, want: usize) -> Self {
        Fetch { pos, want, buf: Vec::new() }
    }

    fn fill(&mut self, src: &mut dyn ByteSource) -> Got<()> {
        while self.buf.len() < self.want {
            let old = self.buf.len();
            let chunk = (self.want - old).min(READ_CHUNK);
            let Some(at) = self.pos.checked_add(old as u64) else { return Got::End };
            self.buf.resize(old + chunk, 0);
            match src.read_at(at, &mut self.buf[old..]) {
                Read::Bytes(n) if n > 0 => self.buf.truncate(old + n.min(chunk)),
                Read::Pending => {
                    self.buf.truncate(old);
                    return Got::Pending;
                }
                _ => {
                    self.buf.truncate(old);
                    return Got::End;
                }
            }
        }
        Got::Ok(())
    }
}

/// Reads a whole body of at most `max` bytes (stateless: used while opening and for Cues).
fn fetch_body(
    src: &mut dyn ByteSource,
    data: u64,
    size: Option<u64>,
    max: u64,
    what: &str,
) -> Result<Got<Vec<u8>>, MediaError> {
    let size = size.ok_or_else(|| bad(&format!("{what} of unknown size")))?;
    if size > max {
        return Err(bad(&format!("{what} too large")));
    }
    let mut f = Fetch::new(data, size as usize);
    Ok(match f.fill(src) {
        Got::Ok(()) => Got::Ok(f.buf),
        Got::Pending => Got::Pending,
        Got::End => Got::End,
    })
}

// ---------------------------------------------------------------------------------------------
// Blocks

struct BlockHead {
    track: u32,
    rel: i16,
    flags: u8,
    hlen: usize,
}

fn parse_block_head(b: &[u8]) -> Result<BlockHead, MediaError> {
    let (num, l) = parse_size(b)?.ok_or_else(|| bad("block cut off"))?;
    let num = num.ok_or_else(|| bad("bad track number"))?;
    if b.len() < l + 3 {
        return Err(bad("block cut off"));
    }
    let track = u32::try_from(num).map_err(|_| bad("track number too large"))?;
    let rel = i16::from_be_bytes([b[l], b[l + 1]]);
    Ok(BlockHead { track, rel, flags: b[l + 2], hlen: l + 3 })
}

/// Splits a block's payload into its frames following its lacing.
fn split_lacing(b: &[u8], flags: u8) -> Result<Vec<&[u8]>, MediaError> {
    let lacing = (flags >> 1) & 3;
    if lacing == 0 {
        return Ok(vec![b]);
    }
    let (&n, mut rest) = b.split_first().ok_or_else(|| bad("lace count missing"))?;
    let count = n as usize + 1;
    let mut sizes: Vec<usize> = Vec::with_capacity(count);
    match lacing {
        1 => {
            for _ in 0..count - 1 {
                let mut s = 0usize;
                loop {
                    let (&x, r) = rest.split_first().ok_or_else(|| bad("xiph lace cut off"))?;
                    rest = r;
                    s += x as usize;
                    if x != 255 {
                        break;
                    }
                }
                sizes.push(s);
            }
        }
        3 => {
            let mut prev: i64 = 0;
            for i in 0..count - 1 {
                let (v, l) = parse_size(rest)?.ok_or_else(|| bad("ebml lace cut off"))?;
                let v = v.ok_or_else(|| bad("ebml lace of unknown size"))?;
                rest = &rest[l..];
                let s = if i == 0 {
                    i64::try_from(v).map_err(|_| bad("lace too large"))?
                } else {
                    let bias = (1i64 << (7 * l - 1)) - 1;
                    prev.checked_add(v as i64 - bias).ok_or_else(|| bad("lace overflow"))?
                };
                if s < 0 {
                    return Err(bad("negative lace size"));
                }
                prev = s;
                sizes.push(usize::try_from(s).map_err(|_| bad("lace too large"))?);
            }
        }
        _ => {
            if rest.len() % count != 0 {
                return Err(bad("fixed lacing does not divide"));
            }
            let each = rest.len() / count;
            for _ in 0..count - 1 {
                sizes.push(each);
            }
        }
    }
    let mut out = Vec::with_capacity(count);
    for s in sizes {
        if s > rest.len() {
            return Err(bad("lace larger than the block"));
        }
        let (a, r) = rest.split_at(s);
        out.push(a);
        rest = r;
    }
    out.push(rest);
    Ok(out)
}

/// A block as the walk found it.
struct Blk {
    /// Position of the SimpleBlock / BlockGroup element.
    at: u64,
    cluster_tc: Option<u64>,
    simple: bool,
    /// The Block bytes (in a scan, only the first bytes of a SimpleBlock).
    data: Vec<u8>,
    duration: Option<u64>,
    has_ref: bool,
}

/// A position in the flat walk.
struct Walker {
    pos: u64,
    cluster_tc: Option<u64>,
    body: Option<Fetch>,
}

impl Walker {
    fn new(pos: u64) -> Self {
        Walker { pos, cluster_tc: None, body: None }
    }
}

/// One element of the walk. `full == false` reads only the head of SimpleBlocks (seek scan).
fn step(
    seg_end: Option<u64>,
    w: &mut Walker,
    src: &mut dyn ByteSource,
    full: bool,
) -> Result<Got<Option<Blk>>, MediaError> {
    if seg_end.is_some_and(|e| w.pos >= e) {
        return Ok(Got::End);
    }
    let h = match read_header_at(src, w.pos)? {
        Got::Ok(h) => h,
        Got::Pending => return Ok(Got::Pending),
        Got::End => return Ok(Got::End),
    };
    let data = w.pos.checked_add(h.hlen).ok_or_else(|| bad("position overflow"))?;
    if h.id == ID_CLUSTER || h.id == ID_SEGMENT {
        if h.id == ID_CLUSTER {
            w.cluster_tc = None;
        }
        w.pos = data;
        return Ok(Got::Ok(None));
    }
    let size = h.size.ok_or_else(|| bad("element of unknown size"))?;
    let next = data.checked_add(size).ok_or_else(|| bad("size overflow"))?;
    let mut out = None;
    match h.id {
        ID_TIMECODE => {
            if size > 8 {
                return Err(bad("cluster timecode too long"));
            }
            let mut b = [0u8; 8];
            let b = &mut b[..size as usize];
            match read_some(src, data, b) {
                Got::Ok(n) if n == b.len() => {}
                Got::Pending => return Ok(Got::Pending),
                _ => return Ok(Got::End),
            }
            w.cluster_tc = Some(read_uint(b)?);
        }
        ID_SIMPLEBLOCK | ID_BLOCKGROUP => {
            if size > MAX_BLOCK {
                return Err(bad("block too large"));
            }
            let simple = h.id == ID_SIMPLEBLOCK;
            let want = if simple && !full { size.min(16) } else { size } as usize;
            let mut f = match w.body.take() {
                Some(f) if f.pos == data && f.want == want => f,
                _ => Fetch::new(data, want),
            };
            match f.fill(src) {
                Got::Ok(()) => {}
                Got::Pending => {
                    w.body = Some(f);
                    return Ok(Got::Pending);
                }
                Got::End => return Ok(Got::End),
            }
            let mut blk = Blk {
                at: w.pos,
                cluster_tc: w.cluster_tc,
                simple,
                data: Vec::new(),
                duration: None,
                has_ref: false,
            };
            if simple {
                blk.data = f.buf;
            } else {
                let mut block = None;
                for_each_child(&f.buf, |id, b| {
                    match id {
                        ID_BLOCK => block = Some(b.to_vec()),
                        ID_BLOCKDURATION => blk.duration = Some(read_uint(b)?),
                        ID_REFBLOCK => blk.has_ref = true,
                        _ => {}
                    }
                    Ok(())
                })?;
                blk.data = block.ok_or_else(|| bad("block group without a block"))?;
            }
            out = Some(blk);
        }
        _ => {}
    }
    w.pos = next;
    Ok(Got::Ok(out))
}

// ---------------------------------------------------------------------------------------------
// The demuxer

struct TrackMeta {
    default_duration_us: Option<Micros>,
    video: bool,
}

pub struct WebmDemuxer {
    tracks: Vec<TrackInfo>,
    meta: HashMap<u32, TrackMeta>,
    duration: Option<Micros>,
    scale_ns: u64,
    seg_start: u64,
    seg_end: Option<u64>,
    first_cluster: u64,
    cues_pos: Option<u64>,
    cues_fetch: Option<Fetch>,
    /// (time in microseconds, cluster position relative to the segment data).
    cues: Option<Vec<(Micros, u64)>>,
    cues_failed: bool,
    walker: Walker,
    queues: HashMap<u32, VecDeque<Sample>>,
    queued_bytes: usize,
    ended: bool,
    scan: Option<Scan>,
    main_track: u32,
}

struct Scan {
    to: Micros,
    start: u64,
    walker: Walker,
    best: Option<(u64, Option<u64>, Micros)>,
}

fn ticks_to_us(ticks: i128, scale_ns: u64) -> Micros {
    let ns = ticks.checked_mul(scale_ns as i128).unwrap_or(if ticks < 0 { i128::MIN } else { i128::MAX });
    (ns / 1000).clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

impl WebmDemuxer {
    fn deliver(&mut self, blk: Blk, track_wanted: u32) -> Result<(), MediaError> {
        let head = parse_block_head(&blk.data)?;
        let Some(meta) = self.meta.get(&head.track) else { return Ok(()) };
        let ticks = blk.cluster_tc.unwrap_or(0) as i128 + head.rel as i128;
        let pts = ticks_to_us(ticks, self.scale_ns);
        let keyframe = if blk.simple { head.flags & 0x80 != 0 } else { !blk.has_ref };
        let frames = split_lacing(&blk.data[head.hlen..], head.flags)?;
        let n = frames.len() as i64;
        let each = match blk.duration {
            Some(d) => ticks_to_us(d as i128, self.scale_ns) / n.max(1),
            None => meta.default_duration_us.unwrap_or(0),
        };
        let q = self.queues.entry(head.track).or_default();
        for (i, fr) in frames.into_iter().enumerate() {
            let t = pts.saturating_add(each.saturating_mul(i as i64));
            while head.track != track_wanted
                && (q.len() >= MAX_QUEUE || self.queued_bytes + fr.len() > MAX_QUEUED_BYTES)
            {
                let Some(old) = q.pop_front() else { break };
                self.queued_bytes -= old.data.len();
            }
            self.queued_bytes += fr.len();
            q.push_back(Sample {
                data: fr.to_vec(),
                pts: t,
                // Matroska stores presentation times only.
                dts: t,
                duration: each,
                keyframe: keyframe || !meta.video,
            });
        }
        Ok(())
    }

    fn load_cues(&mut self, src: &mut dyn ByteSource) -> Result<Got<()>, MediaError> {
        let Some(cp) = self.cues_pos else { return Ok(Got::End) };
        if self.cues_fetch.is_none() {
            let h = match read_header_at(src, cp)? {
                Got::Ok(h) => h,
                Got::Pending => return Ok(Got::Pending),
                Got::End => return Ok(Got::End),
            };
            if h.id != ID_CUES {
                return Err(bad("seek head points to no cues"));
            }
            let size = h.size.ok_or_else(|| bad("cues of unknown size"))?;
            if size > MAX_CUES_BODY {
                return Err(bad("cues too large"));
            }
            let data = cp.checked_add(h.hlen).ok_or_else(|| bad("position overflow"))?;
            self.cues_fetch = Some(Fetch::new(data, size as usize));
        }
        let f = self.cues_fetch.as_mut().expect("set above");
        match f.fill(src) {
            Got::Ok(()) => {}
            Got::Pending => return Ok(Got::Pending),
            Got::End => return Ok(Got::End),
        }
        let body = self.cues_fetch.take().map(|f| f.buf).unwrap_or_default();
        let mut cues = Vec::new();
        let main = self.main_track;
        let scale = self.scale_ns;
        for_each_child(&body, |id, b| {
            if id != ID_CUEPOINT {
                return Ok(());
            }
            let mut time = None;
            let mut pos = None;
            for_each_child(b, |id, b| {
                match id {
                    ID_CUETIME => time = Some(read_uint(b)?),
                    ID_CUETRACKPOS => {
                        let mut track = None;
                        let mut cpos = None;
                        for_each_child(b, |id, b| {
                            match id {
                                ID_CUETRACK => track = Some(read_uint(b)?),
                                ID_CUECLUSTERPOS => cpos = Some(read_uint(b)?),
                                _ => {}
                            }
                            Ok(())
                        })?;
                        if (pos.is_none() || track == Some(main as u64)) && cpos.is_some() {
                            pos = cpos;
                        }
                    }
                    _ => {}
                }
                Ok(())
            })?;
            if let (Some(t), Some(p)) = (time, pos) {
                cues.push((ticks_to_us(t as i128, scale), p));
            }
            Ok(())
        })?;
        cues.sort_by_key(|c| c.0);
        self.cues = Some(cues);
        Ok(Got::Ok(()))
    }
}

impl Demuxer for WebmDemuxer {
    fn tracks(&self) -> &[TrackInfo] {
        &self.tracks
    }

    fn duration(&self) -> Option<Micros> {
        self.duration
    }

    fn next(&mut self, source: &mut dyn ByteSource, track: u32) -> Result<Next, MediaError> {
        if !self.meta.contains_key(&track) {
            return Ok(Next::End);
        }
        loop {
            if let Some(s) = self.queues.get_mut(&track).and_then(|q| q.pop_front()) {
                self.queued_bytes -= s.data.len();
                return Ok(Next::Sample(s));
            }
            if self.ended {
                return Ok(Next::End);
            }
            match step(self.seg_end, &mut self.walker, source, true)? {
                Got::Pending => return Ok(Next::Pending),
                Got::End => self.ended = true,
                Got::Ok(None) => {}
                Got::Ok(Some(blk)) => self.deliver(blk, track)?,
            }
        }
    }

    fn seek(&mut self, source: &mut dyn ByteSource, to: Micros) -> Result<Option<Micros>, MediaError> {
        if self.cues.is_none() && !self.cues_failed {
            match self.load_cues(source) {
                Ok(Got::Pending) => return Ok(None),
                Ok(Got::Ok(())) => {}
                Ok(Got::End) | Err(_) => {
                    self.cues_failed = true;
                    self.cues_fetch = None;
                }
            }
        }
        let (start, start_time) = match &self.cues {
            Some(c) => match c.iter().rev().find(|(t, _)| *t <= to) {
                Some(&(t, rel)) => match self.seg_start.checked_add(rel) {
                    Some(p) => (p, t),
                    None => (self.first_cluster, 0),
                },
                None => (self.first_cluster, 0),
            },
            None => (self.first_cluster, 0),
        };
        let mut scan = match self.scan.take() {
            Some(s) if s.to == to && s.start == start => s,
            _ => Scan { to, start, walker: Walker::new(start), best: None },
        };
        loop {
            match step(self.seg_end, &mut scan.walker, source, false)? {
                Got::Pending => {
                    self.scan = Some(scan);
                    return Ok(None);
                }
                Got::End => break,
                Got::Ok(None) => {}
                Got::Ok(Some(blk)) => {
                    let Ok(head) = parse_block_head(&blk.data) else { continue };
                    if head.track != self.main_track {
                        continue;
                    }
                    let ticks = blk.cluster_tc.unwrap_or(0) as i128 + head.rel as i128;
                    let t = ticks_to_us(ticks, self.scale_ns);
                    if t > to {
                        break;
                    }
                    let key = if blk.simple { head.flags & 0x80 != 0 } else { !blk.has_ref };
                    if key {
                        scan.best = Some((blk.at, blk.cluster_tc, t));
                    }
                }
            }
        }
        self.queues.clear();
        self.queued_bytes = 0;
        self.ended = false;
        Ok(Some(match scan.best {
            Some((at, tc, t)) => {
                self.walker = Walker { pos: at, cluster_tc: tc, body: None };
                t
            }
            None => {
                self.walker = Walker::new(start);
                start_time
            }
        }))
    }
}

// ---------------------------------------------------------------------------------------------
// Opening

fn parse_track(b: &[u8], scale_dur: Option<Micros>) -> Result<Option<(TrackInfo, TrackMeta)>, MediaError> {
    let mut number = None;
    let mut ttype = 0u64;
    let mut codec = String::new();
    let mut private = Vec::new();
    let mut default_ns = None;
    let (mut pw, mut ph, mut dw, mut dh) = (0u64, 0u64, None, None);
    let mut rate = 8000.0f64;
    let mut channels = 1u64;
    let mut encoded = false;
    for_each_child(b, |id, b| {
        match id {
            ID_TRACKNUMBER => number = Some(read_uint(b)?),
            ID_TRACKTYPE => ttype = read_uint(b)?,
            ID_CODECID => codec = String::from_utf8_lossy(b).trim_end_matches('\0').to_string(),
            ID_CODECPRIVATE => private = b.to_vec(),
            ID_DEFAULTDURATION => default_ns = Some(read_uint(b)?),
            ID_CONTENTENCODINGS => encoded = true,
            ID_VIDEO => for_each_child(b, |id, b| {
                match id {
                    ID_PIXELW => pw = read_uint(b)?,
                    ID_PIXELH => ph = read_uint(b)?,
                    ID_DISPW => dw = Some(read_uint(b)?),
                    ID_DISPH => dh = Some(read_uint(b)?),
                    _ => {}
                }
                Ok(())
            })?,
            ID_AUDIO => for_each_child(b, |id, b| {
                match id {
                    ID_SAMPLINGFREQ => {
                        if let Some(f) = read_float(b) {
                            rate = f;
                        }
                    }
                    ID_CHANNELS => channels = read_uint(b)?,
                    _ => {}
                }
                Ok(())
            })?,
            _ => {}
        }
        Ok(())
    })?;
    let Some(number) = number.and_then(|n| u32::try_from(n).ok()).filter(|&n| n != 0) else {
        return Ok(None);
    };
    // Compressed or encrypted frames are not read yet: such a track would give wrong data.
    if encoded {
        return Ok(None);
    }
    let clamp32 = |v: u64| v.min(u32::MAX as u64) as u32;
    let kind = match ttype {
        1 => {
            let codec = match codec.as_str() {
                "V_VP9" => VideoCodec::Vp9,
                "V_AV1" => VideoCodec::Av1,
                "V_MPEG4/ISO/AVC" => VideoCodec::H264,
                "V_MPEGH/ISO/HEVC" => VideoCodec::Hevc,
                _ => return Ok(None),
            };
            // VP9's CodecPrivate is not a vpcC record: hand nothing.
            let extra = if codec == VideoCodec::Vp9 { Vec::new() } else { private };
            TrackKind::Video(VideoConfig {
                codec,
                extra,
                coded_width: clamp32(pw),
                coded_height: clamp32(ph),
                display_width: clamp32(dw.unwrap_or(pw)),
                display_height: clamp32(dh.unwrap_or(ph)),
                rotation: 0,
            })
        }
        2 => {
            let codec = match codec.as_str() {
                "A_OPUS" => AudioCodec::Opus,
                "A_VORBIS" => AudioCodec::Vorbis,
                "A_FLAC" => AudioCodec::Flac,
                "A_MPEG/L3" => AudioCodec::Mp3,
                c if c.starts_with("A_AAC") => AudioCodec::Aac,
                _ => return Ok(None),
            };
            let rate = if rate.is_finite() && rate >= 1.0 { rate.min(u32::MAX as f64) as u32 } else { 0 };
            TrackKind::Audio(AudioConfig {
                codec,
                extra: private,
                sample_rate: rate,
                channels: channels.min(u16::MAX as u64) as u16,
            })
        }
        _ => return Ok(None),
    };
    let video = matches!(kind, TrackKind::Video(_));
    let meta = TrackMeta {
        default_duration_us: default_ns.map(|ns| (ns / 1000).min(i64::MAX as u64) as i64),
        video,
    };
    Ok(Some((TrackInfo { id: number, kind, duration: scale_dur }, meta)))
}

/// Opens a WebM / Matroska file. `Unsupported` when the bytes are not EBML with doctype
/// `webm` or `matroska`. Stateless: after `Pending`, call again when more bytes are there.
pub fn open(source: &mut dyn ByteSource) -> Result<Opened, MediaError> {
    let not_webm = || MediaError::Unsupported("not webm / matroska".into());
    let mut magic = [0u8; 4];
    match read_some(source, 0, &mut magic) {
        Got::Ok(4) => {}
        Got::Pending => return Ok(Opened::Pending),
        _ => return Err(not_webm()),
    }
    if u32::from_be_bytes(magic) != ID_EBML {
        return Err(not_webm());
    }
    macro_rules! got {
        ($e:expr, $end:expr) => {
            match $e {
                Got::Ok(v) => v,
                Got::Pending => return Ok(Opened::Pending),
                Got::End => return $end,
            }
        };
    }
    let h = got!(read_header_at(source, 0)?, Err(not_webm()));
    let body = got!(fetch_body(source, h.hlen, h.size, MAX_SMALL_BODY, "EBML header")?, Err(not_webm()));
    let mut doctype = "matroska".to_string();
    for_each_child(&body, |id, b| {
        if id == ID_DOCTYPE {
            doctype = String::from_utf8_lossy(b).trim_end_matches('\0').to_string();
        }
        Ok(())
    })?;
    if doctype != "webm" && doctype != "matroska" {
        return Err(not_webm());
    }
    let no_segment = Err(bad("no segment"));
    let mut pos = h.hlen.checked_add(h.size.unwrap_or(0)).ok_or_else(|| bad("size overflow"))?;
    let (seg_start, seg_end) = loop {
        let h = got!(read_header_at(source, pos)?, no_segment);
        let data = pos.checked_add(h.hlen).ok_or_else(|| bad("position overflow"))?;
        if h.id == ID_SEGMENT {
            break (data, h.size.and_then(|s| data.checked_add(s)));
        }
        let size = h.size.ok_or_else(|| bad("element of unknown size"))?;
        pos = data.checked_add(size).ok_or_else(|| bad("size overflow"))?;
    };
    let mut scale_ns = 1_000_000u64;
    let mut duration_ticks: Option<f64> = None;
    let mut tracks = Vec::new();
    let mut seen_tracks = false;
    let mut cues_pos = None;
    pos = seg_start;
    let first_cluster = loop {
        if seg_end.is_some_and(|e| pos >= e) {
            break pos;
        }
        let h = match read_header_at(source, pos)? {
            Got::Ok(h) => h,
            Got::Pending => return Ok(Opened::Pending),
            Got::End => break pos,
        };
        if h.id == ID_CLUSTER {
            break pos;
        }
        let data = pos.checked_add(h.hlen).ok_or_else(|| bad("position overflow"))?;
        let size = h.size.ok_or_else(|| bad("element of unknown size"))?;
        let truncated = Err(bad("header element cut off"));
        match h.id {
            ID_INFO => {
                let b = got!(fetch_body(source, data, h.size, MAX_SMALL_BODY, "info")?, truncated);
                for_each_child(&b, |id, b| {
                    match id {
                        ID_TIMESCALE => scale_ns = read_uint(b)?,
                        ID_DURATION => duration_ticks = read_float(b),
                        _ => {}
                    }
                    Ok(())
                })?;
                if scale_ns == 0 {
                    return Err(bad("timecode scale of zero"));
                }
            }
            ID_TRACKS => {
                let b = got!(fetch_body(source, data, h.size, MAX_TRACKS_BODY, "tracks")?, truncated);
                seen_tracks = true;
                let mut entries = Vec::new();
                for_each_child(&b, |id, b| {
                    if id == ID_TRACKENTRY {
                        entries.push(b.to_vec());
                    }
                    Ok(())
                })?;
                tracks = entries;
            }
            ID_SEEKHEAD => {
                let b = got!(fetch_body(source, data, h.size, MAX_SMALL_BODY, "seek head")?, truncated);
                for_each_child(&b, |id, b| {
                    if id != ID_SEEK {
                        return Ok(());
                    }
                    let mut sid = Vec::new();
                    let mut spos = None;
                    for_each_child(b, |id, b| {
                        match id {
                            ID_SEEKID => sid = b.to_vec(),
                            ID_SEEKPOS => spos = Some(read_uint(b)?),
                            _ => {}
                        }
                        Ok(())
                    })?;
                    if sid == ID_CUES.to_be_bytes() && cues_pos.is_none() {
                        cues_pos = spos.and_then(|p| seg_start.checked_add(p));
                    }
                    Ok(())
                })?;
            }
            ID_CUES => cues_pos = Some(pos),
            _ => {}
        }
        pos = data.checked_add(size).ok_or_else(|| bad("size overflow"))?;
    };
    if !seen_tracks {
        return Err(bad("no tracks before the first cluster"));
    }
    let duration = duration_ticks
        .filter(|d| d.is_finite() && *d >= 0.0)
        .map(|d| ((d * scale_ns as f64 / 1000.0).min(i64::MAX as f64)) as i64);
    let mut infos = Vec::new();
    let mut meta = HashMap::new();
    for e in &tracks {
        if let Some((info, m)) = parse_track(e, duration)? {
            if meta.contains_key(&info.id) {
                continue;
            }
            meta.insert(info.id, m);
            infos.push(info);
        }
    }
    if infos.is_empty() {
        return Err(MediaError::Unsupported("webm: no playable tracks".into()));
    }
    let main_track = infos
        .iter()
        .find(|t| matches!(t.kind, TrackKind::Video(_)))
        .unwrap_or(&infos[0])
        .id;
    Ok(Opened::Ready(Box::new(WebmDemuxer {
        tracks: infos,
        meta,
        duration,
        scale_ns,
        seg_start,
        seg_end,
        first_cluster,
        cues_pos,
        cues_fetch: None,
        cues: None,
        cues_failed: false,
        walker: Walker::new(first_cluster),
        queues: HashMap::new(),
        queued_bytes: 0,
        ended: false,
        scan: None,
        main_track,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    // A tiny EBML builder.
    fn id_bytes(id: u32) -> Vec<u8> {
        let b = id.to_be_bytes();
        let skip = b.iter().take_while(|&&x| x == 0).count();
        b[skip..].to_vec()
    }
    fn size_bytes(size: u64) -> Vec<u8> {
        let l = (1..=8).find(|&l| size < (1u64 << (7 * l)) - 1).unwrap();
        let v = size | (1u64 << (7 * l));
        v.to_be_bytes()[8 - l..].to_vec()
    }
    fn el(id: u32, body: &[u8]) -> Vec<u8> {
        let mut v = id_bytes(id);
        v.extend(size_bytes(body.len() as u64));
        v.extend_from_slice(body);
        v
    }
    fn unknown_el(id: u32, body: &[u8]) -> Vec<u8> {
        let mut v = id_bytes(id);
        v.extend([0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
        v.extend_from_slice(body);
        v
    }
    fn uint(id: u32, v: u64) -> Vec<u8> {
        let b = v.to_be_bytes();
        let skip = b.iter().take_while(|&&x| x == 0).count().min(7);
        el(id, &b[skip..])
    }
    fn uint8(id: u32, v: u64) -> Vec<u8> {
        el(id, &v.to_be_bytes())
    }
    fn cat(parts: &[Vec<u8>]) -> Vec<u8> {
        parts.concat()
    }
    fn block(track: u8, rel: i16, flags: u8, payload: &[u8]) -> Vec<u8> {
        let mut v = vec![0x80 | track];
        v.extend(rel.to_be_bytes());
        v.push(flags);
        v.extend_from_slice(payload);
        v
    }
    fn simple(track: u8, rel: i16, key: bool, payload: &[u8]) -> Vec<u8> {
        el(ID_SIMPLEBLOCK, &block(track, rel, if key { 0x80 } else { 0 }, payload))
    }

    fn header(doctype: &str) -> Vec<u8> {
        el(ID_EBML, &cat(&[uint(0x4286, 1), el(ID_DOCTYPE, doctype.as_bytes())]))
    }
    fn tracks() -> Vec<u8> {
        let video = el(
            ID_TRACKENTRY,
            &cat(&[
                uint(ID_TRACKNUMBER, 1),
                uint(ID_TRACKTYPE, 1),
                el(ID_CODECID, b"V_VP9"),
                el(ID_VIDEO, &cat(&[uint(ID_PIXELW, 320), uint(ID_PIXELH, 240)])),
            ]),
        );
        let audio = el(
            ID_TRACKENTRY,
            &cat(&[
                uint(ID_TRACKNUMBER, 2),
                uint(ID_TRACKTYPE, 2),
                el(ID_CODECID, b"A_OPUS"),
                el(ID_CODECPRIVATE, b"OpusHead\x01\x02"),
                uint(ID_DEFAULTDURATION, 20_000_000),
                el(ID_AUDIO, &cat(&[el(ID_SAMPLINGFREQ, &48000f64.to_be_bytes()), uint(ID_CHANNELS, 2)])),
            ]),
        );
        el(ID_TRACKS, &cat(&[video, audio]))
    }
    fn info() -> Vec<u8> {
        el(ID_INFO, &cat(&[uint(ID_TIMESCALE, 1_000_000), el(ID_DURATION, &2000f64.to_be_bytes())]))
    }
    fn clusters(unknown_first: bool) -> Vec<Vec<u8>> {
        let c1_body = cat(&[
            uint(ID_TIMECODE, 0),
            simple(1, 0, true, b"v0"),
            simple(2, 0, true, b"a0"),
            simple(1, 33, false, b"v1"),
        ]);
        let c1 = if unknown_first { unknown_el(ID_CLUSTER, &c1_body) } else { el(ID_CLUSTER, &c1_body) };
        // Xiph-laced audio: two frames "a1" and "a22".
        let laced = el(ID_SIMPLEBLOCK, &block(2, 0, 0x80 | 0x02, &[1, 2, b'a', b'1', b'a', b'2', b'2']));
        let c2 = el(
            ID_CLUSTER,
            &cat(&[
                uint(ID_TIMECODE, 1000),
                simple(1, 0, true, b"v2"),
                laced,
                el(ID_BLOCKGROUP, &cat(&[el(ID_BLOCK, &block(1, 33, 0, b"v3")), uint(ID_REFBLOCK, 1)])),
                el(ID_BLOCKGROUP, &cat(&[el(ID_BLOCK, &block(1, 600, 0, b"v4")), uint(ID_BLOCKDURATION, 40)])),
            ]),
        );
        vec![c1, c2]
    }
    /// A whole file. With `cues`, a SeekHead points to Cues at the end.
    fn file(cues: bool, unknown_first: bool) -> Vec<u8> {
        let cl = clusters(unknown_first);
        let seekhead_len = el(ID_SEEKHEAD, &el(ID_SEEK, &cat(&[el(ID_SEEKID, &ID_CUES.to_be_bytes()), uint8(ID_SEEKPOS, 0)]))).len();
        let pre = cat(&[info(), tracks()]);
        let off = if cues { seekhead_len } else { 0 };
        let c1_pos = (off + pre.len()) as u64;
        let c2_pos = c1_pos + cl[0].len() as u64;
        let cues_pos = c2_pos + cl[1].len() as u64;
        let mut seg = Vec::new();
        if cues {
            seg.extend(el(ID_SEEKHEAD, &el(ID_SEEK, &cat(&[el(ID_SEEKID, &ID_CUES.to_be_bytes()), uint8(ID_SEEKPOS, cues_pos)]))));
        }
        seg.extend(pre);
        seg.extend(cat(&cl));
        if cues {
            let cp = |t: u64, p: u64| {
                el(ID_CUEPOINT, &cat(&[uint(ID_CUETIME, t), el(ID_CUETRACKPOS, &cat(&[uint(ID_CUETRACK, 1), uint(ID_CUECLUSTERPOS, p)]))]))
            };
            seg.extend(el(ID_CUES, &cat(&[cp(0, c1_pos), cp(1000, c2_pos)])));
        }
        cat(&[header("webm"), el(ID_SEGMENT, &seg)])
    }

    /// Bytes up to `avail` are there; beyond it `Pending` (or `End` when `ended`).
    struct Mem {
        data: Vec<u8>,
        avail: usize,
        ended: bool,
        copied: usize,
    }
    impl ByteSource for Mem {
        fn len(&self) -> Option<u64> {
            if self.ended { Some(self.avail as u64) } else { None }
        }
        fn read_at(&mut self, pos: u64, buf: &mut [u8]) -> Read {
            let end = self.avail.min(self.data.len());
            if pos >= end as u64 {
                return if self.ended || pos >= self.data.len() as u64 { Read::End } else { Read::Pending };
            }
            let p = pos as usize;
            let n = buf.len().min(end - p);
            buf[..n].copy_from_slice(&self.data[p..p + n]);
            self.copied += n;
            Read::Bytes(n)
        }
    }
    fn full(data: Vec<u8>) -> Mem {
        let avail = data.len();
        Mem { data, avail, ended: true, copied: 0 }
    }
    fn ready(src: &mut Mem) -> Box<dyn Demuxer> {
        match open(src).expect("opens") {
            Opened::Ready(d) => d,
            Opened::Pending => panic!("pending"),
        }
    }
    fn drain(d: &mut dyn Demuxer, src: &mut Mem, track: u32) -> Vec<Sample> {
        let mut out = Vec::new();
        for _ in 0..1000 {
            match d.next(src, track) {
                Ok(Next::Sample(s)) => out.push(s),
                _ => break,
            }
        }
        out
    }

    #[test]
    fn opens_tracks_and_reads_samples() {
        let mut src = full(file(true, false));
        let mut d = ready(&mut src);
        assert_eq!(d.duration(), Some(2_000_000));
        let t = d.tracks();
        assert_eq!(t.len(), 2);
        match &t[0].kind {
            TrackKind::Video(v) => {
                assert_eq!((v.codec, v.coded_width, v.coded_height, v.display_width), (VideoCodec::Vp9, 320, 240, 320));
            }
            _ => panic!("video first"),
        }
        match &t[1].kind {
            TrackKind::Audio(a) => {
                assert_eq!((a.codec, a.sample_rate, a.channels), (AudioCodec::Opus, 48000, 2));
                assert_eq!(a.extra, b"OpusHead\x01\x02");
            }
            _ => panic!("audio second"),
        }
        let v = drain(d.as_mut(), &mut src, 1);
        let got: Vec<_> = v.iter().map(|s| (s.data.clone(), s.pts, s.keyframe)).collect();
        assert_eq!(
            got,
            vec![
                (b"v0".to_vec(), 0, true),
                (b"v1".to_vec(), 33_000, false),
                (b"v2".to_vec(), 1_000_000, true),
                (b"v3".to_vec(), 1_033_000, false),
                (b"v4".to_vec(), 1_600_000, true),
            ]
        );
        assert_eq!(v[4].duration, 40_000);
        let a = drain(d.as_mut(), &mut src, 2);
        let got: Vec<_> = a.iter().map(|s| (s.data.clone(), s.pts)).collect();
        assert_eq!(got, vec![(b"a0".to_vec(), 0), (b"a1".to_vec(), 1_000_000), (b"a22".to_vec(), 1_020_000)]);
    }

    #[test]
    fn other_bytes_are_unsupported() {
        for bytes in [b"\x00\x00\x00\x18ftypisom".to_vec(), header("mkvx"), vec![0x1A, 0x45], Vec::new()] {
            let mut src = full(bytes);
            assert!(matches!(open(&mut src), Err(MediaError::Unsupported(_))));
        }
        let mut src = full(cat(&[header("matroska"), el(ID_SEGMENT, &cat(&[info(), tracks()]))]));
        assert!(matches!(open(&mut src), Ok(Opened::Ready(_))));
    }

    #[test]
    fn unknown_size_cluster_is_followed_by_the_next() {
        let mut src = full(file(false, true));
        let mut d = ready(&mut src);
        let v = drain(d.as_mut(), &mut src, 1);
        assert_eq!(v.len(), 5);
        assert_eq!(v[2].pts, 1_000_000);
    }

    #[test]
    fn truncation_at_every_byte_never_panics() {
        let whole = file(true, false);
        for n in 0..=whole.len() {
            let mut src = full(whole[..n].to_vec());
            if let Ok(Opened::Ready(mut d)) = open(&mut src) {
                drain(d.as_mut(), &mut src, 1);
                drain(d.as_mut(), &mut src, 2);
                let _ = d.seek(&mut src, 1_500_000);
                drain(d.as_mut(), &mut src, 1);
            }
        }
    }

    #[test]
    fn bytes_arriving_one_at_a_time_give_the_same_samples() {
        let whole = file(true, false);
        let expect = {
            let mut src = full(whole.clone());
            let mut d = ready(&mut src);
            (drain(d.as_mut(), &mut src, 1), drain(d.as_mut(), &mut src, 2))
        };
        let mut src = Mem { data: whole.clone(), avail: 0, ended: false, copied: 0 };
        let mut d = loop {
            match open(&mut src).unwrap() {
                Opened::Ready(d) => break d,
                Opened::Pending => src.avail += 1,
            }
        };
        let mut got = (Vec::new(), Vec::new());
        for track in [1u32, 2] {
            let out = if track == 1 { &mut got.0 } else { &mut got.1 };
            for _ in 0..100_000 {
                match d.next(&mut src, track).unwrap() {
                    Next::Sample(s) => out.push(s),
                    Next::Pending => src.avail += 1,
                    Next::End => break,
                }
            }
        }
        assert_eq!(got, expect);
    }

    #[test]
    fn a_big_block_arriving_in_pieces_is_not_read_again() {
        let payload = vec![7u8; 200_000];
        let seg = cat(&[info(), tracks(), el(ID_CLUSTER, &cat(&[uint(ID_TIMECODE, 0), simple(1, 0, true, &payload)]))]);
        let whole = cat(&[header("webm"), el(ID_SEGMENT, &seg)]);
        let head_len = whole.len() - payload.len() - 10;
        let mut src = Mem { data: whole.clone(), avail: head_len, ended: false, copied: 0 };
        let mut d = ready(&mut src);
        let mut pendings = 0;
        let s = loop {
            match d.next(&mut src, 1).unwrap() {
                Next::Sample(s) => break s,
                Next::Pending => {
                    pendings += 1;
                    src.avail += 1000;
                }
                Next::End => panic!("end"),
            }
        };
        assert_eq!(s.data, payload);
        assert!(pendings > 100);
        // Each pending costs a re-read of the element header only, never of the body.
        assert!(src.copied < whole.len() * 2 + pendings * 12 * 4, "copied {}", src.copied);
    }

    #[test]
    fn lying_sizes_and_flipped_bytes_never_panic() {
        let whole = file(true, false);
        for i in 0..whole.len() {
            for v in [0x00u8, 0x01, 0x40, 0x7F, 0x80, 0xFF] {
                let mut b = whole.clone();
                b[i] = v;
                let mut src = full(b);
                if let Ok(Opened::Ready(mut d)) = open(&mut src) {
                    drain(d.as_mut(), &mut src, 1);
                    let _ = d.seek(&mut src, 1_500_000);
                    drain(d.as_mut(), &mut src, 2);
                }
            }
        }
        // A block that claims 2^55 bytes in a tiny file: refused, nothing allocated for it.
        let mut huge = id_bytes(ID_SIMPLEBLOCK);
        huge.extend([0x01, 0x80, 0, 0, 0, 0, 0, 0]);
        huge.extend(block(1, 0, 0x80, b"x"));
        let seg = cat(&[info(), tracks(), el(ID_CLUSTER, &cat(&[uint(ID_TIMECODE, 0), huge]))]);
        let mut src = full(cat(&[header("webm"), el(ID_SEGMENT, &seg)]));
        let mut d = ready(&mut src);
        assert!(d.next(&mut src, 1).is_err());
        // A block claiming 60 MB in the same file: ends, without allocating 60 MB.
        let mut big = id_bytes(ID_SIMPLEBLOCK);
        big.extend(size_bytes(60 << 20));
        big.extend(block(1, 0, 0x80, b"x"));
        let seg = cat(&[info(), tracks(), el(ID_CLUSTER, &cat(&[uint(ID_TIMECODE, 0), big]))]);
        let mut src = full(cat(&[header("webm"), el(ID_SEGMENT, &seg)]));
        let mut d = ready(&mut src);
        assert_eq!(d.next(&mut src, 1).unwrap(), Next::End);
        // Laces that claim more than the block.
        assert!(split_lacing(&[3, 200, 200, 200, 1], 0x02).is_err());
        assert!(split_lacing(&[1, 0x40, 0x10, 1], 0x06).is_err());
        assert!(split_lacing(&[2, 1, 2], 0x04).is_err());
    }

    #[test]
    fn seek_with_and_without_cues() {
        for cues in [true, false] {
            let mut src = full(file(cues, false));
            let mut d = ready(&mut src);
            drain(d.as_mut(), &mut src, 1);
            assert_eq!(d.seek(&mut src, 1_500_000).unwrap(), Some(1_000_000), "cues {cues}");
            assert_eq!(drain(d.as_mut(), &mut src, 1)[0].data, b"v2");
            assert_eq!(d.seek(&mut src, 1_700_000).unwrap(), Some(1_600_000));
            assert_eq!(d.seek(&mut src, 500_000).unwrap(), Some(0));
            let v = drain(d.as_mut(), &mut src, 1);
            assert_eq!(v.len(), 5);
            assert_eq!(drain(d.as_mut(), &mut src, 2).len(), 3);
        }
    }

    #[test]
    fn seek_waits_for_cues_at_the_end() {
        let whole = file(true, false);
        let mut src = full(whole.clone());
        let mut d = ready(&mut src);
        src.ended = false;
        src.avail = whole.len() - 5;
        assert_eq!(d.seek(&mut src, 1_500_000).unwrap(), None);
        src.avail = whole.len();
        assert_eq!(d.seek(&mut src, 1_500_000).unwrap(), Some(1_000_000));
    }

    #[test]
    fn times_never_overflow() {
        assert_eq!(ticks_to_us(i64::MAX as i128 * 4, u64::MAX), i64::MAX);
        assert_eq!(ticks_to_us(-(1 << 100), u64::MAX), i64::MIN);
        assert_eq!(ticks_to_us(1000, 1_000_000), 1_000_000);
    }

    #[test]
    fn lacing_kinds_split_right() {
        // EBML: sizes 3, then 3 + (-1) = 2, last takes the rest (1).
        let b = [2u8, 0x83, 0xBE, b'a', b'b', b'c', b'd', b'e', b'f'];
        let f = split_lacing(&b, 0x06).unwrap();
        assert_eq!(f, vec![&b"abc"[..], &b"de"[..], &b"f"[..]]);
        let f = split_lacing(&[1, b'a', b'b', b'c', b'd'], 0x04).unwrap();
        assert_eq!(f, vec![&b"ab"[..], &b"cd"[..]]);
        let mut x = vec![1u8, 255, 1];
        x.extend(vec![9u8; 257]);
        let f = split_lacing(&x, 0x02).unwrap();
        assert_eq!((f[0].len(), f[1].len()), (256, 1));
    }

    #[test]
    fn codecs_and_their_private_data() {
        let entry = |n: u64, t: u64, id: &[u8], private: &[u8]| {
            el(ID_TRACKENTRY, &cat(&[uint(ID_TRACKNUMBER, n), uint(ID_TRACKTYPE, t), el(ID_CODECID, id), el(ID_CODECPRIVATE, private)]))
        };
        let tr = el(
            ID_TRACKS,
            &cat(&[
                entry(1, 1, b"V_AV1", b"\x81\x00\x0c\x00"),
                entry(2, 1, b"V_MPEG4/ISO/AVC", b"\x01\x64\x00\x1f"),
                entry(3, 2, b"A_AAC", b"\x12\x10"),
                entry(4, 2, b"A_VORBIS", b"\x02\x01\x01xyz"),
                entry(5, 17, b"S_TEXT/UTF8", b""),
                entry(6, 1, b"V_THEORA", b""),
                el(ID_TRACKENTRY, &cat(&[uint(ID_TRACKNUMBER, 7), uint(ID_TRACKTYPE, 2), el(ID_CODECID, b"A_OPUS"), el(ID_CONTENTENCODINGS, b"")])),
            ]),
        );
        let mut src = full(cat(&[header("webm"), el(ID_SEGMENT, &cat(&[info(), tr]))]));
        let d = ready(&mut src);
        let got: Vec<_> = d
            .tracks()
            .iter()
            .map(|t| match &t.kind {
                TrackKind::Video(v) => (t.id, format!("{:?}", v.codec), v.extra.clone()),
                TrackKind::Audio(a) => (t.id, format!("{:?}", a.codec), a.extra.clone()),
            })
            .collect();
        assert_eq!(
            got,
            vec![
                (1, "Av1".into(), b"\x81\x00\x0c\x00".to_vec()),
                (2, "H264".into(), b"\x01\x64\x00\x1f".to_vec()),
                (3, "Aac".into(), b"\x12\x10".to_vec()),
                (4, "Vorbis".into(), b"\x02\x01\x01xyz".to_vec()),
            ]
        );
    }
}
