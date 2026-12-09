//! Sample entries (`stsd`): which codec a track carries and its configuration record.

use super::boxes::{children, mal, R};
use crate::api::*;

/// The first sample entry of a track, if it is a codec we read.
pub(crate) fn sample_entry(stsd: &[u8], video: bool, tk_w: u32, tk_h: u32, rotation: u16) -> Result<Option<TrackKind>, MediaError> {
    let mut r = R::new(stsd);
    r.full()?;
    let _count = r.u32()?;
    let entry = match children(r.rest()).next() {
        Some(e) => e?,
        None => return Ok(None),
    };
    let (kind, body) = entry;
    if video {
        video_entry(&kind, body, tk_w, tk_h, rotation)
    } else {
        audio_entry(&kind, body)
    }
}

fn video_entry(kind: &[u8; 4], body: &[u8], tk_w: u32, tk_h: u32, rotation: u16) -> Result<Option<TrackKind>, MediaError> {
    let (codec, cfg_box): (VideoCodec, &[u8; 4]) = match kind {
        b"avc1" | b"avc3" => (VideoCodec::H264, b"avcC"),
        b"hvc1" | b"hev1" => (VideoCodec::Hevc, b"hvcC"),
        b"vp09" => (VideoCodec::Vp9, b"vpcC"),
        b"av01" => (VideoCodec::Av1, b"av1C"),
        _ => return Ok(None),
    };
    let mut r = R::new(body);
    r.skip(6 + 2 + 16)?;
    let w = r.u16()? as u32;
    let h = r.u16()? as u32;
    r.skip(50)?;
    let mut extra = Vec::new();
    let mut pasp = None;
    for c in children(r.rest()) {
        let (k, b) = c?;
        if &k == cfg_box {
            extra = b.to_vec();
        } else if &k == b"pasp" && b.len() >= 8 {
            let hs = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
            let vs = u32::from_be_bytes([b[4], b[5], b[6], b[7]]);
            if hs > 0 && vs > 0 {
                pasp = Some((hs, vs));
            }
        }
    }
    if extra.is_empty() && matches!(kind, b"avc1" | b"hvc1") {
        return Err(mal("video entry without its configuration record"));
    }
    // On-screen size: the track header's when it is sane, else the pixel aspect ratio applied.
    let (dw, dh) = if tk_w > 0 && tk_h > 0 && tk_w <= 16384 && tk_h <= 16384 {
        (tk_w, tk_h)
    } else if let Some((hs, vs)) = pasp {
        (((w as u64 * hs as u64) / vs as u64).min(u32::MAX as u64) as u32, h)
    } else {
        (w, h)
    };
    Ok(Some(TrackKind::Video(VideoConfig {
        codec,
        extra,
        coded_width: w,
        coded_height: h,
        display_width: dw,
        display_height: dh,
        rotation,
    })))
}

fn audio_entry(kind: &[u8; 4], body: &[u8]) -> Result<Option<TrackKind>, MediaError> {
    let mut r = R::new(body);
    r.skip(6 + 2)?;
    let version = r.u16()?;
    r.skip(6)?;
    let mut channels = r.u16()?;
    r.skip(2 + 4)?;
    let mut sample_rate = r.u32()? >> 16;
    match version {
        0 => {}
        1 => r.skip(16)?,
        2 => {
            r.skip(4)?;
            let rate = f64::from_bits(r.u64()?);
            channels = r.u32()?.min(u16::MAX as u32) as u16;
            r.skip(20)?;
            if rate.is_finite() && rate > 0.0 && rate < 1e7 {
                sample_rate = rate as u32;
            }
        }
        _ => return Ok(None),
    }
    let rest = r.rest();
    let (codec, extra) = match kind {
        b"mp4a" => {
            let mut esds = None;
            for c in children(rest) {
                let (k, b) = c?;
                if &k == b"esds" {
                    esds = Some(b);
                }
            }
            let esds = esds.ok_or_else(|| mal("mp4a without esds"))?;
            match parse_esds(esds)? {
                (0x40 | 0x66 | 0x67 | 0x68, cfg) => {
                    if let Some((rate, ch)) = aac_config(&cfg) {
                        if sample_rate == 0 {
                            sample_rate = rate;
                        }
                        if channels == 0 {
                            channels = ch;
                        }
                    }
                    (AudioCodec::Aac, cfg)
                }
                (0x69 | 0x6b, _) => (AudioCodec::Mp3, Vec::new()),
                _ => return Ok(None),
            }
        }
        b"Opus" => {
            let mut dops = None;
            for c in children(rest) {
                let (k, b) = c?;
                if &k == b"dOps" {
                    dops = Some(b);
                }
            }
            let d = dops.ok_or_else(|| mal("Opus without dOps"))?;
            let head = opus_head(d)?;
            channels = head[9] as u16;
            sample_rate = 48_000;
            (AudioCodec::Opus, head)
        }
        b"fLaC" => (AudioCodec::Flac, Vec::new()),
        _ => return Ok(None),
    };
    Ok(Some(TrackKind::Audio(AudioConfig { codec, extra, sample_rate, channels })))
}

