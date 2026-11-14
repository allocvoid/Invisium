//! Numeric instructions on interpreter slots, by the specification section 4.3. Floats
//! `min`, `max` and `nearest` and the trapping conversions are written out: Rust's
//! `f32::min`/`max`/`round` differ on NaN, signed zero and ties.

use crate::value::{Trap, TrapKind};

type R = Result<(), Trap>;

#[inline(always)]
fn i32_(x: u64) -> i32 {
    x as u32 as i32
}
#[inline(always)]
fn f32_(x: u64) -> f32 {
    f32::from_bits(x as u32)
}
#[inline(always)]
fn f64_(x: u64) -> f64 {
    f64::from_bits(x)
}
#[inline(always)]
fn r32(x: i32) -> u64 {
    u64::from(x as u32)
}
#[inline(always)]
fn rf32(x: f32) -> u64 {
    u64::from(x.to_bits())
}
#[inline(always)]
fn rbool(b: bool) -> u64 {
    u64::from(b)
}

fn trap(kind: TrapKind, m: &str) -> Trap {
    Trap::new(kind, m)
}

pub(crate) fn fmin32(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        return f32::NAN;
    }
    if a == 0.0 && b == 0.0 {
        return if a.is_sign_negative() || b.is_sign_negative() { -0.0 } else { 0.0 };
    }
    if a < b { a } else { b }
}
pub(crate) fn fmax32(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        return f32::NAN;
    }
    if a == 0.0 && b == 0.0 {
        return if a.is_sign_positive() || b.is_sign_positive() { 0.0 } else { -0.0 };
    }
    if a > b { a } else { b }
}
pub(crate) fn fmin64(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        return f64::NAN;
    }
    if a == 0.0 && b == 0.0 {
        return if a.is_sign_negative() || b.is_sign_negative() { -0.0 } else { 0.0 };
    }
    if a < b { a } else { b }
}
pub(crate) fn fmax64(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        return f64::NAN;
    }
    if a == 0.0 && b == 0.0 {
        return if a.is_sign_positive() || b.is_sign_positive() { 0.0 } else { -0.0 };
    }
    if a > b { a } else { b }
}

/// Round to the nearest integer, ties to even; the sign of a zero result is the input's.
pub(crate) fn nearest64(x: f64) -> f64 {
    if !x.is_finite() || x == 0.0 {
        return x;
    }
    let t = x.trunc();
    let frac = (x - t).abs(); // exact: |x| < 2^53 here or frac is 0
    let r = if frac > 0.5 || (frac == 0.5 && (t / 2.0).trunc() * 2.0 != t) {
        t + x.signum()
    } else {
        t
    };
    r.copysign(x)
}
pub(crate) fn nearest32(x: f32) -> f32 {
    // Every f32 is exactly an f64 and the result is an integer of at most 24 bits or x itself.
    nearest64(f64::from(x)) as f32
}

/// Trapping float-to-int truncation; `lo`/`hi` are the exclusive bounds of the range.
fn trunc(x: f64, lo: f64, hi: f64) -> Result<f64, Trap> {
    if x.is_nan() {
        return Err(trap(TrapKind::InvalidConversion, "invalid conversion to integer"));
    }
    if !(x > lo && x < hi) {
        return Err(trap(TrapKind::IntegerOverflow, "integer overflow"));
    }
    Ok(x.trunc())
}
const I32_LO: f64 = -2_147_483_649.0;
const I32_HI: f64 = 2_147_483_648.0;
const U32_HI: f64 = 4_294_967_296.0;
const I64_HI: f64 = 9_223_372_036_854_775_808.0;
const U64_HI: f64 = 18_446_744_073_709_551_616.0;

fn trunc_i64_s(x: f64) -> Result<u64, Trap> {
    // -2^63 is exact and is the smallest value in range; the next f64 below it is not.
    if x == -I64_HI {
        return Ok(i64::MIN as u64);
    }
    Ok(trunc(x, -I64_HI, I64_HI)? as i64 as u64)
}

