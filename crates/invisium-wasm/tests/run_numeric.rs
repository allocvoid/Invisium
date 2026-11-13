//! Every numeric operator on edge values (spec 4.3). Expected values are written out by
//! hand from the specification's definitions.

mod builder;
use builder::run::*;
use builder::*;
use invisium_wasm::TrapKind::*;
use invisium_wasm::{TrapKind, Value};

fn run(op: &[u8], args: &[Value], result: u8) -> Result<u64, TrapKind> {
    apply(op, args, result).map(|v| bits(&v)).map_err(|t| t.kind)
}
fn i32_2(op: u8, a: i32, b: i32) -> Result<u64, TrapKind> {
    run(&[op], &[Value::I32(a), Value::I32(b)], I32)
}
fn i64_2(op: u8, a: i64, b: i64) -> Result<u64, TrapKind> {
    run(&[op], &[Value::I64(a), Value::I64(b)], I64)
}
fn i32_1(op: u8, a: i32) -> Result<u64, TrapKind> {
    run(&[op], &[Value::I32(a)], I32)
}
fn i64_1(op: u8, a: i64) -> Result<u64, TrapKind> {
    run(&[op], &[Value::I64(a)], I64)
}
fn f32_2(op: u8, a: f32, b: f32, r: u8) -> Result<u64, TrapKind> {
    run(&[op], &[Value::F32(a), Value::F32(b)], r)
}
fn f64_2(op: u8, a: f64, b: f64, r: u8) -> Result<u64, TrapKind> {
    run(&[op], &[Value::F64(a), Value::F64(b)], r)
}
fn f32_1(op: &[u8], a: f32, r: u8) -> Result<u64, TrapKind> {
    run(op, &[Value::F32(a)], r)
}
fn f64_1(op: &[u8], a: f64, r: u8) -> Result<u64, TrapKind> {
    run(op, &[Value::F64(a)], r)
}
fn u(x: i32) -> Result<u64, TrapKind> {
    Ok(x as u32 as u64)
}
fn l(x: i64) -> Result<u64, TrapKind> {
    Ok(x as u64)
}
fn is_nan32(r: Result<u64, TrapKind>) -> bool {
    r.is_ok_and(|b| f32::from_bits(b as u32).is_nan())
}
fn is_nan64(r: Result<u64, TrapKind>) -> bool {
    r.is_ok_and(|b| f64::from_bits(b).is_nan())
}

#[test]
fn i32_arithmetic() {
    assert_eq!(i32_2(0x6A, i32::MAX, 1), u(i32::MIN));
    assert_eq!(i32_2(0x6B, i32::MIN, 1), u(i32::MAX));
    assert_eq!(i32_2(0x6C, 0x10000, 0x10000), u(0));
    assert_eq!(i32_2(0x6C, -3, 7), u(-21));
    assert_eq!(i32_2(0x6D, -7, 2), u(-3));
    assert_eq!(i32_2(0x6D, i32::MIN, -1), Err(IntegerOverflow));
    assert_eq!(i32_2(0x6D, 1, 0), Err(DivideByZero));
    assert_eq!(i32_2(0x6E, -1, 2), u(0x7FFF_FFFF));
    assert_eq!(i32_2(0x6E, 1, 0), Err(DivideByZero));
    assert_eq!(i32_2(0x6F, -7, 2), u(-1));
    assert_eq!(i32_2(0x6F, 7, -2), u(1));
    assert_eq!(i32_2(0x6F, i32::MIN, -1), u(0));
    assert_eq!(i32_2(0x6F, 1, 0), Err(DivideByZero));
    assert_eq!(i32_2(0x70, -1, 3), u(0)); // 4294967295 = 3 * 1431655765
    assert_eq!(i32_2(0x70, 5, 0), Err(DivideByZero));
    assert_eq!(i32_2(0x71, 0b1100, 0b1010), u(0b1000));
    assert_eq!(i32_2(0x72, 0b1100, 0b1010), u(0b1110));
    assert_eq!(i32_2(0x73, 0b1100, 0b1010), u(0b0110));
    assert_eq!(i32_2(0x74, 1, 33), u(2));
    assert_eq!(i32_2(0x75, -8, 1), u(-4));
    assert_eq!(i32_2(0x75, -8, 32), u(-8));
    assert_eq!(i32_2(0x76, -8, 1), u(0x7FFF_FFFC));
    assert_eq!(i32_2(0x77, 0x8000_0001u32 as i32, 1), u(3));
    assert_eq!(i32_2(0x77, 0x8000_0001u32 as i32, 33), u(3));
    assert_eq!(i32_2(0x78, 0x8000_0001u32 as i32, 1), u(0xC000_0000u32 as i32));
    assert_eq!(i32_1(0x67, 0), u(32));
    assert_eq!(i32_1(0x67, 1), u(31));
    assert_eq!(i32_1(0x68, 0), u(32));
    assert_eq!(i32_1(0x68, i32::MIN), u(31));
    assert_eq!(i32_1(0x69, -1), u(32));
    assert_eq!(i32_1(0xC0, 0x80), u(-128));
    assert_eq!(i32_1(0xC0, 0x17F), u(127));
    assert_eq!(i32_1(0xC1, 0x8000), u(-32768));
}

