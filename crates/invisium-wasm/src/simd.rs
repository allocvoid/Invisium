//! Fixed-width SIMD (the 0xFD prefix) on interpreter slots. A `v128` takes two slots, the
//! low 64 bits first; lane 0 is in the lowest bits, as it is first in memory. Portable
//! code over `u128` and lane arrays: no `std::arch`, no `unsafe`.

use crate::code::{FuncCode, Op};
use crate::mem::Held;
use crate::ops::{self, Simd};
use crate::store::Store;
use crate::simd_arith as arith;
use crate::value::{Trap, TrapKind};

/// Pops a `v128`.
#[inline(always)]
pub(crate) fn pop(s: &mut Vec<u64>) -> u128 {
    let hi = s.pop().unwrap_or(0);
    let lo = s.pop().unwrap_or(0);
    u128::from(lo) | (u128::from(hi) << 64)
}

#[inline(always)]
pub(crate) fn push(s: &mut Vec<u64>, v: u128) {
    s.push(v as u64);
    s.push((v >> 64) as u64);
}

/// The `v128` on top, left in place.
#[inline(always)]
pub(crate) fn top(s: &[u64]) -> u128 {
    let n = s.len();
    match s.get(n.saturating_sub(2)..) {
        Some([lo, hi]) => u128::from(*lo) | (u128::from(*hi) << 64),
        _ => 0,
    }
}

/// Replaces the `v128` on top.
#[inline(always)]
pub(crate) fn set_top(s: &mut [u64], v: u128) {
    let n = s.len();
    if let Some([lo, hi]) = s.get_mut(n.saturating_sub(2)..) {
        *lo = v as u64;
        *hi = (v >> 64) as u64;
    }
}

#[inline(always)]
fn pop1(s: &mut Vec<u64>) -> u64 {
    s.pop().unwrap_or(0)
}

/// Repeats the low `bits` of `x` across the vector.
fn splat(x: u64, bits: u32) -> u128 {
    let mask = if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
    let lane = u128::from(x & mask);
    (0..128 / bits).fold(0u128, |v, i| v | (lane << (i * bits)))
}

/// Runs a SIMD instruction without immediates. Out of line, like the other SIMD entry
/// points, so the interpreter loop keeps its scalar code compact.
#[inline(never)]
pub(crate) fn exec(op: u8, s: &mut Vec<u64>) {
    match ops::simd(u32::from(op)) {
        Some(Simd::Splat(_)) => {
            let x = pop1(s);
            let bits = match op {
                0x0F => 8,
                0x10 => 16,
                0x11 | 0x13 => 32,
                _ => 64,
            };
            push(s, splat(x, bits));
        }
        Some(Simd::Test) => {
            let a = pop(s);
            s.push(u64::from(arith::test(op, a)));
        }
        Some(Simd::Shift) => {
            let n = pop1(s) as u32;
            let a = top(s);
            set_top(s, arith::shift(op, a, n));
        }
        Some(Simd::Unary) => {
            let a = top(s);
            set_top(s, arith::unary(op, a));
        }
        Some(Simd::Binary) => {
            let b = pop(s);
            let a = top(s);
            set_top(s, arith::binary(op, a, b));
        }
        Some(Simd::Ternary) => {
            let c = pop(s);
            let b = pop(s);
            let a = top(s);
            set_top(s, (a & c) | (b & !c)); // bitselect
        }
        _ => {}
    }
}

/// `i8x16.shuffle` with the 16 lane indices packed in `mask` (each below 32).
#[inline(never)]
pub(crate) fn shuffle(s: &mut Vec<u64>, mask: u128) {
    let b = pop(s).to_le_bytes();
    let a = top(s).to_le_bytes();
    let m = mask.to_le_bytes();
    let out: [u8; 16] = std::array::from_fn(|i| {
        let k = m[i] as usize;
        if k < 16 { a.get(k) } else { b.get(k - 16) }.copied().unwrap_or(0)
    });
    set_top(s, u128::from_le_bytes(out));
}

