//! A module that uses every fixed-width SIMD instruction once (W4). The shapes are written
//! out here again from the proposal's binary format, independently of the crate's table.

use super::*;

#[derive(Clone, Copy)]
pub enum Imm {
    None,
    /// memarg with this alignment
    Mem(u8),
    /// memarg, then a lane index
    MemLane(u8, u8),
    Lane(u8),
    Const,
    Shuffle,
}

/// (inputs, output, immediates) of 0xFD `op`, or `None` for an opcode that does not exist.
pub fn simd_shape(op: u32) -> Option<(&'static [u8], Option<u8>, Imm)> {
    const V: &[u8] = &[V128];
    const VV: &[u8] = &[V128, V128];
    const VVV: &[u8] = &[V128, V128, V128];
    const VI: &[u8] = &[V128, I32];
    const IV: &[u8] = &[I32, V128];
    const A: &[u8] = &[I32];
    let un = Some((V, Some(V128), Imm::None));
    let bin = Some((VV, Some(V128), Imm::None));
    let test = Some((V, Some(I32), Imm::None));
    let shift = Some((VI, Some(V128), Imm::None));
    let load = |a| Some((A, Some(V128), Imm::Mem(a)));
    match op {
        0x00 => load(4),
        0x01..=0x06 => load(3),
        0x07 => load(0),
        0x08 => load(1),
        0x09 => load(2),
        0x0A => load(3),
        0x0B => Some((IV, None, Imm::Mem(4))),
        0x0C => Some((&[], Some(V128), Imm::Const)),
        0x0D => Some((VV, Some(V128), Imm::Shuffle)),
        0x0E => bin,
        0x0F..=0x11 => Some((&[I32], Some(V128), Imm::None)),
        0x12 => Some((&[I64], Some(V128), Imm::None)),
        0x13 => Some((&[F32], Some(V128), Imm::None)),
        0x14 => Some((&[F64], Some(V128), Imm::None)),
        0x15 | 0x16 => Some((V, Some(I32), Imm::Lane(15))),
        0x17 => Some((VI, Some(V128), Imm::Lane(15))),
        0x18 | 0x19 => Some((V, Some(I32), Imm::Lane(7))),
        0x1A => Some((VI, Some(V128), Imm::Lane(7))),
        0x1B => Some((V, Some(I32), Imm::Lane(3))),
        0x1C => Some((VI, Some(V128), Imm::Lane(3))),
        0x1D => Some((V, Some(I64), Imm::Lane(1))),
        0x1E => Some((&[V128, I64], Some(V128), Imm::Lane(1))),
        0x1F => Some((V, Some(F32), Imm::Lane(3))),
        0x20 => Some((&[V128, F32], Some(V128), Imm::Lane(3))),
        0x21 => Some((V, Some(F64), Imm::Lane(1))),
        0x22 => Some((&[V128, F64], Some(V128), Imm::Lane(1))),
        0x23..=0x4C => bin,
        0x4D => un,
        0x4E..=0x51 => bin,
        0x52 => Some((VVV, Some(V128), Imm::None)),
        0x53 => test,
        0x54..=0x57 => Some((IV, Some(V128), Imm::MemLane((op - 0x54) as u8, (16 >> (op - 0x54)) as u8 - 1))),
        0x58..=0x5B => Some((IV, None, Imm::MemLane((op - 0x58) as u8, (16 >> (op - 0x58)) as u8 - 1))),
        0x5C => load(2),
        0x5D => load(3),
        0x5E..=0x62 => un,
        0x63 | 0x64 => test,
        0x65 | 0x66 => bin,
        0x67..=0x6A => un,
        0x6B..=0x6D => shift,
        0x6E..=0x73 => bin,
        0x74 | 0x75 => un,
        0x76..=0x79 => bin,
        0x7A => un,
        0x7B => bin,
        0x7C..=0x81 => un,
        0x82 => bin,
        0x83 | 0x84 => test,
        0x85 | 0x86 => bin,
        0x87..=0x8A => un,
        0x8B..=0x8D => shift,
        0x8E..=0x93 => bin,
        0x94 => un,
        0x95..=0x99 | 0x9B..=0x9F => bin,
        0xA0 | 0xA1 => un,
        0xA3 | 0xA4 => test,
        0xA7..=0xAA => un,
        0xAB..=0xAD => shift,
        0xAE | 0xB1 | 0xB5..=0xBA | 0xBC..=0xBF => bin,
        0xC0 | 0xC1 => un,
        0xC3 | 0xC4 => test,
        0xC7..=0xCA => un,
        0xCB..=0xCD => shift,
        0xCE | 0xD1 | 0xD5..=0xDF => bin,
        0xE0 | 0xE1 | 0xE3 => un,
        0xE4..=0xEB => bin,
        0xEC | 0xED | 0xEF => un,
        0xF0..=0xF7 => bin,
        0xF8..=0xFF => un,
        _ => None,
    }
}

