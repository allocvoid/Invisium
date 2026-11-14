//! Numeric instructions, the accepted proposals, the rejected ones, and hostile shapes.

mod builder;
use builder::*;
use invisium_wasm::*;
use ErrorKind::{Invalid, Malformed, Unsupported};

fn run(m: &M) -> Result<Module, ErrorKind> {
    decode(&m.build(), &Limits::default()).map_err(|e| e.kind)
}
fn check(params: &[u8], results: &[u8], code: &[u8]) -> Result<(), ErrorKind> {
    let mut c = code.to_vec();
    c.push(END);
    decode(&func_module_env(params, results, &c), &Limits::default()).map(|_| ()).map_err(|e| e.kind)
}
fn good(params: &[u8], results: &[u8], code: &[u8]) {
    assert_eq!(check(params, results, code), Ok(()), "code {code:02x?}");
}
fn bad(params: &[u8], results: &[u8], code: &[u8], kind: ErrorKind) {
    assert_eq!(check(params, results, code), Err(kind), "code {code:02x?}");
}

/// The spec's numeric signatures (5.4.7 opcode table), written independently of the crate.
fn signature(op: u8) -> (Vec<u8>, u8) {
    let (i, l, f, d) = (I32, I64, F32, F64);
    match op {
        0x45 => (vec![i], i),
        0x46..=0x4F => (vec![i, i], i),
        0x50 => (vec![l], i),
        0x51..=0x5A => (vec![l, l], i),
        0x5B..=0x60 => (vec![f, f], i),
        0x61..=0x66 => (vec![d, d], i),
        0x67..=0x69 => (vec![i], i),
        0x6A..=0x78 => (vec![i, i], i),
        0x79..=0x7B => (vec![l], l),
        0x7C..=0x8A => (vec![l, l], l),
        0x8B..=0x91 => (vec![f], f),
        0x92..=0x98 => (vec![f, f], f),
        0x99..=0x9F => (vec![d], d),
        0xA0..=0xA6 => (vec![d, d], d),
        0xA7 => (vec![l], i),
        0xA8 | 0xA9 => (vec![f], i),
        0xAA | 0xAB => (vec![d], i),
        0xAC | 0xAD => (vec![i], l),
        0xAE | 0xAF => (vec![f], l),
        0xB0 | 0xB1 => (vec![d], l),
        0xB2 | 0xB3 => (vec![i], f),
        0xB4 | 0xB5 => (vec![l], f),
        0xB6 => (vec![d], f),
        0xB7 | 0xB8 => (vec![i], d),
        0xB9 | 0xBA => (vec![l], d),
        0xBB => (vec![f], d),
        0xBC => (vec![f], i),
        0xBD => (vec![d], l),
        0xBE => (vec![i], f),
        0xBF => (vec![l], d),
        0xC0 | 0xC1 => (vec![i], i), // sign extension
        0xC2..=0xC4 => (vec![l], l),
        _ => unreachable!(),
    }
}

fn constant(t: u8) -> Vec<u8> {
    match t {
        I32 => vec![0x41, 0],
        I64 => vec![0x42, 0],
        F32 => vec![0x43, 0, 0, 0, 0],
        _ => vec![0x44, 0, 0, 0, 0, 0, 0, 0, 0],
    }
}

#[test]
fn every_numeric_instruction_well_and_ill_typed() {
    for op in 0x45..=0xC4u8 {
        let (inputs, output) = signature(op);
        let mut code: Vec<u8> = inputs.iter().flat_map(|t| constant(*t)).collect();
        code.push(op);
        good(&[], &[output], &code);
        // Wrong last operand type.
        let mut wrong = inputs.clone();
        if let Some(last) = wrong.last_mut() {
            *last = if *last == I32 { F64 } else { I32 };
        }
        let mut code: Vec<u8> = wrong.iter().flat_map(|t| constant(*t)).collect();
        code.push(op);
        bad(&[], &[output], &code, Invalid);
        // Missing operand.
        bad(&[], &[output], &[op], Invalid);
    }
}

