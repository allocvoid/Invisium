//! A WOFF2 file must prove from its own header and table directory that it decodes to a small
//! result before the decoder crate runs (it sizes a buffer by the directory's sum).

use super::{woff2_precheck, FontSystem, MAX_WEB_DECODED, MAX_WOFF2_TABLES};

const GEIST: &[u8] = include_bytes!("../../invis-chrome/assets/fonts/geist-latin-var.woff2");

/// A UIntBase128 number as WOFF2 writes it.
fn base128(mut v: u32) -> Vec<u8> {
    let mut out = vec![(v & 0x7f) as u8];
    v >>= 7;
    while v != 0 {
        out.insert(0, 0x80 | (v & 0x7f) as u8);
        v >>= 7;
    }
    out
}

/// A WOFF2 header for `flavor`, `tables` (directory bytes) and a compressed block of `stream`
/// bytes, followed by those bytes.
fn woff2(flavor: &[u8; 4], num_tables: u16, total_sfnt: u32, directory: &[u8], stream: &[u8]) -> Vec<u8> {
    let mut f = b"wOF2".to_vec();
    f.extend_from_slice(flavor);
    let len = 48 + directory.len() + stream.len();
    f.extend_from_slice(&(len as u32).to_be_bytes());
    f.extend_from_slice(&num_tables.to_be_bytes());
    f.extend_from_slice(&[0, 0]);
    f.extend_from_slice(&total_sfnt.to_be_bytes());
    f.extend_from_slice(&(stream.len() as u32).to_be_bytes());
    f.extend_from_slice(&[0, 1, 0, 0]); // version
    f.extend_from_slice(&[0u8; 20]); // no metadata, no private block
    assert_eq!(f.len(), 48);
    f.extend_from_slice(directory);
    f.extend_from_slice(stream);
    f
}

/// One untransformed `cmap` table (known-tag index 0) of `len` bytes.
fn cmap_entry(len: u32) -> Vec<u8> {
    let mut e = vec![0u8];
    e.extend(base128(len));
    e
}

#[test]
fn a_real_woff2_passes_the_check_and_still_loads() {
    let plan = woff2_precheck(GEIST).expect("bundled WOFF2 passes");
    assert!(plan.stream.start > 48 && plan.stream.end <= GEIST.len());
    assert!(plan.decoded > 0 && plan.decoded <= MAX_WEB_DECODED as u64);
    let mut fs = FontSystem::new();
    assert!(fs.add_web_font(1, "geist", (100, 900), false, &[], GEIST));
    assert!(fs.has_web_family(1, "geist"));
    let mono: &[u8] = include_bytes!("../../invis-chrome/assets/fonts/geist-mono-latin-var.woff2");
    assert!(woff2_precheck(mono).is_some());
    assert!(fs.add_web_font(1, "mono", (100, 900), false, &[], mono));
}

#[test]
fn a_table_claiming_four_gigabytes_is_rejected_before_decoding() {
    let f = woff2(&[0, 1, 0, 0], 1, 1024, &cmap_entry(0xFFFF_FFFF), &[0u8; 16]);
    assert_eq!(woff2_precheck(&f), None);
    let mut fs = FontSystem::new();
    assert!(!fs.add_web_font(1, "x", (400, 400), false, &[], &f));
    assert_eq!(fs.web_font_bytes(), 0);
    // the same through a transformLength (a transformed glyf table, known-tag index 10)
    let mut dir = vec![10u8];
    dir.extend(base128(100));
    dir.extend(base128(0xFFFF_FFFF));
    assert_eq!(woff2_precheck(&woff2(&[0, 1, 0, 0], 1, 1024, &dir, &[0u8; 16])), None);
}

#[test]
fn many_tables_that_sum_past_the_limit_are_rejected() {
    // each table is under the limit, their sum is not
    let n = 5u16;
    let each = (MAX_WEB_DECODED / 4) as u32;
    let dir: Vec<u8> = (0..n).flat_map(|_| cmap_entry(each)).collect();
    assert_eq!(woff2_precheck(&woff2(&[0, 1, 0, 0], n, 1024, &dir, &[0u8; 16])), None);
    // four of them are exactly at the limit and pass the directory check
    let dir: Vec<u8> = (0..4).flat_map(|_| cmap_entry(each)).collect();
    let plan = woff2_precheck(&woff2(&[0, 1, 0, 0], 4, 1024, &dir, &[0u8; 16])).unwrap();
    assert_eq!(plan.decoded, MAX_WEB_DECODED as u64);
    // too many tables, or none
    let dir: Vec<u8> = (0..=MAX_WOFF2_TABLES).flat_map(|_| cmap_entry(4)).collect();
    assert_eq!(woff2_precheck(&woff2(&[0, 1, 0, 0], MAX_WOFF2_TABLES + 1, 1024, &dir, &[0u8; 16])), None);
    assert_eq!(woff2_precheck(&woff2(&[0, 1, 0, 0], 0, 1024, &[], &[0u8; 16])), None);
}

