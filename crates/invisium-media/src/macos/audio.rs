//! The operating system's audio decoders: an AudioToolbox `AudioConverter` from AAC to
//! interleaved 32-bit float.
//!
//! The converter takes its configuration as a "magic cookie": for AAC an MPEG-4 ES descriptor
//! (what an `esds` box holds) wrapped around the AudioSpecificConfig, built here.

use std::collections::VecDeque;
use std::os::raw::c_void;

use super::ffi::*;
use crate::api::{AudioChunk, AudioCodec, AudioConfig, AudioDecoder, MediaError, Sample};

/// Frames of room for one packet's output (HE-AAC gives 2048 a packet; twice that is spare).
const OUT_FRAMES: u32 = 4096;
/// Largest packet we hand to the decoder (AAC allows 768 bytes a channel; far more is spare).
const MAX_PACKET: usize = 1 << 20;
/// Largest AudioSpecificConfig we wrap (real ones are a few bytes).
const MAX_ASC: usize = 1024;
/// The status our input procedure returns when it has nothing more (any non-zero value).
const NO_MORE_INPUT: OSStatus = i32::from_be_bytes(*b"nomo");

/// Sample rates by the AudioSpecificConfig's frequency index.
const AAC_RATES: [u32; 13] = [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350];

/// Sample rate and channels from an AudioSpecificConfig's first two bytes (no escape forms).
fn asc_rate_channels(asc: &[u8]) -> Option<(u32, u16)> {
    if asc.len() < 2 {
        return None;
    }
    let index = ((asc[0] & 0x07) << 1) | (asc[1] >> 7);
    let channels = (asc[1] >> 3) & 0x0f;
    let rate = *AAC_RATES.get(index as usize)?;
    (channels > 0 && channels <= 7).then_some((rate, if channels == 7 { 8 } else { channels as u16 }))
}

/// One descriptor header with the four-byte length form.
fn put_descr(out: &mut Vec<u8>, tag: u8, len: usize) {
    out.push(tag);
    out.push(((len >> 21) as u8 & 0x7f) | 0x80);
    out.push(((len >> 14) as u8 & 0x7f) | 0x80);
    out.push(((len >> 7) as u8 & 0x7f) | 0x80);
    out.push(len as u8 & 0x7f);
}

/// The ES descriptor around an AudioSpecificConfig.
pub fn aac_cookie(asc: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(40 + asc.len());
    put_descr(&mut out, 0x03, 3 + 5 + 13 + 5 + asc.len() + 5 + 1);
    out.extend_from_slice(&[0, 0, 0]); // ES_ID, flags
    put_descr(&mut out, 0x04, 13 + 5 + asc.len());
    out.push(0x40); // object type: MPEG-4 audio
    out.push(0x15); // stream type: audio, reserved bit
    out.extend_from_slice(&[0; 3 + 4 + 4]); // buffer size, max and average bit rate
    put_descr(&mut out, 0x05, asc.len());
    out.extend_from_slice(asc);
    put_descr(&mut out, 0x06, 1);
    out.push(0x02);
    out
}

struct MacAudioDecoder {
    converter: AudioConverterRef,
    rate: u32,
    channels: u16,
    /// The time of the next frame out (from the first packet after a start or reset).
    next_pts: Option<i64>,
    frames_out: u64,
    chunks: VecDeque<AudioChunk>,
}

// SAFETY: the converter is used only through `&mut self` (one thread at a time); an
// AudioConverter has no thread affinity.
unsafe impl Send for MacAudioDecoder {}

/// What the input procedure hands to the converter: one packet, once.
struct Input {
    data: *const u8,
    len: u32,
    channels: u32,
    given: bool,
    desc: AudioStreamPacketDescription,
}

