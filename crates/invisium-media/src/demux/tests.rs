//! MP4 demuxer tests on files built by hand here.

use super::open;
use crate::api::*;

fn bx(t: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let body: Vec<u8> = parts.concat();
    let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    v.extend_from_slice(t);
    v.extend(body);
    v
}

fn fbx(t: &[u8; 4], ver: u8, parts: &[&[u8]]) -> Vec<u8> {
    let head = [ver, 0, 0, 0];
    let mut p = vec![&head[..]];
    p.extend_from_slice(parts);
    bx(t, &p)
}

fn be32(v: u32) -> [u8; 4] {
    v.to_be_bytes()
}

fn be16(v: u16) -> [u8; 2] {
    v.to_be_bytes()
}

const AVCC: &[u8] = &[1, 0x64, 0, 0x1f, 0xff, 0xe1, 0, 2, 0x67, 0x64, 1, 0, 2, 0x68, 0xee];
const ASC: &[u8] = &[0x11, 0x90];

/// Video: three samples (keyframes first and third) at 40 ms; sound: two AAC packets at 48 kHz.
const VIDEO: [&[u8]; 3] = [&[1u8; 10], &[2u8; 5], &[3u8; 7]];
const AUDIO: [&[u8]; 2] = [&[4u8; 4], &[5u8; 4]];

struct Opts {
    moov_last: bool,
    big_mdat: bool,
    co64: bool,
    elst: Option<(u32, i32)>,
    lead: Option<u32>,
}

fn opts() -> Opts {
    Opts { moov_last: false, big_mdat: false, co64: false, elst: None, lead: None }
}

fn chunk_box(o: &Opts, off: u64) -> Vec<u8> {
    if o.co64 {
        fbx(b"co64", 0, &[&be32(1), &off.to_be_bytes()])
    } else {
        fbx(b"stco", 0, &[&be32(1), &be32(off as u32)])
    }
}

fn trak(o: &Opts, id: u32, video: bool, off: u64) -> Vec<u8> {
    let mut matrix = Vec::new();
    for v in [0x10000u32, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000] {
        matrix.extend_from_slice(&be32(v));
    }
    let (w, h) = if video { (64u32 << 16, 48u32 << 16) } else { (0, 0) };
    let tkhd = fbx(b"tkhd", 0, &[&[0; 8], &be32(id), &[0; 4], &be32(120), &[0; 16], &matrix, &be32(w), &be32(h)]);
    let ts = if video { 1000 } else { 48000 };
    let mdhd = fbx(b"mdhd", 0, &[&[0; 8], &be32(ts), &be32(if video { 120 } else { 2048 }), &[0; 4]]);
    let hdlr = fbx(b"hdlr", 0, &[&[0; 4], if video { b"vide" } else { b"soun" }, &[0; 12], b"x\0"]);
    let entry = if video {
        let avcc = bx(b"avcC", &[AVCC]);
        bx(b"avc1", &[&[0; 6], &be16(1), &[0; 16], &be16(64), &be16(48), &[0; 50], &avcc])
    } else {
        let dsi = [&[5u8, ASC.len() as u8][..], ASC].concat();
        let dcd = [&[4u8, (13 + dsi.len()) as u8, 0x40, 0x15][..], &[0; 11], &dsi].concat();
        let es = [&[3u8, (3 + dcd.len() + 3) as u8, 0, 1, 0][..], &dcd, &[6, 1, 2]].concat();
        let esds = fbx(b"esds", 0, &[&es]);
        bx(b"mp4a", &[&[0; 6], &be16(1), &[0; 8], &be16(2), &be16(16), &[0; 4], &be32(48000 << 16), &esds])
    };
    let stsd = fbx(b"stsd", 0, &[&be32(1), &entry]);
    let (count, delta) = if video { (3u32, 40u32) } else { (2, 1024) };
    let stts = fbx(b"stts", 0, &[&be32(1), &be32(count), &be32(delta)]);
    let stsc = fbx(b"stsc", 0, &[&be32(1), &be32(1), &be32(count), &be32(1)]);
    let sizes: Vec<u8> = if video { VIDEO.iter() } else { AUDIO.iter() }.flat_map(|s| be32(s.len() as u32)).collect();
    let stsz = fbx(b"stsz", 0, &[&be32(0), &be32(count), &sizes]);
    let co = chunk_box(o, off);
    let mut stbl_parts: Vec<Vec<u8>> = vec![stsd, stts, stsc, stsz, co];
    if video {
        stbl_parts.push(fbx(b"stss", 0, &[&be32(2), &be32(1), &be32(3)]));
    }
    let refs: Vec<&[u8]> = stbl_parts.iter().map(|v| v.as_slice()).collect();
    let stbl = bx(b"stbl", &refs);
    let minf = bx(b"minf", &[&stbl]);
    let mdia = bx(b"mdia", &[&mdhd, &hdlr, &minf]);
    let mut parts = vec![tkhd];
    if video && (o.elst.is_some() || o.lead.is_some()) {
        let mut entries = Vec::new();
        let mut n = 0u32;
        if let Some(l) = o.lead {
            entries.extend_from_slice(&[be32(l), be32(u32::MAX), be32(0x10000)].concat());
            n += 1;
        }
        let (d, mt) = o.elst.unwrap_or((120, 0));
        entries.extend_from_slice(&[be32(d), (mt as u32).to_be_bytes(), be32(0x10000)].concat());
        n += 1;
        let elst = fbx(b"elst", 0, &[&be32(n), &entries]);
        parts.push(bx(b"edts", &[&elst]));
    }
    parts.push(mdia);
    let refs: Vec<&[u8]> = parts.iter().map(|v| v.as_slice()).collect();
    bx(b"trak", &refs)
}

