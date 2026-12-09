//! Decoding streams made in the test with the system's own encoders.

use windows::Win32::Media::MediaFoundation::*;

use super::mft::{self, Mft, Pulled};
use super::nal;
use crate::api::{AudioCodec, AudioConfig, Sample, VideoCodec, VideoConfig};

const W: u32 = 128;
const H: u32 = 96;
const FRAMES: usize = 10;
/// Microseconds a frame (25 per second).
const STEP: i64 = 40_000;

/// A flat NV12 picture: Y, then interleaved U V.
fn flat_nv12(w: u32, h: u32, y: u8, u: u8, v: u8) -> Vec<u8> {
    let mut d = vec![y; (w * h) as usize];
    for _ in 0..(w * h / 4) {
        d.push(u);
        d.push(v);
    }
    d
}

/// Encodes FRAMES flat pictures with the system's H.264 encoder; None (with the reason
/// printed) when the machine has none that takes NV12.
fn encode_h264(y: u8, u: u8, v: u8) -> Option<(Vec<u8>, Vec<Sample>)> {
    encode_h264_sized(W, H, y, u, v)
}

fn encode_h264_sized(w: u32, h: u32, y: u8, u: u8, v: u8) -> Option<(Vec<u8>, Vec<Sample>)> {
    let list = mft::enumerate(
        MFT_CATEGORY_VIDEO_ENCODER,
        MFT_ENUM_FLAG(MFT_ENUM_FLAG_SYNCMFT.0 | MFT_ENUM_FLAG_SORTANDFILTER.0),
        Some((MFMediaType_Video, MFVideoFormat_NV12)),
        Some((MFMediaType_Video, MFVideoFormat_H264)),
    );
    let Some(act) = list.first() else {
        eprintln!("SKIP: no synchronous H.264 encoder on this machine");
        return None;
    };
    // SAFETY (test): setting up the encoder with types built here.
    let mut enc = unsafe {
        let t: IMFTransform = act.ActivateObject().ok()?;
        let out = mft::new_type(MFMediaType_Video, MFVideoFormat_H264).ok()?;
        out.SetUINT64(&MF_MT_FRAME_SIZE, (u64::from(w) << 32) | u64::from(h)).ok()?;
        out.SetUINT64(&MF_MT_FRAME_RATE, (25u64 << 32) | 1).ok()?;
        out.SetUINT32(&MF_MT_AVG_BITRATE, 500_000).ok()?;
        out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32).ok()?;
        out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1).ok()?;
        if let Err(e) = t.SetOutputType(0, &out, 0) {
            eprintln!("SKIP: encoder refused its output type: {e}");
            return None;
        }
        let inp = mft::new_type(MFMediaType_Video, MFVideoFormat_NV12).ok()?;
        inp.SetUINT64(&MF_MT_FRAME_SIZE, (u64::from(w) << 32) | u64::from(h)).ok()?;
        inp.SetUINT64(&MF_MT_FRAME_RATE, (25u64 << 32) | 1).ok()?;
        inp.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32).ok()?;
        inp.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1).ok()?;
        if let Err(e) = t.SetInputType(0, &inp, 0) {
            eprintln!("SKIP: encoder refused NV12 input: {e}");
            return None;
        }
        let mut m = Mft::new(t);
        m.refresh_output_info().ok()?;
        m
    };
    enc.message(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).ok()?;
    enc.message(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).ok()?;
    let pic = flat_nv12(w, h, y, u, v);
    let mut stream: Vec<(Vec<u8>, i64, bool)> = Vec::new();
    let collect = |enc: &mut Mft, stream: &mut Vec<(Vec<u8>, i64, bool)>| {
        while let Ok(Pulled::Sample(s)) = enc.pull() {
            // SAFETY (test): attribute reads on an output sample.
            let (t, key) = unsafe { (s.GetSampleTime().unwrap_or(0), s.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0) };
            stream.push((mft::sample_bytes(&s, 1 << 24).unwrap(), mft::from_hns(t), key));
        }
    };
    for i in 0..FRAMES {
        while !enc.push(&pic, i as i64 * STEP, STEP, false).unwrap() {
            collect(&mut enc, &mut stream);
        }
        collect(&mut enc, &mut stream);
    }
    enc.message(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0).ok()?;
    enc.message(MFT_MESSAGE_COMMAND_DRAIN, 0).ok()?;
    collect(&mut enc, &mut stream);
    // Annex B to MP4 form: parameter sets into an avcC record, the rest length-prefixed.
    let (mut sps, mut pps) = (None, None);
    let mut samples = Vec::new();
    for (data, pts, key) in &stream {
        let mut body = Vec::new();
        let mut idr = *key;
        for u in nal::split_annex_b(data) {
            match u.first().map(|b| b & 0x1f) {
                Some(7) => sps = Some(u.to_vec()),
                Some(8) => pps = Some(u.to_vec()),
                Some(t) => {
                    idr |= t == 5;
                    body.extend_from_slice(&(u.len() as u32).to_be_bytes());
                    body.extend_from_slice(u);
                }
                None => {}
            }
        }
        if !body.is_empty() {
            samples.push(Sample { data: body, pts: *pts, dts: *pts, duration: STEP, keyframe: idr });
        }
    }
    let (sps, pps) = (sps?, pps?);
    let mut avcc = vec![1, sps[1], sps[2], sps[3], 0xff, 0xe1];
    avcc.extend_from_slice(&(sps.len() as u16).to_be_bytes());
    avcc.extend_from_slice(&sps);
    avcc.push(1);
    avcc.extend_from_slice(&(pps.len() as u16).to_be_bytes());
    avcc.extend_from_slice(&pps);
    Some((avcc, samples))
}

