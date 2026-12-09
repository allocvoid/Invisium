//! The operating system's sound device.

use crate::api::{AudioSink, MediaError};

/// The default output device. Not built yet.
pub fn open() -> Result<Box<dyn AudioSink>, MediaError> {
    Err(MediaError::Unsupported("not built yet".into()))
}
