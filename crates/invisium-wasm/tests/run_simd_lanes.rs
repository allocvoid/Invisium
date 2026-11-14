//! W4 part 2: splat, lane extract/replace, shuffle, swizzle, bitwise operators,
//! comparisons, any_true / all_true / bitmask. Expected values worked out by hand.

mod builder;
mod simd_util;
use builder::*;
use invisium_wasm::*;
use simd_util::*;

/// Bytes 0x00..=0x0F and 0x10..=0x1F: a shuffle of these gives back its own indices.
const LOW: u128 = 0x0f0e_0d0c_0b0a_0908_0706_0504_0302_0100;
const HIGH: u128 = 0x1f1e_1d1c_1b1a_1918_1716_1514_1312_1110;

#[test]
fn splats() {
    let v = |op, x: Value| run_op(op, &[], &[x], V128);
    assert_eq!(v(0x0F, Value::I32(0x1FF)), Value::V128(u128::MAX)); // only the low 8 bits
    assert_eq!(v(0x10, Value::I32(0x12345)), Value::V128(0x2345_2345_2345_2345_2345_2345_2345_2345));
    assert_eq!(v(0x11, Value::I32(-2)), Value::V128(0xFFFF_FFFE_FFFF_FFFE_FFFF_FFFE_FFFF_FFFE));
    assert_eq!(v(0x12, Value::I64(0x0102_0304_0506_0708)), Value::V128(0x0102_0304_0506_0708_0102_0304_0506_0708));
    assert_eq!(v(0x13, Value::F32(-0.0)), Value::V128(0x8000_0000_8000_0000_8000_0000_8000_0000));
    assert_eq!(v(0x14, Value::F64(f64::from_bits(0x7FF4_0000_0000_0001))), Value::V128(0x7FF4_0000_0000_0001_7FF4_0000_0000_0001));
}

#[test]
fn extract_lanes() {
    let a = i8s([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, -128]);
    let x = |op, lane: u8, v: u128, t| run_op(op, &[lane], &[Value::V128(v)], t);
    assert_eq!(x(0x15, 15, a, I32), Value::I32(-128));
    assert_eq!(x(0x16, 15, a, I32), Value::I32(128));
    assert_eq!(x(0x15, 0, a, I32), Value::I32(1));
    let h = i16s([1, 2, 3, 4, 5, 6, 7, -32768]);
    assert_eq!(x(0x18, 7, h, I32), Value::I32(-32768));
    assert_eq!(x(0x19, 7, h, I32), Value::I32(32768));
    assert_eq!(x(0x19, 1, h, I32), Value::I32(2));
    let w = i32s([10, 20, 30, -1]);
    assert_eq!(x(0x1B, 3, w, I32), Value::I32(-1));
    assert_eq!(x(0x1B, 2, w, I32), Value::I32(30));
    let d = i64s([i64::MIN, 5]);
    assert_eq!(x(0x1D, 0, d, I64), Value::I64(i64::MIN));
    assert_eq!(x(0x1D, 1, d, I64), Value::I64(5));
    let f = f32s([1.5, -0.0, 3.0, f32::INFINITY]);
    assert_eq!(x(0x1F, 1, f, F32).to_f32_bits(), (-0.0f32).to_bits());
    assert_eq!(x(0x1F, 3, f, F32), Value::F32(f32::INFINITY));
    let g = f64s([2.5, -7.25]);
    assert_eq!(x(0x21, 1, g, F64), Value::F64(-7.25));
}

trait Bits {
    fn to_f32_bits(&self) -> u32;
}
impl Bits for Value {
    fn to_f32_bits(&self) -> u32 {
        match self {
            Value::F32(x) => x.to_bits(),
            _ => panic!("not an f32"),
        }
    }
}

#[test]
fn replace_lanes() {
    let r = |op, lane: u8, x: Value| match run_op(op, &[lane], &[Value::V128(LOW), x], V128) {
        Value::V128(v) => v,
        _ => panic!(),
    };
    // Only the low bits of the i32 go into an i8 or i16 lane.
    assert_eq!(r(0x17, 15, Value::I32(0x1AB)), (LOW & !(0xFF << 120)) | (0xAB << 120));
    assert_eq!(r(0x17, 0, Value::I32(-1)), LOW | 0xFF);
    assert_eq!(r(0x1A, 7, Value::I32(0x12345)), (LOW & !(0xFFFF << 112)) | (0x2345 << 112));
    assert_eq!(r(0x1C, 2, Value::I32(-1)), LOW | (0xFFFF_FFFF << 64));
    assert_eq!(r(0x1E, 1, Value::I64(0)), LOW & u128::from(u64::MAX));
    assert_eq!(r(0x20, 3, Value::F32(1.0)), (LOW & !(0xFFFF_FFFF << 96)) | (0x3F80_0000 << 96));
    assert_eq!(r(0x22, 0, Value::F64(-0.0)), (LOW & !u128::from(u64::MAX)) | 0x8000_0000_0000_0000);
}