fn moov(o: &Opts, video_off: u64) -> Vec<u8> {
    let vlen: u64 = VIDEO.iter().map(|s| s.len() as u64).sum();
    let mvhd = fbx(b"mvhd", 0, &[&[0; 8], &be32(1000), &be32(120), &[0; 80]]);
    bx(b"moov", &[&mvhd, &trak(o, 1, true, video_off), &trak(o, 2, false, video_off + vlen)])
}

fn mdat(o: &Opts) -> Vec<u8> {
    let body: Vec<u8> = VIDEO.iter().chain(AUDIO.iter()).flat_map(|s| s.iter().copied()).collect();
    if o.big_mdat {
        let mut v = be32(1).to_vec();
        v.extend_from_slice(b"mdat");
        v.extend_from_slice(&((body.len() + 16) as u64).to_be_bytes());
        v.extend(body);
        v
    } else {
        bx(b"mdat", &[&body])
    }
}

fn file(o: &Opts) -> Vec<u8> {
    let ftyp = bx(b"ftyp", &[b"isom", &be32(0), b"isomavc1"]);
    let mhead = if o.big_mdat { 16 } else { 8 };
    let mlen = mdat(o).len() as u64;
    let probe = moov(o, 0).len() as u64;
    if o.moov_last {
        let m = moov(o, ftyp.len() as u64 + mhead);
        [ftyp, mdat(o), m].concat()
    } else {
        let m = moov(o, ftyp.len() as u64 + probe + mhead);
        let _ = mlen;
        [ftyp, m, mdat(o)].concat()
    }
}

/// Bytes in memory; positions at or past `avail` are `Pending` until released.
struct Mem {
    d: Vec<u8>,
    avail: usize,
    reads: usize,
    /// Bytes in this range are `Pending` too.
    hole: (usize, usize),
}

impl Mem {
    fn new(d: Vec<u8>) -> Self {
        let avail = d.len();
        Mem { d, avail, reads: 0, hole: (0, 0) }
    }
}

impl ByteSource for Mem {
    fn len(&self) -> Option<u64> {
        Some(self.d.len() as u64)
    }
    fn read_at(&mut self, pos: u64, buf: &mut [u8]) -> Read {
        self.reads += 1;
        if pos >= self.d.len() as u64 {
            return Read::End;
        }
        if pos >= self.avail as u64 {
            return Read::Pending;
        }
        let p = pos as usize;
        if p >= self.hole.0 && p < self.hole.1 {
            return Read::Pending;
        }
        let stop = if p < self.hole.0 { self.hole.0.min(self.avail) } else { self.avail };
        let n = buf.len().min(stop - p);
        buf[..n].copy_from_slice(&self.d[p..p + n]);
        Read::Bytes(n)
    }
}

