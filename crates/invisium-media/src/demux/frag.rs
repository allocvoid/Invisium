//! Fragmented MP4: `mvex` / `trex` defaults in `moov`, then `moof` boxes (`traf`: `tfhd`,
//! `tfdt`, `trun`) each followed by their `mdat`. Fragments are read one at a time, in order,
//! when a track runs out of queued samples.

use std::collections::VecDeque;

use super::boxes::{children, fetch, find, mal, parse_header, Got, R};
use super::mp4::to_us;
use crate::api::*;

/// The largest `moof` we read into memory.
const MAX_MOOF: u64 = 16 << 20;
/// Samples one `trun` may claim without bytes to back them, and samples queued in all.
const MAX_RUN: u32 = 1 << 20;
const MAX_QUEUED: usize = 4 << 20;
/// Top-level boxes stepped over in one call before giving up.
const MAX_SKIP: usize = 100_000;

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Trex {
    pub duration: u32,
    pub size: u32,
    pub flags: u32,
}

#[derive(Clone, Copy, Debug)]
struct FSample {
    off: u64,
    size: u32,
    pts: Micros,
    dts: Micros,
    duration: Micros,
    key: bool,
}

/// What a fragmented track needs to turn its times into microseconds.
pub(crate) struct FTrack {
    pub id: u32,
    pub timescale: u32,
    pub media_start: i64,
    pub lead_us: Micros,
    pub video: bool,
    pub trex: Trex,
    next_dts: i64,
    queue: VecDeque<FSample>,
}

impl FTrack {
    pub fn new(id: u32, timescale: u32, media_start: i64, lead_us: Micros, video: bool) -> Self {
        FTrack { id, timescale, media_start, lead_us, video, trex: Trex::default(), next_dts: 0, queue: VecDeque::new() }
    }
    fn us(&self, media: i64) -> Micros {
        to_us(media.saturating_sub(self.media_start), self.timescale).saturating_add(self.lead_us)
    }
}

pub(crate) struct Frag {
    pub tracks: Vec<FTrack>,
    first_pos: u64,
    pos: u64,
    done: bool,
    /// From a `sidx` found among the first boxes after `moov`: (start time, file position)
    /// of each subsegment. `None` until looked for.
    sidx: Option<Vec<(Micros, u64)>>,
}

/// The largest `sidx` we read.
const MAX_SIDX: u64 = 4 << 20;

/// Subsegment start times and positions from a `sidx` payload that starts at `after` (the
/// first byte after the box).
fn parse_sidx(b: &[u8], after: u64) -> Result<Vec<(Micros, u64)>, MediaError> {
    let mut r = R::new(b);
    let (v, _) = r.full()?;
    r.skip(4)?;
    let ts = r.u32()?;
    if ts == 0 {
        return Err(mal("sidx timescale zero"));
    }
    let (mut t, first) = if v == 0 { (r.u32()? as u64, r.u32()? as u64) } else { (r.u64()?, r.u64()?) };
    r.skip(2)?;
    let n = r.u16()? as usize;
    let mut pos = after.checked_add(first).ok_or_else(|| mal("sidx offset overflows"))?;
    let mut out = Vec::with_capacity(n.min(r.left() / 12));
    for _ in 0..n.min(r.left() / 12) {
        let size = r.u32()?;
        let dur = r.u32()? as u64;
        r.skip(4)?;
        if size >> 31 == 0 {
            out.push((to_us(t.min(i64::MAX as u64) as i64, ts), pos));
        }
        pos = pos.checked_add((size & 0x7fff_ffff) as u64).ok_or_else(|| mal("sidx size overflows"))?;
        t = t.saturating_add(dur);
    }
    Ok(out)
}

/// `trex` defaults from `mvex`, by track id.
pub(crate) fn parse_mvex(mvex: &[u8]) -> Result<Vec<(u32, Trex)>, MediaError> {
    let mut out = Vec::new();
    for c in children(mvex) {
        let (k, b) = c?;
        if &k == b"trex" {
            let mut r = R::new(b);
            r.full()?;
            let id = r.u32()?;
            r.skip(4)?;
            out.push((id, Trex { duration: r.u32()?, size: r.u32()?, flags: r.u32()? }));
        }
    }
    Ok(out)
}

impl Frag {
    pub fn new(tracks: Vec<FTrack>, after_moov: u64) -> Self {
        Frag { tracks, first_pos: after_moov, pos: after_moov, done: false, sidx: None }
    }

    /// The next sample of a track from the fragments.
    pub fn next(&mut self, src: &mut dyn ByteSource, track: u32) -> Result<Next, MediaError> {
        let ti = match self.tracks.iter().position(|t| t.id == track) {
            Some(i) => i,
            None => return Ok(Next::End),
        };
        loop {
            if let Some(s) = self.tracks[ti].queue.front().copied() {
                if s.size > 32 << 20 {
                    return Err(mal("sample too large"));
                }
                return match fetch(src, s.off, s.size as usize) {
                    Got::Pending => Ok(Next::Pending),
                    Got::End(_) => Err(mal("sample past the end of the file")),
                    Got::Data(data) => {
                        self.tracks[ti].queue.pop_front();
                        Ok(Next::Sample(Sample { data, pts: s.pts, dts: s.dts, duration: s.duration, keyframe: s.key }))
                    }
                };
            }
            if self.done {
                return Ok(Next::End);
            }
            if !self.read_fragment(src)? {
                return Ok(Next::Pending);
            }
        }
    }