#[test]
fn i32_comparisons() {
    assert_eq!(run(&[0x45], &[Value::I32(0)], I32), u(1));
    assert_eq!(run(&[0x45], &[Value::I32(5)], I32), u(0));
    assert_eq!(i32_2(0x46, -1, -1), u(1));
    assert_eq!(i32_2(0x47, -1, -1), u(0));
    assert_eq!(i32_2(0x48, -1, 0), u(1));
    assert_eq!(i32_2(0x49, -1, 0), u(0));
    assert_eq!(i32_2(0x4A, -1, 0), u(0));
    assert_eq!(i32_2(0x4B, -1, 0), u(1));
    assert_eq!(i32_2(0x4C, 3, 3), u(1));
    assert_eq!(i32_2(0x4D, 4, 3), u(0));
    assert_eq!(i32_2(0x4E, i32::MIN, i32::MAX), u(0));
    assert_eq!(i32_2(0x4F, -1, 0), u(1));
}

#[test]
fn i64_operators() {
    assert_eq!(i64_2(0x7C, i64::MAX, 1), l(i64::MIN));
    assert_eq!(i64_2(0x7D, 0, 1), l(-1));
    assert_eq!(i64_2(0x7E, 1 << 32, 1 << 32), l(0));
    assert_eq!(i64_2(0x7F, i64::MIN, -1), Err(IntegerOverflow));
    assert_eq!(i64_2(0x7F, -7, 2), l(-3));
    assert_eq!(i64_2(0x80, -1, 2), l(i64::MAX));
    assert_eq!(i64_2(0x80, 1, 0), Err(DivideByZero));
    assert_eq!(i64_2(0x81, i64::MIN, -1), l(0));
    assert_eq!(i64_2(0x81, -7, 2), l(-1));
    assert_eq!(i64_2(0x82, -1, 10), l(5)); // 18446744073709551615 mod 10
    assert_eq!(i64_2(0x82, 1, 0), Err(DivideByZero));
    assert_eq!(i64_2(0x86, 1, 65), l(2));
    assert_eq!(i64_2(0x87, i64::MIN, 63), l(-1));
    assert_eq!(i64_2(0x88, i64::MIN, 63), l(1));
    assert_eq!(i64_2(0x89, 0x8000_0000_0000_0001u64 as i64, 1), l(3));
    assert_eq!(i64_2(0x8A, 1, 1), l(i64::MIN));
    assert_eq!(i64_1(0x79, 0), l(64));
    assert_eq!(i64_1(0x7A, 0), l(64));
    assert_eq!(i64_1(0x7B, -1), l(64));
    assert_eq!(i64_1(0xC2, 0xFF), l(-1));
    assert_eq!(i64_1(0xC3, 0x7FFF), l(32767));
    assert_eq!(i64_1(0xC4, 0x8000_0000), l(-2_147_483_648));
    assert_eq!(run(&[0x50], &[Value::I64(0)], I32), u(1));
    assert_eq!(run(&[0x53], &[Value::I64(-1), Value::I64(0)], I32), u(1));
    assert_eq!(run(&[0x54], &[Value::I64(-1), Value::I64(0)], I32), u(0));
    assert_eq!(run(&[0x5A], &[Value::I64(-1), Value::I64(0)], I32), u(1));
}