/// The MPEG-4 descriptor length: up to four bytes, seven bits each.
fn desc_len(r: &mut R) -> Result<usize, MediaError> {
    let mut n = 0usize;
    for _ in 0..4 {
        let b = r.u8()?;
        n = n << 7 | (b & 0x7f) as usize;
        if b & 0x80 == 0 {
            break;
        }
    }
    Ok(n)
}

/// (object type, decoder specific info) from an `esds` payload.
fn parse_esds(esds: &[u8]) -> Result<(u8, Vec<u8>), MediaError> {
    let mut r = R::new(esds);
    r.full()?;
    if r.u8()? != 3 {
        return Err(mal("esds without ES descriptor"));
    }
    let n = desc_len(&mut r)?;
    let mut r = R::new(r.bytes(n.min(r.left()))?);
    r.skip(2)?;
    let flags = r.u8()?;
    if flags & 0x80 != 0 {
        r.skip(2)?;
    }
    if flags & 0x40 != 0 {
        let l = r.u8()? as usize;
        r.skip(l)?;
    }
    if flags & 0x20 != 0 {
        r.skip(2)?;
    }
    if r.u8()? != 4 {
        return Err(mal("esds without decoder config"));
    }
    let n = desc_len(&mut r)?;
    let mut r = R::new(r.bytes(n.min(r.left()))?);
    let object = r.u8()?;
    r.skip(12)?;
    let mut cfg = Vec::new();
    if r.left() > 0 && r.u8()? == 5 {
        let n = desc_len(&mut r)?;
        cfg = r.bytes(n.min(r.left()))?.to_vec();
    }
    Ok((object, cfg))
}

/// Sample rate and channels from an AudioSpecificConfig.
fn aac_config(c: &[u8]) -> Option<(u32, u16)> {
    const RATES: [u32; 13] = [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350];
    if c.len() < 2 {
        return None;
    }
    let idx = ((c[0] & 7) << 1 | c[1] >> 7) as usize;
    let ch = (c[1] >> 3) & 15;
    Some((*RATES.get(idx)?, ch as u16))
}

/// `dOps` (big-endian, no magic) turned into an OpusHead (little-endian, with magic).
fn opus_head(d: &[u8]) -> Result<Vec<u8>, MediaError> {
    let mut r = R::new(d);
    let _version = r.u8()?;
    let channels = r.u8()?;
    let pre_skip = r.u16()?;
    let rate = r.u32()?;
    let gain = r.u16()?;
    let family = r.u8()?;
    let mut h = b"OpusHead".to_vec();
    h.push(1);
    h.push(channels);
    h.extend_from_slice(&pre_skip.to_le_bytes());
    h.extend_from_slice(&rate.to_le_bytes());
    h.extend_from_slice(&gain.to_le_bytes());
    h.push(family);
    if family != 0 {
        // Stream count, coupled count, then one mapping byte per channel.
        h.extend_from_slice(r.bytes(2 + channels as usize)?);
    }
    Ok(h)
}
