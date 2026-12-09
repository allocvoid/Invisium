//! This platform's decoders and sound device: VideoToolbox for video, AudioToolbox for sound.
//! The system only decodes and plays; it never sees an address.

mod audio;
mod audio_out;
mod ffi;
#[cfg(test)]
mod tests_mac;
mod video;

use crate::api::{AudioCodec, AudioConfig, AudioDecoder, AudioSink, Backend, MediaError, VideoCodec, VideoConfig, VideoDecoder};

struct MacBackend;

impl Backend for MacBackend {
    fn name(&self) -> &'static str {
        "macOS VideoToolbox / AudioToolbox"
    }
    fn supports_video(&self, codec: VideoCodec) -> bool {
        video::supported(codec)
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

/// The backend. The frameworks are part of every macOS, so it always starts; what a given
/// machine decodes is answered per codec.
pub fn backend() -> Option<Box<dyn Backend>> {
    Some(Box::new(MacBackend))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_answers_and_sink_takes_silence_without_playing_it_out_loud() {
        let b = backend().expect("backend");
        assert!(b.supports_audio(AudioCodec::Aac));
        assert!(!b.supports_audio(AudioCodec::Vorbis));
        for c in [VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Vp9, VideoCodec::Av1] {
            println!("{c:?}: {}", b.supports_video(c));
        }
        // Opened but never started: nothing reaches the loudspeaker.
        match b.audio_sink() {
            Ok(mut sink) => {
                let (rate, ch) = sink.format();
                let silence = vec![0f32; rate as usize * ch as usize * 2];
                let taken = sink.write(&silence).unwrap();
                assert_eq!(taken, rate as usize, "a second fits, two do not");
                assert_eq!(sink.played_frames(), 0);
                sink.reset().unwrap();
                assert_eq!(sink.played_frames(), 0);
            }
            Err(e) => println!("skipped: no sound device ({e})"),
        }
    }
}
