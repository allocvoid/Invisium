//! Our own demuxers. `open` looks at the first bytes and picks one.

use crate::api::{ByteSource, MediaError, Opened, Read};

mod boxes;
mod entries;
mod frag;
mod mp4;
#[cfg(test)]
mod tests;

/// The four bytes every WebM / Matroska file starts with (the EBML header's id).
const EBML_MAGIC: [u8; 4] = [0x1A, 0x45, 0xDF, 0xA3];

/// Open a container: WebM / Matroska when the bytes start with the EBML magic, MP4 / ISO BMFF
/// otherwise (which answers `Unsupported` for anything it does not know).
pub fn open(source: &mut dyn ByteSource) -> Result<Opened, MediaError> {
    let mut magic = [0u8; 4];
    let mut got = 0;
    while got < magic.len() {
        match source.read_at(got as u64, &mut magic[got..]) {
            Read::Bytes(0) | Read::End => break,
            Read::Bytes(n) => got += n.min(magic.len() - got),
            Read::Pending => return Ok(Opened::Pending),
        }
    }
    if got == magic.len() && magic == EBML_MAGIC {
        webm::open(source)
    } else {
        mp4::open(source)
    }
}

pub mod webm;
