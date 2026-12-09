//! Decoders, a sound device, a byte source and a demuxer that do nothing real, for tests of
//! the player. A decoded frame or chunk carries the time of the sample it came from; the sound
//! device's clock moves only when the test says so; the byte source can hold bytes back.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use crate::api::*;

/// What the fake backend's decoders do, shared with the test.
#[derive(Clone, Debug, Default)]
pub struct FakeControl {
    /// The video decoder refuses the first sample at or after this time.
    pub video_fail_at: Option<Micros>,
    /// `audio_sink` fails (no sound device).
    pub no_sink: bool,
}

/// The sound device's state, shared between the sink and the test.
#[derive(Debug)]
pub struct SinkState {
    pub rate: u32,
    pub channels: u16,
    /// Frames the device holds at most.
    pub capacity: usize,
    /// Queued interleaved samples not yet played.
    pub queued: Vec<f32>,
    pub played: u64,
    pub started: bool,
    pub volume: f32,
    pub resets: u32,
    /// Every sample that reached the loudspeaker, in order.
    pub heard: Vec<f32>,
}

/// A handle the test keeps to move the sound device's clock.
#[derive(Clone)]
pub struct SinkHandle(pub Arc<Mutex<SinkState>>);

impl SinkHandle {
    pub fn new(rate: u32, channels: u16, capacity: usize) -> SinkHandle {
        SinkHandle(Arc::new(Mutex::new(SinkState {
            rate,
            channels,
            capacity,
            queued: Vec::new(),
            played: 0,
            started: false,
            volume: 1.0,
            resets: 0,
            heard: Vec::new(),
        })))
    }
    /// Play up to `frames` queued frames if the device is started. Returns how many played.
    pub fn advance(&self, frames: usize) -> usize {
        let mut s = self.0.lock().unwrap();
        if !s.started {
            return 0;
        }
        let ch = s.channels as usize;
        let n = frames.min(s.queued.len() / ch);
        let played: Vec<f32> = s.queued.drain(..n * ch).collect();
        s.heard.extend(played);
        s.played += n as u64;
        n
    }
    pub fn played(&self) -> u64 {
        self.0.lock().unwrap().played
    }
    pub fn started(&self) -> bool {
        self.0.lock().unwrap().started
    }
    pub fn volume(&self) -> f32 {
        self.0.lock().unwrap().volume
    }
    pub fn queued_frames(&self) -> usize {
        let s = self.0.lock().unwrap();
        s.queued.len() / s.channels as usize
    }
}

pub struct FakeSink(SinkHandle);

impl AudioSink for FakeSink {
    fn format(&self) -> (u32, u16) {
        let s = self.0 .0.lock().unwrap();
        (s.rate, s.channels)
    }
    fn write(&mut self, samples: &[f32]) -> Result<usize, MediaError> {
        let mut s = self.0 .0.lock().unwrap();
        let ch = s.channels as usize;
        let room = s.capacity.saturating_sub(s.queued.len() / ch);
        let n = room.min(samples.len() / ch);
        s.queued.extend_from_slice(&samples[..n * ch]);
        Ok(n)
    }
    fn played_frames(&self) -> u64 {
        self.0.played()
    }
    fn start(&mut self) -> Result<(), MediaError> {
        self.0 .0.lock().unwrap().started = true;
        Ok(())
    }
    fn pause(&mut self) -> Result<(), MediaError> {
        self.0 .0.lock().unwrap().started = false;
        Ok(())
    }
    fn reset(&mut self) -> Result<(), MediaError> {
        let mut s = self.0 .0.lock().unwrap();
        s.queued.clear();
        s.played = 0;
        s.resets += 1;
        Ok(())
    }
    fn set_volume(&mut self, volume: f32) {
        self.0 .0.lock().unwrap().volume = volume;
    }
}

pub struct FakeVideoDecoder {
    config: VideoConfig,
    control: Arc<Mutex<FakeControl>>,
    out: VecDeque<VideoFrame>,
    /// Pictures held back as a reordering decoder would; released in presentation order.
    held: Vec<VideoFrame>,
    finished: bool,
}

impl VideoDecoder for FakeVideoDecoder {
    fn push(&mut self, sample: &Sample) -> Result<(), MediaError> {
        if let Some(t) = self.control.lock().unwrap().video_fail_at {
            if sample.pts >= t {
                return Err(MediaError::Decode(format!("fake failure at {}", sample.pts)));
            }
        }
        self.held.push(VideoFrame {
            pts: sample.pts,
            duration: sample.duration,
            width: self.config.display_width,
            height: self.config.display_height,
            format: PixelFormat::Bgra8,
            matrix: ColorMatrix::Bt709,
            full_range: true,
            planes: vec![Plane { data: sample.data.clone(), stride: sample.data.len() }],
        });
        self.held.sort_by_key(|f| f.pts);
        // A reorder window of one picture: the newest stays until the next arrives.
        while self.held.len() > 1 {
            self.out.push_back(self.held.remove(0));
        }
        Ok(())
    }
    fn pull(&mut self) -> Result<Option<VideoFrame>, MediaError> {
        if self.finished && self.out.is_empty() && !self.held.is_empty() {
            self.out.push_back(self.held.remove(0));
        }
        Ok(self.out.pop_front())
    }
    fn finish(&mut self) -> Result<(), MediaError> {
        self.finished = true;
        Ok(())
    }
    fn reset(&mut self) -> Result<(), MediaError> {
        self.out.clear();
        self.held.clear();
        self.finished = false;
        Ok(())
    }
    fn hardware(&self) -> bool {
        false
    }
}

