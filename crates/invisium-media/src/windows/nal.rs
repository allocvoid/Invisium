//! MP4's length-prefixed NAL units to the start-code form the system decoders take, with the
//! parameter sets from the configuration record (`avcC` / `hvcC`) in front of keyframes.
//! The record and the samples are untrusted: every length is checked against what is there.

use crate::api::MediaError;

const START: [u8; 4] = [0, 0, 0, 1];
/// At most this many bytes of parameter sets (real records are a few hundred bytes).
const MAX_PARAMS: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Params {
    /// Bytes of the length in front of each NAL unit: 1, 2 or 4.
    pub length_size: usize,
    /// The parameter sets, already with start codes.
    pub prefix: Vec<u8>,
}

fn bad(m: &str) -> MediaError {
    MediaError::Malformed(m.into())
}

/// Reads one u16-length-prefixed unit at `*p` and appends it with a start code.
fn take_unit(rec: &[u8], p: &mut usize, out: &mut Vec<u8>) -> Result<(), MediaError> {
    let len = rec.get(*p..*p + 2).map(|b| u16::from_be_bytes([b[0], b[1]]) as usize).ok_or_else(|| bad("configuration record cut short"))?;
    *p += 2;
    let unit = rec.get(*p..*p + len).ok_or_else(|| bad("parameter set longer than the record"))?;
    *p += len;
    if out.len() + 4 + len > MAX_PARAMS {
        return Err(bad("parameter sets too large"));
    }
    if !unit.is_empty() {
        out.extend_from_slice(&START);
        out.extend_from_slice(unit);
    }
    Ok(())
}

/// Parses an `avcC` record (empty: parameter sets come in band, lengths are 4 bytes).
pub fn avcc(rec: &[u8]) -> Result<Params, MediaError> {
    if rec.is_empty() {
        return Ok(Params { length_size: 4, prefix: Vec::new() });
    }
    if rec.len() < 6 || rec[0] != 1 {
        return Err(bad("avcC record"));
    }
    let length_size = usize::from(rec[4] & 3) + 1;
    if length_size == 3 {
        return Err(bad("avcC length size 3"));
    }
    let mut prefix = Vec::new();
    let mut p = 6;
    for _ in 0..(rec[5] & 0x1f) {
        take_unit(rec, &mut p, &mut prefix)?;
    }
    let pps = *rec.get(p).ok_or_else(|| bad("avcC without picture parameter sets"))?;
    p += 1;
    for _ in 0..pps {
        take_unit(rec, &mut p, &mut prefix)?;
    }
    Ok(Params { length_size, prefix })
}

/// Parses an `hvcC` record (empty: in band, 4-byte lengths).
pub fn hvcc(rec: &[u8]) -> Result<Params, MediaError> {
    if rec.is_empty() {
        return Ok(Params { length_size: 4, prefix: Vec::new() });
    }
    if rec.len() < 23 {
        return Err(bad("hvcC record"));
    }
    let length_size = usize::from(rec[21] & 3) + 1;
    if length_size == 3 {
        return Err(bad("hvcC length size 3"));
    }
    let mut prefix = Vec::new();
    let mut p = 23;
    for _ in 0..rec[22] {
        let n = rec.get(p + 1..p + 3).map(|b| u16::from_be_bytes([b[0], b[1]])).ok_or_else(|| bad("hvcC array cut short"))?;
        p += 3;
        for _ in 0..n {
            take_unit(rec, &mut p, &mut prefix)?;
        }
    }
    Ok(Params { length_size, prefix })
}

/// One sample's length-prefixed NAL units as start-code units; with `with_params` the
/// parameter sets go first. A length running past the sample is an error, not a cut.
pub fn to_annex_b(data: &[u8], params: &Params, with_params: bool) -> Result<Vec<u8>, MediaError> {
    let n = params.length_size;
    let mut out = Vec::with_capacity(data.len() + 16 + if with_params { params.prefix.len() } else { 0 });
    if with_params {
        out.extend_from_slice(&params.prefix);
    }
    let mut p = 0;
    while p < data.len() {
        let head = data.get(p..p + n).ok_or_else(|| bad("NAL length cut short"))?;
        let len = head.iter().fold(0usize, |a, b| (a << 8) | usize::from(*b));
        p += n;
        let unit = data.get(p..p.checked_add(len).ok_or_else(|| bad("NAL length"))?).ok_or_else(|| bad("NAL unit longer than the sample"))?;
        p += len;
        if !unit.is_empty() {
            out.extend_from_slice(&START);
            out.extend_from_slice(unit);
        }
    }
    Ok(out)
}

#[cfg(test)]
/// Splits start-code data into its NAL units (used by tests to build MP4-style samples).
pub fn split_annex_b(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut units = Vec::new();
    for (k, &s) in starts.iter().enumerate() {
        let mut e = starts.get(k + 1).map(|n| n - 3).unwrap_or(data.len());
        while e > s && data[e - 1] == 0 {
            e -= 1;
        }
        units.push(&data[s..e]);
    }
    units
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec() -> Vec<u8> {
        vec![1, 0x42, 0, 30, 0xff, 0xe1, 0, 3, 0x67, 1, 2, 1, 0, 2, 0x68, 9]
    }

    #[test]
    fn avcc_record_gives_start_coded_parameter_sets() {
        let p = avcc(&rec()).unwrap();
        assert_eq!(p.length_size, 4);
        assert_eq!(p.prefix, vec![0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 9]);
    }

    #[test]
    fn every_cut_of_the_record_is_an_error_or_a_shorter_list_never_a_panic() {
        let r = rec();
        for n in 0..r.len() {
            let _ = avcc(&r[..n]);
            let _ = hvcc(&r[..n]);
        }
        assert!(avcc(&r[..10]).is_err());
    }

    #[test]
    fn samples_convert_and_lying_lengths_are_refused() {
        let p = avcc(&rec()).unwrap();
        let s = [0, 0, 0, 2, 0x65, 7, 0, 0, 0, 1, 0x41];
        let out = to_annex_b(&s, &p, false).unwrap();
        assert_eq!(out, vec![0, 0, 0, 1, 0x65, 7, 0, 0, 0, 1, 0x41]);
        assert_eq!(to_annex_b(&s, &p, true).unwrap().len(), p.prefix.len() + out.len());
        assert!(to_annex_b(&[0xff, 0xff, 0xff, 0xff, 1], &p, false).is_err());
        assert!(to_annex_b(&[0, 0, 1], &p, false).is_err());
    }

    #[test]
    fn annex_b_splits_into_units() {
        let d = [0, 0, 0, 1, 0x67, 5, 0, 0, 1, 0x68, 0, 0, 0, 1, 0x65, 1, 2];
        assert_eq!(split_annex_b(&d), vec![&[0x67, 5][..], &[0x68][..], &[0x65, 1, 2][..]]);
    }
}