fn ready(src: &mut Mem) -> Box<dyn Demuxer> {
    match open(src) {
        Ok(Opened::Ready(d)) => d,
        Ok(Opened::Pending) => panic!("pending"),
        Err(e) => panic!("{e}"),
    }
}

fn sample(d: &mut dyn Demuxer, src: &mut Mem, track: u32) -> Sample {
    match d.next(src, track) {
        Ok(Next::Sample(s)) => s,
        other => panic!("expected a sample, got {other:?}"),
    }
}

fn check_plain(o: &Opts) {
    let mut src = Mem::new(file(o));
    let mut d = ready(&mut src);
    assert_eq!(d.tracks().len(), 2);
    assert_eq!(d.duration(), Some(120_000));
    match &d.tracks()[0].kind {
        TrackKind::Video(v) => {
            assert_eq!(v.codec, VideoCodec::H264);
            assert_eq!(v.extra, AVCC);
            assert_eq!((v.coded_width, v.coded_height, v.display_width, v.display_height), (64, 48, 64, 48));
        }
        k => panic!("{k:?}"),
    }
    match &d.tracks()[1].kind {
        TrackKind::Audio(a) => {
            assert_eq!(a.codec, AudioCodec::Aac);
            assert_eq!(a.extra, ASC);
            assert_eq!((a.sample_rate, a.channels), (48000, 2));
        }
        k => panic!("{k:?}"),
    }
    for (i, want) in VIDEO.iter().enumerate() {
        let s = sample(&mut *d, &mut src, 1);
        assert_eq!(&s.data[..], *want);
        assert_eq!(s.pts, 40_000 * i as i64);
        assert_eq!(s.duration, 40_000);
        assert_eq!(s.keyframe, i != 1);
    }
    assert_eq!(d.next(&mut src, 1), Ok(Next::End));
    for (i, want) in AUDIO.iter().enumerate() {
        let s = sample(&mut *d, &mut src, 2);
        assert_eq!(&s.data[..], *want);
        assert_eq!(s.pts, 21_333 * i as i64);
    }
    assert_eq!(d.next(&mut src, 2), Ok(Next::End));
}

#[test]
fn plain_file_with_moov_first() {
    check_plain(&opts());
}

#[test]
fn plain_file_with_moov_last() {
    check_plain(&Opts { moov_last: true, ..opts() });
}

#[test]
fn sixty_four_bit_sizes_and_offsets() {
    check_plain(&Opts { big_mdat: true, co64: true, ..opts() });
    check_plain(&Opts { big_mdat: true, co64: true, moov_last: true, ..opts() });
}

#[test]
fn pending_anywhere_resumes() {
    let f = file(&Opts { moov_last: true, ..opts() });
    let full = f.len();
    for cut in 0..full {
        let mut src = Mem::new(f.clone());
        src.avail = cut;
        let mut d = loop {
            match open(&mut src) {
                Ok(Opened::Ready(d)) => break d,
                Ok(Opened::Pending) => src.avail = full,
                Err(e) => panic!("cut {cut}: {e}"),
            }
        };
        src.avail = cut;
        let mut got = 0;
        for _ in 0..10 {
            match d.next(&mut src, 1).unwrap() {
                Next::Sample(s) => {
                    assert_eq!(&s.data[..], VIDEO[got]);
                    got += 1;
                }
                Next::Pending => src.avail = full,
                Next::End => break,
            }
        }
        assert_eq!(got, 3, "cut {cut}");
    }
}

/// Open and read everything; must not panic or loop for ever.
fn drain(bytes: Vec<u8>) {
    let mut src = Mem::new(bytes);
    if let Ok(Opened::Ready(mut d)) = open(&mut src) {
        let ids: Vec<u32> = d.tracks().iter().map(|t| t.id).collect();
        let _ = d.duration();
        for id in ids {
            for _ in 0..20 {
                match d.next(&mut src, id) {
                    Ok(Next::Sample(_)) => {}
                    _ => break,
                }
            }
        }
        let _ = d.seek(&mut src, 50_000);
        let _ = d.seek(&mut src, i64::MAX);
        let _ = d.seek(&mut src, i64::MIN);
    }
}

