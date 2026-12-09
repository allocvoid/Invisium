//! The operating system's audio decoders: Media Foundation decoder transforms used directly.
//! AAC: raw access units in, with the AudioSpecificConfig as the type's user data; float PCM out.

use std::collections::VecDeque;

use windows::Win32::Media::MediaFoundation::*;

use super::mft::{self, err, Mft, Pulled};
use crate::api::{AudioChunk, AudioCodec, AudioConfig, AudioDecoder, MediaError, Sample};

/// Biggest decoded chunk we copy out (a few seconds of 8-channel float sound).
const MAX_CHUNK_BYTES: usize = 8 << 20;

fn subtype(codec: AudioCodec) -> Option<windows::core::GUID> {
    match codec {
        AudioCodec::Aac => Some(MFAudioFormat_AAC),
        AudioCodec::Mp3 => Some(MFAudioFormat_MP3),
        AudioCodec::Opus => Some(MFAudioFormat_Opus),
        AudioCodec::Flac => Some(MFAudioFormat_FLAC),
        AudioCodec::Vorbis => None,
    }
}

fn candidates(codec: AudioCodec) -> Vec<IMFActivate> {
    let Some(sub) = subtype(codec) else { return Vec::new() };
    mft::enumerate(
        MFT_CATEGORY_AUDIO_DECODER,
        MFT_ENUM_FLAG(MFT_ENUM_FLAG_SYNCMFT.0 | MFT_ENUM_FLAG_LOCALMFT.0 | MFT_ENUM_FLAG_SORTANDFILTER.0),
        Some((MFMediaType_Audio, sub)),
        None,
    )
}

/// Only what this version drives (AAC) and the machine has.
pub fn supported(codec: AudioCodec) -> bool {
    codec == AudioCodec::Aac && !candidates(codec).is_empty()
}

/// A decoder for this stream.
pub fn decoder(config: &AudioConfig) -> Result<Box<dyn AudioDecoder>, MediaError> {
    if config.codec != AudioCodec::Aac {
        return Err(MediaError::Unsupported(format!("{:?} decoding is not built yet", config.codec)));
    }
    if !mft::ensure_started() {
        return Err(MediaError::Device("Media Foundation did not start".into()));
    }
    if config.extra.len() < 2 || config.extra.len() > 64 {
        return Err(MediaError::Malformed("AAC without a usable AudioSpecificConfig".into()));
    }
    if config.sample_rate == 0 || config.sample_rate > 384_000 || config.channels == 0 || config.channels > 8 {
        return Err(MediaError::Unsupported("AAC sample rate or channel count".into()));
    }
    let mut last = MediaError::Unsupported("no AAC decoder on this machine".into());
    for act in candidates(config.codec) {
        match Dec::open(&act, config) {
            Ok(d) => return Ok(Box::new(d)),
            Err(e) => last = e,
        }
    }
    Err(last)
}

struct Dec {
    mft: Mft,
    rate: u32,
    channels: u16,
    /// Output is 32-bit float (else 16-bit integer, converted).
    float: bool,
    waiting: VecDeque<(Vec<u8>, i64, i64)>,
    ready: VecDeque<AudioChunk>,
    draining: bool,
    drained: bool,
}

// SAFETY: see `Mft`.
unsafe impl Send for Dec {}

