//! Helpers of the SIMD run-time tests: packing lanes by hand and running one instruction.
#![allow(dead_code)]

use super::builder::run::*;
use super::builder::*;
use invisium_wasm::*;

/// Packs lanes of `bits` each, lane 0 in the low bits (the specification's lane order).
pub fn pack(lanes: &[u64], bits: u32) -> u128 {
    let mask = if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
    lanes.iter().enumerate().fold(0, |v, (i, x)| v | (u128::from(x & mask) << (i as u32 * bits)))
}
pub fn i8s(l: [i32; 16]) -> u128 {
    pack(&l.map(|x| x as u64), 8)
}
pub fn i16s(l: [i32; 8]) -> u128 {
    pack(&l.map(|x| x as u64), 16)
}
pub fn i32s(l: [i64; 4]) -> u128 {
    pack(&l.map(|x| x as u64), 32)
}
pub fn i64s(l: [i64; 2]) -> u128 {
    pack(&l.map(|x| x as u64), 64)
}
pub fn f32s(l: [f32; 4]) -> u128 {
    pack(&l.map(|x| u64::from(x.to_bits())), 32)
}
pub fn f64s(l: [f64; 2]) -> u128 {
    pack(&l.map(|x| x.to_bits()), 64)
}
/// The f32 lanes' bits.
pub fn f32_bits(v: u128) -> [u32; 4] {
    std::array::from_fn(|i| (v >> (32 * i)) as u32)
}
pub fn f64_bits(v: u128) -> [u64; 2] {
    [v as u64, (v >> 64) as u64]
}

pub fn simd(op: u32) -> Vec<u8> {
    let mut v = vec![0xFD];
    v.extend(uleb(op as u64));
    v
}

pub fn vconst(x: u128) -> Vec<u8> {
    let mut v = vec![0xFD, 0x0C];
    v.extend(x.to_le_bytes());
    v
}

/// Runs SIMD instruction `op` (with immediate bytes `imm`) on `args`; the result has type
/// `result` (a value type byte).
pub fn run_op(op: u32, imm: &[u8], args: &[Value], result: u8) -> Value {
    let mut code = simd(op);
    code.extend_from_slice(imm);
    match apply(&code, args, result) {
        Ok(v) => v,
        Err(t) => panic!("0xfd {op:#x} trapped: {t}"),
    }
}

/// A `[v128 ...] -> [v128]` instruction without immediates.
pub fn vop(op: u32, args: &[u128]) -> u128 {
    let args: Vec<Value> = args.iter().map(|a| Value::V128(*a)).collect();
    match run_op(op, &[], &args, V128) {
        Value::V128(x) => x,
        other => panic!("not a v128: {other:?}"),
    }
}

/// The decode error kind of a function `[] -> []` with this code (an `end` is added).
pub fn code_error(params: &[u8], code: &[u8]) -> Option<ErrorKind> {
    let mut c = code.to_vec();
    c.push(END);
    decode(&func_module_env(params, &[], &c), &Limits::default()).err().map(|e| e.kind)
}