fn config(extra: Vec<u8>) -> VideoConfig {
    config_sized(extra, W, H)
}

fn config_sized(extra: Vec<u8>, w: u32, h: u32) -> VideoConfig {
    VideoConfig { codec: VideoCodec::H264, extra, coded_width: w, coded_height: h, display_width: w, display_height: h, rotation: 0 }
}

fn decode_all(hardware: bool) {
    decode_sized(hardware, W, H);
}

fn decode_sized(hardware: bool, w: u32, h: u32) {
    let Some((avcc, samples)) = encode_h264_sized(w, h, 81, 90, 240) else { return };
    assert!(samples.len() >= FRAMES - 2, "encoder gave {} samples", samples.len());
    assert!(samples[0].keyframe);
    let mut dec = match super::video::decoder(&config_sized(avcc, w, h), hardware) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("SKIP: no H.264 decoder: {e}");
            return;
        }
    };
    eprintln!("H.264 decoder (hardware asked: {hardware}) hardware(): {}", dec.hardware());
    let mut frames = Vec::new();
    for s in &samples {
        dec.push(s).unwrap();
        while let Some(f) = dec.pull().unwrap() {
            frames.push(f);
        }
    }
    dec.finish().unwrap();
    while let Some(f) = dec.pull().unwrap() {
        frames.push(f);
    }
    assert_eq!(frames.len(), samples.len(), "one picture per sample");
    for (i, f) in frames.iter().enumerate() {
        assert_eq!((f.width, f.height), (w, h));
        assert_eq!(f.planes.len(), 2);
        assert_eq!(f.planes[0].data.len(), (w * h) as usize);
        if i > 0 {
            assert!(f.pts > frames[i - 1].pts, "times in order");
        }
        let mid = |p: &[u8], at: usize| p[at] as i32;
        let y = mid(&f.planes[0].data, (h as usize / 2) * w as usize + w as usize / 2);
        let uv_at = (h as usize / 4) * w as usize + w as usize / 2;
        let (u, v) = (mid(&f.planes[1].data, uv_at), mid(&f.planes[1].data, uv_at + 1));
        assert!((y - 81).abs() <= 6 && (u - 90).abs() <= 6 && (v - 240).abs() <= 6, "flat colour came back as {y} {u} {v}");
    }
    assert_eq!(frames[0].pts, 0);
}