#[test]
fn shuffle_and_swizzle() {
    let mask: [u8; 16] = [31, 0, 16, 15, 1, 30, 2, 29, 3, 28, 17, 18, 0, 0, 31, 31];
    let got = run_op(0x0D, &mask, &[Value::V128(LOW), Value::V128(HIGH)], V128);
    assert_eq!(got, Value::V128(u128::from_le_bytes(mask)));
    // Same input twice.
    let got = run_op(0x0D, &mask, &[Value::V128(LOW), Value::V128(LOW)], V128);
    assert_eq!(got, Value::V128(u128::from_le_bytes(mask.map(|m| m % 16))));
    // Swizzle: indices >= 16 (including 0x80 and 0xFF) give 0.
    let idx: [u8; 16] = [0, 15, 16, 255, 128, 1, 17, 14, 2, 2, 31, 32, 3, 4, 5, 15];
    let want: [u8; 16] = [0x10, 0x1F, 0, 0, 0, 0x11, 0, 0x1E, 0x12, 0x12, 0, 0, 0x13, 0x14, 0x15, 0x1F];
    assert_eq!(vop(0x0E, &[HIGH, u128::from_le_bytes(idx)]), u128::from_le_bytes(want));
    // Lane index 32 in a shuffle and lane 16 in an extract are invalid.
    let mut bad = vconst(0);
    bad.extend(vconst(0));
    bad.extend([0xFD, 0x0D]);
    bad.extend([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 32]);
    bad.push(0x1A);
    assert_eq!(code_error(&[], &bad), Some(ErrorKind::Invalid));
    let lane = |op: u8, l: u8| {
        let mut c = vconst(0);
        c.extend([0xFD, op, l, 0x1A]);
        code_error(&[], &c)
    };
    assert_eq!(lane(0x16, 15), None);
    assert_eq!(lane(0x16, 16), Some(ErrorKind::Invalid));
    assert_eq!(lane(0x19, 8), Some(ErrorKind::Invalid));
    assert_eq!(lane(0x1B, 4), Some(ErrorKind::Invalid));
    assert_eq!(lane(0x1D, 1), None);
    assert_eq!(lane(0x1D, 2), Some(ErrorKind::Invalid));
    assert_eq!(lane(0x21, 2), Some(ErrorKind::Invalid));
}

#[test]
fn bitwise() {
    let a: u128 = 0xF0F0_0000_FFFF_1234_5678_9ABC_DEF0_0F0F;
    let b: u128 = 0xFF00_FF00_00FF_00FF_0F0F_F0F0_1111_2222;
    let c: u128 = 0xFFFF_FFFF_0000_0000_FFFF_0000_FF00_00FF;
    assert_eq!(vop(0x4D, &[a]), 0x0F0F_FFFF_0000_EDCB_A987_6543_210F_F0F0);
    assert_eq!(vop(0x4E, &[a, b]), 0xF000_0000_00FF_0034_0608_90B0_1010_0202);
    assert_eq!(vop(0x4F, &[a, b]), 0x00F0_0000_FF00_1200_5070_0A0C_CEE0_0D0D);
    assert_eq!(vop(0x50, &[a, b]), 0xFFF0_FF00_FFFF_12FF_5F7F_FAFC_DFF1_2F2F);
    assert_eq!(vop(0x51, &[a, b]), 0x0FF0_FF00_FF00_12CB_5977_6A4C_CFE1_2D2D);
    // bitselect: bits of a where c is 1, of b where c is 0.
    assert_eq!(vop(0x52, &[a, b, c]), 0xF0F0_0000_00FF_00FF_5678_F0F0_DE11_220F);
}

/// For lanes (−1 vs 1), (min vs max), (5 vs 5) and equal zero lanes after them: the
/// results of eq ne lt_s lt_u gt_s gt_u le_s le_u ge_s ge_u, per lane 0, 1, 2, rest.
const INT_CMP: [[bool; 4]; 10] = [
    [false, false, true, true],
    [true, true, false, false],
    [true, true, false, false],
    [false, false, false, false],
    [false, false, false, false],
    [true, true, false, false],
    [true, true, true, true],
    [false, false, true, true],
    [false, false, true, true],
    [true, true, true, true],
];