#[test]
fn truncation_at_every_byte() {
    for o in [opts(), Opts { moov_last: true, ..opts() }] {
        let f = file(&o);
        for cut in 0..f.len() {
            drain(f[..cut].to_vec());
        }
    }
}

#[test]
fn every_field_lying() {
    let f = file(&Opts { moov_last: true, ..opts() });
    for i in 0..f.len() - 3 {
        for v in [0u32, 1, 7, 9, 0x7fff_ffff, 0xffff_ffff, f.len() as u32 + 1] {
            let mut g = f.clone();
            g[i..i + 4].copy_from_slice(&v.to_be_bytes());
            drain(g);
        }
    }
}

#[test]
fn not_mp4_is_unsupported() {
    let mut src = Mem::new(b"\x00\x00\x00\x10RIFFxxxxxxxx".to_vec());
    assert!(matches!(open(&mut src), Err(MediaError::Unsupported(_))));
    let mut src = Mem::new(Vec::new());
    assert!(open(&mut src).is_err());
}

#[test]
fn millions_of_samples_claimed_by_a_tiny_file() {
    // One track: a constant sample size, 50 million samples in one chunk, in a few bytes.
    let n = 50_000_000u32;
    let tkhd = fbx(b"tkhd", 0, &[&[0; 8], &be32(1), &[0; 4], &be32(0), &[0; 52], &be32(0), &be32(0)]);
    let mdhd = fbx(b"mdhd", 0, &[&[0; 8], &be32(48000), &be32(0), &[0; 4]]);
    let hdlr = fbx(b"hdlr", 0, &[&[0; 4], b"soun", &[0; 12]]);
    let dsi = [&[5u8, 2][..], ASC].concat();
    let dcd = [&[4u8, 15, 0x40, 0x15][..], &[0; 11], &dsi].concat();
    let es = [&[3u8, (3 + dcd.len()) as u8, 0, 1, 0][..], &dcd].concat();
    let esds = fbx(b"esds", 0, &[&es]);
    let mp4a = bx(b"mp4a", &[&[0; 6], &be16(1), &[0; 8], &be16(2), &be16(16), &[0; 4], &be32(48000 << 16), &esds]);
    let stsd = fbx(b"stsd", 0, &[&be32(1), &mp4a]);
    let stts = fbx(b"stts", 0, &[&be32(1), &be32(n), &be32(1024)]);
    let stsc = fbx(b"stsc", 0, &[&be32(1), &be32(1), &be32(n), &be32(1)]);
    let stsz = fbx(b"stsz", 0, &[&be32(1), &be32(n)]);
    // Variable sizes claimed but absent, too: a second track must clamp to the bytes.
    let stco = fbx(b"stco", 0, &[&be32(1), &be32(0)]);
    let stbl = bx(b"stbl", &[&stsd, &stts, &stsc, &stsz, &stco]);
    let mdia = bx(b"mdia", &[&mdhd, &hdlr, &bx(b"minf", &[&stbl])]);
    let moov = bx(b"moov", &[&bx(b"trak", &[&tkhd, &mdia])]);
    let ftyp = bx(b"ftyp", &[b"isom", &be32(0)]);
    let f = [ftyp, moov].concat();
    assert!(f.len() < 400);
    let mut src = Mem::new(f.clone());
    let mut d = ready(&mut src);
    // Reads the file's own first bytes as sample 0, then runs out of file: an error, no hang.
    let mut samples = 0;
    while let Ok(Next::Sample(_)) = d.next(&mut src, 1) {
        samples += 1;
        assert!(samples <= f.len());
    }
    // Seeking far in is arithmetic, not a walk.
    assert!(d.seek(&mut src, 1_000_000_000_000).unwrap().is_some());
    // The same with variable sizes claimed but not present: clamped to what is there.
    let stsz2 = fbx(b"stsz", 0, &[&be32(0), &be32(n)]);
    let g = [&f[..], &stsz2[..]].concat();
    drain(g);
}