#[test]
fn h264_software_decodes_what_the_system_encoder_made() {
    decode_all(false);
}

#[test]
fn h264_hardware_first_decodes_what_the_system_encoder_made() {
    decode_all(true);
}

#[test]
fn h264_garbage_gives_an_error_or_nothing_never_a_crash() {
    let Ok(mut dec) = super::video::decoder(&config(Vec::new()), false) else {
        eprintln!("SKIP: no H.264 decoder");
        return;
    };
    let junk: Vec<u8> = (0..4000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
    let mut s = Sample { data: junk.clone(), pts: 0, dts: 0, duration: STEP, keyframe: true };
    let _ = dec.push(&s);
    // Length-prefixed garbage that parses as NAL units.
    s.data = vec![0, 0, 0, 8, 0x65, 0xff, 0x13, 0x77, 1, 2, 3, 4];
    for _ in 0..5 {
        let _ = dec.push(&s);
        let _ = dec.pull();
    }
    let _ = dec.finish();
    for _ in 0..10 {
        if !matches!(dec.pull(), Ok(Some(_))) {
            break;
        }
    }
    assert!(super::video::decoder(&config(vec![1, 2, 3]), false).is_err(), "a broken avcC is refused");
}

#[test]
fn backend_answers_by_enumerating() {
    let Some(b) = super::backend() else {
        eprintln!("SKIP: Media Foundation did not start");
        return;
    };
    eprintln!("H.264 {} HEVC {} AAC {}", b.supports_video(VideoCodec::H264), b.supports_video(VideoCodec::Hevc), b.supports_audio(AudioCodec::Aac));
    eprintln!("decoder transforms present: VP9 {} AV1 {}", super::video::supported(VideoCodec::Vp9), super::video::supported(VideoCodec::Av1));
    assert!(!b.supports_video(VideoCodec::Vp9) && !b.supports_video(VideoCodec::Av1), "not wired yet, so not claimed");
}

const RATE: u32 = 48_000;

/// One second of a quiet 440 Hz tone (16-bit stereo) through the system's AAC encoder: the
/// AudioSpecificConfig and the raw access units. None (reason printed) without an encoder.
/// Nothing is played.
fn encode_aac() -> Option<(Vec<u8>, Vec<Sample>)> {
    let list = mft::enumerate(
        MFT_CATEGORY_AUDIO_ENCODER,
        MFT_ENUM_FLAG(MFT_ENUM_FLAG_SYNCMFT.0 | MFT_ENUM_FLAG_SORTANDFILTER.0),
        Some((MFMediaType_Audio, MFAudioFormat_PCM)),
        Some((MFMediaType_Audio, MFAudioFormat_AAC)),
    );
    let Some(act) = list.first() else {
        eprintln!("SKIP: no AAC encoder on this machine");
        return None;
    };
    // SAFETY (test): setting up the encoder with types built here; the user-data blob is
    // read into a local buffer whose size is passed along.
    let (mut enc, asc) = unsafe {
        let t: IMFTransform = act.ActivateObject().ok()?;
        let out = mft::new_type(MFMediaType_Audio, MFAudioFormat_AAC).ok()?;
        out.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).ok()?;
        out.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE).ok()?;
        out.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2).ok()?;
        out.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 16_000).ok()?;
        out.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0).ok()?;
        if let Err(e) = t.SetOutputType(0, &out, 0) {
            eprintln!("SKIP: AAC encoder refused its output type: {e}");
            return None;
        }
        let inp = mft::new_type(MFMediaType_Audio, MFAudioFormat_PCM).ok()?;
        inp.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).ok()?;
        inp.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE).ok()?;
        inp.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2).ok()?;
        inp.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4).ok()?;
        inp.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, RATE * 4).ok()?;
        if let Err(e) = t.SetInputType(0, &inp, 0) {
            eprintln!("SKIP: AAC encoder refused PCM input: {e}");
            return None;
        }
        let cur = t.GetOutputCurrentType(0).ok()?;
        let mut blob = [0u8; 64];
        let mut n = 0u32;
        cur.GetBlob(&MF_MT_USER_DATA, &mut blob, Some(&mut n)).ok()?;
        let asc = blob.get(12..n as usize)?.to_vec();
        let mut m = Mft::new(t);
        m.refresh_output_info().ok()?;
        (m, asc)
    };
    enc.message(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).ok()?;
    enc.message(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).ok()?;
    let mut units: Vec<(Vec<u8>, i64)> = Vec::new();
    let collect = |enc: &mut Mft, units: &mut Vec<(Vec<u8>, i64)>| {
        while let Ok(Pulled::Sample(s)) = enc.pull() {
            // SAFETY (test): plain read on an output sample.
            let t = unsafe { s.GetSampleTime().unwrap_or(0) };
            units.push((mft::sample_bytes(&s, 1 << 20).unwrap(), mft::from_hns(t)));
        }
    };
    // Ten 100 ms blocks.
    for block in 0..10u32 {
        let mut pcm = Vec::new();
        for i in 0..RATE / 10 {
            let n = (block * RATE / 10 + i) as f32;
            let v = ((n * 440.0 * std::f32::consts::TAU / RATE as f32).sin() * 8000.0) as i16;
            pcm.extend_from_slice(&v.to_le_bytes());
            pcm.extend_from_slice(&v.to_le_bytes());
        }
        let pts = i64::from(block) * 100_000;
        while !enc.push(&pcm, pts, 100_000, true).unwrap() {
            collect(&mut enc, &mut units);
        }
        collect(&mut enc, &mut units);
    }
    enc.message(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0).ok()?;
    enc.message(MFT_MESSAGE_COMMAND_DRAIN, 0).ok()?;
    collect(&mut enc, &mut units);
    let samples = units.into_iter().map(|(data, pts)| Sample { data, pts, dts: pts, duration: 1024 * 1_000_000 / i64::from(RATE), keyframe: true }).collect();
    Some((asc, samples))
}