macro_rules! un {
    ($s:ident, |$a:ident| $e:expr) => {{
        debug_assert!(!$s.is_empty(), "operand stack underflow: translation bug");
        if let Some(slot) = $s.last_mut() {
            let $a = *slot;
            *slot = $e;
        }
    }};
}
macro_rules! bin {
    ($s:ident, |$a:ident, $b:ident| $e:expr) => {{
        debug_assert!($s.len() >= 2, "operand stack underflow: translation bug");
        let $b = $s.pop().unwrap_or(0);
        if let Some(slot) = $s.last_mut() {
            let $a = *slot;
            *slot = $e;
        }
    }};
}

/// Runs numeric opcode 0x45..=0xC4 on the top of `s`.
#[inline]
pub(crate) fn exec(op: u8, s: &mut Vec<u64>) -> R {
    match op {
        0x45 => un!(s, |a| rbool(a as u32 == 0)),
        0x46 => bin!(s, |a, b| rbool(a as u32 == b as u32)),
        0x47 => bin!(s, |a, b| rbool(a as u32 != b as u32)),
        0x48 => bin!(s, |a, b| rbool(i32_(a) < i32_(b))),
        0x49 => bin!(s, |a, b| rbool((a as u32) < b as u32)),
        0x4A => bin!(s, |a, b| rbool(i32_(a) > i32_(b))),
        0x4B => bin!(s, |a, b| rbool(a as u32 > b as u32)),
        0x4C => bin!(s, |a, b| rbool(i32_(a) <= i32_(b))),
        0x4D => bin!(s, |a, b| rbool(a as u32 <= b as u32)),
        0x4E => bin!(s, |a, b| rbool(i32_(a) >= i32_(b))),
        0x4F => bin!(s, |a, b| rbool(a as u32 >= b as u32)),
        0x50 => un!(s, |a| rbool(a == 0)),
        0x51 => bin!(s, |a, b| rbool(a == b)),
        0x52 => bin!(s, |a, b| rbool(a != b)),
        0x53 => bin!(s, |a, b| rbool((a as i64) < b as i64)),
        0x54 => bin!(s, |a, b| rbool(a < b)),
        0x55 => bin!(s, |a, b| rbool(a as i64 > b as i64)),
        0x56 => bin!(s, |a, b| rbool(a > b)),
        0x57 => bin!(s, |a, b| rbool(a as i64 <= b as i64)),
        0x58 => bin!(s, |a, b| rbool(a <= b)),
        0x59 => bin!(s, |a, b| rbool(a as i64 >= b as i64)),
        0x5A => bin!(s, |a, b| rbool(a >= b)),
        0x5B => bin!(s, |a, b| rbool(f32_(a) == f32_(b))),
        0x5C => bin!(s, |a, b| rbool(f32_(a) != f32_(b))),
        0x5D => bin!(s, |a, b| rbool(f32_(a) < f32_(b))),
        0x5E => bin!(s, |a, b| rbool(f32_(a) > f32_(b))),
        0x5F => bin!(s, |a, b| rbool(f32_(a) <= f32_(b))),
        0x60 => bin!(s, |a, b| rbool(f32_(a) >= f32_(b))),
        0x61 => bin!(s, |a, b| rbool(f64_(a) == f64_(b))),
        0x62 => bin!(s, |a, b| rbool(f64_(a) != f64_(b))),
        0x63 => bin!(s, |a, b| rbool(f64_(a) < f64_(b))),
        0x64 => bin!(s, |a, b| rbool(f64_(a) > f64_(b))),
        0x65 => bin!(s, |a, b| rbool(f64_(a) <= f64_(b))),
        0x66 => bin!(s, |a, b| rbool(f64_(a) >= f64_(b))),
        0x67 => un!(s, |a| u64::from((a as u32).leading_zeros())),
        0x68 => un!(s, |a| u64::from((a as u32).trailing_zeros())),
        0x69 => un!(s, |a| u64::from((a as u32).count_ones())),
        0x6A => bin!(s, |a, b| u64::from((a as u32).wrapping_add(b as u32))),
        0x6B => bin!(s, |a, b| u64::from((a as u32).wrapping_sub(b as u32))),
        0x6C => bin!(s, |a, b| u64::from((a as u32).wrapping_mul(b as u32))),
        0x6D => bin!(s, |a, b| {
            let (a, b) = (i32_(a), i32_(b));
            if b == 0 {
                return Err(trap(TrapKind::DivideByZero, "integer divide by zero"));
            }
            if a == i32::MIN && b == -1 {
                return Err(trap(TrapKind::IntegerOverflow, "integer overflow"));
            }
            r32(a / b)
        }),
        0x6E => bin!(s, |a, b| {
            if b as u32 == 0 {
                return Err(trap(TrapKind::DivideByZero, "integer divide by zero"));
            }
            u64::from(a as u32 / b as u32)
        }),
        0x6F => bin!(s, |a, b| {
            if b as u32 == 0 {
                return Err(trap(TrapKind::DivideByZero, "integer divide by zero"));
            }
            r32(i32_(a).wrapping_rem(i32_(b)))
        }),
        0x70 => bin!(s, |a, b| {
            if b as u32 == 0 {
                return Err(trap(TrapKind::DivideByZero, "integer divide by zero"));
            }
            u64::from(a as u32 % b as u32)
        }),
        0x71 => bin!(s, |a, b| a & b),
        0x72 => bin!(s, |a, b| a | b),
        0x73 => bin!(s, |a, b| a ^ b),
        0x74 => bin!(s, |a, b| u64::from((a as u32).wrapping_shl(b as u32))),
        0x75 => bin!(s, |a, b| r32(i32_(a).wrapping_shr(b as u32))),
        0x76 => bin!(s, |a, b| u64::from((a as u32).wrapping_shr(b as u32))),
        0x77 => bin!(s, |a, b| u64::from((a as u32).rotate_left(b as u32 % 32))),
        0x78 => bin!(s, |a, b| u64::from((a as u32).rotate_right(b as u32 % 32))),
        0x79 => un!(s, |a| u64::from(a.leading_zeros())),
        0x7A => un!(s, |a| u64::from(a.trailing_zeros())),
        0x7B => un!(s, |a| u64::from(a.count_ones())),
        0x7C => bin!(s, |a, b| a.wrapping_add(b)),
        0x7D => bin!(s, |a, b| a.wrapping_sub(b)),
        0x7E => bin!(s, |a, b| a.wrapping_mul(b)),
        0x7F => bin!(s, |a, b| {
            let (a, b) = (a as i64, b as i64);
            if b == 0 {
                return Err(trap(TrapKind::DivideByZero, "integer divide by zero"));
            }
            if a == i64::MIN && b == -1 {
                return Err(trap(TrapKind::IntegerOverflow, "integer overflow"));
            }
            (a / b) as u64
        }),
        0x80 => bin!(s, |a, b| {
            if b == 0 {
                return Err(trap(TrapKind::DivideByZero, "integer divide by zero"));
            }
            a / b
        }),
        0x81 => bin!(s, |a, b| {
            if b == 0 {
                return Err(trap(TrapKind::DivideByZero, "integer divide by zero"));
            }
            (a as i64).wrapping_rem(b as i64) as u64
        }),
        0x82 => bin!(s, |a, b| {
            if b == 0 {
                return Err(trap(TrapKind::DivideByZero, "integer divide by zero"));
            }
            a % b
        }),
        0x83 => bin!(s, |a, b| a & b),
        0x84 => bin!(s, |a, b| a | b),
        0x85 => bin!(s, |a, b| a ^ b),
        0x86 => bin!(s, |a, b| a.wrapping_shl(b as u32)),
        0x87 => bin!(s, |a, b| (a as i64).wrapping_shr(b as u32) as u64),
        0x88 => bin!(s, |a, b| a.wrapping_shr(b as u32)),
        0x89 => bin!(s, |a, b| a.rotate_left((b % 64) as u32)),
        0x8A => bin!(s, |a, b| a.rotate_right((b % 64) as u32)),
        _ => return exec_float(op, s),
    }
    Ok(())
}