fn int_cmp(base: u32, bits: u32, lanes: usize) {
    let min = 1u64 << (bits - 1);
    let mut a = vec![u64::MAX, min, 5];
    let mut b = vec![1, min - 1, 5];
    a.resize(lanes, 0);
    b.resize(lanes, 0);
    for (k, want) in INT_CMP.iter().enumerate() {
        let w: Vec<u64> = (0..lanes).map(|i| if want[i.min(3)] { u64::MAX } else { 0 }).collect();
        assert_eq!(vop(base + k as u32, &[pack(&a, bits), pack(&b, bits)]), pack(&w, bits), "op {:#x}", base + k as u32);
    }
}

#[test]
fn integer_comparisons() {
    int_cmp(0x23, 8, 16);
    int_cmp(0x2D, 16, 8);
    int_cmp(0x37, 32, 4);
    // i64x2: eq ne lt_s gt_s le_s ge_s on (−1 vs 1) and (5 vs 5).
    let a = i64s([-1, 5]);
    let b = i64s([1, 5]);
    let t = u64::MAX as i64;
    let want = [[0, t], [t, 0], [t, 0], [0, 0], [t, t], [0, t]];
    for (k, w) in want.iter().enumerate() {
        assert_eq!(vop(0xD6 + k as u32, &[a, b]), i64s(*w), "op {:#x}", 0xD6 + k);
    }
}

#[test]
fn float_comparisons() {
    // f32x4: (NaN, NaN) (−0, +0) (1, 2) (2, 1); eq ne lt gt le ge
    let a = f32s([f32::NAN, -0.0, 1.0, 2.0]);
    let b = f32s([f32::NAN, 0.0, 2.0, 1.0]);
    let t = -1i64;
    let want = [[0, t, 0, 0], [t, 0, t, t], [0, 0, t, 0], [0, 0, 0, t], [0, t, t, 0], [0, t, 0, t]];
    for (k, w) in want.iter().enumerate() {
        assert_eq!(vop(0x41 + k as u32, &[a, b]), i32s(*w), "op {:#x}", 0x41 + k);
    }
    // f64x2: (NaN, 1) (−0, +0)
    let a = f64s([f64::NAN, -0.0]);
    let b = f64s([1.0, 0.0]);
    let want = [[0, t], [t, 0], [0, 0], [0, 0], [0, t], [0, t]];
    for (k, w) in want.iter().enumerate() {
        assert_eq!(vop(0x47 + k as u32, &[a, b]), i64s(*w), "op {:#x}", 0x47 + k);
    }
}

#[test]
fn any_all_true_and_bitmask() {
    let t = |op, v: u128| run_op(op, &[], &[Value::V128(v)], I32);
    assert_eq!(t(0x53, 0), Value::I32(0));
    assert_eq!(t(0x53, 1 << 127), Value::I32(1));
    let ones8 = u128::from_le_bytes([1; 16]);
    assert_eq!(t(0x63, ones8), Value::I32(1));
    assert_eq!(t(0x63, ones8 & !(0xFF << 64)), Value::I32(0)); // byte 8 zero
    // Lanes 0x0100: every i16 lane non-zero though half the bytes are zero.
    let h = i16s([0x100; 8]);
    assert_eq!(t(0x63, h), Value::I32(0));
    assert_eq!(t(0x83, h), Value::I32(1));
    assert_eq!(t(0x83, i16s([1, 1, 1, 1, 1, 1, 1, 0])), Value::I32(0));
    assert_eq!(t(0xA3, i32s([1, 1 << 31, 1, 0x100])), Value::I32(1));
    assert_eq!(t(0xA3, i32s([1, 1, 0, 1])), Value::I32(0));
    assert_eq!(t(0xC3, i64s([1 << 40, -1])), Value::I32(1));
    assert_eq!(t(0xC3, i64s([1 << 40, 0])), Value::I32(0));
    // bitmask: the sign bit of each lane, lane 0 in bit 0.
    assert_eq!(t(0x64, i8s([-1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, -128])), Value::I32(0x8001));
    assert_eq!(t(0x64, u128::MAX), Value::I32(0xFFFF));
    assert_eq!(t(0x84, i16s([0, -1, 0, 0, 0, 0, 0x7FFF, -32768])), Value::I32(0x82));
    assert_eq!(t(0xA4, i32s([0, 0, 0, -5])), Value::I32(8));
    assert_eq!(t(0xC4, i64s([-1, 1])), Value::I32(1));
}