#[test]
fn float_min_max_and_signed_zero() {
    let neg0 = 0x8000_0000u64;
    assert_eq!(f32_2(0x96, -0.0, 0.0, F32), Ok(neg0));
    assert_eq!(f32_2(0x96, 0.0, -0.0, F32), Ok(neg0));
    assert_eq!(f32_2(0x97, -0.0, 0.0, F32), Ok(0));
    assert_eq!(f32_2(0x97, 0.0, -0.0, F32), Ok(0));
    assert!(is_nan32(f32_2(0x96, f32::NAN, 1.0, F32)));
    assert!(is_nan32(f32_2(0x97, 1.0, f32::NAN, F32)));
    assert_eq!(f32_2(0x96, 1.0, 2.0, F32), Ok(1.0f32.to_bits() as u64));
    assert_eq!(f32_2(0x97, f32::NEG_INFINITY, 5.0, F32), Ok(5.0f32.to_bits() as u64));
    assert_eq!(f64_2(0xA4, -0.0, 0.0, F64), Ok(0x8000_0000_0000_0000));
    assert_eq!(f64_2(0xA5, -0.0, 0.0, F64), Ok(0));
    assert!(is_nan64(f64_2(0xA4, 0.0, f64::NAN, F64)));
    assert!(is_nan64(f64_2(0xA5, f64::NAN, 0.0, F64)));
    // copysign, abs and neg work on the sign bit, NaN included.
    assert_eq!(f32_2(0x98, 1.0, -0.0, F32), Ok((-1.0f32).to_bits() as u64));
    assert_eq!(run(&[0x98], &[Value::F32(f32::from_bits(0x7FC0_0000)), Value::F32(-1.0)], F32), Ok(0xFFC0_0000));
    assert_eq!(f32_1(&[0x8B], f32::from_bits(0xFFC0_0000), F32), Ok(0x7FC0_0000));
    assert_eq!(f32_1(&[0x8C], 0.0, F32), Ok(0x8000_0000));
    assert_eq!(f64_1(&[0x9A], 0.0, F64), Ok(0x8000_0000_0000_0000));
    assert_eq!(f64_2(0xA6, 2.0, -1.0, F64), Ok((-2.0f64).to_bits()));
}

