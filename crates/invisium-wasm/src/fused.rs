//! Fused instructions: the common short sequences of compiled code (`local.get`, small
//! constants, a non-trapping integer operator, `local.set` / `local.tee`, `br_if`) become
//! one op, so the loop dispatches once for them. The translator fuses only ops no branch
//! can land between (`Translator::label`), and only while every local index fits the
//! op's field; anything else keeps the plain ops. A fused op does what its parts do, in
//! the same order: operands are read before the destination is written.

use crate::code::{Op, Translator};

/// In a fused op's destination local: also leave the value on the stack (`local.tee`).
pub(crate) const TEE: u16 = 0x8000;

/// Whether `op` (an opcode 0x45..=0xC4) is an operator `bin` computes: the integer
/// comparisons and the integer arithmetic that cannot trap.
pub(crate) fn is_bin(op: u8) -> bool {
    matches!(op, 0x46..=0x4F | 0x51..=0x5A | 0x6A..=0x6C | 0x71..=0x78 | 0x7C..=0x7E | 0x83..=0x8A)
}

fn is_cmp(op: u8) -> bool {
    matches!(op, 0x46..=0x4F | 0x51..=0x5A)
}

/// The operators whose operands may be swapped.
fn is_commutative(op: u8) -> bool {
    matches!(op, 0x46 | 0x47 | 0x51 | 0x52 | 0x6A | 0x6C | 0x71..=0x73 | 0x7C | 0x7E | 0x83..=0x85)
}

/// Whether `op` only pushes one value: it pops nothing and writes no local, so a
/// `local.get` just before it may as well come after it.
fn pushes_one(op: Op) -> bool {
    matches!(
        op,
        Op::LocalGet(_) | Op::Const(_) | Op::ConstS(_) | Op::ConstX(_) | Op::BinLL { .. } | Op::BinLK { .. } | Op::LoadL { .. } | Op::GlobalGet(_)
    )
}

fn is_i64(op: u8) -> bool {
    matches!(op, 0x51..=0x5A | 0x7C..=0x8A)
}

/// Integer operator `op` (see `is_bin`) on slot values: an i32 operator reads the low 32
/// bits and gives a zero-extended result, as the stack keeps i32 values.
#[inline(always)]
pub(crate) fn bin(op: u8, a: u64, b: u64) -> u64 {
    let (x, y) = (a as u32, b as u32);
    let r32 = |v: u32| u64::from(v);
    let t = |c: bool| u64::from(c);
    match op {
        0x46 => t(x == y),
        0x47 => t(x != y),
        0x48 => t((x as i32) < y as i32),
        0x49 => t(x < y),
        0x4A => t(x as i32 > y as i32),
        0x4B => t(x > y),
        0x4C => t(x as i32 <= y as i32),
        0x4D => t(x <= y),
        0x4E => t(x as i32 >= y as i32),
        0x4F => t(x >= y),
        0x51 => t(a == b),
        0x52 => t(a != b),
        0x53 => t((a as i64) < b as i64),
        0x54 => t(a < b),
        0x55 => t(a as i64 > b as i64),
        0x56 => t(a > b),
        0x57 => t(a as i64 <= b as i64),
        0x58 => t(a <= b),
        0x59 => t(a as i64 >= b as i64),
        0x5A => t(a >= b),
        0x6A => r32(x.wrapping_add(y)),
        0x6B => r32(x.wrapping_sub(y)),
        0x6C => r32(x.wrapping_mul(y)),
        0x71 => r32(x & y),
        0x72 => r32(x | y),
        0x73 => r32(x ^ y),
        0x74 => r32(x.wrapping_shl(y)),
        0x75 => r32((x as i32).wrapping_shr(y) as u32),
        0x76 => r32(x.wrapping_shr(y)),
        0x77 => r32(x.rotate_left(y % 32)),
        0x78 => r32(x.rotate_right(y % 32)),
        0x7C => a.wrapping_add(b),
        0x7D => a.wrapping_sub(b),
        0x7E => a.wrapping_mul(b),
        0x83 => a & b,
        0x84 => a | b,
        0x85 => a ^ b,
        0x86 => a.wrapping_shl(y),
        0x87 => (a as i64).wrapping_shr(y) as u64,
        0x88 => a.wrapping_shr(y),
        0x89 => a.rotate_left((b % 64) as u32),
        0x8A => a.rotate_right((b % 64) as u32),
        _ => 0, // never emitted
    }
}

/// The value of a fused constant operand: stored as an i32 and sign-extended, which is
/// the i64 constant itself and has the i32 constant's low 32 bits.
#[inline(always)]
pub(crate) fn kval(k: u32) -> u64 {
    k as i32 as i64 as u64
}

