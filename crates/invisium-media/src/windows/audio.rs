//! The operating system's audio decoders.

use crate::api::{AudioConfig, AudioDecoder, MediaError};

/// A decoder for this stream. Not built yet.
pub fn decoder(_config: &AudioConfig) -> Result<Box<dyn AudioDecoder>, MediaError> {
    Err(MediaError::Unsupported("not built yet".into()))
}
