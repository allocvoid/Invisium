//! The player core: queues, the clock, seeking and buffering.
//!
//! One thread drives a `Player` by calling `tick(now)` (a monotonic time in µs); the player
//! has no thread of its own. Each tick pulls samples from the demuxer into the decoders,
//! keeps the queues bounded (a few pictures, about a second of sound), writes sound to the
//! device and picks the picture to show now. The device's count of played frames is the
//! clock; without a sound track or device, `now` is. State changes come out as `Event`s the
//! caller drains with `take_events`.

pub mod convert;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::sync::Arc;

use crate::api::*;
use convert::{mix_channels, Resampler};

/// Opens a container from the bytes so far (`crate::demux::open` normally).
pub type Opener = Box<dyn FnMut(&mut dyn ByteSource) -> Result<Opened, MediaError> + Send>;

/// Decoded pictures kept ahead.
pub const VIDEO_QUEUE: usize = 4;
/// Sound kept ahead (decoded, in the device's format, not yet written).
pub const AUDIO_QUEUE: Micros = 1_000_000;
/// Sound needed ahead before playing starts or resumes.
const RESUME_AUDIO: Micros = 100_000;
/// Samples taken from the demuxer per track per tick at most: a tick's work is bounded.
const SAMPLES_PER_TICK: usize = 64;
/// How often a `Time` event comes while the time moves.
const TIME_EVENT_EVERY: Micros = 250_000;
/// The largest gap before the first sound after a start or seek that is filled with silence.
const MAX_SILENCE_PAD: Micros = 1_000_000;

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The tracks are known.
    Metadata { duration: Option<Micros>, width: u32, height: u32, rotation: u16, has_video: bool, has_audio: bool },
    /// Enough is decoded to start (first time, and again after each seek).
    CanPlay,
    /// Playing was asked for but stopped for want of data.
    Waiting,
    /// The time moves (after a play, a resume from waiting, or a seek while playing).
    Playing,
    /// The current time, at most every `TIME_EVENT_EVERY` while it moves, and on pause and end.
    Time(Micros),
    Seeked(Micros),
    Ended,
    Error(MediaError),
    /// The time ranges demuxed and decodable from the current position.
    Buffered(Vec<(Micros, Micros)>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// The container's tracks are not known yet.
    Opening,
    Ready,
    Ended,
    Error,
}

struct VideoTrack {
    id: u32,
    dec: Box<dyn VideoDecoder>,
    queue: VecDeque<VideoFrame>,
    demux_ended: bool,
    drained: bool,
}

struct AudioTrack {
    id: u32,
    dec: Box<dyn AudioDecoder>,
    demux_ended: bool,
    drained: bool,
    /// The format of the chunks the resampler was made for.
    resampler: Option<((u32, u16), Resampler)>,
}

pub struct Player {
    backend: Arc<dyn Backend>,
    source: Box<dyn ByteSource>,
    opener: Option<Opener>,
    demux: Option<Box<dyn Demuxer>>,
    state: State,
    video: Option<VideoTrack>,
    audio: Option<AudioTrack>,
    sink: Option<Box<dyn AudioSink>>,
    sink_fmt: (u32, u16),
    sink_running: bool,
    /// Sound in the device's format, not yet written.
    pcm: VecDeque<f32>,
    /// Frames written to the device since its last reset.
    written: u64,
    /// The time of the first frame written since the device's last reset.
    audio_base: Micros,
    /// Whether a chunk has been taken since the last reset.
    audio_started: bool,
    /// Whether the device's played count is the clock now.
    audio_clock: bool,
    mono_base: Micros,
    mono_start: Option<Micros>,
    position: Micros,
    paused: bool,
    waiting: bool,
    playing_reported: bool,
    /// A seek asked for whose landing point the demuxer has not given yet.
    seek_pending: Option<Micros>,
    /// A seek that landed and is filling the queues.
    seeking: Option<Micros>,
    /// Pictures and sound that end at or before this are thrown away (a precise seek).
    discard_before: Micros,
    current: Option<VideoFrame>,
    serial: u64,
    dropped: u64,
    volume: f32,
    muted: bool,
    duration: Option<Micros>,
    media_end: Micros,
    events: Vec<Event>,
    can_play_sent: bool,
    last_time_event: Option<Micros>,
    buffered: (Micros, Micros),
    buffered_sent: Option<(Micros, Micros)>,
}

