//! Valid modules covering every section and instruction class, built the same way as the
//! other tests' modules; the mutation test starts from these.

use super::*;

fn constant(t: u8) -> Vec<u8> {
    match t {
        I32 => vec![0x41, 0x2A],
        I64 => vec![0x42, 0x7F],
        F32 => vec![0x43, 0, 0, 0x80, 0x3F],
        _ => vec![0x44, 0, 0, 0, 0, 0, 0, 0xF0, 0x3F],
    }
}

/// Every numeric instruction 0x45..=0xC4 and the saturating truncations, each dropped.
fn numeric_module() -> Vec<u8> {
    let sig = |op: u8| -> (&'static [u8], u8) {
        match op {
            0x45 | 0x67..=0x69 | 0xC0 | 0xC1 => (&[I32], I32),
            0x46..=0x4F | 0x6A..=0x78 => (&[I32, I32], I32),
            0x50 | 0xA7 => (&[I64], I32),
            0x51..=0x5A => (&[I64, I64], I32),
            0x5B..=0x60 => (&[F32, F32], I32),
            0x61..=0x66 => (&[F64, F64], I32),
            0x79..=0x7B | 0xC2..=0xC4 => (&[I64], I64),
            0x7C..=0x8A => (&[I64, I64], I64),
            0x8B..=0x91 => (&[F32], F32),
            0x92..=0x98 => (&[F32, F32], F32),
            0x99..=0x9F => (&[F64], F64),
            0xA0..=0xA6 => (&[F64, F64], F64),
            0xA8 | 0xA9 | 0xBC => (&[F32], I32),
            0xAA | 0xAB => (&[F64], I32),
            0xAC | 0xAD => (&[I32], I64),
            0xAE | 0xAF => (&[F32], I64),
            0xB0 | 0xB1 | 0xBD => (&[F64], I64),
            0xB2 | 0xB3 | 0xBE => (&[I32], F32),
            0xB4 | 0xB5 => (&[I64], F32),
            0xB6 => (&[F64], F32),
            0xB7 | 0xB8 => (&[I32], F64),
            0xB9 | 0xBA | 0xBF => (&[I64], F64),
            _ => (&[F32], F64), // 0xBB
        }
    };
    let mut code = Vec::new();
    for op in 0x45..=0xC4u8 {
        let (inputs, _) = sig(op);
        for t in inputs {
            code.extend(constant(*t));
        }
        code.extend([op, 0x1A]);
    }
    for (sub, t) in [F32, F32, F64, F64, F32, F32, F64, F64].iter().enumerate() {
        code.extend(constant(*t));
        code.extend([0xFC, sub as u8, 0x1A]);
    }
    code.push(END);
    func_module(&[], &[], &[], &code)
}

fn control_module() -> Vec<u8> {
    let mut m = M::new();
    let t0 = m.ty(&[I32], &[I32]);
    let t1 = m.ty(&[I32, I32], &[I32, I32]);
    m.memory(1, Some(2)).table(FUNCREF, 4, Some(8));
    let code = [
        0x02, 0x40, 0x02, 0x40, 0x20, 0, 0x0E, 2, 0, 1, 0, END, END, // blocks, br_table
        0x03, 0x40, 0x20, 0, 0x0D, 0, END, // loop, br_if
        0x20, 0, 0x04, I32, 0x41, 1, 0x05, 0x41, 2, END, 0x1A, // if/else
        0x20, 0, 0x20, 0, 0x02, t1 as u8, 0x6A, 0x41, 0, END, 0x1A, 0x1A, // multi-value block
        0x41, 0, 0x28, 2, 0, 0x41, 4, 0x36, 2, 4, // load/store (store i32 at load result)
        0x3F, 0, 0x40, 0, 0x1A, // memory.size, memory.grow
        0x20, 0, 0x41, 0, 0x11, t0 as u8, 0, 0x1A, // call_indirect
        0x20, 0, 0x10, 0, 0x1A, // call
        0x41, 1, 0x41, 2, 0x20, 0, 0x1B, // select
        0x22, 1, 0x21, 1, // local.tee/set
        0x20, 0, END,
    ];
    m.func(t0, &[(2, I32), (1, F64)], &code);
    m.export("run", 0, 0).export("mem", 2, 0).export("tab", 1, 0);
    m.elem(&[&[0u8][..], &expr(&i32_const(0)), &[1, 0]].concat());
    m.build()
}