pub struct FakeAudioDecoder {
    config: AudioConfig,
    out: VecDeque<AudioChunk>,
}

/// The value every sample of the chunk made from a packet at `pts` has, so a test can tell
/// where heard sound came from.
pub fn fake_audio_value(pts: Micros) -> f32 {
    ((pts / 1000) % 1000) as f32 / 1000.0
}

impl AudioDecoder for FakeAudioDecoder {
    fn push(&mut self, sample: &Sample) -> Result<(), MediaError> {
        let frames = (sample.duration.max(0) as u64 * self.config.sample_rate as u64 / 1_000_000) as usize;
        let v = fake_audio_value(sample.pts);
        self.out.push_back(AudioChunk {
            pts: sample.pts,
            sample_rate: self.config.sample_rate,
            channels: self.config.channels,
            samples: vec![v; frames * self.config.channels as usize],
        });
        Ok(())
    }
    fn pull(&mut self) -> Result<Option<AudioChunk>, MediaError> {
        Ok(self.out.pop_front())
    }
    fn finish(&mut self) -> Result<(), MediaError> {
        Ok(())
    }
    fn reset(&mut self) -> Result<(), MediaError> {
        self.out.clear();
        Ok(())
    }
}

pub struct FakeBackend {
    pub control: Arc<Mutex<FakeControl>>,
    pub sink: SinkHandle,
}

impl FakeBackend {
    pub fn new(sink: SinkHandle) -> FakeBackend {
        FakeBackend { control: Arc::new(Mutex::new(FakeControl::default())), sink }
    }
}

impl Backend for FakeBackend {
    fn name(&self) -> &'static str {
        "fake"
    }
    fn supports_video(&self, _codec: VideoCodec) -> bool {
        true
    }
    fn supports_audio(&self, _codec: AudioCodec) -> bool {
        true
    }
    fn video_decoder(&self, config: &VideoConfig, _prefer_hardware: bool) -> Result<Box<dyn VideoDecoder>, MediaError> {
        Ok(Box::new(FakeVideoDecoder {
            config: config.clone(),
            control: self.control.clone(),
            out: VecDeque::new(),
            held: Vec::new(),
            finished: false,
        }))
    }
    fn audio_decoder(&self, config: &AudioConfig) -> Result<Box<dyn AudioDecoder>, MediaError> {
        Ok(Box::new(FakeAudioDecoder { config: config.clone(), out: VecDeque::new() }))
    }
    fn audio_sink(&self) -> Result<Box<dyn AudioSink>, MediaError> {
        if self.control.lock().unwrap().no_sink {
            return Err(MediaError::Device("no fake device".into()));
        }
        Ok(Box::new(FakeSink(self.sink.clone())))
    }
}

/// Bytes in memory of which only the first `available` are "fetched".
pub struct MemoryInner {
    pub data: Vec<u8>,
    pub available: u64,
}

/// An in-memory `ByteSource`; the test keeps a clone to let bytes "arrive".
#[derive(Clone)]
pub struct MemorySource(pub Arc<Mutex<MemoryInner>>);

impl MemorySource {
    pub fn new(data: Vec<u8>, available: u64) -> MemorySource {
        MemorySource(Arc::new(Mutex::new(MemoryInner { data, available })))
    }
    pub fn set_available(&self, n: u64) {
        self.0.lock().unwrap().available = n;
    }
}

impl ByteSource for MemorySource {
    fn len(&self) -> Option<u64> {
        Some(self.0.lock().unwrap().data.len() as u64)
    }
    fn read_at(&mut self, pos: u64, buf: &mut [u8]) -> Read {
        let m = self.0.lock().unwrap();
        let len = m.data.len() as u64;
        if pos >= len {
            return Read::End;
        }
        let have = m.available.min(len);
        if pos >= have {
            return Read::Pending;
        }
        let end = have.min(pos + buf.len() as u64);
        let n = (end - pos) as usize;
        buf[..n].copy_from_slice(&m.data[pos as usize..end as usize]);
        Read::Bytes(n)
    }
}

/// One sample of a fake container: its track, the sample, and the byte that must have
/// arrived before it can be read.
#[derive(Clone, Debug)]
pub struct FakeEntry {
    pub track: u32,
    pub sample: Sample,
    pub byte: u64,
}

pub struct FakeDemuxer {
    tracks: Vec<TrackInfo>,
    duration: Option<Micros>,
    /// Per track, its samples in decode order.
    per_track: Vec<(u32, Vec<FakeEntry>)>,
    cursor: Vec<usize>,
}