impl Player {
    /// A player that opens the container itself as bytes arrive.
    pub fn new(backend: Arc<dyn Backend>, source: Box<dyn ByteSource>, opener: Opener) -> Player {
        Player {
            backend,
            source,
            opener: Some(opener),
            demux: None,
            state: State::Opening,
            video: None,
            audio: None,
            sink: None,
            sink_fmt: (48_000, 2),
            sink_running: false,
            pcm: VecDeque::new(),
            written: 0,
            audio_base: 0,
            audio_started: false,
            audio_clock: false,
            mono_base: 0,
            mono_start: None,
            position: 0,
            paused: true,
            waiting: false,
            playing_reported: false,
            seek_pending: None,
            seeking: None,
            discard_before: Micros::MIN,
            current: None,
            serial: 0,
            dropped: 0,
            volume: 1.0,
            muted: false,
            duration: None,
            media_end: 0,
            events: Vec::new(),
            can_play_sent: false,
            last_time_event: None,
            buffered: (0, 0),
            buffered_sent: None,
        }
    }

    /// A player over a container already open.
    pub fn with_demuxer(backend: Arc<dyn Backend>, source: Box<dyn ByteSource>, demuxer: Box<dyn Demuxer>) -> Player {
        let mut slot = Some(demuxer);
        Player::new(
            backend,
            source,
            Box::new(move |_| match slot.take() {
                Some(d) => Ok(Opened::Ready(d)),
                None => Err(MediaError::Malformed("opened twice".into())),
            }),
        )
    }

    pub fn state(&self) -> State {
        self.state
    }
    pub fn position(&self) -> Micros {
        self.seeking.or(self.seek_pending).unwrap_or(self.position)
    }
    pub fn duration(&self) -> Option<Micros> {
        self.duration
    }
    pub fn paused(&self) -> bool {
        self.paused
    }
    pub fn seeking(&self) -> bool {
        self.seeking.is_some() || self.seek_pending.is_some()
    }
    /// The picture to show now, if one is due.
    pub fn frame(&self) -> Option<&VideoFrame> {
        self.current.as_ref()
    }
    /// Changes whenever `frame` gives a different picture.
    pub fn frame_serial(&self) -> u64 {
        self.serial
    }
    /// Pictures decoded but never shown because they were late.
    pub fn dropped_frames(&self) -> u64 {
        self.dropped
    }
    pub fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    pub fn play(&mut self) {
        if self.state == State::Error {
            return;
        }
        if self.state == State::Ended {
            self.state = State::Ready;
            self.seek(0);
        }
        if self.paused {
            self.paused = false;
            self.playing_reported = false;
        }
    }

    pub fn pause(&mut self) {
        if self.paused {
            return;
        }
        self.paused = true;
        self.waiting = false;
        self.playing_reported = false;
        self.stop_clock();
        self.events.push(Event::Time(self.position()));
    }

    /// Go to `to` (clamped to the media). The picture and sound at `to` exactly come next:
    /// what lies between the keyframe and `to` is decoded and thrown away.
    pub fn seek(&mut self, to: Micros) {
        if self.state == State::Error {
            return;
        }
        let mut to = to.max(0);
        if let Some(d) = self.duration {
            to = to.min(d);
        }
        if self.state == State::Ended {
            self.state = State::Ready;
        }
        self.seeking = None;
        self.seek_pending = Some(to);
        self.waiting = false;
        self.stop_clock();
    }

    /// Only the normal rate is played for now.
    pub fn set_rate(&mut self, rate: f64) -> Result<(), MediaError> {
        if rate == 1.0 {
            Ok(())
        } else {
            Err(MediaError::Unsupported(format!("playback rate {rate}")))
        }
    }

    pub fn set_volume(&mut self, volume: f32) {
        self.volume = if volume.is_finite() { volume.clamp(0.0, 1.0) } else { 1.0 };
        self.apply_volume();
    }

