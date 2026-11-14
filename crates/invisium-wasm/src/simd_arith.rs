//! Lane arithmetic of the SIMD proposal: integer lanes wrap unless the operator saturates,
//! shift counts are taken modulo the lane width, float lanes follow the scalar rules of
//! `num.rs` (`min`/`max` propagate NaN and order signed zeros, `nearest` ties to even).

use crate::num::{fmax32, fmax64, fmin32, fmin64, nearest32, nearest64};
use crate::simd::widen;

macro_rules! lanes {
    ($get:ident, $put:ident, $map:ident, $zip:ident, $t:ty, $n:expr, $bits:expr) => {
        #[inline(always)]
        fn $get(v: u128) -> [$t; $n] {
            std::array::from_fn(|i| (v >> (i as u32 * $bits)) as $t)
        }
        #[inline(always)]
        fn $put(a: [$t; $n]) -> u128 {
            a.iter().enumerate().fold(0u128, |v, (i, x)| v | (u128::from(*x) << (i as u32 * $bits)))
        }
        #[inline(always)]
        fn $map(a: u128, f: impl Fn($t) -> $t) -> u128 {
            $put($get(a).map(f))
        }
        #[inline(always)]
        fn $zip(a: u128, b: u128, f: impl Fn($t, $t) -> $t) -> u128 {
            let (x, y) = ($get(a), $get(b));
            $put(std::array::from_fn(|i| f(x[i], y[i])))
        }
    };
}
lanes!(l8, p8, m8, z8, u8, 16, 8);
lanes!(l16, p16, m16, z16, u16, 8, 16);
lanes!(l32, p32, m32, z32, u32, 4, 32);
lanes!(l64, p64, m64, z64, u64, 2, 64);

/// Integer comparison `k` (eq ne lt_s lt_u gt_s gt_u le_s le_u ge_s ge_u).
#[inline(always)]
fn icmp(k: u8, xs: i64, xu: u64, ys: i64, yu: u64) -> bool {
    match k {
        0 => xu == yu,
        1 => xu != yu,
        2 => xs < ys,
        3 => xu < yu,
        4 => xs > ys,
        5 => xu > yu,
        6 => xs <= ys,
        7 => xu <= yu,
        8 => xs >= ys,
        _ => xu >= yu,
    }
}

/// Float comparison `k` (eq ne lt gt le ge); every f32 is exactly an f64.
#[inline(always)]
fn fcmp(k: u8, x: f64, y: f64) -> bool {
    match k {
        0 => x == y,
        1 => x != y,
        2 => x < y,
        3 => x > y,
        4 => x <= y,
        _ => x >= y,
    }
}

fn f32_(x: u32) -> f32 {
    f32::from_bits(x)
}
fn f64_(x: u64) -> f64 {
    f64::from_bits(x)
}

/// `[v128] -> [i32]`: any_true, all_true, bitmask.
pub(crate) fn test(op: u8, a: u128) -> u32 {
    fn mask<T: Copy>(l: &[T], neg: impl Fn(T) -> bool) -> u32 {
        l.iter().enumerate().fold(0, |m, (i, x)| m | (u32::from(neg(*x)) << i))
    }
    match op {
        0x53 => u32::from(a != 0),
        0x63 => u32::from(l8(a).iter().all(|x| *x != 0)),
        0x64 => mask(&l8(a), |x| x & 0x80 != 0),
        0x83 => u32::from(l16(a).iter().all(|x| *x != 0)),
        0x84 => mask(&l16(a), |x| x & 0x8000 != 0),
        0xA3 => u32::from(l32(a).iter().all(|x| *x != 0)),
        0xA4 => mask(&l32(a), |x| x >> 31 != 0),
        0xC3 => u32::from(l64(a).iter().all(|x| *x != 0)),
        _ => mask(&l64(a), |x| x >> 63 != 0), // 0xC4
    }
}

/// `[v128 i32] -> [v128]`: shl, shr_s, shr_u by the count modulo the lane width.
pub(crate) fn shift(op: u8, a: u128, n: u32) -> u128 {
    match op {
        0x6B => m8(a, |x| x << (n & 7)),
        0x6C => m8(a, |x| ((x as i8) >> (n & 7)) as u8),
        0x6D => m8(a, |x| x >> (n & 7)),
        0x8B => m16(a, |x| x << (n & 15)),
        0x8C => m16(a, |x| ((x as i16) >> (n & 15)) as u16),
        0x8D => m16(a, |x| x >> (n & 15)),
        0xAB => m32(a, |x| x << (n & 31)),
        0xAC => m32(a, |x| ((x as i32) >> (n & 31)) as u32),
        0xAD => m32(a, |x| x >> (n & 31)),
        0xCB => m64(a, |x| x << (n & 63)),
        0xCC => m64(a, |x| ((x as i64) >> (n & 63)) as u64),
        _ => m64(a, |x| x >> (n & 63)), // 0xCD
    }
}