/// Lane extract (pushes a scalar) or replace (pops one), lane index validated.
#[inline(never)]
pub(crate) fn lane(op: u8, lane: u8, s: &mut Vec<u64>) {
    let bits: u32 = match op {
        0x15..=0x17 => 8,
        0x18..=0x1A => 16,
        0x1B | 0x1C | 0x1F | 0x20 => 32,
        _ => 64,
    };
    let sh = (u32::from(lane) * bits) & 127;
    let mask = if bits == 64 { u128::from(u64::MAX) } else { (1u128 << bits) - 1 };
    match op {
        0x17 | 0x1A | 0x1C | 0x1E | 0x20 | 0x22 => {
            let x = u128::from(pop1(s)) & mask;
            let v = top(s);
            set_top(s, (v & !(mask << sh)) | (x << sh));
        }
        _ => {
            let raw = ((pop(s) >> sh) & mask) as u64;
            s.push(match op {
                0x15 => u64::from(raw as u8 as i8 as i32 as u32),
                0x18 => u64::from(raw as u16 as i16 as i32 as u32),
                _ => raw,
            });
        }
    }
}

fn oob() -> Trap {
    Trap::new(TrapKind::MemoryOutOfBounds, "out of bounds memory access")
}

/// The `size` bytes at `addr + offset`, the address computed in 64 bits.
#[inline(always)]
fn range(addr: u64, offset: u32, size: usize, len: usize) -> Result<std::ops::Range<usize>, Trap> {
    let ea = usize::try_from(u64::from(addr as u32) + u64::from(offset)).map_err(|_| oob())?;
    let end = ea.checked_add(size).filter(|e| *e <= len).ok_or_else(oob)?;
    Ok(ea..end)
}

/// Little-endian bytes of `size` at an address, zero-extended.
fn read(bytes: &[u8], addr: u64, offset: u32, size: usize) -> Result<u128, Trap> {
    let r = range(addr, offset, size, bytes.len())?;
    let mut buf = [0u8; 16];
    if let (Some(dst), Some(src)) = (buf.get_mut(..size), bytes.get(r)) {
        dst.copy_from_slice(src);
    }
    Ok(u128::from_le_bytes(buf))
}

fn write(bytes: &mut [u8], addr: u64, offset: u32, size: usize, v: u128) -> Result<(), Trap> {
    let r = range(addr, offset, size, bytes.len())?;
    let le = v.to_le_bytes();
    if let (Some(dst), Some(src)) = (bytes.get_mut(r), le.get(..size)) {
        dst.copy_from_slice(src);
    }
    Ok(())
}

/// Widens 64 bits of `half` lanes of `from` bits into lanes of twice the width.
pub(crate) fn widen(raw: u64, from: u32, signed: bool) -> u128 {
    let to = from * 2;
    let mask = (1u128 << to) - 1;
    (0..64 / from).fold(0u128, |v, i| {
        let x = raw >> (i * from);
        let x = match (from, signed) {
            (8, true) => x as u8 as i8 as i128,
            (8, false) => i128::from(x as u8),
            (16, true) => x as u16 as i16 as i128,
            (16, false) => i128::from(x as u16),
            (_, true) => x as u32 as i32 as i128,
            (_, false) => i128::from(x as u32),
        };
        v | ((x as u128 & mask) << (i * to))
    })
}

/// SIMD loads and stores other than the lane forms.
#[inline(never)]
pub(crate) fn mem(op: u8, offset: u32, bytes: &mut [u8], s: &mut Vec<u64>) -> Result<(), Trap> {
    if op == 0x0B {
        let v = pop(s);
        let addr = pop1(s);
        return write(bytes, addr, offset, 16, v);
    }
    let addr = pop1(s);
    let v = match op {
        0x00 => read(bytes, addr, offset, 16)?,
        0x01..=0x06 => {
            let raw = read(bytes, addr, offset, 8)? as u64;
            let from = 8 << ((op - 1) / 2);
            widen(raw, from, op % 2 == 1)
        }
        0x07 => splat(read(bytes, addr, offset, 1)? as u64, 8),
        0x08 => splat(read(bytes, addr, offset, 2)? as u64, 16),
        0x09 => splat(read(bytes, addr, offset, 4)? as u64, 32),
        0x0A => splat(read(bytes, addr, offset, 8)? as u64, 64),
        0x5C => read(bytes, addr, offset, 4)?,
        _ => read(bytes, addr, offset, 8)?, // 0x5D load64_zero
    };
    push(s, v);
    Ok(())
}

