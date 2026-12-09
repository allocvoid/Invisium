//! This platform's decoders and sound device.

mod audio;
mod audio_out;
mod video;

use crate::api::Backend;

/// The backend, if it starts on this machine. Not built yet.
pub fn backend() -> Option<Box<dyn Backend>> {
    let _ = (audio::decoder, audio_out::open, video::decoder);
    None
}