/// Lane `k` of the extends and extmuls: 0 low signed, 1 high signed, 2 low unsigned,
/// 3 high unsigned; widens lanes of `from` bits.
fn extend(a: u128, k: u8, from: u32) -> u128 {
    let half = if k % 2 == 1 { (a >> 64) as u64 } else { a as u64 };
    widen(half, from, k < 2)
}

/// `[v128] -> [v128]`.
pub(crate) fn unary(op: u8, a: u128) -> u128 {
    match op {
        0x4D => !a,
        // f32x4.demote_f64x2_zero, f64x2.promote_low_f32x4
        0x5E => {
            let d = l64(a);
            p32([(f64_(d[0]) as f32).to_bits(), (f64_(d[1]) as f32).to_bits(), 0, 0])
        }
        0x5F => {
            let w = l32(a);
            p64([f64::from(f32_(w[0])).to_bits(), f64::from(f32_(w[1])).to_bits()])
        }
        0x60 => m8(a, |x| (x as i8).wrapping_abs() as u8),
        0x61 => m8(a, |x| (x as i8).wrapping_neg() as u8),
        0x62 => m8(a, |x| x.count_ones() as u8),
        0x67 => m32(a, |x| f32_(x).ceil().to_bits()),
        0x68 => m32(a, |x| f32_(x).floor().to_bits()),
        0x69 => m32(a, |x| f32_(x).trunc().to_bits()),
        0x6A => m32(a, |x| nearest32(f32_(x)).to_bits()),
        0x74 => m64(a, |x| f64_(x).ceil().to_bits()),
        0x75 => m64(a, |x| f64_(x).floor().to_bits()),
        0x7A => m64(a, |x| f64_(x).trunc().to_bits()),
        0x94 => m64(a, |x| nearest64(f64_(x)).to_bits()),
        // extadd_pairwise: i16x8 from i8x16 s/u, i32x4 from i16x8 s/u
        0x7C => {
            let l = l8(a);
            p16(std::array::from_fn(|i| (i16::from(l[2 * i] as i8) + i16::from(l[2 * i + 1] as i8)) as u16))
        }
        0x7D => {
            let l = l8(a);
            p16(std::array::from_fn(|i| u16::from(l[2 * i]) + u16::from(l[2 * i + 1])))
        }
        0x7E => {
            let l = l16(a);
            p32(std::array::from_fn(|i| (i32::from(l[2 * i] as i16) + i32::from(l[2 * i + 1] as i16)) as u32))
        }
        0x7F => {
            let l = l16(a);
            p32(std::array::from_fn(|i| u32::from(l[2 * i]) + u32::from(l[2 * i + 1])))
        }
        0x80 => m16(a, |x| (x as i16).wrapping_abs() as u16),
        0x81 => m16(a, |x| (x as i16).wrapping_neg() as u16),
        0x87..=0x8A => extend(a, op - 0x87, 8),
        0xA0 => m32(a, |x| (x as i32).wrapping_abs() as u32),
        0xA1 => m32(a, |x| (x as i32).wrapping_neg() as u32),
        0xA7..=0xAA => extend(a, op - 0xA7, 16),
        0xC0 => m64(a, |x| (x as i64).wrapping_abs() as u64),
        0xC1 => m64(a, |x| (x as i64).wrapping_neg() as u64),
        0xC7..=0xCA => extend(a, op - 0xC7, 32),
        0xE0 => a & !0x8000_0000_8000_0000_8000_0000_8000_0000,
        0xE1 => a ^ 0x8000_0000_8000_0000_8000_0000_8000_0000,
        0xE3 => m32(a, |x| f32_(x).sqrt().to_bits()),
        0xEC => a & !0x8000_0000_0000_0000_8000_0000_0000_0000,
        0xED => a ^ 0x8000_0000_0000_0000_8000_0000_0000_0000,
        0xEF => m64(a, |x| f64_(x).sqrt().to_bits()),
        // Rust's float-to-int `as` saturates and maps NaN to 0, as trunc_sat does.
        0xF8 => m32(a, |x| f32_(x) as i32 as u32),
        0xF9 => m32(a, |x| f32_(x) as u32),
        0xFA => m32(a, |x| (x as i32 as f32).to_bits()),
        0xFB => m32(a, |x| (x as f32).to_bits()),
        0xFC => {
            let d = l64(a);
            p32([f64_(d[0]) as i32 as u32, f64_(d[1]) as i32 as u32, 0, 0])
        }
        0xFD => {
            let d = l64(a);
            p32([f64_(d[0]) as u32, f64_(d[1]) as u32, 0, 0])
        }
        0xFE => {
            let w = l32(a);
            p64([f64::from(w[0] as i32).to_bits(), f64::from(w[1] as i32).to_bits()])
        }
        _ => {
            // 0xFF f64x2.convert_low_i32x4_u
            let w = l32(a);
            p64([f64::from(w[0]).to_bits(), f64::from(w[1]).to_bits()])
        }
    }
}