/// The constant of a `Const` / `ConstS` op as a fused operand of `op`, when it has one.
fn konst_of(last: Op, op: u8) -> Option<u32> {
    match last {
        Op::Const(k) if !is_i64(op) || k <= i32::MAX as u32 => Some(k),
        Op::ConstS(k) if is_i64(op) => Some(k as u32),
        _ => None,
    }
}

fn local16(x: u32) -> Option<u16> {
    u16::try_from(x).ok()
}

/// A destination local with room for the `TEE` flag.
fn dest(x: u32, tee: bool) -> Option<u16> {
    let d = u16::try_from(x).ok().filter(|d| *d < TEE)?;
    Some(if tee { d | TEE } else { d })
}

impl Translator<'_> {
    /// Whether the ops from `i` on may be replaced by one: no branch lands after `i`.
    fn free_from(&self, i: usize) -> bool {
        self.label as usize <= i
    }

    /// The last `n` ops, when they may be fused with the op being translated.
    fn tail<const N: usize>(&self) -> Option<[Op; N]> {
        let len = self.code.ops.len();
        let i = len.checked_sub(N)?;
        if !self.free_from(i) {
            return None;
        }
        self.code.ops.get(i..)?.try_into().ok()
    }

    /// Replaces the last `n` ops by `op`.
    fn replace(&mut self, n: usize, op: Op) {
        let len = self.code.ops.len().saturating_sub(n);
        self.code.ops.truncate(len);
        self.emit(op);
    }

    /// Emits integer operator `op` (see `is_bin`), fused with the `local.get`s and
    /// constant before it.
    pub(crate) fn emit_bin(&mut self, op: u8) {
        if let Some([Op::LocalGet(a), Op::LocalGet(b)]) = self.tail::<2>() {
            if let (Some(a), Some(b)) = (local16(a), local16(b)) {
                return self.replace(2, Op::BinLL { op, a, b });
            }
        }
        if let Some([Op::LocalGet(a), last]) = self.tail::<2>() {
            if let (Some(a), Some(k)) = (local16(a), konst_of(last, op)) {
                return self.replace(2, Op::BinLK { op, a, k });
            }
        }
        if let Some([last]) = self.tail::<1>() {
            if let Some(k) = konst_of(last, op) {
                return self.replace(1, Op::NumK { op, k });
            }
            if let Op::LocalGet(b) = last {
                return self.replace(1, Op::BinSL { op, b });
            }
        }
        // `local.get a; <push>; op` with `op` commutative: `<push>; (a op top)`.
        if let Some([Op::LocalGet(a), last]) = self.tail::<2>() {
            if is_commutative(op) && pushes_one(last) {
                self.replace(2, last);
                return self.emit(Op::BinSL { op, b: a });
            }
        }
        self.emit(Op::Bin(op));
    }

    /// Emits `local.set x` (`local.tee x` when `tee`) of a one-slot local, fused with the
    /// op before it when that op computes the value.
    pub(crate) fn emit_set(&mut self, x: u32, tee: bool) {
        let fused = match (self.tail::<1>(), dest(x, tee)) {
            (Some([last]), Some(d)) => match last {
                Op::BinLL { op, a, b } => Some(Op::BinLLS { op, a, b, d }),
                Op::BinLK { op, a, k } => i16::try_from(k as i32).ok().map(|k| Op::BinLKS { op, a, d, k }),
                Op::BinSL { op, b } => local16(b).map(|b| Op::BinSLS { op, b, d }),
                Op::NumK { op, k } => Some(Op::NumKS { op, d, k }),
                Op::Bin(op) => Some(Op::BinS { op, d }),
                Op::LocalGet(a) if !tee => local16(a).map(|a| Op::Copy { a, d }),
                Op::Const(k) if !tee => Some(Op::SetK { d, k }),
                _ => None,
            },
            _ => None,
        };
        match fused {
            Some(op) => self.replace(1, op),
            None => self.emit(if tee { Op::LocalTee(x) } else { Op::LocalSet(x) }),
        }
    }

    /// A `br_if` to `to` that leaves the stack as it is, fused with the comparison or
    /// `i32.eqz` before it; returns the fused op's position.
    pub(crate) fn fuse_br_if(&mut self, to: u32) -> Option<u32> {
        let op = match self.tail::<1>()? {
            [Op::Bin(op)] if is_cmp(op) => Op::BrIfCmp { op, to },
            [Op::Num(0x45)] => Op::BrUnless(to),
            _ => return None,
        };
        self.replace(1, op);
        u32::try_from(self.code.ops.len().checked_sub(1)?).ok()
    }
}