fn aac_config(extra: Vec<u8>) -> AudioConfig {
    AudioConfig { codec: AudioCodec::Aac, extra, sample_rate: RATE, channels: 2 }
}

#[test]
fn aac_decodes_what_the_system_encoder_made() {
    let Some((asc, samples)) = encode_aac() else { return };
    assert!(samples.len() >= 40, "about 47 access units a second, got {}", samples.len());
    let mut dec = match super::audio::decoder(&aac_config(asc)) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("SKIP: no AAC decoder: {e}");
            return;
        }
    };
    let mut chunks = Vec::new();
    for s in &samples {
        dec.push(s).unwrap();
        while let Some(c) = dec.pull().unwrap() {
            chunks.push(c);
        }
    }
    dec.finish().unwrap();
    while let Some(c) = dec.pull().unwrap() {
        chunks.push(c);
    }
    let frames: usize = chunks.iter().map(|c| c.samples.len() / 2).sum();
    assert!(frames >= RATE as usize * 9 / 10 && frames <= RATE as usize * 12 / 10, "about a second of sound, got {frames} frames");
    for (i, c) in chunks.iter().enumerate() {
        assert_eq!((c.sample_rate, c.channels), (RATE, 2));
        if i > 0 {
            assert!(c.pts >= chunks[i - 1].pts, "times in order");
        }
    }
    // The tone is there: loudness near the encoded level (8000 / 32768, root mean square
    // of a sine about 0.17), measured in the middle where the codec's start-up delay is gone.
    let all: Vec<f32> = chunks.iter().flat_map(|c| c.samples.iter().copied()).collect();
    let mid = &all[all.len() / 4..all.len() * 3 / 4];
    let rms = (mid.iter().map(|v| v * v).sum::<f32>() / mid.len() as f32).sqrt();
    assert!((0.12..0.23).contains(&rms), "tone level {rms}");
}