    /// Step to and parse the next `moof`. `Ok(false)`: bytes not there yet.
    fn read_fragment(&mut self, src: &mut dyn ByteSource) -> Result<bool, MediaError> {
        let total = src.len();
        for _ in 0..MAX_SKIP {
            let head = match fetch(src, self.pos, 16) {
                Got::Pending => return Ok(false),
                Got::Data(b) => b,
                Got::End(_) => {
                    // Fewer than 16 bytes left: maybe one last small box header.
                    let left = total.map(|t| t.saturating_sub(self.pos)).unwrap_or(0).min(16) as usize;
                    match fetch(src, self.pos, left) {
                        Got::Pending => return Ok(false),
                        Got::Data(b) if b.len() >= 8 => b,
                        _ => {
                            self.done = true;
                            return Ok(true);
                        }
                    }
                }
            };
            let room = total.map(|t| t.saturating_sub(self.pos));
            let h = match parse_header(&head, room)? {
                Some(h) => h,
                None => {
                    self.done = true;
                    return Ok(true);
                }
            };
            let start = self.pos;
            let end = start.checked_add(h.size).ok_or_else(|| mal("box size overflows"))?;
            if &h.kind == b"moof" {
                if h.size > MAX_MOOF {
                    return Err(MediaError::Unsupported("moof too large".into()));
                }
                let body = match fetch(src, start, h.size as usize) {
                    Got::Pending => return Ok(false),
                    Got::End(_) => {
                        self.done = true;
                        return Ok(true);
                    }
                    Got::Data(b) => b,
                };
                self.parse_moof(&body[h.header as usize..], start)?;
                self.pos = end;
                return Ok(true);
            }
            self.pos = end;
            if total.is_some_and(|t| end >= t) {
                self.done = true;
                return Ok(true);
            }
        }
        Err(mal("too many boxes between fragments"))
    }

    fn parse_moof(&mut self, moof: &[u8], moof_start: u64) -> Result<(), MediaError> {
        let mut prev_end = moof_start;
        for c in children(moof) {
            let (k, traf) = c?;
            if &k != b"traf" {
                continue;
            }
            let tfhd = find(traf, b"tfhd")?.ok_or_else(|| mal("traf without tfhd"))?;
            let mut r = R::new(tfhd);
            let (_, flags) = r.full()?;
            let id = r.u32()?;
            let ti = match self.tracks.iter().position(|t| t.id == id) {
                Some(i) => i,
                None => continue,
            };
            let mut d = self.tracks[ti].trex;
            let mut base = if flags & 0x20000 != 0 { moof_start } else { prev_end };
            if flags & 1 != 0 {
                base = r.u64()?;
            }
            if flags & 2 != 0 {
                r.skip(4)?;
            }
            if flags & 8 != 0 {
                d.duration = r.u32()?;
            }
            if flags & 0x10 != 0 {
                d.size = r.u32()?;
            }
            if flags & 0x20 != 0 {
                d.flags = r.u32()?;
            }
            if let Some(tfdt) = find(traf, b"tfdt")? {
                let mut r = R::new(tfdt);
                let (v, _) = r.full()?;
                let t = if v == 1 { r.u64()? } else { r.u32()? as u64 };
                self.tracks[ti].next_dts = t.min(i64::MAX as u64) as i64;
            }
            let mut data_pos = base;
            for c in children(traf) {
                let (k, trun) = c?;
                if &k != b"trun" {
                    continue;
                }
                data_pos = self.parse_trun(ti, trun, base, data_pos, d)?;
            }
            prev_end = data_pos;
        }
        Ok(())
    }