#[test]
fn seek_lands_on_the_keyframe_before() {
    let mut src = Mem::new(file(&opts()));
    let mut d = ready(&mut src);
    assert_eq!(d.seek(&mut src, 50_000), Ok(Some(0)));
    assert_eq!(sample(&mut *d, &mut src, 1).pts, 0);
    assert_eq!(d.seek(&mut src, 90_000), Ok(Some(80_000)));
    let s = sample(&mut *d, &mut src, 1);
    assert_eq!((s.pts, s.keyframe), (80_000, true));
    // Sound follows to the landed time (its last packet starts before it).
    assert_eq!(sample(&mut *d, &mut src, 2).pts, 21_333);
    assert_eq!(d.seek(&mut src, -5), Ok(Some(0)));
}

#[test]
fn edit_list_start_offset_and_lead_in() {
    let mut src = Mem::new(file(&Opts { elst: Some((80, 40)), ..opts() }));
    let mut d = ready(&mut src);
    assert_eq!(sample(&mut *d, &mut src, 1).pts, -40_000);
    assert_eq!(sample(&mut *d, &mut src, 1).pts, 0);
    let mut src = Mem::new(file(&Opts { lead: Some(500), ..opts() }));
    let mut d = ready(&mut src);
    let s = sample(&mut *d, &mut src, 1);
    assert_eq!((s.pts, s.dts), (500_000, 500_000));
}

/// A fragmented file: a video track with empty tables, `trex` defaults, then two fragments
/// of three 40 ms samples each (a keyframe first), each `moof` followed by its `mdat`.
fn frag_file() -> Vec<u8> {
    let mut matrix = Vec::new();
    for v in [0x10000u32, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000] {
        matrix.extend_from_slice(&be32(v));
    }
    let tkhd = fbx(b"tkhd", 0, &[&[0; 8], &be32(1), &[0; 4], &be32(0), &[0; 16], &matrix, &be32(64 << 16), &be32(48 << 16)]);
    let mdhd = fbx(b"mdhd", 0, &[&[0; 8], &be32(1000), &be32(0), &[0; 4]]);
    let hdlr = fbx(b"hdlr", 0, &[&[0; 4], b"vide", &[0; 12], b"\0"]);
    let avc1 = bx(b"avc1", &[&[0; 6], &be16(1), &[0; 16], &be16(64), &be16(48), &[0; 50], &bx(b"avcC", &[AVCC])]);
    let empty = |t: &[u8; 4]| fbx(t, 0, &[&be32(0)]);
    let stbl = bx(
        b"stbl",
        &[&fbx(b"stsd", 0, &[&be32(1), &avc1]), &empty(b"stts"), &empty(b"stsc"), &fbx(b"stsz", 0, &[&be32(0), &be32(0)]), &empty(b"stco")],
    );
    let mdia = bx(b"mdia", &[&mdhd, &hdlr, &bx(b"minf", &[&stbl])]);
    let trex = fbx(b"trex", 0, &[&be32(1), &be32(1), &be32(40), &be32(0), &be32(0x1_0000)]);
    let mvhd = fbx(b"mvhd", 0, &[&[0; 8], &be32(1000), &be32(0), &[0; 80]]);
    let mehd = fbx(b"mehd", 0, &[&be32(240)]);
    let moov = bx(b"moov", &[&mvhd, &bx(b"trak", &[&tkhd, &mdia]), &bx(b"mvex", &[&mehd, &trex])]);
    let mut f = [bx(b"ftyp", &[b"iso6", &be32(0)]), moov].concat();
    for frag in 0..2u32 {
        let sizes = [3u32, 4, 5];
        let build = |data_off: u32| {
            let tfhd = fbx(b"tfhd", 0, &[&be32(1)]);
            // tfhd flags: default-base-is-moof.
            let mut tfhd = tfhd;
            tfhd[10] = 0x02;
            let tfdt = fbx(b"tfdt", 1, &[&(frag as u64 * 120).to_be_bytes()]);
            let mut trun = fbx(b"trun", 0, &[&be32(3), &be32(data_off), &be32(0)]);
            trun[11] = 0x05;
            trun[10] = 0x02;
            for s in sizes {
                trun.extend_from_slice(&be32(s));
            }
            let l = trun.len() as u32;
            trun[..4].copy_from_slice(&be32(l));
            let traf = bx(b"traf", &[&tfhd, &tfdt, &trun]);
            bx(b"moof", &[&fbx(b"mfhd", 0, &[&be32(frag + 1)]), &traf])
        };
        let probe = build(0).len() as u32;
        let moof = build(probe + 8);
        let body: Vec<u8> = sizes.iter().enumerate().flat_map(|(i, s)| vec![(frag * 3 + i as u32) as u8 + 10; *s as usize]).collect();
        f.extend(moof);
        f.extend(bx(b"mdat", &[&body]));
    }
    f
}