fn bulk_and_reference_module() -> Vec<u8> {
    let mut m = M::new();
    let t = m.ty(&[], &[]);
    m.memory(1, None).table(FUNCREF, 2, None).table(FUNCREF, 2, None).table(EXTERNREF, 2, None);
    m.elem(&[1, 0x00, 1, 0]);
    m.elem(&[5, EXTERNREF, 1, 0xD0, EXTERNREF, END]);
    m.data(&[1, 2, 7, 7]);
    m.datacount = Some(1);
    let three = [0x41, 0, 0x41, 0, 0x41, 0];
    let mut code = Vec::new();
    for tail in [&[0xFC, 8, 0, 0][..], &[0xFC, 10, 0, 0], &[0xFC, 11, 0], &[0xFC, 12, 0, 1], &[0xFC, 14, 0, 1]] {
        code.extend(three);
        code.extend(tail);
    }
    code.extend([0xFC, 9, 0, 0xFC, 13, 1]);
    code.extend([0xD0, FUNCREF, 0xD1, 0x1A, 0xD2, 0, 0x1A]);
    code.extend([0x41, 0, 0x25, 2, 0x1A, 0x41, 0, 0xD0, EXTERNREF, 0x26, 2]);
    code.extend([0xFC, 16, 1, 0x1A, 0xD0, FUNCREF, 0x41, 1, 0xFC, 15, 0, 0x1A]);
    code.extend([0x41, 0, 0xD0, EXTERNREF, 0x41, 1, 0xFC, 17, 2]);
    code.extend([0xD0, EXTERNREF, 0xD0, EXTERNREF, 0x41, 1, 0x1C, 1, EXTERNREF, 0x1A, END]);
    m.func(t, &[], &code);
    m.build()
}

fn elements_module() -> Vec<u8> {
    let mut m = M::new();
    let t = m.ty(&[], &[]);
    m.func(t, &[], &[END]).func(t, &[], &[END]);
    m.table(FUNCREF, 4, None).table(EXTERNREF, 4, None);
    let off = expr(&i32_const(0));
    let cat = |parts: &[&[u8]]| parts.concat();
    m.elem(&cat(&[&[0], &off, &[2, 0, 1]]));
    m.elem(&cat(&[&[1, 0x00], &[1, 1]]));
    m.elem(&cat(&[&[2, 0], &off, &[0x00, 1, 0]]));
    m.elem(&cat(&[&[3, 0x00], &[1, 0]]));
    m.elem(&cat(&[&[4], &off, &[2, 0xD2, 0, END, 0xD0, FUNCREF, END]]));
    m.elem(&cat(&[&[5, FUNCREF], &[1, 0xD2, 1, END]]));
    m.elem(&cat(&[&[6, 1], &off, &[EXTERNREF, 1, 0xD0, EXTERNREF, END]]));
    m.elem(&cat(&[&[7, FUNCREF], &[1, 0xD2, 0, END]]));
    m.build()
}

fn globals_imports_exports_module() -> Vec<u8> {
    let mut m = M::new();
    let t = m.ty(&[], &[]);
    let t2 = m.ty(&[I64, F32], &[F64]);
    m.import_func(t2).import_global(I32, false).import_global(F64, true);
    m.import("env", "t", &[0x01, EXTERNREF, 0x01, 1, 5]).import("env", "m", &[0x02, 0x00, 1]);
    m.global(I32, true, &[0x23, 0]).global(I64, false, &[0x42, 0x80, 0x01]);
    m.global(F32, false, &[0x43, 0, 0, 0, 0]).global(FUNCREF, false, &[0xD2, 1]);
    m.func(t, &[], &[0x23, 2, 0x24, 2, END]);
    m.export("f", 0, 1).export("g", 3, 2).export("h", 3, 1);
    m.start = Some(1);
    m.data(&[&[0u8][..], &expr(&[0x23, 0]), &[2, 0xAB, 0xCD]].concat());
    m.build()
}

fn custom_and_types_module() -> Vec<u8> {
    let mut b = header();
    b.extend(section(0, &[name("name"), vec![1, 2, 3]].concat()));
    b.extend(section(1, &vec_of(&[vec![0x60, 0, 0], vec![0x60, 2, I32, EXTERNREF, 1, FUNCREF]])));
    b.extend(section(0, &name("producers")));
    b.extend(section(12, &[0]));
    b
}

pub fn corpus() -> Vec<Vec<u8>> {
    vec![
        header(),
        numeric_module(),
        control_module(),
        bulk_and_reference_module(),
        elements_module(),
        globals_imports_exports_module(),
        custom_and_types_module(),
        super::simd_corpus::simd_module(),
        super::simd_corpus::simd_loop_module(),
    ]
}