fn sat8s(x: i32) -> u8 {
    x.clamp(-128, 127) as i8 as u8
}
fn sat8u(x: i32) -> u8 {
    x.clamp(0, 255) as u8
}
fn sat16s(x: i32) -> u16 {
    x.clamp(-32768, 32767) as i16 as u16
}
fn sat16u(x: i32) -> u16 {
    x.clamp(0, 65535) as u16
}

/// `[v128 v128] -> [v128]`.
pub(crate) fn binary(op: u8, a: u128, b: u128) -> u128 {
    let all = |c: bool| if c { u64::MAX } else { 0 };
    match op {
        0x0E => {
            // i8x16.swizzle: indices >= 16 give 0
            let (x, s) = (l8(a), l8(b));
            p8(std::array::from_fn(|i| x.get(s[i] as usize).copied().unwrap_or(0)))
        }
        0x23..=0x2C => z8(a, b, |x, y| all(icmp(op - 0x23, i64::from(x as i8), u64::from(x), i64::from(y as i8), u64::from(y))) as u8),
        0x2D..=0x36 => z16(a, b, |x, y| all(icmp(op - 0x2D, i64::from(x as i16), u64::from(x), i64::from(y as i16), u64::from(y))) as u16),
        0x37..=0x40 => z32(a, b, |x, y| all(icmp(op - 0x37, i64::from(x as i32), u64::from(x), i64::from(y as i32), u64::from(y))) as u32),
        0xD6..=0xDB => {
            let k = [0, 1, 2, 4, 6, 8][usize::from(op - 0xD6) % 6];
            z64(a, b, |x, y| all(icmp(k, x as i64, x, y as i64, y)))
        }
        0x41..=0x46 => z32(a, b, |x, y| all(fcmp(op - 0x41, f64::from(f32_(x)), f64::from(f32_(y)))) as u32),
        0x47..=0x4C => z64(a, b, |x, y| all(fcmp(op - 0x47, f64_(x), f64_(y)))),
        0x4E => a & b,
        0x4F => a & !b,
        0x50 => a | b,
        0x51 => a ^ b,
        0x65 | 0x66 | 0x85 | 0x86 => narrow(op, a, b),
        0x6E => z8(a, b, u8::wrapping_add),
        0x6F => z8(a, b, |x, y| (x as i8).saturating_add(y as i8) as u8),
        0x70 => z8(a, b, u8::saturating_add),
        0x71 => z8(a, b, u8::wrapping_sub),
        0x72 => z8(a, b, |x, y| (x as i8).saturating_sub(y as i8) as u8),
        0x73 => z8(a, b, u8::saturating_sub),
        0x76 => z8(a, b, |x, y| (x as i8).min(y as i8) as u8),
        0x77 => z8(a, b, u8::min),
        0x78 => z8(a, b, |x, y| (x as i8).max(y as i8) as u8),
        0x79 => z8(a, b, u8::max),
        0x7B => z8(a, b, |x, y| ((u16::from(x) + u16::from(y) + 1) >> 1) as u8),
        0x82 => z16(a, b, |x, y| sat16s((i32::from(x as i16) * i32::from(y as i16) + 0x4000) >> 15)),
        0x8E => z16(a, b, u16::wrapping_add),
        0x8F => z16(a, b, |x, y| (x as i16).saturating_add(y as i16) as u16),
        0x90 => z16(a, b, u16::saturating_add),
        0x91 => z16(a, b, u16::wrapping_sub),
        0x92 => z16(a, b, |x, y| (x as i16).saturating_sub(y as i16) as u16),
        0x93 => z16(a, b, u16::saturating_sub),
        0x95 => z16(a, b, u16::wrapping_mul),
        0x96 => z16(a, b, |x, y| (x as i16).min(y as i16) as u16),
        0x97 => z16(a, b, u16::min),
        0x98 => z16(a, b, |x, y| (x as i16).max(y as i16) as u16),
        0x99 => z16(a, b, u16::max),
        0x9B => z16(a, b, |x, y| ((u32::from(x) + u32::from(y) + 1) >> 1) as u16),
        0x9C..=0x9F => z16(extend(a, op - 0x9C, 8), extend(b, op - 0x9C, 8), u16::wrapping_mul),
        0xAE => z32(a, b, u32::wrapping_add),
        0xB1 => z32(a, b, u32::wrapping_sub),
        0xB5 => z32(a, b, u32::wrapping_mul),
        0xB6 => z32(a, b, |x, y| (x as i32).min(y as i32) as u32),
        0xB7 => z32(a, b, u32::min),
        0xB8 => z32(a, b, |x, y| (x as i32).max(y as i32) as u32),
        0xB9 => z32(a, b, u32::max),
        0xBA => {
            let (x, y) = (l16(a), l16(b));
            let p = |i: usize| i32::from(x[i] as i16) * i32::from(y[i] as i16);
            p32(std::array::from_fn(|i| p(2 * i).wrapping_add(p(2 * i + 1)) as u32))
        }
        0xBC..=0xBF => z32(extend(a, op - 0xBC, 16), extend(b, op - 0xBC, 16), u32::wrapping_mul),
        0xCE => z64(a, b, u64::wrapping_add),
        0xD1 => z64(a, b, u64::wrapping_sub),
        0xD5 => z64(a, b, u64::wrapping_mul),
        0xDC..=0xDF => z64(extend(a, op - 0xDC, 32), extend(b, op - 0xDC, 32), u64::wrapping_mul),
        0xE4 => z32(a, b, |x, y| (f32_(x) + f32_(y)).to_bits()),
        0xE5 => z32(a, b, |x, y| (f32_(x) - f32_(y)).to_bits()),
        0xE6 => z32(a, b, |x, y| (f32_(x) * f32_(y)).to_bits()),
        0xE7 => z32(a, b, |x, y| (f32_(x) / f32_(y)).to_bits()),
        0xE8 => z32(a, b, |x, y| fmin32(f32_(x), f32_(y)).to_bits()),
        0xE9 => z32(a, b, |x, y| fmax32(f32_(x), f32_(y)).to_bits()),
        0xEA => z32(a, b, |x, y| if f32_(y) < f32_(x) { y } else { x }),
        0xEB => z32(a, b, |x, y| if f32_(x) < f32_(y) { y } else { x }),
        0xF0 => z64(a, b, |x, y| (f64_(x) + f64_(y)).to_bits()),
        0xF1 => z64(a, b, |x, y| (f64_(x) - f64_(y)).to_bits()),
        0xF2 => z64(a, b, |x, y| (f64_(x) * f64_(y)).to_bits()),
        0xF3 => z64(a, b, |x, y| (f64_(x) / f64_(y)).to_bits()),
        0xF4 => z64(a, b, |x, y| fmin64(f64_(x), f64_(y)).to_bits()),
        0xF5 => z64(a, b, |x, y| fmax64(f64_(x), f64_(y)).to_bits()),
        0xF6 => z64(a, b, |x, y| if f64_(y) < f64_(x) { y } else { x }),
        _ => z64(a, b, |x, y| if f64_(x) < f64_(y) { y } else { x }), // 0xF7 pmax
    }
}

/// Narrowing with saturation: the lanes of `a`, then those of `b`, as signed inputs.
fn narrow(op: u8, a: u128, b: u128) -> u128 {
    match op {
        0x65 | 0x66 => {
            let (x, y) = (l16(a), l16(b));
            let f = if op == 0x65 { sat8s } else { sat8u };
            p8(std::array::from_fn(|i| f(i32::from(if i < 8 { x[i] } else { y[i - 8] } as i16))))
        }
        _ => {
            let (x, y) = (l32(a), l32(b));
            let f = if op == 0x85 { sat16s } else { sat16u };
            p16(std::array::from_fn(|i| f(if i < 4 { x[i] } else { y[i - 4] } as i32)))
        }
    }
}