#[test]
fn saturating_truncation() {
    let sigs = [(F32, I32), (F32, I32), (F64, I32), (F64, I32), (F32, I64), (F32, I64), (F64, I64), (F64, I64)];
    for (sub, (input, output)) in sigs.iter().enumerate() {
        good(&[], &[*output], &[&constant(*input)[..], &[0xFC, sub as u8]].concat());
        let wrong = if *input == F32 { F64 } else { F32 };
        bad(&[], &[*output], &[&constant(wrong)[..], &[0xFC, sub as u8]].concat(), Invalid);
    }
    bad(&[], &[], &[0xFC, 18], Malformed);
    bad(&[], &[], &[0xFC, 0x80, 0x80, 0x80, 0x80, 0x10], Malformed); // LEB too large
}

fn bulk_module(code: &[u8], datacount: bool) -> M {
    let mut m = M::new();
    let t = m.ty(&[], &[]);
    m.memory(1, None).table(FUNCREF, 2, None).table(FUNCREF, 2, None).table(EXTERNREF, 2, None);
    m.elem(&[1, 0x00, 1, 0]); // passive funcref
    m.elem(&[5, EXTERNREF, 1, 0xD0, EXTERNREF, END]); // passive externref
    m.data(&[1, 2, 7, 7]);
    if datacount {
        m.datacount = Some(1);
    }
    let mut c = code.to_vec();
    c.push(END);
    m.func(t, &[], &c);
    m
}

#[test]
fn bulk_memory() {
    let three = [0x41, 0, 0x41, 0, 0x41, 0];
    let ok = |c: &[u8]| assert!(run(&bulk_module(c, true)).is_ok(), "{c:02x?}");
    let err = |c: &[u8], k| assert_eq!(run(&bulk_module(c, true)).err(), Some(k), "{c:02x?}");
    ok(&[&three[..], &[0xFC, 8, 0, 0]].concat()); // memory.init 0
    ok(&[0xFC, 9, 0]); // data.drop 0
    ok(&[&three[..], &[0xFC, 10, 0, 0]].concat()); // memory.copy
    ok(&[&three[..], &[0xFC, 11, 0]].concat()); // memory.fill
    ok(&[&three[..], &[0xFC, 12, 0, 1]].concat()); // table.init elem 0 into table 1
    ok(&[0xFC, 13, 1]); // elem.drop
    ok(&[&three[..], &[0xFC, 14, 0, 1]].concat()); // table.copy
    err(&[&three[..], &[0xFC, 8, 1, 0]].concat(), Invalid); // unknown data segment
    err(&[0xFC, 13, 2], Invalid); // unknown elem segment
    err(&[&three[..], &[0xFC, 12, 1, 0]].concat(), Invalid); // externref segment, funcref table
    err(&[&three[..], &[0xFC, 14, 0, 2]].concat(), Invalid); // copy between types
    err(&[0x41, 0, 0x41, 0, 0xFC, 11, 0], Invalid); // fill needs three operands
    err(&[&three[..], &[0xFC, 11, 1]].concat(), Unsupported); // memory index 1
    // memory.init and data.drop need the data count section (binary format 5.5.13).
    assert_eq!(run(&bulk_module(&[0xFC, 9, 0], false)).err(), Some(Malformed));
    assert!(run(&bulk_module(&[&three[..], &[0xFC, 10, 0, 0]].concat(), false)).is_ok());
}