/// Float arithmetic and the conversions, 0x8B..=0xC4.
fn exec_float(op: u8, s: &mut Vec<u64>) -> R {
    const S32: u64 = 0x8000_0000;
    const S64: u64 = 0x8000_0000_0000_0000;
    match op {
        0x8B => un!(s, |a| a & !S32 & 0xFFFF_FFFF),
        0x8C => un!(s, |a| (a ^ S32) & 0xFFFF_FFFF),
        0x8D => un!(s, |a| rf32(f32_(a).ceil())),
        0x8E => un!(s, |a| rf32(f32_(a).floor())),
        0x8F => un!(s, |a| rf32(f32_(a).trunc())),
        0x90 => un!(s, |a| rf32(nearest32(f32_(a)))),
        0x91 => un!(s, |a| rf32(f32_(a).sqrt())),
        0x92 => bin!(s, |a, b| rf32(f32_(a) + f32_(b))),
        0x93 => bin!(s, |a, b| rf32(f32_(a) - f32_(b))),
        0x94 => bin!(s, |a, b| rf32(f32_(a) * f32_(b))),
        0x95 => bin!(s, |a, b| rf32(f32_(a) / f32_(b))),
        0x96 => bin!(s, |a, b| rf32(fmin32(f32_(a), f32_(b)))),
        0x97 => bin!(s, |a, b| rf32(fmax32(f32_(a), f32_(b)))),
        0x98 => bin!(s, |a, b| ((a & !S32) | (b & S32)) & 0xFFFF_FFFF),
        0x99 => un!(s, |a| a & !S64),
        0x9A => un!(s, |a| a ^ S64),
        0x9B => un!(s, |a| f64_(a).ceil().to_bits()),
        0x9C => un!(s, |a| f64_(a).floor().to_bits()),
        0x9D => un!(s, |a| f64_(a).trunc().to_bits()),
        0x9E => un!(s, |a| nearest64(f64_(a)).to_bits()),
        0x9F => un!(s, |a| f64_(a).sqrt().to_bits()),
        0xA0 => bin!(s, |a, b| (f64_(a) + f64_(b)).to_bits()),
        0xA1 => bin!(s, |a, b| (f64_(a) - f64_(b)).to_bits()),
        0xA2 => bin!(s, |a, b| (f64_(a) * f64_(b)).to_bits()),
        0xA3 => bin!(s, |a, b| (f64_(a) / f64_(b)).to_bits()),
        0xA4 => bin!(s, |a, b| fmin64(f64_(a), f64_(b)).to_bits()),
        0xA5 => bin!(s, |a, b| fmax64(f64_(a), f64_(b)).to_bits()),
        0xA6 => bin!(s, |a, b| (a & !S64) | (b & S64)),
        0xA7 => un!(s, |a| a & 0xFFFF_FFFF),
        0xA8 => un!(s, |a| r32(trunc(f64::from(f32_(a)), I32_LO, I32_HI)? as i32)),
        0xA9 => un!(s, |a| u64::from(trunc(f64::from(f32_(a)), -1.0, U32_HI)? as u32)),
        0xAA => un!(s, |a| r32(trunc(f64_(a), I32_LO, I32_HI)? as i32)),
        0xAB => un!(s, |a| u64::from(trunc(f64_(a), -1.0, U32_HI)? as u32)),
        0xAC => un!(s, |a| i64::from(i32_(a)) as u64),
        0xAD => un!(s, |a| a & 0xFFFF_FFFF),
        0xAE => un!(s, |a| trunc_i64_s(f64::from(f32_(a)))?),
        0xAF => un!(s, |a| trunc(f64::from(f32_(a)), -1.0, U64_HI)? as u64),
        0xB0 => un!(s, |a| trunc_i64_s(f64_(a))?),
        0xB1 => un!(s, |a| trunc(f64_(a), -1.0, U64_HI)? as u64),
        // Integer-to-float `as` rounds to nearest, ties to even, as the specification says.
        0xB2 => un!(s, |a| rf32(i32_(a) as f32)),
        0xB3 => un!(s, |a| rf32(a as u32 as f32)),
        0xB4 => un!(s, |a| rf32(a as i64 as f32)),
        0xB5 => un!(s, |a| rf32(a as f32)),
        0xB6 => un!(s, |a| rf32(f64_(a) as f32)),
        0xB7 => un!(s, |a| f64::from(i32_(a)).to_bits()),
        0xB8 => un!(s, |a| f64::from(a as u32).to_bits()),
        0xB9 => un!(s, |a| (a as i64 as f64).to_bits()),
        0xBA => un!(s, |a| (a as f64).to_bits()),
        0xBB => un!(s, |a| f64::from(f32_(a)).to_bits()),
        0xBC..=0xBF => {} // reinterpretations: the bits stay
        0xC0 => un!(s, |a| r32(i32::from(a as u8 as i8))),
        0xC1 => un!(s, |a| r32(i32::from(a as u16 as i16))),
        0xC2 => un!(s, |a| i64::from(a as u8 as i8) as u64),
        0xC3 => un!(s, |a| i64::from(a as u16 as i16) as u64),
        0xC4 => un!(s, |a| i64::from(a as u32 as i32) as u64),
        _ => return Err(trap(TrapKind::Unreachable, "unknown numeric opcode")),
    }
    Ok(())
}