fn input(t: u8, k: u32) -> Vec<u8> {
    match t {
        I32 => vec![0x41, 0], // also the address of memory accesses
        I64 => vec![0x42, 0x7F],
        F32 => vec![0x43, 0, 0, 0xC0, 0x7F],
        F64 => vec![0x44, 0, 0, 0, 0, 0, 0, 0xF0, 0xBF],
        _ => {
            let mut v = vec![0xFD, 0x0C];
            v.extend((0..16u32).map(|i| (i * 17 + k * 31) as u8));
            v
        }
    }
}

/// Every SIMD instruction with constant inputs, its result dropped; exported as `simd`.
pub fn simd_module() -> Vec<u8> {
    let mut code = Vec::new();
    for op in 0..=0xFFu32 {
        let Some((inputs, output, imm)) = simd_shape(op) else { continue };
        for (k, t) in inputs.iter().enumerate() {
            code.extend(input(*t, op + k as u32));
        }
        code.push(0xFD);
        code.extend(uleb(op as u64));
        match imm {
            Imm::None => {}
            Imm::Mem(a) => code.extend([a, 8]),
            Imm::MemLane(a, l) => code.extend([a, 8, l]),
            Imm::Lane(l) => code.push(l),
            Imm::Const => code.extend((0..16u8).map(|i| i.wrapping_mul(29))),
            Imm::Shuffle => code.extend((0..16u8).map(|i| (i * 7) % 32)),
        }
        if output.is_some() {
            code.push(0x1A);
        }
    }
    code.push(END);
    let mut m = M::new();
    let t = m.ty(&[], &[]);
    m.memory(1, None).func(t, &[(2, V128)], &code).export("simd", 0, 0);
    m.global(V128, true, &input(V128, 5));
    m.build()
}

/// A loop over memory with v128 locals, a global, a call and `select`: exported `run(n)`.
pub fn simd_loop_module() -> Vec<u8> {
    let mut m = M::new();
    let t = m.ty(&[I32], &[I32]);
    let tv = m.ty(&[V128, V128], &[V128]);
    m.memory(1, Some(2));
    m.global(V128, true, &input(V128, 1));
    #[rustfmt::skip]
    let code = [
        &[0x03, 0x40][..],
        // acc (local 1) = add(acc, load(n * 16 & 0xFFF0)) via the callee
        &[0x20, 1, 0x20, 0, 0x41, 4, 0x74, 0x41, 0xF0, 0xFF, 0x03, 0x71, 0xFD, 0x00, 4, 0, 0x10, 1, 0x21, 1],
        // store acc back; global = select(acc, global, n & 1)
        &[0x20, 0, 0x41, 4, 0x74, 0x41, 0xF0, 0xFF, 0x03, 0x71, 0x20, 1, 0xFD, 0x0B, 4, 0],
        &[0x20, 1, 0x23, 0, 0x20, 0, 0x41, 1, 0x71, 0x1B, 0x24, 0],
        &[0x20, 0, 0x41, 1, 0x6B, 0x22, 0, 0x0D, 0, END],
        &[0x23, 0, 0xFD, 0x1B, 2, END],
    ]
    .concat();
    m.func(t, &[(1, V128)], &code);
    m.func(tv, &[], &[0x20, 0, 0x20, 1, 0xFD, 0xAE, 0x01, 0x20, 0, 0xFD, 0x0E, END]);
    m.export("run", 0, 0);
    m.build()
}