#[test]
fn reference_types() {
    let ok = |c: &[u8]| assert!(run(&bulk_module(c, true)).is_ok(), "{c:02x?}");
    let err = |c: &[u8], k| assert_eq!(run(&bulk_module(c, true)).err(), Some(k), "{c:02x?}");
    ok(&[0xD0, FUNCREF, 0xD1, 0x1A]); // ref.null, ref.is_null
    ok(&[0xD0, EXTERNREF, 0xD1, 0x1A]);
    err(&[0x41, 0, 0xD1, 0x1A], Invalid);
    ok(&[0xD2, 0, 0x1A]); // ref.func 0 is declared by the elem segment
    ok(&[0x41, 0, 0x25, 2, 0x1A]); // table.get externref table
    ok(&[0x41, 0, 0xD0, EXTERNREF, 0x26, 2]); // table.set
    err(&[0x41, 0, 0xD0, FUNCREF, 0x26, 2], Invalid);
    err(&[0x41, 0, 0x25, 3, 0x1A], Invalid); // unknown table
    ok(&[0xFC, 16, 1, 0x1A]); // table.size
    ok(&[0xD0, FUNCREF, 0x41, 1, 0xFC, 15, 0, 0x1A]); // table.grow
    err(&[0x41, 1, 0xD0, FUNCREF, 0xFC, 15, 0, 0x1A], Invalid);
    ok(&[0x41, 0, 0xD0, EXTERNREF, 0x41, 1, 0xFC, 17, 2]); // table.fill
    err(&[0x41, 0, 0xD0, FUNCREF, 0x41, 1, 0xFC, 17, 2], Invalid);
    ok(&[0xD0, EXTERNREF, 0xD0, EXTERNREF, 0x41, 1, 0x1C, 1, EXTERNREF, 0x1A]); // typed select
    err(&[0xD0, EXTERNREF, 0xD0, EXTERNREF, 0x41, 1, 0x1B, 0x1A], Invalid); // untyped select of refs
    err(&[0x41, 1, 0x41, 1, 0x41, 1, 0x1C, 2, I32, I32, 0x1A], Invalid); // arity 2
    err(&[0x41, 1, 0x42, 1, 0x41, 1, 0x1C, 1, I32, 0x1A], Invalid);
    ok(&[0x41, 0, 0x11, 0, 1]); // call_indirect through table 1
    err(&[0x41, 0, 0x11, 0, 2], Invalid); // externref table

    // ref.func of a function no segment, export or global declares (spec 3.4.10, C.refs).
    let mut m = M::new();
    let t = m.ty(&[], &[]);
    m.func(t, &[], &[0xD2, 1, 0x1A, END]).func(t, &[], &[END]);
    assert_eq!(run(&m).err(), Some(Invalid));
    m.export("f1", 0, 1);
    assert!(run(&m).is_ok());
    let mut g = M::new();
    let t = g.ty(&[], &[]);
    g.global(FUNCREF, false, &[0xD2, 1]);
    g.func(t, &[], &[0xD2, 1, 0x1A, END]).func(t, &[], &[END]);
    assert!(run(&g).is_ok());
}

#[test]
fn mutable_globals_import_and_export() {
    let mut m = M::new();
    m.import_global(I32, true).global(F64, true, &[0x44, 0, 0, 0, 0, 0, 0, 0, 0]);
    m.export("a", 3, 0).export("b", 3, 1);
    let module = run(&m).expect("mutable globals");
    assert!(module.exports().iter().all(|e| matches!(e.ty, ExternType::Global(GlobalType { mutable: true, .. }))));
}

