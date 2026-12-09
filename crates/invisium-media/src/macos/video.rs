//! The operating system's video decoders.

use crate::api::{MediaError, VideoConfig, VideoDecoder};

/// A decoder for this stream. Not built yet.
pub fn decoder(_config: &VideoConfig, _prefer_hardware: bool) -> Result<Box<dyn VideoDecoder>, MediaError> {
    Err(MediaError::Unsupported("not built yet".into()))
}
