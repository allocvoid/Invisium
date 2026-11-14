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
    use crate::types::{EH, GC, TAIL_CALL, THREADS, TYPED_REFS};
    Some(match op {
        0x06..=0x0A | 0x18 | 0x19 | 0x1F => EH,
        0x12 | 0x13 => TAIL_CALL,
        // call_ref, return_call_ref, ref.as_non_null, br_on_null, br_on_non_null
        0x14 | 0x15 | 0xD4 | 0xD5 | 0xD6 => TYPED_REFS,
        // ref.eq and the 0xFB prefix
        0xD3 | 0xFB => GC,
        0xFE => THREADS,
        _ => return None,
    })
}

/// The typing shape of a fixed-width SIMD instruction, 0xFD 0x00..=0xFF (the finished
/// proposal; its opcode numbers are those of the specification's binary format 5.4.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Simd {
    /// `[i32] -> [v128]`, memarg with this natural alignment (log2).
    Load(u32),
    /// `[i32 v128] -> []`.
    Store(u32),
    /// `[i32 v128] -> [v128]`, memarg then a lane index below `lanes`.
    LoadLane(u32, u8),
    /// `[i32 v128] -> []`, memarg then a lane index.
    StoreLane(u32, u8),
    /// `v128.const`: 16 immediate bytes.
    Const,
    /// `i8x16.shuffle`: 16 lane indices, each below 32.
    Shuffle,
    /// `[t] -> [v128]`.
    Splat(ValType),
    /// `[v128] -> [t]`, a lane index below `lanes`.
    Extract(ValType, u8),
    /// `[v128 t] -> [v128]`, a lane index below `lanes`.
    Replace(ValType, u8),
    /// `[v128] -> [v128]`.
    Unary,
    /// `[v128 v128] -> [v128]`.
    Binary,
    /// `[v128 v128 v128] -> [v128]` (bitselect).
    Ternary,
    /// `[v128] -> [i32]` (any_true, all_true, bitmask).
    Test,
    /// `[v128 i32] -> [v128]`.
    Shift,
}

pub(crate) fn simd(sub: u32) -> Option<Simd> {
    use Simd::*;
    Some(match sub {
        0x00 => Load(4),
        0x01..=0x06 => Load(3),
        0x07 => Load(0),
        0x08 => Load(1),
        0x09 => Load(2),
        0x0A => Load(3),
        0x0B => Store(4),
        0x0C => Const,
        0x0D => Shuffle,
        0x0E => Binary, // i8x16.swizzle
        0x0F..=0x11 => Splat(I32),
        0x12 => Splat(I64),
        0x13 => Splat(F32),
        0x14 => Splat(F64),
        0x15 | 0x16 => Extract(I32, 16),
        0x17 => Replace(I32, 16),
        0x18 | 0x19 => Extract(I32, 8),
        0x1A => Replace(I32, 8),
        0x1B => Extract(I32, 4),
        0x1C => Replace(I32, 4),
        0x1D => Extract(I64, 2),
        0x1E => Replace(I64, 2),
        0x1F => Extract(F32, 4),
        0x20 => Replace(F32, 4),
        0x21 => Extract(F64, 2),
        0x22 => Replace(F64, 2),
        0x23..=0x4C => Binary, // comparisons
        0x4D => Unary,         // v128.not
        0x4E..=0x51 => Binary, // and andnot or xor
        0x52 => Ternary,       // bitselect
        0x53 => Test,          // any_true
        0x54 => LoadLane(0, 16),
        0x55 => LoadLane(1, 8),
        0x56 => LoadLane(2, 4),
        0x57 => LoadLane(3, 2),
        0x58 => StoreLane(0, 16),
        0x59 => StoreLane(1, 8),
        0x5A => StoreLane(2, 4),
        0x5B => StoreLane(3, 2),
        0x5C => Load(2), // load32_zero
        0x5D => Load(3), // load64_zero
        0x5E | 0x5F => Unary,
        0x60..=0x62 => Unary,
        0x63 | 0x64 => Test,
        0x65 | 0x66 => Binary,
        0x67..=0x6A => Unary,
        0x6B..=0x6D => Shift,
        0x6E..=0x73 => Binary,
        0x74 | 0x75 => Unary,
        0x76..=0x79 => Binary,
        0x7A => Unary,
        0x7B => Binary,
        0x7C..=0x81 => Unary,
        0x82 => Binary,
        0x83 | 0x84 => Test,
        0x85 | 0x86 => Binary,
        0x87..=0x8A => Unary,
        0x8B..=0x8D => Shift,
        0x8E..=0x93 => Binary,
        0x94 => Unary,
        0x95..=0x99 => Binary,
        0x9B..=0x9F => Binary,
        0xA0 | 0xA1 => Unary,
        0xA3 | 0xA4 => Test,
        0xA7..=0xAA => Unary,
        0xAB..=0xAD => Shift,
        0xAE | 0xB1 => Binary,
        0xB5..=0xBA => Binary,
        0xBC..=0xBF => Binary,
        0xC0 | 0xC1 => Unary,
        0xC3 | 0xC4 => Test,
        0xC7..=0xCA => Unary,
        0xCB..=0xCD => Shift,
        0xCE | 0xD1 => Binary,
        0xD5..=0xDF => Binary,
        0xE0 | 0xE1 | 0xE3 => Unary,
        0xE4..=0xEB => Binary,
        0xEC | 0xED | 0xEF => Unary,
        0xF0..=0xF7 => Binary,
        0xF8..=0xFF => Unary,
        _ => return None,
    })
}

/// Relaxed SIMD (0xFD 0x100..=0x113), refused as unsupported.
pub(crate) fn relaxed_simd(sub: u32) -> bool {
    (0x100..=0x113).contains(&sub)
}