    pub fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        self.apply_volume();
    }

    fn apply_volume(&mut self) {
        let v = if self.muted { 0.0 } else { self.volume };
        if let Some(s) = self.sink.as_mut() {
            s.set_volume(v);
        }
    }

    fn stop_clock(&mut self) {
        self.mono_start = None;
        if let Some(s) = self.sink.as_mut() {
            if self.sink_running {
                let _ = s.pause();
            }
        }
        self.sink_running = false;
    }

    fn start_clock(&mut self) -> Result<(), MediaError> {
        self.mono_start = None;
        if self.audio_clock {
            if let Some(s) = self.sink.as_mut() {
                s.start()?;
                self.sink_running = true;
            }
        }
        Ok(())
    }

    fn fail(&mut self, e: MediaError) {
        self.stop_clock();
        self.state = State::Error;
        self.events.push(Event::Error(e));
    }

    /// Do the work due at monotonic time `now` (µs). Never blocks.
    pub fn tick(&mut self, now: Micros) {
        if let Err(e) = self.tick_inner(now) {
            self.fail(e);
        }
    }

    fn tick_inner(&mut self, now: Micros) -> Result<(), MediaError> {
        if self.state == State::Opening {
            let Some(opener) = self.opener.as_mut() else { return Ok(()) };
            match opener(&mut *self.source)? {
                Opened::Pending => return Ok(()),
                Opened::Ready(d) => {
                    self.opener = None;
                    self.setup(d)?;
                }
            }
        }
        if self.state == State::Error {
            return Ok(());
        }
        if let Some(to) = self.seek_pending {
            let demux = self.demux.as_mut().expect("open");
            match demux.seek(&mut *self.source, to)? {
                None => return Ok(()),
                Some(landed) => self.land_seek(to, landed)?,
            }
        }
        if self.state == State::Ended {
            return Ok(());
        }

        self.feed_video()?;
        self.feed_audio()?;
        self.write_audio()?;

        let ready = self.have_future_data();
        if let Some(to) = self.seeking {
            if ready {
                self.seeking = None;
                self.position = to;
                self.events.push(Event::Seeked(to));
                self.events.push(Event::Time(to));
                self.last_time_event = Some(to);
                self.events.push(Event::CanPlay);
                self.playing_reported = false;
            }
        } else if !self.can_play_sent && ready {
            self.can_play_sent = true;
            self.events.push(Event::CanPlay);
        }

        // The clock.
        if self.seeking.is_none() && !self.paused {
            if !self.playing_reported || self.waiting {
                if ready {
                    self.waiting = false;
                    self.playing_reported = true;
                    self.start_clock()?;
                    self.events.push(Event::Playing);
                } else if !self.waiting {
                    self.waiting = true;
                    self.events.push(Event::Waiting);
                }
            } else if self.starving() {
                self.waiting = true;
                self.stop_clock();
                self.events.push(Event::Waiting);
            }
        }
        if self.audio_clock && self.audio_drained() {
            // The sound ended (before the pictures, or at the end): the monotonic clock goes
            // on from where the sound stopped.
            if self.seeking.is_none() && !self.paused && !self.waiting && self.playing_reported {
                self.position = self.position.max(self.audio_time());
            }
            self.audio_clock = false;
            self.mono_start = None;
        }
        let moving = self.seeking.is_none() && !self.paused && !self.waiting && self.playing_reported;
        if moving {
            let t = if self.audio_clock {
                self.audio_time()
            } else {
                let start = match self.mono_start {
                    Some(s) => s,
                    None => {
                        self.mono_start = Some(now);
                        self.mono_base = self.position;
                        now
                    }
                };
                self.mono_base + (now - start).max(0)
            };
            self.position = t.max(self.position);
            if self.all_drained() && self.media_end > 0 {
                self.position = self.position.min(self.media_end.max(self.discard_before));
            }
        }

        self.select_frame();

        if moving && self.all_drained() && self.pcm.is_empty() && !self.audio_clock && self.position >= self.media_end {
            self.state = State::Ended;
            self.paused = true;
            self.playing_reported = false;
            self.stop_clock();
            self.events.push(Event::Time(self.position));
            self.events.push(Event::Ended);
            return Ok(());
        }
        if moving {
            let due = self.last_time_event.is_none_or(|l| (self.position - l).abs() >= TIME_EVENT_EVERY);
            if due {
                self.last_time_event = Some(self.position);
                self.events.push(Event::Time(self.position));
            }
        }
        if self.buffered_sent != Some(self.buffered) && self.buffered.1 > self.buffered.0 {
            self.buffered_sent = Some(self.buffered);
            self.events.push(Event::Buffered(vec![self.buffered]));
        }
        Ok(())
    }

    fn setup(&mut self, demux: Box<dyn Demuxer>) -> Result<(), MediaError> {
        let tracks = demux.tracks().to_vec();
        self.duration = demux.duration().or_else(|| tracks.iter().filter_map(|t| t.duration).max());
        let mut meta = (0, 0, 0);
        for t in &tracks {
            match &t.kind {
                TrackKind::Video(c) if self.video.is_none() => {
                    let dec = self.backend.video_decoder(c, true)?;
                    meta = (c.display_width, c.display_height, c.rotation);
                    self.video = Some(VideoTrack { id: t.id, dec, queue: VecDeque::new(), demux_ended: false, drained: false });
                }
                TrackKind::Audio(c) if self.audio.is_none() => {
                    // No sound device, or no decoder for the sound: the pictures still play.
                    let Ok(sink) = self.backend.audio_sink() else { continue };
                    let dec = match self.backend.audio_decoder(c) {
                        Ok(d) => d,
                        Err(e) if !tracks.iter().any(|t| matches!(t.kind, TrackKind::Video(_))) => return Err(e),
                        Err(_) => continue,
                    };
                    self.sink_fmt = sink.format();
                    self.sink = Some(sink);
                    self.audio_clock = true;
                    self.audio = Some(AudioTrack { id: t.id, dec, demux_ended: false, drained: false, resampler: None });
                }
                _ => {}
            }
        }
        if self.video.is_none() && self.audio.is_none() {
            self.media_end = self.duration.unwrap_or(0);
        }
        self.demux = Some(demux);
        self.state = State::Ready;
        self.apply_volume();
        self.events.push(Event::Metadata {
            duration: self.duration,
            width: meta.0,
            height: meta.1,
            rotation: meta.2,
            has_video: self.video.is_some(),
            has_audio: self.audio.is_some(),
        });
        Ok(())
    }

    fn land_seek(&mut self, to: Micros, landed: Micros) -> Result<(), MediaError> {
        self.seek_pending = None;
        self.seeking = Some(to);
        self.position = to;
        self.discard_before = to;
        if let Some(v) = self.video.as_mut() {
            v.dec.reset()?;
            v.queue.clear();
            v.demux_ended = false;
            v.drained = false;
        }
        if let Some(a) = self.audio.as_mut() {
            a.dec.reset()?;
            a.demux_ended = false;
            a.drained = false;
            a.resampler = None;
            self.audio_clock = true;
        }
        if let Some(s) = self.sink.as_mut() {
            s.reset()?;
        }
        self.pcm.clear();
        self.written = 0;
        self.audio_base = to;
        self.audio_started = false;
        self.buffered = (landed.min(to), landed.min(to));
        Ok(())
    }

    fn note_sample(&mut self, s: &Sample) {
        let end = s.pts.saturating_add(s.duration.max(0));
        self.media_end = self.media_end.max(end);
        self.buffered.1 = self.buffered.1.max(end);
    }

    fn feed_video(&mut self) -> Result<(), MediaError> {
        let mut taken = 0;
        loop {
            let Some(v) = self.video.as_mut() else { return Ok(()) };
            if v.queue.len() >= VIDEO_QUEUE || v.drained || taken >= SAMPLES_PER_TICK {
                return Ok(());
            }
            if let Some(f) = v.dec.pull()? {
                if f.pts.saturating_add(f.duration) > self.discard_before || (f.duration <= 0 && f.pts >= self.discard_before) {
                    v.queue.push_back(f);
                }
                continue;
            }
            if v.demux_ended {
                v.drained = true;
                return Ok(());
            }
            let id = v.id;
            let demux = self.demux.as_mut().expect("open");
            match demux.next(&mut *self.source, id)? {
                Next::Sample(s) => {
                    taken += 1;
                    self.note_sample(&s);
                    self.video.as_mut().unwrap().dec.push(&s)?;
                }
                Next::Pending => return Ok(()),
                Next::End => {
                    let v = self.video.as_mut().unwrap();
                    v.dec.finish()?;
                    v.demux_ended = true;
                }
            }
        }
    }

    fn pcm_micros(&self) -> Micros {
        let (rate, ch) = self.sink_fmt;
        (self.pcm.len() / ch.max(1) as usize) as Micros * 1_000_000 / rate.max(1) as Micros
    }

    fn feed_audio(&mut self) -> Result<(), MediaError> {
        let mut taken = 0;
        loop {
            if self.pcm_micros() >= AUDIO_QUEUE {
                return Ok(());
            }
            let Some(a) = self.audio.as_mut() else { return Ok(()) };
            if a.drained || taken >= SAMPLES_PER_TICK {
                return Ok(());
            }
            if let Some(c) = a.dec.pull()? {
                self.take_chunk(c);
                continue;
            }
            if a.demux_ended {
                a.drained = true;
                return Ok(());
            }
            let id = a.id;
            let demux = self.demux.as_mut().expect("open");
            match demux.next(&mut *self.source, id)? {
                Next::Sample(s) => {
                    taken += 1;
                    self.note_sample(&s);
                    self.audio.as_mut().unwrap().dec.push(&s)?;
                }
                Next::Pending => return Ok(()),
                Next::End => {
                    let a = self.audio.as_mut().unwrap();
                    a.dec.finish()?;
                    a.demux_ended = true;
                }
            }
        }
    }

    /// Trim a decoded chunk to the seek point, convert it and queue it.
    fn take_chunk(&mut self, mut c: AudioChunk) {
        let rate = c.sample_rate.max(1) as i128;
        let ch = c.channels.max(1) as usize;
        let frames = (c.samples.len() / ch) as i128;
        let end = c.pts as i128 + frames * 1_000_000 / rate;
        if end <= self.discard_before as i128 {
            return;
        }
        if (c.pts as i128) < self.discard_before as i128 {
            let skip = ((self.discard_before as i128 - c.pts as i128) * rate / 1_000_000).clamp(0, frames) as usize;
            c.samples.drain(..skip * ch);
            c.pts = self.discard_before;
        }
        let (out_rate, out_ch) = self.sink_fmt;
        if !self.audio_started {
            self.audio_started = true;
            let gap = c.pts - self.audio_base;
            if gap > 0 && gap <= MAX_SILENCE_PAD {
                let n = (gap as i128 * out_rate as i128 / 1_000_000) as usize * out_ch as usize;
                self.pcm.extend(std::iter::repeat_n(0.0, n));
            } else if gap != 0 {
                self.audio_base = c.pts;
            }
        }
        let Some(a) = self.audio.as_mut() else { return };
        let fmt = (c.sample_rate, c.channels);
        if a.resampler.as_ref().map(|(f, _)| *f) != Some(fmt) {
            a.resampler = Some((fmt, Resampler::new(c.sample_rate, out_rate, out_ch)));
        }
        let mixed = mix_channels(&c.samples, c.channels, out_ch);
        let out = a.resampler.as_mut().unwrap().1.process(&mixed);
        self.pcm.extend(out);
    }

    fn write_audio(&mut self) -> Result<(), MediaError> {
        let Some(sink) = self.sink.as_mut() else { return Ok(()) };
        if self.pcm.is_empty() {
            return Ok(());
        }
        let ch = self.sink_fmt.1.max(1) as usize;
        let n = sink.write(self.pcm.make_contiguous())?;
        let n = n.min(self.pcm.len() / ch);
        self.pcm.drain(..n * ch);
        self.written += n as u64;
        Ok(())
    }

    /// The time of the sound reaching the loudspeaker now.
    fn audio_time(&self) -> Micros {
        let played = self.sink.as_ref().map_or(0, |s| s.played_frames());
        self.audio_base + (played as i128 * 1_000_000 / self.sink_fmt.0.max(1) as i128) as Micros
    }

    fn audio_unplayed(&self) -> u64 {
        let played = self.sink.as_ref().map_or(0, |s| s.played_frames());
        self.written.saturating_sub(played)
    }

    fn audio_drained(&self) -> bool {
        self.audio.as_ref().is_none_or(|a| a.drained) && self.pcm.is_empty() && self.audio_unplayed() == 0
    }

    fn all_drained(&self) -> bool {
        self.video.as_ref().is_none_or(|v| v.drained && v.queue.is_empty()) && self.audio_drained()
    }

    /// Enough is decoded to play on (HTML's "future data").
    fn have_future_data(&self) -> bool {
        let video = self.video.as_ref().is_none_or(|v| !v.queue.is_empty() || v.drained);
        let audio = match self.audio.as_ref() {
            None => true,
            Some(a) => {
                let ahead = self.pcm_micros() + self.audio_unplayed() as Micros * 1_000_000 / self.sink_fmt.0.max(1) as Micros;
                a.drained || ahead >= RESUME_AUDIO
            }
        };
        video && audio
    }

    /// Playing cannot go on: a track has nothing left to give now.
    fn starving(&self) -> bool {
        let video = self.video.as_ref().is_some_and(|v| {
            !v.drained
                && v.queue.is_empty()
                && self.current.as_ref().is_none_or(|f| self.position >= f.pts.saturating_add(f.duration))
        });
        let audio = self.audio.as_ref().is_some_and(|a| !a.drained && self.pcm.is_empty() && self.audio_unplayed() == 0);
        video || audio
    }

    /// Show the latest picture that is due; pictures overtaken by a later due one are late
    /// and dropped. A picture is never shown before its time.
    fn select_frame(&mut self) {
        let pos = self.position();
        let seeking = self.seeking();
        let Some(v) = self.video.as_mut() else { return };
        while v.queue.front().is_some_and(|f| f.pts <= pos) {
            let f = v.queue.pop_front().unwrap();
            if v.queue.front().is_some_and(|n| n.pts <= pos) {
                if !seeking {
                    self.dropped += 1;
                }
                continue;
            }
            self.current = Some(f);
            self.serial += 1;
        }
    }
}