#[test]
fn fragmented_file_reads_in_order() {
    let mut src = Mem::new(frag_file());
    let mut d = ready(&mut src);
    assert_eq!(d.duration(), Some(240_000));
    for i in 0..6 {
        let s = sample(&mut *d, &mut src, 1);
        assert_eq!(s.pts, 40_000 * i as i64, "sample {i}");
        assert_eq!(s.keyframe, i % 3 == 0, "sample {i}");
        assert_eq!(s.data, vec![i as u8 + 10; 3 + i % 3]);
    }
    assert_eq!(d.next(&mut src, 1), Ok(Next::End));
}

#[test]
fn fragmented_seek_lands_on_the_fragment_keyframe() {
    let mut src = Mem::new(frag_file());
    let mut d = ready(&mut src);
    assert_eq!(d.seek(&mut src, 130_000), Ok(Some(120_000)));
    assert_eq!(sample(&mut *d, &mut src, 1).pts, 120_000);
    assert_eq!(d.seek(&mut src, 90_000), Ok(Some(0)));
    assert_eq!(sample(&mut *d, &mut src, 1).pts, 0);
    // Bytes held back: the seek asks again, then lands.
    let full = src.d.len();
    src.avail = full - 40; // inside the second moof
    assert_eq!(d.seek(&mut src, 130_000), Ok(None));
    src.avail = full;
    assert_eq!(d.seek(&mut src, 130_000), Ok(Some(120_000)));
}

#[test]
fn fragmented_pending_truncated_and_lying() {
    let f = frag_file();
    for cut in 0..f.len() {
        drain(f[..cut].to_vec());
        let mut src = Mem::new(f.clone());
        src.avail = cut;
        let mut got = 0;
        let mut d = None;
        for _ in 0..1000 {
            if d.is_none() {
                match open(&mut src).unwrap() {
                    Opened::Ready(x) => d = Some(x),
                    Opened::Pending => src.avail = (src.avail + 7).min(f.len()),
                }
                continue;
            }
            match d.as_mut().unwrap().next(&mut src, 1).unwrap() {
                Next::Sample(_) => got += 1,
                Next::Pending => src.avail = (src.avail + 7).min(f.len()),
                Next::End => break,
            }
        }
        assert_eq!(got, 6, "cut {cut}");
    }
    for i in 0..f.len() - 3 {
        for v in [0u32, 1, 9, 0x7fff_ffff, 0xffff_ffff] {
            let mut g = f.clone();
            g[i..i + 4].copy_from_slice(&v.to_be_bytes());
            drain(g);
        }
    }
}

#[test]
fn hevc_entry_hands_out_hvcc() {
    let f = file(&opts());
    let mut g = f.clone();
    for i in 0..g.len() - 4 {
        if &g[i..i + 4] == b"avc1" {
            g[i..i + 4].copy_from_slice(b"hev1");
        } else if &g[i..i + 4] == b"avcC" {
            g[i..i + 4].copy_from_slice(b"hvcC");
        }
    }
    let mut src = Mem::new(g);
    let d = ready(&mut src);
    match &d.tracks()[0].kind {
        TrackKind::Video(v) => assert_eq!((v.codec, &v.extra[..]), (VideoCodec::Hevc, AVCC)),
        k => panic!("{k:?}"),
    }
}