/// Bytes of the fake file per millisecond of media.
pub const FAKE_BYTES_PER_MS: u64 = 10;

/// The byte a sample at `pts` needs in a file made by `FakeDemuxer::av`.
pub fn fake_byte_for(pts: Micros) -> u64 {
    pts as u64 / 1000 * FAKE_BYTES_PER_MS
}

/// The length of the file `FakeDemuxer::av` describes.
pub fn fake_file_len(duration: Micros) -> u64 {
    fake_byte_for(duration) + 1
}

impl FakeDemuxer {
    pub fn new(tracks: Vec<TrackInfo>, entries: Vec<FakeEntry>, duration: Option<Micros>) -> FakeDemuxer {
        let per_track: Vec<(u32, Vec<FakeEntry>)> = tracks
            .iter()
            .map(|t| (t.id, entries.iter().filter(|e| e.track == t.id).cloned().collect()))
            .collect();
        let cursor = vec![0; per_track.len()];
        FakeDemuxer { tracks, duration, per_track, cursor }
    }

    /// A file of `duration` µs: video (track 1, 320x240) at `fps` with a keyframe every
    /// `gop` frames and, if `audio`, sound (track 2, 44100 Hz stereo) in 20 ms packets.
    pub fn av(duration: Micros, fps: u32, gop: u32, audio: bool) -> FakeDemuxer {
        let mut tracks = vec![TrackInfo {
            id: 1,
            kind: TrackKind::Video(VideoConfig {
                codec: VideoCodec::H264,
                extra: Vec::new(),
                coded_width: 320,
                coded_height: 240,
                display_width: 320,
                display_height: 240,
                rotation: 0,
            }),
            duration: Some(duration),
        }];
        let mut entries = Vec::new();
        let fd = 1_000_000 / fps as i64;
        let mut i = 0i64;
        while i * fd < duration {
            let pts = i * fd;
            entries.push(FakeEntry {
                track: 1,
                sample: Sample { data: vec![i as u8], pts, dts: pts, duration: fd, keyframe: i % gop as i64 == 0 },
                byte: fake_byte_for(pts),
            });
            i += 1;
        }
        if audio {
            tracks.push(TrackInfo {
                id: 2,
                kind: TrackKind::Audio(AudioConfig { codec: AudioCodec::Aac, extra: Vec::new(), sample_rate: 44_100, channels: 2 }),
                duration: Some(duration),
            });
            let mut t = 0;
            while t < duration {
                entries.push(FakeEntry {
                    track: 2,
                    sample: Sample { data: vec![0], pts: t, dts: t, duration: 20_000.min(duration - t), keyframe: true },
                    byte: fake_byte_for(t),
                });
                t += 20_000;
            }
        }
        FakeDemuxer::new(tracks, entries, Some(duration))
    }

    fn need(source: &mut dyn ByteSource, byte: u64) -> Read {
        let mut b = [0u8; 1];
        source.read_at(byte, &mut b)
    }
}

impl Demuxer for FakeDemuxer {
    fn tracks(&self) -> &[TrackInfo] {
        &self.tracks
    }
    fn duration(&self) -> Option<Micros> {
        self.duration
    }
    fn next(&mut self, source: &mut dyn ByteSource, track: u32) -> Result<Next, MediaError> {
        let Some(ti) = self.per_track.iter().position(|(id, _)| *id == track) else {
            return Err(MediaError::Malformed(format!("no track {track}")));
        };
        let Some(e) = self.per_track[ti].1.get(self.cursor[ti]) else {
            return Ok(Next::End);
        };
        match Self::need(source, e.byte) {
            Read::Bytes(_) => {
                let s = e.sample.clone();
                self.cursor[ti] += 1;
                Ok(Next::Sample(s))
            }
            Read::Pending => Ok(Next::Pending),
            Read::End => Err(MediaError::Malformed("sample past the end".into())),
        }
    }
    fn seek(&mut self, source: &mut dyn ByteSource, to: Micros) -> Result<Option<Micros>, MediaError> {
        // The first track's last keyframe at or before `to` decides; the other tracks start
        // at their first sample still playing at that time.
        let mut picks = vec![0usize; self.per_track.len()];
        let mut landed = 0;
        if let Some((_, entries)) = self.per_track.first() {
            let k = entries.iter().rposition(|e| e.sample.keyframe && e.sample.pts <= to).unwrap_or(0);
            picks[0] = k;
            landed = entries.get(k).map(|e| e.sample.pts).unwrap_or(0);
        }
        for (ti, (_, entries)) in self.per_track.iter().enumerate().skip(1) {
            picks[ti] = entries.iter().position(|e| e.sample.pts + e.sample.duration > landed).unwrap_or(entries.len());
        }
        for (ti, (_, entries)) in self.per_track.iter().enumerate() {
            if let Some(e) = entries.get(picks[ti]) {
                if let Read::Pending = Self::need(source, e.byte) {
                    return Ok(None);
                }
            }
        }
        self.cursor = picks;
        Ok(Some(landed))
    }
}