extern "C" fn input_proc(
    _converter: AudioConverterRef,
    packets: *mut u32,
    io_data: *mut AudioBufferList1,
    out_desc: *mut *mut AudioStreamPacketDescription,
    user: *mut c_void,
) -> OSStatus {
    if packets.is_null() || io_data.is_null() || user.is_null() {
        return NO_MORE_INPUT;
    }
    // SAFETY: `user` is the `Input` on `push`'s stack, alive for the whole FillComplexBuffer
    // call that calls us; `packets` and `io_data` are the converter's own valid pointers.
    unsafe {
        let input = &mut *(user as *mut Input);
        if input.given {
            *packets = 0;
            return NO_MORE_INPUT;
        }
        input.given = true;
        *packets = 1;
        let list = &mut *io_data;
        list.number_buffers = 1;
        list.buffers[0] = AudioBuffer { number_channels: input.channels, data_byte_size: input.len, data: input.data as *mut c_void };
        input.desc = AudioStreamPacketDescription { start_offset: 0, variable_frames_in_packet: 0, data_byte_size: input.len };
        if !out_desc.is_null() {
            *out_desc = &mut input.desc;
        }
    }
    0
}

/// A decoder for this stream.
pub fn decoder(config: &AudioConfig) -> Result<Box<dyn AudioDecoder>, MediaError> {
    if config.codec != AudioCodec::Aac {
        return Err(MediaError::Unsupported(format!("{:?} is not decoded on this system yet", config.codec)));
    }
    if config.extra.is_empty() || config.extra.len() > MAX_ASC {
        return Err(MediaError::Malformed("AAC without a usable AudioSpecificConfig".into()));
    }
    let from_asc = asc_rate_channels(&config.extra);
    let rate = if (8000..=192_000).contains(&config.sample_rate) { config.sample_rate } else { from_asc.map(|v| v.0).unwrap_or(0) };
    let channels = if (1..=8).contains(&config.channels) { config.channels } else { from_asc.map(|v| v.1).unwrap_or(0) };
    if rate == 0 || channels == 0 {
        return Err(MediaError::Malformed("AAC sample rate or channel count unknown".into()));
    }
    let source = AudioStreamBasicDescription {
        sample_rate: rate as f64,
        format_id: kAudioFormatMPEG4AAC,
        frames_per_packet: 1024,
        channels_per_frame: channels as u32,
        ..Default::default()
    };
    let bytes = 4 * channels as u32;
    let dest = AudioStreamBasicDescription {
        sample_rate: rate as f64,
        format_id: kAudioFormatLinearPCM,
        format_flags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked,
        bytes_per_packet: bytes,
        frames_per_packet: 1,
        bytes_per_frame: bytes,
        channels_per_frame: channels as u32,
        bits_per_channel: 32,
        reserved: 0,
    };
    let mut converter: AudioConverterRef = std::ptr::null_mut();
    // SAFETY: both descriptions live across the call; `converter` is a valid out pointer.
    let status = unsafe { AudioConverterNew(&source, &dest, &mut converter) };
    if status != 0 || converter.is_null() {
        return Err(MediaError::Unsupported(format!("AudioConverterNew ({status})")));
    }
    let decoder = MacAudioDecoder { converter, rate, channels, next_pts: None, frames_out: 0, chunks: VecDeque::new() };
    let cookie = aac_cookie(&config.extra);
    // SAFETY: the converter is live; the cookie lives across the call (the converter copies it).
    let status = unsafe {
        AudioConverterSetProperty(converter, kAudioConverterDecompressionMagicCookie, cookie.len() as u32, cookie.as_ptr() as *const c_void)
    };
    if status != 0 {
        return Err(MediaError::Malformed(format!("AudioSpecificConfig refused ({status})")));
    }
    Ok(Box::new(decoder))
}

