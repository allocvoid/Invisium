//! W4 part 3: integer lane arithmetic. Lanes not named in a comment are zero (and stay
//! zero). Expected values worked out by hand from the proposal's definitions.

mod builder;
mod simd_util;
use builder::*;
use invisium_wasm::*;
use simd_util::*;

/// (opcode, a, b, expected) lanes.
type Case<T> = (u32, &'static [T], &'static [T], &'static [T]);

fn b16(l: &[i32]) -> u128 {
    let mut a = [0; 16];
    a[..l.len()].copy_from_slice(l);
    i8s(a)
}
fn h8(l: &[i32]) -> u128 {
    let mut a = [0; 8];
    a[..l.len()].copy_from_slice(l);
    i16s(a)
}
fn w4(l: &[i64]) -> u128 {
    let mut a = [0; 4];
    a[..l.len()].copy_from_slice(l);
    i32s(a)
}

fn shift(op: u32, v: u128, n: i32) -> u128 {
    match run_op(op, &[], &[Value::V128(v), Value::I32(n)], V128) {
        Value::V128(x) => x,
        _ => panic!(),
    }
}

#[test]
fn i8x16_arithmetic() {
    let cases: &[Case<i32>] = &[
        (0x6E, &[127, -128, 1, -1], &[1, -1, 1, 1], &[-128, 127, 2, 0]), // add wraps
        (0x6F, &[127, -128, 1, -1], &[1, -1, 1, 1], &[127, -128, 2, 0]), // add_sat_s
        (0x70, &[255, 200, 1], &[1, 100, 1], &[255, 255, 2]),            // add_sat_u
        (0x71, &[-128, 0], &[1, 1], &[127, -1]),                         // sub wraps
        (0x72, &[-128, 0, 127], &[1, 1, -1], &[-128, -1, 127]),          // sub_sat_s
        (0x73, &[0, 5], &[1, 3], &[0, 2]),                               // sub_sat_u
        (0x76, &[-1, 5], &[1, 3], &[-1, 3]),                             // min_s
        (0x77, &[-1, 5], &[1, 3], &[1, 3]),                              // min_u
        (0x78, &[-1, 5], &[1, 3], &[1, 5]),                              // max_s
        (0x79, &[-1, 5], &[1, 3], &[-1, 5]),                             // max_u
        (0x7B, &[255, 0, 1, 2], &[255, 1, 2, 2], &[255, 1, 2, 2]),       // avgr_u rounds up
    ];
    for (op, a, b, want) in cases {
        assert_eq!(vop(*op, &[b16(a), b16(b)]), b16(want), "op {op:#x}");
    }
    assert_eq!(vop(0x60, &[b16(&[-128, -5, 5])]), b16(&[-128, 5, 5])); // abs
    assert_eq!(vop(0x61, &[b16(&[-128, -5, 5])]), b16(&[-128, 5, -5])); // neg
    assert_eq!(vop(0x62, &[b16(&[0xFF, 0, 0x80, 0x55, 7])]), b16(&[8, 0, 1, 4, 3])); // popcnt
    // Shift counts modulo 8: 9 is 1, 8 is 0.
    let v = b16(&[0x81, 1]);
    assert_eq!(shift(0x6B, v, 9), b16(&[0x02, 2]));
    assert_eq!(shift(0x6C, v, 9), b16(&[-64, 0]));
    assert_eq!(shift(0x6D, v, 9), b16(&[0x40, 0]));
    assert_eq!(shift(0x6C, v, 8), v);
    assert_eq!(shift(0x6D, v, -1), b16(&[1, 0])); // count 7
    // narrow i16x8 -> i8x16 with saturation: a's lanes then b's.
    let a = i16s([300, -300, 127, -128, 0, 1, -1, 32767]);
    let b = i16s([-32768, 128, -129, 5, 0, 0, 0, 0]);
    assert_eq!(vop(0x65, &[a, b]), b16(&[127, -128, 127, -128, 0, 1, -1, 127, -128, 127, -128, 5]));
    assert_eq!(vop(0x66, &[a, b]), b16(&[255, 0, 127, 0, 0, 1, 0, 255, 0, 128, 0, 5]));
}

#[test]
fn i16x8_arithmetic() {
    let cases: &[Case<i32>] = &[
        (0x8E, &[32767, 1], &[1, 2], &[-32768, 3]),
        (0x8F, &[32767, -32768], &[1, -1], &[32767, -32768]),
        (0x90, &[65535, 1], &[1, 1], &[65535, 2]),
        (0x91, &[-32768], &[1], &[32767]),
        (0x92, &[-32768, 32767], &[1, -1], &[-32768, 32767]),
        (0x93, &[0, 9], &[1, 4], &[0, 5]),
        (0x95, &[256, -3, 300], &[256, 7, 300], &[0, -21, 24464]), // mul wraps
        (0x96, &[-1, 5], &[1, 3], &[-1, 3]),
        (0x97, &[-1, 5], &[1, 3], &[1, 3]),
        (0x98, &[-1, 5], &[1, 3], &[1, 5]),
        (0x99, &[-1, 5], &[1, 3], &[-1, 5]),
        (0x9B, &[65535, 0, 3], &[65535, 1, 4], &[65535, 1, 4]),
        // q15mulr_sat_s: (a*b + 0x4000) >> 15, saturated
        (0x82, &[-32768, 16384, -16384, 1, 100], &[-32768, 16384, 16384, 1, 200], &[32767, 8192, -8192, 0, 1]),
    ];
    for (op, a, b, want) in cases {
        assert_eq!(vop(*op, &[h8(a), h8(b)]), h8(want), "op {op:#x}");
    }
    assert_eq!(vop(0x80, &[h8(&[-32768, -7, 7])]), h8(&[-32768, 7, 7]));
    assert_eq!(vop(0x81, &[h8(&[-32768, -7, 7])]), h8(&[-32768, 7, -7]));
    let v = h8(&[-32767, 3]);
    assert_eq!(shift(0x8B, v, 17), h8(&[2, 6]));
    assert_eq!(shift(0x8C, v, 17), h8(&[-16384, 1]));
    assert_eq!(shift(0x8D, v, 17), h8(&[16384, 1]));
    // extend from i8x16: lanes 0..7 and 8..15
    let a = i8s([-1, 127, -128, 0, 1, 2, 3, 4, -2, 5, 6, 7, 8, 9, 10, -3]);
    assert_eq!(vop(0x87, &[a]), i16s([-1, 127, -128, 0, 1, 2, 3, 4]));
    assert_eq!(vop(0x88, &[a]), i16s([-2, 5, 6, 7, 8, 9, 10, -3]));
    assert_eq!(vop(0x89, &[a]), i16s([255, 127, 128, 0, 1, 2, 3, 4]));
    assert_eq!(vop(0x8A, &[a]), i16s([254, 5, 6, 7, 8, 9, 10, 253]));
    // extmul low/high, signed/unsigned
    let a = i8s([-128, 127, -1, 0, 0, 0, 0, 0, -128, 2, 0, 0, 0, 0, 0, 0]);
    let b = i8s([-128, 127, 2, 0, 0, 0, 0, 0, 127, -1, 0, 0, 0, 0, 0, 0]);
    assert_eq!(vop(0x9C, &[a, b]), h8(&[16384, 16129, -2]));
    assert_eq!(vop(0x9D, &[a, b]), h8(&[-16256, -2]));
    assert_eq!(vop(0x9E, &[a, b]), h8(&[16384, 16129, 510]));
    assert_eq!(vop(0x9F, &[a, b]), h8(&[16256, 510]));
    // extadd_pairwise from i8x16
    let a = b16(&[-128, -128, 127, 127, -1, 1]);
    assert_eq!(vop(0x7C, &[a]), h8(&[-256, 254, 0]));
    assert_eq!(vop(0x7D, &[a]), h8(&[256, 254, 256]));
    // narrow i32x4 -> i16x8
    let a = i32s([70000, -70000, 32767, -32768]);
    let b = i32s([65535, -1, 0, 1]);
    assert_eq!(vop(0x85, &[a, b]), i16s([32767, -32768, 32767, -32768, 32767, -1, 0, 1]));
    assert_eq!(vop(0x86, &[a, b]), i16s([65535, 0, 32767, 0, 65535, 0, 0, 1]));
}

#[test]
fn i32x4_arithmetic() {
    const MIN: i64 = i32::MIN as i64;
    let min = MIN;
    let cases: &[Case<i64>] = &[
        (0xAE, &[i32::MAX as i64, 1], &[1, 2], &[MIN, 3]),
        (0xB1, &[MIN, 0], &[1, 1], &[i32::MAX as i64, -1]),
        (0xB5, &[65536, -2], &[65536, 3], &[0, -6]),
        (0xB6, &[-1, 5], &[1, 3], &[-1, 3]),
        (0xB7, &[-1, 5], &[1, 3], &[1, 3]),
        (0xB8, &[-1, 5], &[1, 3], &[1, 5]),
        (0xB9, &[-1, 5], &[1, 3], &[-1, 5]),
    ];
    for (op, a, b, want) in cases {
        assert_eq!(vop(*op, &[w4(a), w4(b)]), w4(want), "op {op:#x}");
    }
    assert_eq!(vop(0xA0, &[w4(&[min, -9])]), w4(&[min, 9]));
    assert_eq!(vop(0xA1, &[w4(&[min, -9])]), w4(&[min, 9]));
    assert_eq!(shift(0xAB, w4(&[-1]), 33), w4(&[-2]));
    assert_eq!(shift(0xAC, w4(&[-4]), 33), w4(&[-2]));
    assert_eq!(shift(0xAD, w4(&[-4]), 33), w4(&[0x7FFF_FFFE]));
    // dot: pairwise products summed; 2^31 wraps
    let a = i16s([-32768, -32768, 1, 2, 3, 4, -1, 5]);
    let b = i16s([-32768, -32768, 5, 6, -7, 8, 2, 3]);
    assert_eq!(vop(0xBA, &[a, b]), w4(&[min, 17, 11, 13]));
    // extadd_pairwise from i16x8
    let a = h8(&[-32768, -32768, 32767, 32767]);
    assert_eq!(vop(0x7E, &[a]), w4(&[-65536, 65534]));
    assert_eq!(vop(0x7F, &[a]), w4(&[65536, 65534]));
    // extend from i16x8
    let a = i16s([-1, 2, -3, 4, 5, -6, 7, -32768]);
    assert_eq!(vop(0xA7, &[a]), w4(&[-1, 2, -3, 4]));
    assert_eq!(vop(0xA8, &[a]), w4(&[5, -6, 7, -32768]));
    assert_eq!(vop(0xA9, &[a]), w4(&[65535, 2, 65533, 4]));
    assert_eq!(vop(0xAA, &[a]), w4(&[5, 65530, 7, 32768]));
    // extmul from i16x8
    let a = i16s([-32768, -1, 0, 0, 3, -1, 0, 0]);
    let b = i16s([-32768, -1, 0, 0, -4, -1, 0, 0]);
    assert_eq!(vop(0xBC, &[a, b]), w4(&[1 << 30, 1]));
    assert_eq!(vop(0xBD, &[a, b]), w4(&[-12, 1]));
    assert_eq!(vop(0xBE, &[a, b]), w4(&[1 << 30, -131071])); // 65535^2 = 0xFFFE0001
    assert_eq!(vop(0xBF, &[a, b]), w4(&[3 * 65532, -131071]));
}

#[test]
fn i64x2_arithmetic() {
    let (min, max) = (i64::MIN, i64::MAX);
    assert_eq!(vop(0xCE, &[i64s([max, 1]), i64s([1, 2])]), i64s([min, 3]));
    assert_eq!(vop(0xD1, &[i64s([min, 0]), i64s([1, 1])]), i64s([max, -1]));
    assert_eq!(vop(0xD5, &[i64s([1 << 32, -3]), i64s([1 << 32, 5])]), i64s([0, -15]));
    assert_eq!(vop(0xC0, &[i64s([min, -9])]), i64s([min, 9]));
    assert_eq!(vop(0xC1, &[i64s([min, -9])]), i64s([min, 9]));
    assert_eq!(shift(0xCB, i64s([-1, 1]), 65), i64s([-2, 2]));
    assert_eq!(shift(0xCC, i64s([-4, 4]), 65), i64s([-2, 2]));
    assert_eq!(shift(0xCD, i64s([-4, 4]), 65), i64s([max - 1, 2]));
    assert_eq!(shift(0xCD, i64s([-4, 4]), 64), i64s([-4, 4]));
    let a = i32s([-1, 2, -3, 4]);
    assert_eq!(vop(0xC7, &[a]), i64s([-1, 2]));
    assert_eq!(vop(0xC8, &[a]), i64s([-3, 4]));
    assert_eq!(vop(0xC9, &[a]), i64s([0xFFFF_FFFF, 2]));
    assert_eq!(vop(0xCA, &[a]), i64s([0xFFFF_FFFD, 4]));
    let a = i32s([i32::MIN as i64, 3, -1, 7]);
    let b = i32s([i32::MIN as i64, -4, -1, -7]);
    assert_eq!(vop(0xDC, &[a, b]), i64s([1 << 62, -12]));
    assert_eq!(vop(0xDD, &[a, b]), i64s([1, -49]));
    assert_eq!(vop(0xDE, &[a, b]), i64s([1 << 62, 3 * 0xFFFF_FFFC]));
    assert_eq!(vop(0xDF, &[a, b]), i64s([0xFFFF_FFFE_0000_0001u64 as i64, 7 * 0xFFFF_FFF9]));
}