/// Saturating truncation 0xFC 0..=7: NaN is 0, out-of-range values clamp. Rust's
/// float-to-int `as` is defined as exactly this.
pub(crate) fn trunc_sat(sub: u8, s: &mut [u64]) {
    if let Some(slot) = s.last_mut() {
        let a = *slot;
        *slot = match sub {
            0 => r32(f32_(a) as i32),
            1 => u64::from(f32_(a) as u32),
            2 => r32(f64_(a) as i32),
            3 => u64::from(f64_(a) as u32),
            4 => f32_(a) as i64 as u64,
            5 => f32_(a) as u64,
            6 => f64_(a) as i64 as u64,
            _ => f64_(a) as u64,
        };
    }
}

/// An i32 comparison or arithmetic operator applied to `a` and the constant `k` (the
/// fused `i32.const k; op`); shifts take `k` modulo 32 like the operators.
#[inline(always)]
pub(crate) fn with_k(op: u8, a: u32, k: u32) -> u32 {
    let (sa, sk) = (a as i32, k as i32);
    match op {
        0x46 => u32::from(a == k),
        0x47 => u32::from(a != k),
        0x48 => u32::from(sa < sk),
        0x49 => u32::from(a < k),
        0x4A => u32::from(sa > sk),
        0x4B => u32::from(a > k),
        0x4C => u32::from(sa <= sk),
        0x4D => u32::from(a <= k),
        0x4E => u32::from(sa >= sk),
        0x4F => u32::from(a >= k),
        0x6A => a.wrapping_add(k),
        0x6B => a.wrapping_sub(k),
        0x6C => a.wrapping_mul(k),
        0x71 => a & k,
        0x72 => a | k,
        0x73 => a ^ k,
        0x74 => a.wrapping_shl(k),
        0x75 => sa.wrapping_shr(k) as u32,
        _ => a.wrapping_shr(k), // 0x76, the only other one fused
    }
}