/// `v128.loadN_lane` (0x54..=0x57) and `v128.storeN_lane` (0x58..=0x5B).
#[inline(never)]
pub(crate) fn mem_lane(op: u8, lane: u8, offset: u32, bytes: &mut [u8], s: &mut Vec<u64>) -> Result<(), Trap> {
    let size = 1usize << (op.wrapping_sub(0x54) % 4);
    let bits = size as u32 * 8;
    let sh = (u32::from(lane) * bits) & 127;
    let mask = if bits == 64 { u128::from(u64::MAX) } else { (1u128 << bits) - 1 };
    let v = pop(s);
    let addr = pop1(s);
    if op >= 0x58 {
        return write(bytes, addr, offset, size, (v >> sh) & mask);
    }
    let x = read(bytes, addr, offset, size)?;
    push(s, (v & !(mask << sh)) | (x << sh));
    Ok(())
}

impl Store {
    /// The `v128` instructions, then the other memory and table instructions: out of the
    /// interpreter loop, so the loop's scalar code stays as compact as before W4.
    #[inline(never)]
    pub(crate) fn exec_rest(&mut self, op: Op, base: usize, inst: u32, code: &FuncCode, held: &mut Held) -> Result<(), Trap> {
        match op {
        Op::Simd(o) => exec(o, &mut self.stack),
        Op::DropV => {
            let n = self.stack.len().saturating_sub(2);
            self.stack.truncate(n);
        }
        Op::SelectV => {
            let c = self.stack.pop().unwrap_or(0) as u32;
            let b = pop(&mut self.stack);
            if c == 0 {
                set_top(&mut self.stack, b);
            }
        }
        Op::LocalGetV(x) => {
            let at = base + x as usize;
            let v = self.stack.get(at..at + 2).map_or([0, 0], |s| [s[0], s[1]]);
            self.stack.extend_from_slice(&v);
        }
        Op::LocalSetV(x) | Op::LocalTeeV(x) => {
            let v = top(&self.stack);
            if matches!(op, Op::LocalSetV(_)) {
                let n = self.stack.len().saturating_sub(2);
                self.stack.truncate(n);
            }
            let at = base + x as usize;
            if let Some(s) = self.stack.get_mut(at..at + 2) {
                s.copy_from_slice(&[v as u64, (v >> 64) as u64]);
            }
        }
        Op::GlobalGetV(x) => {
            let g = self.instances.get(inst as usize).and_then(|i| i.globals.get(x as usize));
            let v = g.and_then(|g| self.globals.get(g.0 as usize)).map_or(0, |g| g.value);
            push(&mut self.stack, v);
        }
        Op::GlobalSetV(x) => {
            let v = pop(&mut self.stack);
            let g = self.instances.get(inst as usize).and_then(|i| i.globals.get(x as usize)).copied();
            if let Some(g) = g.and_then(|g| self.globals.get_mut(g.0 as usize)) {
                g.value = v;
            }
        }
        Op::V128Const(i) => push(&mut self.stack, code.v128(i)),
        Op::Shuffle(i) => shuffle(&mut self.stack, code.v128(i)),
        Op::SimdLane { op, lane } => self::lane(op, lane, &mut self.stack),
        Op::SimdMem { op, offset } => mem(op, offset, &mut held.bytes, &mut self.stack)?,
        Op::SimdMemLane { op, lane, offset } => mem_lane(op, lane, offset, &mut held.bytes, &mut self.stack)?,
            other => return self.exec_data(other, inst, held, code),
        }
        Ok(())
    }
}
