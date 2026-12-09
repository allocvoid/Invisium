//! The contract between the parts of media playback.
//!
//! Who does what: the browser's own network stack fetches the bytes (`ByteSource`), our own
//! demuxers cut them into compressed samples (`Demuxer`), the operating system only decodes
//! (`VideoDecoder`, `AudioDecoder`) and plays sound (`AudioSink`), and our own player core
//! keeps time. The operating system never sees an address and never touches the network.
//!
//! Every backend (Windows, macOS, a later software decoder) implements the same traits, so a
//! port is a new backend and nothing else.

/// Time in microseconds from the start of the presentation.
pub type Micros = i64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VideoCodec {
    H264,
    Hevc,
    Vp9,
    Av1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AudioCodec {
    Aac,
    Mp3,
    Opus,
    Vorbis,
    Flac,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoConfig {
    pub codec: VideoCodec,
    /// The codec's configuration record exactly as the container stores it (`avcC`, `hvcC`,
    /// `vpcC`, `av1C`), without the box header; empty when the stream carries it in band.
    pub extra: Vec<u8>,
    pub coded_width: u32,
    pub coded_height: u32,
    /// The picture's size on screen, after cropping and the pixel aspect ratio.
    pub display_width: u32,
    pub display_height: u32,
    /// Clockwise rotation asked for by the container: 0, 90, 180 or 270.
    pub rotation: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioConfig {
    pub codec: AudioCodec,
    /// The codec's configuration as the container stores it (AAC: the AudioSpecificConfig
    /// bytes; Opus: the OpusHead payload); empty when there is none.
    pub extra: Vec<u8>,
    pub sample_rate: u32,
    pub channels: u16,
}

/// One compressed access unit (video) or packet (audio), as the demuxer cut it.
/// H.264 and HEVC data is length-prefixed NAL units as in MP4 (the configuration record gives
/// the length size); a backend that needs start codes converts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sample {
    pub data: Vec<u8>,
    /// Presentation and decode times.
    pub pts: Micros,
    pub dts: Micros,
    pub duration: Micros,
    pub keyframe: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelFormat {
    /// Two planes: Y, then interleaved UV at half size both ways. What hardware decoders give.
    Nv12,
    /// Three planes: Y, U, V (U and V at half size both ways).
    I420,
    /// One plane, four bytes a pixel: blue, green, red, alpha.
    Bgra8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorMatrix {
    Bt601,
    Bt709,
    Bt2020,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plane {
    pub data: Vec<u8>,
    /// Bytes from one row to the next (at least the row's own bytes).
    pub stride: usize,
}

/// One decoded picture in memory. (A later version adds a frame that stays on the GPU; until
/// then a hardware decoder copies its picture out.)
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoFrame {
    pub pts: Micros,
    pub duration: Micros,
    /// The visible size in pixels (cropping already applied; rotation NOT applied).
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub matrix: ColorMatrix,
    /// Full range (0..=255) or video range (16..=235 for Y).
    pub full_range: bool,
    pub planes: Vec<Plane>,
}

/// Decoded sound: interleaved 32-bit float samples, `channels` per frame.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioChunk {
    pub pts: Micros,
    pub sample_rate: u32,
    pub channels: u16,
    pub samples: Vec<f32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MediaError {
    /// This machine has no decoder for it, or the file uses something we do not read.
    Unsupported(String),
    /// The container is broken or lies about itself.
    Malformed(String),
    /// The decoder refused the data.
    Decode(String),
    /// The sound device or the decoder device failed or went away.
    Device(String),
}

impl std::fmt::Display for MediaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MediaError::Unsupported(m) => write!(f, "unsupported: {m}"),
            MediaError::Malformed(m) => write!(f, "malformed: {m}"),
            MediaError::Decode(m) => write!(f, "decode: {m}"),
            MediaError::Device(m) => write!(f, "device: {m}"),
        }
    }
}

impl std::error::Error for MediaError {}

/// Compressed samples in, pictures out, in presentation order. Calls never block for long:
/// a decoder that works asynchronously queues inside.
pub trait VideoDecoder: Send {
    /// Give one sample, in decode order. After `reset` the first one must be a keyframe.
    fn push(&mut self, sample: &Sample) -> Result<(), MediaError>;
    /// The next decoded picture if one is ready.
    fn pull(&mut self) -> Result<Option<VideoFrame>, MediaError>;
    /// No more input: `pull` then drains what is left and ends with `None`.
    fn finish(&mut self) -> Result<(), MediaError>;
    /// Forget everything in flight (a seek).
    fn reset(&mut self) -> Result<(), MediaError>;
    /// Whether decoding runs on the GPU's decoder.
    fn hardware(&self) -> bool;
}

/// Compressed packets in, sound out.
pub trait AudioDecoder: Send {
    fn push(&mut self, sample: &Sample) -> Result<(), MediaError>;
    fn pull(&mut self) -> Result<Option<AudioChunk>, MediaError>;
    fn finish(&mut self) -> Result<(), MediaError>;
    fn reset(&mut self) -> Result<(), MediaError>;
}

/// The sound device. Its count of played frames is the playback clock.
pub trait AudioSink: Send {
    /// The format the device takes: sample rate and channel count. The player converts.
    fn format(&self) -> (u32, u16);
    /// Queue interleaved samples in the device's format. Returns how many FRAMES were taken;
    /// the rest must be offered again later. Never blocks.
    fn write(&mut self, samples: &[f32]) -> Result<usize, MediaError>;
    /// Frames that have reached the loudspeaker since the last `reset`.
    fn played_frames(&self) -> u64;
    fn start(&mut self) -> Result<(), MediaError>;
    fn pause(&mut self) -> Result<(), MediaError>;
    /// Drop what is queued and set the played count to zero (a seek).
    fn reset(&mut self) -> Result<(), MediaError>;
    /// This stream's own volume, 0.0..=1.0 (not the system's).
    fn set_volume(&mut self, volume: f32);
}

/// One platform's decoders and sound device.
pub trait Backend: Send + Sync {
    fn name(&self) -> &'static str;
    /// True only if a decoder for it can be made on this machine now (`canPlayType` uses it).
    fn supports_video(&self, codec: VideoCodec) -> bool;
    fn supports_audio(&self, codec: AudioCodec) -> bool;
    /// With `prefer_hardware`, the GPU's decoder where there is one, else a software one.
    fn video_decoder(&self, config: &VideoConfig, prefer_hardware: bool) -> Result<Box<dyn VideoDecoder>, MediaError>;
    fn audio_decoder(&self, config: &AudioConfig) -> Result<Box<dyn AudioDecoder>, MediaError>;
    fn audio_sink(&self) -> Result<Box<dyn AudioSink>, MediaError>;
}

/// What a read from a `ByteSource` gave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Read {
    /// That many bytes were copied (at least one).
    Bytes(usize),
    /// Not fetched yet: the source has noted that this position is wanted. Ask again later.
    Pending,
    /// The position is at or past the end.
    End,
}

/// Where a demuxer reads from: bytes the browser fetched. Never blocks, never fetches by
/// itself in the caller's thread.
pub trait ByteSource {
    /// The total length when known.
    fn len(&self) -> Option<u64>;
    fn read_at(&mut self, pos: u64, buf: &mut [u8]) -> Read;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrackKind {
    Video(VideoConfig),
    Audio(AudioConfig),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackInfo {
    pub id: u32,
    pub kind: TrackKind,
    pub duration: Option<Micros>,
}

/// What asking a demuxer for the next sample gave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    Sample(Sample),
    /// The bytes are not there yet.
    Pending,
    End,
}

/// A container being read. All work is bounded by the input: no size or count taken from the
/// file is trusted.
pub trait Demuxer: Send {
    fn tracks(&self) -> &[TrackInfo];
    fn duration(&self) -> Option<Micros>;
    /// The next sample of a track, in decode order.
    fn next(&mut self, source: &mut dyn ByteSource, track: u32) -> Result<Next, MediaError>;
    /// Move every track to the last keyframe at or before `to`. `Ok(None)`: bytes needed for
    /// it are not there yet (ask again); `Ok(Some(t))`: the time it landed on.
    fn seek(&mut self, source: &mut dyn ByteSource, to: Micros) -> Result<Option<Micros>, MediaError>;
}

/// What opening a container gave.
pub enum Opened {
    Ready(Box<dyn Demuxer>),
    /// More bytes are needed before the tracks are known.
    Pending,
}