#[test]
fn aac_garbage_gives_an_error_or_nothing_never_a_crash() {
    let Ok(mut dec) = super::audio::decoder(&aac_config(vec![0x11, 0x90])) else {
        eprintln!("SKIP: no AAC decoder");
        return;
    };
    for k in 0..20u32 {
        let junk: Vec<u8> = (0..300u32).map(|i| ((i + k).wrapping_mul(2654435761) >> 11) as u8).collect();
        let _ = dec.push(&Sample { data: junk, pts: i64::from(k) * 21_333, dts: 0, duration: 21_333, keyframe: true });
        let _ = dec.pull();
    }
    let _ = dec.finish();
    for _ in 0..50 {
        if !matches!(dec.pull(), Ok(Some(_))) {
            break;
        }
    }
    assert!(super::audio::decoder(&aac_config(Vec::new())).is_err(), "no AudioSpecificConfig is refused");
}

#[test]
fn h264_reset_forgets_what_was_in_flight_and_decodes_again_from_a_keyframe() {
    let Some((avcc, samples)) = encode_h264(150, 60, 60) else { return };
    let Ok(mut dec) = super::video::decoder(&config(avcc), true) else {
        eprintln!("SKIP: no H.264 decoder");
        return;
    };
    for s in &samples[..samples.len() / 2] {
        dec.push(s).unwrap();
    }
    dec.reset().unwrap();
    assert!(dec.pull().unwrap().is_none(), "nothing from before the reset");
    // A non-keyframe first is skipped; then the whole stream again from its keyframe.
    dec.push(&samples[1]).unwrap();
    let mut frames = Vec::new();
    for s in &samples {
        dec.push(s).unwrap();
        while let Some(f) = dec.pull().unwrap() {
            frames.push(f);
        }
    }
    dec.finish().unwrap();
    while let Some(f) = dec.pull().unwrap() {
        frames.push(f);
    }
    assert_eq!(frames.len(), samples.len());
    assert_eq!(frames[0].pts, 0);
    // The finished decoder starts again after a reset.
    dec.reset().unwrap();
    dec.push(&samples[0]).unwrap();
    dec.finish().unwrap();
    let mut again = 0;
    while dec.pull().unwrap().is_some() {
        again += 1;
    }
    assert_eq!(again, 1);
}

#[test]
fn h264_odd_visible_size_is_cropped_from_the_coded_picture() {
    // 120 x 90 is coded as 128 x 96 with a crop: the frame must be the visible size.
    decode_sized(false, 120, 90);
    decode_sized(true, 120, 90);
}

#[test]
fn nv12_cut_checks_every_bound() {
    use super::video::{cut_nv12, OutFormat};
    let f = OutFormat { width: 8, height: 4, crop: (2, 0, 5, 3), stride: None, matrix: crate::api::ColorMatrix::Bt601, full_range: false };
    let mut src: Vec<u8> = (0..8 * 4).map(|i| i as u8).collect();
    src.extend((0..8 * 2).map(|i| 100 + i as u8));
    let planes = cut_nv12(&src, 8, &f).unwrap();
    assert_eq!(planes[0].data, vec![2, 3, 4, 5, 6, 10, 11, 12, 13, 14, 18, 19, 20, 21, 22]);
    assert_eq!((planes[1].stride, planes[1].data.len()), (6, 12));
    assert_eq!(&planes[1].data[..6], &[102, 103, 104, 105, 106, 107]);
    for n in 0..src.len() {
        assert!(cut_nv12(&src[..n], 8, &f).is_err(), "short buffer of {n} bytes refused");
    }
    assert!(cut_nv12(&src, 4, &f).is_err(), "pitch below the width refused");
}