impl AudioDecoder for MacAudioDecoder {
    fn push(&mut self, sample: &Sample) -> Result<(), MediaError> {
        if sample.data.is_empty() {
            return Ok(());
        }
        if sample.data.len() > MAX_PACKET {
            return Err(MediaError::Malformed("AAC packet too large".into()));
        }
        if self.next_pts.is_none() {
            self.next_pts = Some(sample.pts);
            self.frames_out = 0;
        }
        let mut input = Input { data: sample.data.as_ptr(), len: sample.data.len() as u32, channels: self.channels as u32, given: false, desc: Default::default() };
        let mut pcm = vec![0f32; OUT_FRAMES as usize * self.channels as usize];
        let mut list = AudioBufferList1 {
            number_buffers: 1,
            buffers: [AudioBuffer { number_channels: self.channels as u32, data_byte_size: (pcm.len() * 4) as u32, data: pcm.as_mut_ptr() as *mut c_void }],
        };
        let mut frames = OUT_FRAMES;
        // SAFETY: the converter is live; `input` (read through the procedure), `list` and the
        // `pcm` buffer it points at (exactly `frames` frames of room) all live across the call.
        let status = unsafe {
            AudioConverterFillComplexBuffer(self.converter, input_proc, &mut input as *mut Input as *mut c_void, &mut frames, &mut list, std::ptr::null_mut())
        };
        if status != 0 && status != NO_MORE_INPUT {
            return Err(MediaError::Decode(format!("AudioConverterFillComplexBuffer ({status})")));
        }
        let frames = frames.min(OUT_FRAMES) as usize;
        if frames > 0 {
            pcm.truncate(frames * self.channels as usize);
            let start = self.next_pts.unwrap_or(0);
            let offset = (self.frames_out as i128 * 1_000_000 / self.rate as i128) as i64;
            self.frames_out += frames as u64;
            self.chunks.push_back(AudioChunk { pts: start.saturating_add(offset), sample_rate: self.rate, channels: self.channels, samples: pcm });
        }
        Ok(())
    }

    fn pull(&mut self) -> Result<Option<AudioChunk>, MediaError> {
        Ok(self.chunks.pop_front())
    }

    fn finish(&mut self) -> Result<(), MediaError> {
        Ok(())
    }

    fn reset(&mut self) -> Result<(), MediaError> {
        // SAFETY: the converter is live until drop.
        unsafe { AudioConverterReset(self.converter) };
        self.chunks.clear();
        self.next_pts = None;
        self.frames_out = 0;
        Ok(())
    }
}

impl Drop for MacAudioDecoder {
    fn drop(&mut self) {
        // SAFETY: the converter is ours and live; nothing uses it after this.
        unsafe { AudioConverterDispose(self.converter) };
    }
}

/// True if a decoder for this codec can be made on this system.
pub fn supported(codec: AudioCodec) -> bool {
    codec == AudioCodec::Aac
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_wraps_the_config_in_an_es_descriptor() {
        let asc = [0x12, 0x10]; // AAC-LC, 44.1 kHz, stereo
        let c = aac_cookie(&asc);
        assert_eq!(c[0], 0x03);
        assert_eq!(c.len(), 5 + 3 + 5 + 13 + 5 + 2 + 5 + 1);
        let at = c.windows(2).position(|w| w == asc).unwrap();
        assert_eq!(c[at - 5], 0x05);
        assert_eq!(asc_rate_channels(&asc), Some((44100, 2)));
        assert_eq!(asc_rate_channels(&[0xff, 0xff]), None);
    }

    #[test]
    fn garbage_aac_gives_an_error_or_nothing_not_a_crash() {
        let config = AudioConfig { codec: AudioCodec::Aac, extra: vec![0x12, 0x10], sample_rate: 44100, channels: 2 };
        if let Ok(mut d) = decoder(&config) {
            let s = Sample { data: vec![0xde, 0xad, 0xbe, 0xef, 0x00], pts: 0, dts: 0, duration: 23_219, keyframe: true };
            let _ = d.push(&s);
            while let Ok(Some(_)) = d.pull() {}
        }
    }
}