impl Dec {
    fn open(act: &IMFActivate, config: &AudioConfig) -> Result<Dec, MediaError> {
        // SAFETY: activating an enumerated transform and setting types built here.
        let t: IMFTransform = unsafe { act.ActivateObject() }.map_err(|e| err(MediaError::Unsupported, "activate decoder", e))?;
        let inp = mft::new_type(MFMediaType_Audio, MFAudioFormat_AAC)?;
        // The part of HEAACWAVEINFO after WAVEFORMATEX: payload type 0 (raw), profile 0xFE
        // (unknown), then the AudioSpecificConfig.
        let mut user = vec![0u8, 0, 0xfe, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        user.extend_from_slice(&config.extra);
        // SAFETY: attribute writes on a fresh type, then setting it on the live transform.
        unsafe {
            let set = |r: windows::core::Result<()>| r.map_err(|e| err(MediaError::Device, "AAC type", e));
            set(inp.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, config.sample_rate))?;
            set(inp.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, u32::from(config.channels)))?;
            set(inp.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0))?;
            set(inp.SetBlob(&MF_MT_USER_DATA, &user))?;
            t.SetInputType(0, &inp, 0).map_err(|e| err(MediaError::Unsupported, "AAC input type", e))?;
        }
        let mut d = Dec { mft: Mft::new(t), rate: config.sample_rate, channels: config.channels, float: true, waiting: VecDeque::new(), ready: VecDeque::new(), draining: false, drained: false };
        d.set_output_type()?;
        d.mft.message(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
        d.mft.message(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        Ok(d)
    }

    /// Float output if offered, else 16-bit PCM.
    fn set_output_type(&mut self) -> Result<(), MediaError> {
        let mut pcm = None;
        for i in 0..64 {
            // SAFETY: enumerating the transform's offered types and reading their attributes.
            let Ok(ty) = (unsafe { self.mft.t.GetOutputAvailableType(0, i) }) else { break };
            let (sub, bits) = unsafe { (ty.GetGUID(&MF_MT_SUBTYPE).unwrap_or_default(), ty.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE).unwrap_or(0)) };
            if sub == MFAudioFormat_Float && bits == 32 {
                return self.use_type(&ty, true);
            }
            if sub == MFAudioFormat_PCM && bits == 16 && pcm.is_none() {
                pcm = Some(ty);
            }
        }
        match pcm {
            Some(ty) => self.use_type(&ty, false),
            None => Err(MediaError::Unsupported("AAC decoder offers no float or 16-bit output".into())),
        }
    }

    fn use_type(&mut self, ty: &IMFMediaType, float: bool) -> Result<(), MediaError> {
        // SAFETY: setting a type the transform offered and reading its attributes.
        unsafe {
            self.mft.t.SetOutputType(0, ty, 0).map_err(|e| err(MediaError::Decode, "output type", e))?;
            let rate = ty.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).unwrap_or(self.rate);
            let ch = ty.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).unwrap_or(u32::from(self.channels));
            if rate == 0 || rate > 384_000 || ch == 0 || ch > 8 {
                return Err(MediaError::Decode("decoder output format".into()));
            }
            self.rate = rate;
            self.channels = ch as u16;
        }
        self.float = float;
        self.mft.refresh_output_info()
    }

    fn feed_waiting(&mut self) -> Result<(), MediaError> {
        while let Some((data, pts, dur)) = self.waiting.pop_front() {
            if !self.mft.push(&data, pts, dur, true)? {
                self.waiting.push_front((data, pts, dur));
                return Ok(());
            }
        }
        Ok(())
    }

    fn drain_some(&mut self) -> Result<(), MediaError> {
        for _ in 0..64 {
            match self.mft.pull()? {
                Pulled::Sample(s) => {
                    // SAFETY: plain read on the output sample.
                    let pts = mft::from_hns(unsafe { s.GetSampleTime() }.unwrap_or(0));
                    let bytes = mft::sample_bytes(&s, MAX_CHUNK_BYTES)?;
                    let samples: Vec<f32> = if self.float {
                        bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect()
                    } else {
                        bytes.chunks_exact(2).map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32768.0).collect()
                    };
                    let whole = samples.len() - samples.len() % usize::from(self.channels);
                    if whole > 0 {
                        let mut samples = samples;
                        samples.truncate(whole);
                        self.ready.push_back(AudioChunk { pts, sample_rate: self.rate, channels: self.channels, samples });
                    }
                }
                Pulled::StreamChange => self.set_output_type()?,
                Pulled::NeedMoreInput => {
                    if self.waiting.is_empty() {
                        if self.draining {
                            self.drained = true;
                        }
                        return Ok(());
                    }
                    self.feed_waiting()?;
                }
            }
            if !self.ready.is_empty() && !self.draining && self.waiting.is_empty() {
                return Ok(());
            }
        }
        Ok(())
    }
}

impl AudioDecoder for Dec {
    fn push(&mut self, sample: &Sample) -> Result<(), MediaError> {
        mft::ensure_started();
        if self.draining {
            return Err(MediaError::Decode("push after finish".into()));
        }
        if self.waiting.len() >= 32 {
            return Err(MediaError::Decode("decoder is not taking input".into()));
        }
        self.waiting.push_back((sample.data.clone(), sample.pts, sample.duration));
        self.feed_waiting()?;
        if !self.waiting.is_empty() {
            self.drain_some()?;
        }
        Ok(())
    }

    fn pull(&mut self) -> Result<Option<AudioChunk>, MediaError> {
        mft::ensure_started();
        if self.ready.is_empty() && !self.drained {
            self.drain_some()?;
        }
        Ok(self.ready.pop_front())
    }

    fn finish(&mut self) -> Result<(), MediaError> {
        mft::ensure_started();
        for _ in 0..64 {
            if self.waiting.is_empty() {
                break;
            }
            self.drain_some()?;
        }
        self.waiting.clear();
        self.mft.message(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)?;
        self.mft.message(MFT_MESSAGE_COMMAND_DRAIN, 0)?;
        self.draining = true;
        Ok(())
    }

    fn reset(&mut self) -> Result<(), MediaError> {
        mft::ensure_started();
        self.mft.message(MFT_MESSAGE_COMMAND_FLUSH, 0)?;
        self.waiting.clear();
        self.ready.clear();
        if self.draining {
            self.mft.message(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        }
        self.draining = false;
        self.drained = false;
        Ok(())
    }
}
