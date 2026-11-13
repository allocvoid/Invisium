//! Opcode tables for the instructions whose typing is a fixed signature (spec 3.3.1, 3.3.7).

use crate::types::ValType::{self, F32, F64, I32, I64};

/// `[inputs] -> [output]` of a numeric instruction 0x45..=0xC4.
pub(crate) fn numeric(op: u8) -> Option<(&'static [ValType], ValType)> {
    const I32_1: &[ValType] = &[I32];
    const I32_2: &[ValType] = &[I32, I32];
    const I64_1: &[ValType] = &[I64];
    const I64_2: &[ValType] = &[I64, I64];
    const F32_1: &[ValType] = &[F32];
    const F32_2: &[ValType] = &[F32, F32];
    const F64_1: &[ValType] = &[F64];
    const F64_2: &[ValType] = &[F64, F64];
    Some(match op {
        0x45 => (I32_1, I32),          // i32.eqz
        0x46..=0x4F => (I32_2, I32),   // i32 comparisons
        0x50 => (I64_1, I32),          // i64.eqz
        0x51..=0x5A => (I64_2, I32),   // i64 comparisons
        0x5B..=0x60 => (F32_2, I32),   // f32 comparisons
        0x61..=0x66 => (F64_2, I32),   // f64 comparisons
        0x67..=0x69 => (I32_1, I32),   // i32 clz ctz popcnt
        0x6A..=0x78 => (I32_2, I32),   // i32 add .. rotr
        0x79..=0x7B => (I64_1, I64),   // i64 clz ctz popcnt
        0x7C..=0x8A => (I64_2, I64),   // i64 add .. rotr
        0x8B..=0x91 => (F32_1, F32),   // f32 abs .. sqrt
        0x92..=0x98 => (F32_2, F32),   // f32 add .. copysign
        0x99..=0x9F => (F64_1, F64),   // f64 abs .. sqrt
        0xA0..=0xA6 => (F64_2, F64),   // f64 add .. copysign
        0xA7 => (I64_1, I32),          // i32.wrap_i64
        0xA8 | 0xA9 => (F32_1, I32),   // i32.trunc_f32_s/u
        0xAA | 0xAB => (F64_1, I32),   // i32.trunc_f64_s/u
        0xAC | 0xAD => (I32_1, I64),   // i64.extend_i32_s/u
        0xAE | 0xAF => (F32_1, I64),   // i64.trunc_f32_s/u
        0xB0 | 0xB1 => (F64_1, I64),   // i64.trunc_f64_s/u
        0xB2 | 0xB3 => (I32_1, F32),   // f32.convert_i32_s/u
        0xB4 | 0xB5 => (I64_1, F32),   // f32.convert_i64_s/u
        0xB6 => (F64_1, F32),          // f32.demote_f64
        0xB7 | 0xB8 => (I32_1, F64),   // f64.convert_i32_s/u
        0xB9 | 0xBA => (I64_1, F64),   // f64.convert_i64_s/u
        0xBB => (F32_1, F64),          // f64.promote_f32
        0xBC => (F32_1, I32),          // i32.reinterpret_f32
        0xBD => (F64_1, I64),          // i64.reinterpret_f64
        0xBE => (I32_1, F32),          // f32.reinterpret_i32
        0xBF => (I64_1, F64),          // f64.reinterpret_i64
        0xC0 | 0xC1 => (I32_1, I32),   // i32.extend8_s, i32.extend16_s
        0xC2..=0xC4 => (I64_1, I64),   // i64.extend8_s/16_s/32_s
        _ => return None,
    })
}

/// `[input] -> [output]` of the saturating truncations, 0xFC 0..=7.
pub(crate) fn trunc_sat(sub: u32) -> Option<(ValType, ValType)> {
    Some(match sub {
        0 | 1 => (F32, I32),
        2 | 3 => (F64, I32),
        4 | 5 => (F32, I64),
        6 | 7 => (F64, I64),
        _ => return None,
    })
}

/// A load or store 0x28..=0x3E: (value type, natural alignment as log2, is_store).
pub(crate) fn memory_access(op: u8) -> Option<(ValType, u32, bool)> {
    Some(match op {
        0x28 => (I32, 2, false),
        0x29 => (I64, 3, false),
        0x2A => (F32, 2, false),
        0x2B => (F64, 3, false),
        0x2C | 0x2D => (I32, 0, false),
        0x2E | 0x2F => (I32, 1, false),
        0x30 | 0x31 => (I64, 0, false),
        0x32 | 0x33 => (I64, 1, false),
        0x34 | 0x35 => (I64, 2, false),
        0x36 => (I32, 2, true),
        0x37 => (I64, 3, true),
        0x38 => (F32, 2, true),
        0x39 => (F64, 3, true),
        0x3A => (I32, 0, true),
        0x3B => (I32, 1, true),
        0x3C => (I64, 0, true),
        0x3D => (I64, 1, true),
        0x3E => (I64, 2, true),
        _ => return None,
    })
}

/// The proposal behind an opcode this engine rejects, if any.
pub(crate) fn unsupported(op: u8) -> Option<&'static str> {
    use crate::types::{EH, GC, SIMD, TAIL_CALL, THREADS, TYPED_REFS};
    Some(match op {
        0x06..=0x0A | 0x18 | 0x19 | 0x1F => EH,
        0x12 | 0x13 => TAIL_CALL,
        // call_ref, return_call_ref, ref.as_non_null, br_on_null, br_on_non_null
        0x14 | 0x15 | 0xD4 | 0xD5 | 0xD6 => TYPED_REFS,
        // ref.eq and the 0xFB prefix
        0xD3 | 0xFB => GC,
        0xFD => SIMD,
        0xFE => THREADS,
        _ => return None,
    })
}