#[test]
fn rejected_proposals_are_unsupported() {
    let cases: &[(&[u8], &str)] = &[
        (&[0xFD, 0x80, 0x02], "relaxed SIMD"),        // i8x16.relaxed_swizzle (0x100)
        (&[0xFD, 0x93, 0x02], "relaxed SIMD"),        // i32x4.relaxed_dot_i8x16_i7x16_add_s (0x113)
        (&[0xFE, 0x03, 0x00], "threads"),             // atomic.fence
        (&[0x06, 0x40, END], "exception"),            // try
        (&[0x08, 0x00], "exception"),                 // throw
        (&[0x1F, 0x40, 0x00, END], "exception"),      // try_table
        (&[0x12, 0x00], "tail call"),                 // return_call
        (&[0x13, 0x00, 0x00], "tail call"),           // return_call_indirect
        (&[0x14, 0x00], "typed function references"), // call_ref
        (&[0xD4], "typed function references"),       // ref.as_non_null
        (&[0xD5, 0x00], "typed function references"), // br_on_null
        (&[0xD6, 0x00], "typed function references"), // br_on_non_null
        (&[0xD3], "garbage collection"),              // ref.eq
        (&[0xFB, 0x00, 0x00], "garbage collection"),  // struct.new

        (&[0x02, 0x69, END], "exception"),            // block (result exnref)
        (&[0x02, 0x64, 0x70, END], "typed function references"),
        (&[0x41, 0, 0x28, 0x42, 1, 0, 0x1A], "multiple memories"),
    ];
    for (code, proposal) in cases {
        let mut c = code.to_vec();
        c.push(END);
        let e = decode(&func_module_env(&[], &[], &c), &Limits::default()).expect_err("rejected");
        assert_eq!(e.kind, Unsupported, "{code:02x?}");
        assert!(e.message.contains(proposal), "{} does not name {proposal}", e.message);
    }
    for op in [0x27u8, 0xC5, 0xCF, 0xD7, 0xFF, 0x16, 0x1D] {
        bad(&[], &[], &[op], Malformed);
    }
}

#[test]
fn deep_nesting_does_not_recurse() {
    // 200,000 nested blocks: validation uses explicit stacks only.
    let n = 200_000;
    let mut code = Vec::with_capacity(n * 3 + 1);
    for _ in 0..n {
        code.extend([0x02, 0x40]);
    }
    code.extend(std::iter::repeat_n(END, n + 1));
    let module = decode(&func_module(&[], &[], &[], &code), &Limits::default()).expect("deep");
    assert_eq!(module.bodies()[0].max_control_depth as usize, n + 1);
    // Unclosed nesting is malformed, not a crash.
    code.truncate(n * 2);
    assert_eq!(decode(&func_module(&[], &[], &[], &code), &Limits::default()).map_err(|e| e.kind).err(), Some(Malformed));
}

#[test]
fn large_br_table_is_linear() {
    // 1,000,000 labels to 1,000 distinct multi-value blocks would be quadratic without
    // the distinct-label check; here 500,000 labels into nested blocks.
    let mut m = M::new();
    let t = m.ty(&[], &[]);
    let depth = 1000usize;
    let mut code = Vec::new();
    for _ in 0..depth {
        code.extend([0x02, 0x40]);
    }
    code.extend([0x41, 0, 0x0E]);
    let labels = 500_000u64;
    code.extend(uleb(labels));
    for i in 0..labels {
        code.extend(uleb(i % depth as u64));
    }
    code.push(0);
    code.extend(std::iter::repeat_n(END, depth + 1));
    m.func(t, &[], &code);
    assert!(run(&m).is_ok());
}

#[test]
fn fixed_width_simd_is_accepted() {
    // W4: every instruction of the finished SIMD proposal decodes and validates; v128
    // in a block type, a local, a global and a typed select. Relaxed SIMD stays refused
    // (`rejected_proposals_are_unsupported`).
    assert!(decode(&builder::simd_corpus::simd_module(), &Limits::default()).is_ok());
    let mut code = vec![0x02, V128, 0xFD, 0x0C];
    code.extend([0; 16]);
    code.extend([END, 0x20, 0, 0x41, 1, 0x1C, 1, V128, 0x1A, END]);
    let mut m = M::new();
    let t = m.ty(&[], &[]);
    m.global(V128, false, &[[0xFD, 0x0C].as_slice(), &[9; 16]].concat()).func(t, &[(1, V128)], &code);
    assert!(run(&m).is_ok());
}
