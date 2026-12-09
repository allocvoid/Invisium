//! Media playback for Invisium.
//!
//! Our own code reads the containers and keeps time; the operating system only decodes and
//! plays sound, behind the traits in `api`. See `api.rs` for who does what.

pub mod api;
pub mod demux;
pub mod fake;
pub mod player;

#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(windows)]
pub mod windows;

pub use api::*;

/// The operating system's decoders and sound device on this platform, if we have a backend
/// for it and it starts.
pub fn system_backend() -> Option<Box<dyn Backend>> {
    #[cfg(windows)]
    {
        return windows::backend();
    }
    #[cfg(target_os = "macos")]
    {
        return macos::backend();
    }
    #[allow(unreachable_code)]
    None
}
