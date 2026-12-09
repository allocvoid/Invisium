//! This platform's decoders and sound device.

mod audio;
mod audio_out;
mod mft;
mod nal;
mod video;
#[cfg(test)]
mod tests;

use crate::api::{AudioCodec, AudioConfig, AudioDecoder, AudioSink, Backend, MediaError, VideoCodec, VideoConfig, VideoDecoder};

/// Media Foundation's decoders and the WASAPI sound device.
struct Windows;

impl Backend for Windows {
    fn name(&self) -> &'static str {
        "windows-media-foundation"
    }

    fn supports_video(&self, codec: VideoCodec) -> bool {
        // Only what this version can drive (VP9 / AV1 transforms are not wired yet).
        matches!(codec, VideoCodec::H264 | VideoCodec::Hevc) && video::supported(codec)
    }

    fn supports_audio(&self, codec: AudioCodec) -> bool {
        audio::supported(codec)
    }

    fn video_decoder(&self, config: &VideoConfig, prefer_hardware: bool) -> Result<Box<dyn VideoDecoder>, MediaError> {
        video::decoder(config, prefer_hardware)
    }

    fn audio_decoder(&self, config: &AudioConfig) -> Result<Box<dyn AudioDecoder>, MediaError> {
        audio::decoder(config)
    }

    fn audio_sink(&self) -> Result<Box<dyn AudioSink>, MediaError> {
        audio_out::open()
    }
}

/// The backend, if Media Foundation starts on this machine.
pub fn backend() -> Option<Box<dyn Backend>> {
    if mft::ensure_started() {
        Some(Box::new(Windows))
    } else {
        None
    }
}