#[test]
fn float_rounding() {
    let b32 = |x: f32| Ok(x.to_bits() as u64);
    let b64 = |x: f64| Ok(x.to_bits());
    // nearest: ties to even, the sign of a zero result is the input's.
    assert_eq!(f32_1(&[0x90], 0.5, F32), b32(0.0));
    assert_eq!(f32_1(&[0x90], 1.5, F32), b32(2.0));
    assert_eq!(f32_1(&[0x90], 2.5, F32), b32(2.0));
    assert_eq!(f32_1(&[0x90], -0.5, F32), Ok(0x8000_0000));
    assert_eq!(f32_1(&[0x90], -1.5, F32), b32(-2.0));
    assert_eq!(f32_1(&[0x90], 3.7, F32), b32(4.0));
    assert_eq!(f32_1(&[0x90], 8_388_609.0, F32), b32(8_388_609.0));
    assert_eq!(f64_1(&[0x9E], 2.5, F64), b64(2.0));
    assert_eq!(f64_1(&[0x9E], 3.5, F64), b64(4.0));
    assert_eq!(f64_1(&[0x9E], -3.3, F64), b64(-3.0));
    assert_eq!(f64_1(&[0x9E], -0.0, F64), Ok(0x8000_0000_0000_0000));
    assert_eq!(f64_1(&[0x9E], -0.2, F64), Ok(0x8000_0000_0000_0000));
    assert_eq!(f64_1(&[0x9E], 4_503_599_627_370_497.0, F64), b64(4_503_599_627_370_497.0));
    assert_eq!(f64_1(&[0x9E], f64::INFINITY, F64), b64(f64::INFINITY));
    // trunc, ceil, floor keep the sign of zero.
    assert_eq!(f32_1(&[0x8F], -0.7, F32), Ok(0x8000_0000));
    assert_eq!(f64_1(&[0x9B], -0.5, F64), Ok(0x8000_0000_0000_0000));
    assert_eq!(f64_1(&[0x9C], -0.5, F64), b64(-1.0));
    assert_eq!(f64_1(&[0x9F], 2.25, F64), b64(1.5));
    assert!(is_nan32(f32_1(&[0x91], -1.0, F32)));
    assert_eq!(f64_2(0xA0, 0.1, 0.2, F64), Ok(0x3FD3_3333_3333_3334));
    assert_eq!(f64_2(0xA3, 1.0, 0.0, F64), b64(f64::INFINITY));
}

#[test]
fn float_comparisons() {
    assert_eq!(f32_2(0x5B, f32::NAN, f32::NAN, I32), u(0));
    assert_eq!(f32_2(0x5C, f32::NAN, f32::NAN, I32), u(1));
    assert_eq!(f32_2(0x5D, f32::NAN, 1.0, I32), u(0));
    assert_eq!(f32_2(0x60, f32::NAN, 1.0, I32), u(0));
    assert_eq!(f32_2(0x5B, -0.0, 0.0, I32), u(1));
    assert_eq!(f64_2(0x61, -0.0, 0.0, I32), u(1));
    assert_eq!(f64_2(0x63, 1.0, 2.0, I32), u(1));
    assert_eq!(f64_2(0x66, f64::NAN, f64::NAN, I32), u(0));
    assert_eq!(f64_2(0x62, f64::NAN, 1.0, I32), u(1));
}

#[test]
fn trapping_truncations() {
    assert_eq!(f32_1(&[0xA8], -2_147_483_648.0, I32), u(i32::MIN));
    assert_eq!(f32_1(&[0xA8], 2_147_483_648.0, I32), Err(IntegerOverflow));
    assert_eq!(f32_1(&[0xA8], -2_147_483_904.0, I32), Err(IntegerOverflow));
    assert_eq!(f32_1(&[0xA8], f32::NAN, I32), Err(InvalidConversion));
    assert_eq!(f64_1(&[0xAA], -2_147_483_648.9, I32), u(i32::MIN));
    assert_eq!(f64_1(&[0xAA], 2_147_483_647.9, I32), u(i32::MAX));
    assert_eq!(f64_1(&[0xAA], -2_147_483_649.0, I32), Err(IntegerOverflow));
    assert_eq!(f64_1(&[0xAB], -0.9, I32), u(0));
    assert_eq!(f64_1(&[0xAB], -1.0, I32), Err(IntegerOverflow));
    assert_eq!(f64_1(&[0xAB], 4_294_967_295.9, I32), u(-1));
    assert_eq!(f64_1(&[0xAB], 4_294_967_296.0, I32), Err(IntegerOverflow));
    assert_eq!(f32_1(&[0xA9], f32::INFINITY, I32), Err(IntegerOverflow));
    assert_eq!(f64_1(&[0xB0], -9_223_372_036_854_775_808.0, I64), l(i64::MIN));
    assert_eq!(f64_1(&[0xB0], 9_223_372_036_854_775_808.0, I64), Err(IntegerOverflow));
    assert_eq!(f64_1(&[0xB0], f64::NAN, I64), Err(InvalidConversion));
    assert_eq!(f32_1(&[0xAE], -9_223_372_036_854_775_808.0, I64), l(i64::MIN));
    assert_eq!(f64_1(&[0xB1], 18_446_744_073_709_549_568.0, I64), Ok(18_446_744_073_709_549_568));
    assert_eq!(f64_1(&[0xB1], 18_446_744_073_709_551_616.0, I64), Err(IntegerOverflow));
    assert_eq!(f32_1(&[0xAF], -0.5, I64), l(0));
}