#[test]
fn header_fields_are_bounded() {
    let good = woff2(&[0, 1, 0, 0], 1, 1024, &cmap_entry(64), &[0u8; 16]);
    let plan = woff2_precheck(&good).unwrap();
    assert_eq!(plan.stream, 50..66);
    assert_eq!(plan.decoded, 64);
    // totalSfntSize over the limit
    assert_eq!(woff2_precheck(&woff2(&[0, 1, 0, 0], 1, MAX_WEB_DECODED as u32 + 1, &cmap_entry(64), &[0u8; 16])), None);
    // totalCompressedSize past the end of the file, or zero
    let mut long = good.clone();
    long[20..24].copy_from_slice(&17u32.to_be_bytes());
    assert_eq!(woff2_precheck(&long), None);
    long[20..24].copy_from_slice(&u32::MAX.to_be_bytes());
    assert_eq!(woff2_precheck(&long), None);
    long[20..24].copy_from_slice(&0u32.to_be_bytes());
    assert_eq!(woff2_precheck(&long), None);
    // a collection or an unknown flavor
    assert_eq!(woff2_precheck(&woff2(b"ttcf", 1, 1024, &cmap_entry(64), &[0u8; 16])), None);
    assert_eq!(woff2_precheck(&woff2(b"xxxx", 1, 1024, &cmap_entry(64), &[0u8; 16])), None);
    assert!(woff2_precheck(&woff2(b"OTTO", 1, 1024, &cmap_entry(64), &[0u8; 16])).is_some());
    // a UIntBase128 with a leading zero byte, or longer than five bytes
    let dir = [0u8, 0x80, 0x01];
    assert_eq!(woff2_precheck(&woff2(&[0, 1, 0, 0], 1, 1024, &dir, &[0u8; 16])), None);
    let dir = [0u8, 0x81, 0x80, 0x80, 0x80, 0x80, 0x01];
    assert_eq!(woff2_precheck(&woff2(&[0, 1, 0, 0], 1, 1024, &dir, &[0u8; 16])), None);
}

#[test]
fn an_explicit_tag_and_the_transform_rules_are_read_like_the_decoder() {
    // explicit tag (0x3f), untransformed: no transformLength follows
    let mut dir = vec![0x3fu8];
    dir.extend_from_slice(b"ABCD");
    dir.extend(base128(300));
    let plan = woff2_precheck(&woff2(&[0, 1, 0, 0], 1, 1024, &dir, &[0u8; 8])).unwrap();
    assert_eq!(plan.decoded, 300);
    // glyf with version 3 (null transform) has no transformLength; with version 0 it has one
    let mut dir = vec![0xc0 | 10u8];
    dir.extend(base128(500));
    assert_eq!(woff2_precheck(&woff2(&[0, 1, 0, 0], 1, 1024, &dir, &[0u8; 8])).unwrap().decoded, 500);
    let mut dir = vec![10u8];
    dir.extend(base128(500));
    dir.extend(base128(200));
    assert_eq!(woff2_precheck(&woff2(&[0, 1, 0, 0], 1, 1024, &dir, &[0u8; 8])).unwrap().decoded, 200);
    // an explicit "loca" tag follows the glyf/loca rule
    let mut dir = vec![0x3fu8];
    dir.extend_from_slice(b"loca");
    dir.extend(base128(40));
    dir.extend(base128(0));
    assert_eq!(woff2_precheck(&woff2(&[0, 1, 0, 0], 1, 1024, &dir, &[0u8; 8])).unwrap().decoded, 0);
    // another table with a nonzero version carries a transformLength
    let mut dir = vec![0x40 | 3u8];
    dir.extend(base128(80));
    dir.extend(base128(60));
    assert_eq!(woff2_precheck(&woff2(&[0, 1, 0, 0], 1, 1024, &dir, &[0u8; 8])).unwrap().decoded, 60);
}

#[test]
fn truncated_files_at_every_length_never_panic() {
    let plan = woff2_precheck(GEIST).unwrap();
    for len in 0..GEIST.len() {
        let got = woff2_precheck(&GEIST[..len]);
        assert_eq!(got.is_some(), len >= plan.stream.end, "length {len}");
    }
    // directory bytes cut anywhere, and every flags byte at the first entry
    let mut dir = vec![0x3fu8];
    dir.extend_from_slice(b"glyf");
    dir.extend(base128(0x0FFF_FFFF));
    dir.extend(base128(1000));
    let full = woff2(&[0, 1, 0, 0], 1, 1024, &dir, &[]);
    for len in 0..full.len() {
        let _ = woff2_precheck(&full[..len]);
    }
    for flags in 0..=255u8 {
        let mut f = full.clone();
        f[48] = flags;
        let _ = woff2_precheck(&f);
    }
    // cut copies of the real font go through the whole entry point without decoding
    let mut fs = FontSystem::new();
    for len in [0, 4, 47, 48, 49, plan.stream.start, plan.stream.end - 1] {
        assert!(!fs.add_web_font(1, "x", (400, 400), false, &[], &GEIST[..len]));
    }
    assert_eq!(fs.web_font_bytes(), 0);
}