    fn parse_trun(&mut self, ti: usize, trun: &[u8], base: u64, mut pos: u64, d: Trex) -> Result<u64, MediaError> {
        let mut r = R::new(trun);
        let (_, flags) = r.full()?;
        let count = r.u32()?;
        if flags & 1 != 0 {
            let off = r.u32()? as i32 as i64;
            pos = base.checked_add_signed(off).ok_or_else(|| mal("data offset out of range"))?;
        }
        let first_flags = if flags & 4 != 0 { Some(r.u32()?) } else { None };
        let per = [0x100u32, 0x200, 0x400, 0x800].iter().filter(|f| flags & **f != 0).count() * 4;
        let room = r.left().checked_div(per);
        let count = if let Some(room) = room {
            if count as usize > room {
                return Err(mal("trun claims more samples than it holds"));
            }
            count
        } else if count > MAX_RUN {
            return Err(MediaError::Unsupported("trun with too many samples".into()));
        } else {
            count
        };
        let queued: usize = self.tracks.iter().map(|t| t.queue.len()).sum();
        if queued + count as usize > MAX_QUEUED {
            return Err(MediaError::Unsupported("too many samples queued".into()));
        }
        let t = &mut self.tracks[ti];
        for i in 0..count {
            let dur = if flags & 0x100 != 0 { r.u32()? } else { d.duration };
            let size = if flags & 0x200 != 0 { r.u32()? } else { d.size };
            let mut sflags = if flags & 0x400 != 0 { r.u32()? } else { d.flags };
            if i == 0 {
                if let Some(f) = first_flags {
                    sflags = f;
                }
            }
            let cts = if flags & 0x800 != 0 { r.u32()? as i32 as i64 } else { 0 };
            let dts = t.next_dts;
            let key = !t.video || sflags & 0x1_0000 == 0;
            t.queue.push_back(FSample {
                off: pos,
                size,
                pts: t.us(dts.saturating_add(cts)),
                dts: t.us(dts),
                duration: to_us(dur as i64, t.timescale),
                key,
            });
            t.next_dts = dts.saturating_add(dur as i64);
            pos = pos.checked_add(size as u64).ok_or_else(|| mal("sample offset overflows"))?;
        }
        Ok(pos)
    }

    /// Read fragments from the first until the lead track (video if any) passes `to`, keep
    /// from its last keyframe at or before `to`. `Ok(None)`: bytes needed are not there yet.
    pub fn seek(&mut self, src: &mut dyn ByteSource, to: Micros) -> Result<Option<Micros>, MediaError> {
        for t in &mut self.tracks {
            t.queue.clear();
            t.next_dts = 0;
        }
        self.pos = self.first_pos;
        self.done = false;
        if self.sidx.is_none() {
            match self.look_for_sidx(src)? {
                Some(s) => self.sidx = Some(s),
                None => return Ok(None),
            }
        }
        // With an index, start at the last subsegment that begins at or before the target.
        if let Some(s) = &self.sidx {
            if let Some(&(_, p)) = s.iter().rev().find(|(t, _)| *t <= to) {
                self.pos = p;
            }
        }
        let lead = self.tracks.iter().position(|t| t.video).unwrap_or(0);
        loop {
            let passed = self.tracks.get(lead).and_then(|t| t.queue.back()).is_some_and(|s| s.pts > to);
            self.trim(lead, to);
            if passed || self.done {
                break;
            }
            if !self.read_fragment(src)? {
                return Ok(None);
            }
        }
        self.trim(lead, to);
        let landed = self.tracks.get(lead).and_then(|t| t.queue.front()).map(|s| s.pts).unwrap_or(to);
        for (i, t) in self.tracks.iter_mut().enumerate() {
            if i != lead {
                while t.queue.len() > 1 && t.queue[1].pts <= landed {
                    t.queue.pop_front();
                }
            }
        }
        Ok(Some(landed))
    }

    /// A `sidx` among the few boxes after `moov` (before the first `moof`). `Ok(None)`: bytes
    /// not there yet; `Some(empty)`: there is none.
    fn look_for_sidx(&mut self, src: &mut dyn ByteSource) -> Result<Option<Vec<(Micros, u64)>>, MediaError> {
        let total = src.len();
        let mut pos = self.first_pos;
        for _ in 0..4 {
            let left = total.map(|t| t.saturating_sub(pos)).unwrap_or(16).min(16) as usize;
            let head = match fetch(src, pos, left) {
                Got::Pending => return Ok(None),
                Got::Data(b) => b,
                Got::End(_) => break,
            };
            let h = match parse_header(&head, total.map(|t| t.saturating_sub(pos)))? {
                Some(h) => h,
                None => break,
            };
            if &h.kind == b"moof" {
                break;
            }
            let end = pos.checked_add(h.size).ok_or_else(|| mal("box size overflows"))?;
            if &h.kind == b"sidx" {
                if h.size > MAX_SIDX {
                    break;
                }
                return match fetch(src, pos, h.size as usize) {
                    Got::Pending => Ok(None),
                    Got::End(_) => Ok(Some(Vec::new())),
                    Got::Data(b) => Ok(Some(parse_sidx(&b[h.header as usize..], end)?)),
                };
            }
            pos = end;
        }
        Ok(Some(Vec::new()))
    }

    /// Drop the lead track's samples before its last keyframe at or before `to`, and the
    /// other tracks' samples that end before the lead's first kept one.
    fn trim(&mut self, lead: usize, to: Micros) {
        let Some(t) = self.tracks.get_mut(lead) else { return };
        if let Some(k) = t.queue.iter().rposition(|s| s.key && s.pts <= to) {
            t.queue.drain(..k);
        }
        let front = t.queue.front().map(|s| s.pts);
        if let Some(f) = front {
            for (i, t) in self.tracks.iter_mut().enumerate() {
                if i != lead {
                    while t.queue.len() > 1 && t.queue[1].pts <= f {
                        t.queue.pop_front();
                    }
                }
            }
        }
    }
}