#[test]
fn saturating_truncations() {
    assert_eq!(f32_1(&[0xFC, 0], f32::NAN, I32), u(0));
    assert_eq!(f32_1(&[0xFC, 0], 3e9, I32), u(i32::MAX));
    assert_eq!(f32_1(&[0xFC, 0], -3e9, I32), u(i32::MIN));
    assert_eq!(f32_1(&[0xFC, 1], -1.5, I32), u(0));
    assert_eq!(f64_1(&[0xFC, 3], 1e20, I32), u(-1));
    assert_eq!(f64_1(&[0xFC, 2], -2_147_483_648.5, I32), u(i32::MIN));
    assert_eq!(f32_1(&[0xFC, 4], f32::NEG_INFINITY, I64), l(i64::MIN));
    assert_eq!(f32_1(&[0xFC, 5], 1e30, I64), l(-1));
    assert_eq!(f64_1(&[0xFC, 6], f64::INFINITY, I64), l(i64::MAX));
    assert_eq!(f64_1(&[0xFC, 7], f64::NEG_INFINITY, I64), l(0));
    assert_eq!(f64_1(&[0xFC, 7], f64::NAN, I64), l(0));
}

#[test]
fn conversions_and_reinterpretations() {
    let b32 = |x: f32| Ok(x.to_bits() as u64);
    let b64 = |x: f64| Ok(x.to_bits());
    assert_eq!(run(&[0xA7], &[Value::I64(0x1_0000_0005)], I32), u(5));
    assert_eq!(run(&[0xAC], &[Value::I32(-1)], I64), l(-1));
    assert_eq!(run(&[0xAD], &[Value::I32(-1)], I64), l(4_294_967_295));
    // 16777217 lies halfway between 16777216 and 16777218: ties to even.
    assert_eq!(run(&[0xB2], &[Value::I32(16_777_217)], F32), b32(16_777_216.0));
    assert_eq!(run(&[0xB3], &[Value::I32(-1)], F32), b32(4_294_967_296.0));
    assert_eq!(run(&[0xB4], &[Value::I64(16_777_219)], F32), b32(16_777_220.0));
    assert_eq!(run(&[0xB5], &[Value::I64(-1)], F32), b32(18_446_744_073_709_551_616.0));
    assert_eq!(run(&[0xB8], &[Value::I32(-1)], F64), b64(4_294_967_295.0));
    assert_eq!(run(&[0xB9], &[Value::I64(9_007_199_254_740_993)], F64), b64(9_007_199_254_740_992.0));
    assert_eq!(run(&[0xBA], &[Value::I64(-1)], F64), b64(18_446_744_073_709_551_616.0));
    // 1 + 2^-24 lies halfway between 1 and 1 + 2^-23: ties to even gives 1.
    assert_eq!(run(&[0xB6], &[Value::F64(f64::from_bits(0x3FF0_0000_1000_0000))], F32), b32(1.0));
    assert_eq!(run(&[0xBB], &[Value::F32(1.5)], F64), b64(1.5));
    assert_eq!(run(&[0xBC], &[Value::F32(-0.0)], I32), Ok(0x8000_0000));
    assert_eq!(run(&[0xBF], &[Value::I64(0x7FF0_0000_0000_0000)], F64), b64(f64::INFINITY));
    assert_eq!(run(&[0xBE], &[Value::I32(0x3F80_0000)], F32), b32(1.0));
    assert_eq!(run(&[0xBD], &[Value::F64(-2.0)], I64), Ok(0xC000_0000_0000_0000));
}
