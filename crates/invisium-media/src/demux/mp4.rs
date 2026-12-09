//! MP4 / ISO BMFF: finding `moov`, reading its sample tables, and handing out samples.
//!
//! Nothing is expanded per sample: the tables stay run-length as the file stores them (their
//! entries are backed by bytes of the file), and a cursor walks them. A file that claims
//! millions of samples in a few bytes costs nothing until those samples are really read.

use super::boxes::{children, fetch, find, mal, parse_header, Got, R};
use super::frag::{parse_mvex, FTrack, Frag};
use crate::api::*;

/// The largest `moov` we read into memory.
const MAX_MOOV: u64 = 64 << 20;
/// The largest single sample we hand out.
const MAX_SAMPLE: u32 = 32 << 20;
/// How many top-level boxes we step over looking for `moov`.
const MAX_TOP_BOXES: usize = 100_000;

/// Times in a track's own units turned into microseconds, without overflow.
pub(crate) fn to_us(v: i64, timescale: u32) -> Micros {
    let r = (v as i128) * 1_000_000 / (timescale.max(1) as i128);
    r.clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

fn from_us(us: Micros, timescale: u32) -> i64 {
    let r = (us as i128) * (timescale as i128) / 1_000_000;
    r.clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

/// Open an MP4 from the start: walk the top-level boxes to `moov` (asking for the tail when it
/// comes after `mdat`) and parse it.
pub(crate) fn open(src: &mut dyn ByteSource) -> Result<Opened, MediaError> {
    let total = src.len();
    let mut pos = 0u64;
    for i in 0..MAX_TOP_BOXES {
        let head = match fetch(src, pos, 16) {
            Got::Pending => return Ok(Opened::Pending),
            Got::Data(b) | Got::End(b) => b,
        };
        if head.is_empty() {
            return Err(mal("no moov box"));
        }
        let room = total.map(|t| t.saturating_sub(pos));
        let h = match parse_header(&head, room)? {
            Some(h) => h,
            None => return Err(mal("truncated box header")),
        };
        if i == 0 && !matches!(&h.kind, b"ftyp" | b"moov" | b"styp" | b"free" | b"skip" | b"wide" | b"mdat") {
            return Err(MediaError::Unsupported("not an MP4 file".into()));
        }
        if &h.kind == b"moov" {
            if h.size > MAX_MOOV {
                return Err(MediaError::Unsupported("moov too large".into()));
            }
            let body = match fetch(src, pos, h.size as usize) {
                Got::Pending => return Ok(Opened::Pending),
                Got::End(_) => return Err(mal("moov cut short")),
                Got::Data(b) => b,
            };
            let after = pos + h.size;
            let d = Mp4::from_moov(&body[h.header as usize..], after)?;
            return Ok(Opened::Ready(Box::new(d)));
        }
        pos = match pos.checked_add(h.size) {
            Some(p) => p,
            None => return Err(mal("box size overflows")),
        };
        if let Some(t) = total {
            if pos >= t {
                return Err(mal("no moov box"));
            }
        }
    }
    Err(mal("too many boxes before moov"))
}

/// One step of a run-length table: `count` samples each worth `value`.
#[derive(Clone, Copy, Debug)]
struct Run {
    count: u32,
    value: i64,
}

/// Where a cursor stands in a run table: run `i` starts at sample `first` with value sum `base`.
#[derive(Clone, Copy, Debug, Default)]
struct RunPos {
    i: usize,
    first: u64,
    base: i64,
}

/// Find the run holding sample `n`, starting from `hint` when it is not past `n`.
fn locate(runs: &[Run], n: u64, hint: &mut RunPos) -> Option<(i64, i64)> {
    if hint.first > n {
        *hint = RunPos::default();
    }
    while hint.i < runs.len() {
        let r = runs[hint.i];
        let end = hint.first + r.count as u64;
        if n < end {
            let k = (n - hint.first) as i64;
            return Some((hint.base.saturating_add(k.saturating_mul(r.value)), r.value));
        }
        hint.base = hint.base.saturating_add((r.count as i64).saturating_mul(r.value));
        hint.first = end;
        hint.i += 1;
    }
    None
}

#[derive(Clone, Copy, Debug)]
struct ChunkRun {
    /// First chunk (0-based) and samples in each chunk of this run.
    first_chunk: u32,
    per_chunk: u32,
}

#[derive(Default)]
struct Tables {
    stts: Vec<Run>,
    ctts: Vec<Run>,
    stsc: Vec<ChunkRun>,
    sizes: Vec<u32>,
    const_size: u32,
    count: u64,
    chunks: Vec<u64>,
    /// 1-based sample numbers of keyframes; `None` = every sample is one.
    sync: Option<Vec<u32>>,
}

/// The chunk and position in the chunk of sample `n`; `hint` = (run index, first sample).
fn locate_chunk(t: &Tables, n: u64, hint: &mut (usize, u64)) -> Option<(usize, u64)> {
    if hint.1 > n {
        *hint = (0, 0);
    }
    while hint.0 < t.stsc.len() {
        let r = t.stsc[hint.0];
        let start = (r.first_chunk as u64).min(t.chunks.len() as u64);
        let end = match t.stsc.get(hint.0 + 1) {
            Some(nx) => (nx.first_chunk as u64).min(t.chunks.len() as u64),
            None => t.chunks.len() as u64,
        }
        .max(start);
        let samples = (end - start).saturating_mul(r.per_chunk as u64);
        if n < hint.1 + samples {
            let k = n - hint.1;
            let pc = r.per_chunk as u64;
            return Some(((start + k / pc) as usize, k % pc));
        }
        hint.1 += samples;
        hint.0 += 1;
    }
    None
}

struct Track {
    id: u32,
    timescale: u32,
    t: Tables,
    /// Edit list: media time where the presentation starts, and an empty lead-in (in us).
    media_start: i64,
    lead_us: Micros,
    video: bool,
    // The cursor.
    n: u64,
    stts_pos: RunPos,
    ctts_pos: RunPos,
    chunk_pos: (usize, u64),
    /// The previous sample read: (number, chunk, offset, size), to step within a chunk.
    last: Option<(u64, usize, u64, u32)>,
}

impl Track {
    fn size_of(&self, n: u64) -> Option<u32> {
        if n >= self.t.count {
            return None;
        }
        if self.t.const_size != 0 {
            Some(self.t.const_size)
        } else {
            self.t.sizes.get(n as usize).copied()
        }
    }

    /// Where sample `n` is in the file, and its size.
    fn place(&mut self, n: u64) -> Option<(usize, u64, u32)> {
        let size = self.size_of(n)?;
        let (chunk, idx) = locate_chunk(&self.t, n, &mut self.chunk_pos)?;
        let off = match self.last {
            Some((ln, lc, lo, ls)) if ln + 1 == n && lc == chunk && idx > 0 => lo.checked_add(ls as u64)?,
            _ => {
                let mut off = *self.t.chunks.get(chunk)?;
                if self.t.const_size != 0 {
                    off = off.checked_add(idx.checked_mul(self.t.const_size as u64)?)?;
                } else {
                    let from = (n - idx) as usize;
                    for s in &self.t.sizes[from..n as usize] {
                        off = off.checked_add(*s as u64)?;
                    }
                }
                off
            }
        };
        Some((chunk, off, size))
    }

    fn times(&mut self, n: u64) -> Option<(Micros, Micros, Micros)> {
        let (dts, delta) = locate(&self.t.stts, n, &mut self.stts_pos)?;
        let cts = locate(&self.t.ctts, n, &mut self.ctts_pos).map(|(_, v)| v).unwrap_or(0);
        let d = dts.saturating_sub(self.media_start);
        let p = dts.saturating_add(cts).saturating_sub(self.media_start);
        let lead = self.lead_us;
        Some((
            to_us(p, self.timescale).saturating_add(lead),
            to_us(d, self.timescale).saturating_add(lead),
            to_us(delta, self.timescale),
        ))
    }

    fn is_key(&self, n: u64) -> bool {
        match &self.t.sync {
            None => true,
            Some(s) => s.binary_search(&((n + 1).min(u32::MAX as u64) as u32)).is_ok(),
        }
    }

    /// The sample whose decode time is at or before `us`, then back to its keyframe.
    fn find(&self, us: Micros) -> u64 {
        let target = from_us(us.saturating_sub(self.lead_us), self.timescale).saturating_add(self.media_start);
        let mut first = 0u64;
        let mut base = 0i64;
        let mut n = 0u64;
        for r in &self.t.stts {
            let span = (r.count as i64).saturating_mul(r.value);
            if target < base.saturating_add(span) {
                let k = if r.value > 0 { ((target - base).max(0) / r.value) as u64 } else { 0 };
                n = first + k.min(r.count.saturating_sub(1) as u64);
                break;
            }
            base = base.saturating_add(span);
            first += r.count as u64;
            n = first.saturating_sub(1);
        }
        n = n.min(self.t.count.saturating_sub(1));
        if let Some(s) = &self.t.sync {
            let i = s.partition_point(|&k| (k as u64) <= n + 1);
            n = if i == 0 { 0 } else { (s[i - 1] as u64).saturating_sub(1) };
        }
        n
    }

    fn reset_to(&mut self, n: u64) {
        self.n = n;
        self.last = None;
    }
}

pub(crate) struct Mp4 {
    info: Vec<TrackInfo>,
    tracks: Vec<Track>,
    duration: Option<Micros>,
    /// Present when `moov` has `mvex`: the samples that follow in `moof` fragments.
    frag: Option<Frag>,
}

impl Mp4 {
    fn from_moov(moov: &[u8], after: u64) -> Result<Mp4, MediaError> {
        let mut movie_ts = 0u32;
        let mut duration = None;
        if let Some(mvhd) = find(moov, b"mvhd")? {
            let mut r = R::new(mvhd);
            let (v, _) = r.full()?;
            let d;
            if v == 1 {
                r.skip(16)?;
                movie_ts = r.u32()?;
                d = r.u64()?;
            } else {
                r.skip(8)?;
                movie_ts = r.u32()?;
                d = r.u32()? as u64;
                if d == u32::MAX as u64 {
                    duration = None;
                }
            }
            if movie_ts > 0 && d != u64::MAX && d != u32::MAX as u64 && d > 0 {
                duration = Some(to_us(d.min(i64::MAX as u64) as i64, movie_ts));
            }
        }
        let mut info = Vec::new();
        let mut tracks = Vec::new();
        for c in children(moov) {
            let (k, body) = c?;
            if &k != b"trak" {
                continue;
            }
            // A track we cannot read is left out; a broken one fails the file.
            if let Some((i, t)) = parse_trak(body, movie_ts)? {
                if !info.iter().any(|x: &TrackInfo| x.id == i.id) {
                    info.push(i);
                    tracks.push(t);
                }
            }
        }
        if tracks.is_empty() {
            return Err(MediaError::Unsupported("no track we can play".into()));
        }
        let frag = match find(moov, b"mvex")? {
            Some(mvex) => {
                // The whole fragmented presentation's length, when `mvhd` did not give it.
                if let (None, Some(mehd)) = (duration, find(mvex, b"mehd")?) {
                    let mut r = R::new(mehd);
                    let (v, _) = r.full()?;
                    let d = if v == 1 { r.u64()? } else { r.u32()? as u64 };
                    if d > 0 && d != u64::MAX && movie_ts > 0 {
                        duration = Some(to_us(d.min(i64::MAX as u64) as i64, movie_ts));
                    }
                }
                let trex = parse_mvex(mvex)?;
                let ft = tracks
                    .iter()
                    .map(|t| {
                        let mut f = FTrack::new(t.id, t.timescale, t.media_start, t.lead_us, t.video);
                        if let Some((_, x)) = trex.iter().find(|(id, _)| *id == t.id) {
                            f.trex = *x;
                        }
                        f
                    })
                    .collect();
                Some(Frag::new(ft, after))
            }
            None => None,
        };
        Ok(Mp4 { info, tracks, duration, frag })
    }
}

fn parse_trak(trak: &[u8], movie_ts: u32) -> Result<Option<(TrackInfo, Track)>, MediaError> {
    let tkhd = find(trak, b"tkhd")?.ok_or_else(|| mal("track without tkhd"))?;
    let mut r = R::new(tkhd);
    let (v, _) = r.full()?;
    r.skip(if v == 1 { 16 } else { 8 })?;
    let id = r.u32()?;
    r.skip(4)?;
    r.skip(if v == 1 { 8 } else { 4 })?;
    r.skip(16)?; // reserved, layer, alternate group, volume, reserved
    let mut m = [0i64; 9];
    for x in m.iter_mut() {
        *x = r.u32()? as i32 as i64;
    }
    let tk_w = r.u32()? >> 16;
    let tk_h = r.u32()? >> 16;
    let rotation = match (m[0], m[1], m[3], m[4]) {
        (0, b, c, 0) if b > 0 && c < 0 => 90,
        (a, 0, 0, d) if a < 0 && d < 0 => 180,
        (0, b, c, 0) if b < 0 && c > 0 => 270,
        _ => 0,
    };

    let mdia = find(trak, b"mdia")?.ok_or_else(|| mal("track without mdia"))?;
    let mdhd = find(mdia, b"mdhd")?.ok_or_else(|| mal("track without mdhd"))?;
    let mut r = R::new(mdhd);
    let (v, _) = r.full()?;
    let (timescale, tdur) = if v == 1 {
        r.skip(16)?;
        (r.u32()?, r.u64()?)
    } else {
        r.skip(8)?;
        let ts = r.u32()?;
        let d = r.u32()? as u64;
        (ts, if d == u32::MAX as u64 { u64::MAX } else { d })
    };
    if timescale == 0 {
        return Err(mal("track timescale zero"));
    }
    let hdlr = find(mdia, b"hdlr")?.ok_or_else(|| mal("track without hdlr"))?;
    let mut r = R::new(hdlr);
    r.full()?;
    r.skip(4)?;
    let handler = r.bytes(4)?;
    let video = match handler {
        b"vide" => true,
        b"soun" => false,
        _ => return Ok(None),
    };
    let minf = find(mdia, b"minf")?.ok_or_else(|| mal("track without minf"))?;
    let stbl = find(minf, b"stbl")?.ok_or_else(|| mal("track without stbl"))?;
    let stsd = find(stbl, b"stsd")?.ok_or_else(|| mal("track without stsd"))?;
    let kind = match super::entries::sample_entry(stsd, video, tk_w, tk_h, rotation)? {
        Some(k) => k,
        None => return Ok(None),
    };
    let t = parse_tables(stbl)?;

    // Edit list: the common forms only (an empty lead-in and one media edit).
    let mut media_start = 0i64;
    let mut lead_us = 0i64;
    if let Some(edts) = find(trak, b"edts")? {
        if let Some(elst) = find(edts, b"elst")? {
            let mut r = R::new(elst);
            let (v, _) = r.full()?;
            let n = r.u32()?;
            for _ in 0..n.min(2) {
                let (dur, mt) = if v == 1 { (r.u64()?, r.u64()? as i64) } else { (r.u32()? as u64, r.u32()? as i32 as i64) };
                r.skip(4)?;
                if mt == -1 {
                    lead_us = lead_us.saturating_add(to_us(dur.min(i64::MAX as u64) as i64, movie_ts.max(1)));
                } else {
                    media_start = mt.max(0);
                    break;
                }
            }
        }
    }

    let duration = if tdur == u64::MAX || tdur == 0 { None } else { Some(to_us(tdur.min(i64::MAX as u64) as i64, timescale)) };
    let info = TrackInfo { id, kind, duration };
    let track = Track {
        id,
        timescale,
        t,
        media_start,
        lead_us,
        video,
        n: 0,
        stts_pos: RunPos::default(),
        ctts_pos: RunPos::default(),
        chunk_pos: (0, 0),
        last: None,
    };
    Ok(Some((info, track)))
}

fn parse_tables(stbl: &[u8]) -> Result<Tables, MediaError> {
    let mut t = Tables::default();
    if let Some(b) = find(stbl, b"stts")? {
        let mut r = R::new(b);
        r.full()?;
        let n = r.u32()? as usize;
        for _ in 0..n.min(r.left() / 8) {
            let count = r.u32()?;
            let value = r.u32()? as i64;
            t.stts.push(Run { count, value });
        }
    }
    if let Some(b) = find(stbl, b"ctts")? {
        let mut r = R::new(b);
        r.full()?;
        let n = r.u32()? as usize;
        for _ in 0..n.min(r.left() / 8) {
            let count = r.u32()?;
            let value = r.u32()? as i32 as i64;
            t.ctts.push(Run { count, value });
        }
    }
    if let Some(b) = find(stbl, b"stsc")? {
        let mut r = R::new(b);
        r.full()?;
        let n = r.u32()? as usize;
        for _ in 0..n.min(r.left() / 12) {
            let first = r.u32()?;
            let per_chunk = r.u32()?;
            r.skip(4)?;
            if first == 0 {
                return Err(mal("stsc chunk number zero"));
            }
            if let Some(prev) = t.stsc.last() {
                if first - 1 <= prev.first_chunk {
                    return Err(mal("stsc out of order"));
                }
            }
            t.stsc.push(ChunkRun { first_chunk: first - 1, per_chunk });
        }
    }
    if let Some(b) = find(stbl, b"stsz")? {
        let mut r = R::new(b);
        r.full()?;
        t.const_size = r.u32()?;
        let n = r.u32()?;
        if t.const_size == 0 {
            let n = (n as usize).min(r.left() / 4);
            t.sizes.reserve(n);
            for _ in 0..n {
                t.sizes.push(r.u32()?);
            }
            t.count = t.sizes.len() as u64;
        } else {
            t.count = n as u64;
        }
    } else if let Some(b) = find(stbl, b"stz2")? {
        let mut r = R::new(b);
        r.full()?;
        r.skip(3)?;
        let bits = r.u8()?;
        let n = r.u32()? as usize;
        let data = r.rest();
        let n = match bits {
            4 => n.min(data.len() * 2),
            8 => n.min(data.len()),
            16 => n.min(data.len() / 2),
            _ => return Err(mal("stz2 field size")),
        };
        for i in 0..n {
            t.sizes.push(match bits {
                4 => ((data[i / 2] >> if i % 2 == 0 { 4 } else { 0 }) & 15) as u32,
                8 => data[i] as u32,
                _ => u16::from_be_bytes([data[2 * i], data[2 * i + 1]]) as u32,
            });
        }
        t.count = t.sizes.len() as u64;
    }
    if let Some(b) = find(stbl, b"stco")? {
        let mut r = R::new(b);
        r.full()?;
        let n = r.u32()? as usize;
        for _ in 0..n.min(r.left() / 4) {
            t.chunks.push(r.u32()? as u64);
        }
    } else if let Some(b) = find(stbl, b"co64")? {
        let mut r = R::new(b);
        r.full()?;
        let n = r.u32()? as usize;
        for _ in 0..n.min(r.left() / 8) {
            t.chunks.push(r.u64()?);
        }
    }
    if let Some(b) = find(stbl, b"stss")? {
        let mut r = R::new(b);
        r.full()?;
        let n = r.u32()? as usize;
        let mut s = Vec::with_capacity(n.min(r.left() / 4));
        for _ in 0..n.min(r.left() / 4) {
            s.push(r.u32()?);
        }
        s.sort_unstable();
        t.sync = Some(s);
    }
    Ok(t)
}

impl Demuxer for Mp4 {
    fn tracks(&self) -> &[TrackInfo] {
        &self.info
    }

    fn duration(&self) -> Option<Micros> {
        self.duration.or_else(|| self.info.iter().filter_map(|t| t.duration).max())
    }

    fn next(&mut self, source: &mut dyn ByteSource, track: u32) -> Result<Next, MediaError> {
        let tr = self
            .tracks
            .iter_mut()
            .find(|t| t.id == track)
            .ok_or_else(|| MediaError::Unsupported(format!("no track {track}")))?;
        let n = tr.n;
        let placed = tr.place(n).and_then(|p| tr.times(n).map(|t| (p, t)));
        let ((chunk, off, size), (pts, dts, duration)) = match placed {
            Some(p) => p,
            None => {
                return match &mut self.frag {
                    Some(f) => f.next(source, track),
                    None => Ok(Next::End),
                }
            }
        };
        if size > MAX_SAMPLE {
            return Err(mal("sample too large"));
        }
        let data = match fetch(source, off, size as usize) {
            Got::Pending => return Ok(Next::Pending),
            Got::End(_) => return Err(mal("sample past the end of the file")),
            Got::Data(d) => d,
        };
        let keyframe = tr.is_key(n);
        tr.last = Some((n, chunk, off, size));
        tr.n = n + 1;
        Ok(Next::Sample(Sample { data, pts, dts, duration, keyframe }))
    }

    fn seek(&mut self, source: &mut dyn ByteSource, to: Micros) -> Result<Option<Micros>, MediaError> {
        if let Some(f) = &mut self.frag {
            // Samples in `moov` itself are rare in a fragmented file; a seek skips them.
            for t in &mut self.tracks {
                t.reset_to(t.t.count);
            }
            return f.seek(source, to);
        }
        // Video decides where we land (its keyframe); sound follows to that time.
        let mut landed = to;
        if let Some(v) = self.tracks.iter_mut().find(|t| t.video) {
            let n = v.find(to);
            v.reset_to(n);
            if let Some((pts, _, _)) = v.times(n) {
                landed = pts;
            }
        }
        for t in self.tracks.iter_mut().filter(|t| !t.video) {
            let n = t.find(landed);
            t.reset_to(n);
        }
        Ok(Some(landed))
    }
}
