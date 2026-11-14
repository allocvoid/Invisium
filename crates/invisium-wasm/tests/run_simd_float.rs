//! W4 part 4: float lanes (IEEE arithmetic, the proposal's min/max and pmin/pmax,
//! rounding) and conversions. NaN results are checked as NaN; other results by bits so
//! signed zeros count. Expected values worked out by hand.

mod builder;
mod simd_util;
use simd_util::*;

const NAN: f32 = f32::NAN;
const INF: f32 = f32::INFINITY;

/// Lane-wise: NaN where `want` is NaN, else the exact bits.
fn same32(got: u128, want: [f32; 4]) {
    for (g, w) in f32_bits(got).iter().zip(want) {
        if w.is_nan() {
            assert!(f32::from_bits(*g).is_nan(), "{:#x} is not NaN", g);
        } else {
            assert_eq!(*g, w.to_bits(), "{} != {}", f32::from_bits(*g), w);
        }
    }
}
fn same64(got: u128, want: [f64; 2]) {
    for (g, w) in f64_bits(got).iter().zip(want) {
        if w.is_nan() {
            assert!(f64::from_bits(*g).is_nan(), "{:#x} is not NaN", g);
        } else {
            assert_eq!(*g, w.to_bits(), "{} != {}", f64::from_bits(*g), w);
        }
    }
}

#[test]
fn f32x4_arithmetic() {
    let bin = |op, a, b| vop(op, &[f32s(a), f32s(b)]);
    same32(bin(0xE4, [1.5, INF, -0.0, 1e38], [2.25, -INF, -0.0, 1e38]), [3.75, NAN, -0.0, 2e38]);
    same32(bin(0xE4, [3e38, NAN, 1.0, -0.0], [3e38, 1.0, -1.0, 0.0]), [INF, NAN, 0.0, 0.0]);
    same32(bin(0xE5, [1.0, INF, 0.0, -0.0], [3.0, INF, 0.0, 0.0]), [-2.0, NAN, 0.0, -0.0]);
    same32(bin(0xE6, [-2.0, 0.0, INF, 1e30], [3.0, -5.0, 0.0, 1e30]), [-6.0, -0.0, NAN, INF]);
    same32(bin(0xE7, [1.0, -1.0, 0.0, 6.0], [0.0, 0.0, 0.0, 4.0]), [INF, -INF, NAN, 1.5]);
    // min/max: NaN propagates, -0 < +0
    same32(bin(0xE8, [NAN, -0.0, 0.0, 1.0], [1.0, 0.0, -0.0, -1.0]), [NAN, -0.0, -0.0, -1.0]);
    same32(bin(0xE9, [NAN, -0.0, 0.0, 1.0], [1.0, 0.0, -0.0, -1.0]), [NAN, 0.0, 0.0, 1.0]);
    // pmin = b < a ? b : a ; pmax = a < b ? b : a
    same32(bin(0xEA, [NAN, -0.0, 1.0, 2.0], [1.0, 0.0, NAN, 1.0]), [NAN, -0.0, 1.0, 1.0]);
    same32(bin(0xEB, [NAN, -0.0, 1.0, 2.0], [1.0, 0.0, NAN, 1.0]), [NAN, -0.0, 1.0, 2.0]);
    // abs and neg touch only the sign bit, also of a NaN
    let nan = pack(&[0xFFC0_0001, 0x7FC0_0001, 0x8000_0000, 0x3F80_0000], 32);
    assert_eq!(vop(0xE0, &[nan]), pack(&[0x7FC0_0001, 0x7FC0_0001, 0, 0x3F80_0000], 32));
    assert_eq!(vop(0xE1, &[nan]), pack(&[0x7FC0_0001, 0xFFC0_0001, 0, 0xBF80_0000], 32));
    same32(vop(0xE3, &[f32s([4.0, -1.0, -0.0, INF])]), [2.0, NAN, -0.0, INF]);
    let r = f32s([1.5, -1.5, -0.5, INF]);
    same32(vop(0x67, &[r]), [2.0, -1.0, -0.0, INF]); // ceil
    same32(vop(0x68, &[r]), [1.0, -2.0, -1.0, INF]); // floor
    same32(vop(0x69, &[r]), [1.0, -1.0, -0.0, INF]); // trunc
    same32(vop(0x6A, &[f32s([2.5, 3.5, -0.5, -1.5])]), [2.0, 4.0, -0.0, -2.0]); // nearest, ties to even
    same32(vop(0x6A, &[f32s([8388609.0, NAN, 0.49999997, -2.5])]), [8388609.0, NAN, 0.0, -2.0]);
}