#[test]
fn opus_entry_becomes_opus_head() {
    let f = file(&opts());
    // Swap the AAC entry for an Opus one of the same layout.
    let at = f.windows(4).position(|w| w == b"mp4a").unwrap() - 4;
    let old_len = u32::from_be_bytes([f[at], f[at + 1], f[at + 2], f[at + 3]]) as usize;
    let dops = bx(b"dOps", &[&[0, 2], &be16(312), &be32(48000), &be16(0), &[0]]);
    let opus = bx(b"Opus", &[&[0; 6], &be16(1), &[0; 8], &be16(2), &be16(16), &[0; 4], &be32(48000 << 16), &dops]);
    let mut g = [&f[..at], &opus[..], &f[at + old_len..]].concat();
    // Fix the sizes of the boxes around it (stsd, stbl, minf, mdia, trak, moov).
    let delta = opus.len() as i64 - old_len as i64;
    for name in [b"stsd", b"stbl", b"minf", b"mdia", b"trak", b"moov"] {
        let p = g.windows(4).rposition(|w| w == name).unwrap() - 4;
        let s = u32::from_be_bytes([g[p], g[p + 1], g[p + 2], g[p + 3]]) as i64 + delta;
        if p < at {
            g[p..p + 4].copy_from_slice(&(s as u32).to_be_bytes());
        }
    }
    let mut src = Mem::new(g);
    let d = ready(&mut src);
    let a = d.tracks().iter().find_map(|t| match &t.kind {
        TrackKind::Audio(a) => Some(a.clone()),
        _ => None,
    });
    let a = a.expect("audio track");
    assert_eq!((a.codec, a.channels, a.sample_rate), (AudioCodec::Opus, 2, 48000));
    let mut want = b"OpusHead".to_vec();
    want.extend_from_slice(&[1, 2]);
    want.extend_from_slice(&312u16.to_le_bytes());
    want.extend_from_slice(&48000u32.to_le_bytes());
    want.extend_from_slice(&[0, 0, 0]);
    assert_eq!(a.extra, want);
}

#[test]
fn fragmented_seek_uses_sidx() {
    let f = frag_file();
    let m1 = f.windows(4).position(|w| w == b"moof").unwrap() - 4;
    let m2 = f.windows(4).rposition(|w| w == b"moof").unwrap() - 4;
    let refs = [(m2 - m1) as u32, (f.len() - m2) as u32];
    let mut body = vec![];
    for r in refs {
        body.extend_from_slice(&[be32(r), be32(120), be32(0x9000_0000)].concat());
    }
    let sidx = fbx(b"sidx", 0, &[&be32(1), &be32(1000), &be32(0), &be32(0), &[0, 0], &be16(2), &body]);
    // The sidx sits between moov and the first moof: moof offsets in trun are moof-relative,
    // so nothing else moves.
    let g = [&f[..m1], &sidx[..], &f[m1..]].concat();
    let m1g = m1 + sidx.len();
    let mut src = Mem::new(g);
    let mut d = ready(&mut src);
    // The first fragment cannot be read: the seek must jump over it by the index.
    src.hole = (m1g, m1g + (m2 - m1));
    assert_eq!(d.seek(&mut src, 130_000), Ok(Some(120_000)));
    let s = sample(&mut *d, &mut src, 1);
    assert_eq!((s.pts, s.keyframe), (120_000, true));
    // A lying index costs nothing worse than an error.
    let g = [&f[..m1], &sidx[..], &f[m1..]].concat();
    for i in m1..m1 + sidx.len() - 3 {
        for v in [0u32, 1, 0x7fff_ffff, 0xffff_ffff] {
            let mut h = g.clone();
            h[i..i + 4].copy_from_slice(&v.to_be_bytes());
            drain(h);
        }
    }
    // And without the index the same seek waits for those bytes.
    let mut src = Mem::new(f.clone());
    let mut d = ready(&mut src);
    src.hole = (m1, m2);
    assert_eq!(d.seek(&mut src, 130_000), Ok(None));
}
