//! Our own demuxers. `open` looks at the first bytes and picks one.

use crate::api::{ByteSource, MediaError, Opened};

/// Open a container. Not built yet.
pub fn open(_source: &mut dyn ByteSource) -> Result<Opened, MediaError> {
    Err(MediaError::Unsupported("no demuxer yet".into()))
}