#[test]
fn f64x2_arithmetic() {
    let (nan, inf) = (f64::NAN, f64::INFINITY);
    let bin = |op, a, b| vop(op, &[f64s(a), f64s(b)]);
    same64(bin(0xF0, [1.5, inf], [2.25, -inf]), [3.75, nan]);
    same64(bin(0xF1, [-0.0, 1.0], [0.0, 3.0]), [-0.0, -2.0]);
    same64(bin(0xF2, [-0.0, 1e300], [5.0, 1e10]), [-0.0, inf]);
    same64(bin(0xF3, [-1.0, 0.0], [0.0, 0.0]), [-inf, nan]);
    same64(bin(0xF4, [nan, 0.0], [1.0, -0.0]), [nan, -0.0]);
    same64(bin(0xF5, [-0.0, 2.0], [0.0, nan]), [0.0, nan]);
    same64(bin(0xF6, [-0.0, nan], [0.0, 1.0]), [-0.0, nan]);
    same64(bin(0xF6, [2.0, 1.0], [1.0, nan]), [1.0, 1.0]);
    same64(bin(0xF7, [-0.0, 1.0], [0.0, 2.0]), [-0.0, 2.0]);
    same64(bin(0xF7, [nan, 1.0], [1.0, nan]), [nan, 1.0]);
    let nan_neg = 0xFFF8_0000_0000_0001u64;
    assert_eq!(vop(0xEC, &[pack(&[nan_neg, 0x8000_0000_0000_0000], 64)]), pack(&[nan_neg & !(1 << 63), 0], 64));
    assert_eq!(vop(0xED, &[pack(&[nan_neg, 0], 64)]), pack(&[nan_neg & !(1 << 63), 1 << 63], 64));
    same64(vop(0xEF, &[f64s([2.0, -4.0])]), [std::f64::consts::SQRT_2, nan]);
    let r = f64s([-1.5, 0.5]);
    same64(vop(0x74, &[r]), [-1.0, 1.0]);
    same64(vop(0x75, &[r]), [-2.0, 0.0]);
    same64(vop(0x7A, &[r]), [-1.0, 0.0]);
    same64(vop(0x94, &[r]), [-2.0, 0.0]);
    same64(vop(0x94, &[f64s([-0.5, 4503599627370497.0])]), [-0.0, 4503599627370497.0]);
}

#[test]
fn conversions() {
    // trunc_sat: NaN is 0, out of range saturates
    assert_eq!(vop(0xF8, &[f32s([NAN, 3e9, -3e9, -1.9])]), i32s([0, i32::MAX as i64, i32::MIN as i64, -1]));
    assert_eq!(vop(0xF9, &[f32s([NAN, 5e9, -1.0, 3.7])]), i32s([0, 0xFFFF_FFFF, 0, 3]));
    assert_eq!(vop(0xFC, &[f64s([-1e10, 2.9])]), i32s([i32::MIN as i64, 2, 0, 0]));
    assert_eq!(vop(0xFD, &[f64s([f64::NAN, 1e10])]), i32s([0, 0xFFFF_FFFF, 0, 0]));
    assert_eq!(vop(0xFD, &[f64s([-0.9, 4294967295.9])]), i32s([0, 0xFFFF_FFFF, 0, 0]));
    // convert rounds once to nearest, ties to even
    same32(vop(0xFA, &[i32s([-1, 16777217, i32::MIN as i64, 0])]), [-1.0, 16777216.0, -2147483648.0, 0.0]);
    same32(vop(0xFB, &[i32s([0xFFFF_FFFF, 16777219, 1, 0])]), [4294967296.0, 16777220.0, 1.0, 0.0]);
    same64(vop(0xFE, &[i32s([-5, i32::MIN as i64, 9, 9])]), [-5.0, -2147483648.0]);
    same64(vop(0xFF, &[i32s([0xFFFF_FFFF, 3, 9, 9])]), [4294967295.0, 3.0]);
    // demote: 1 + 2^-24 is a tie, to even (1.0); 1e300 overflows; upper lanes zero
    same32(vop(0x5E, &[f64s([1.0 + f64::powi(2.0, -24), 1e300])]), [1.0, INF, 0.0, 0.0]);
    same32(vop(0x5E, &[f64s([-1e-50, f64::NAN])]), [-0.0, NAN, 0.0, 0.0]);
    same64(vop(0x5F, &[f32s([1.5, -0.0, 99.0, 99.0])]), [1.5, -0.0]);
}
