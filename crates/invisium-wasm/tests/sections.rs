//! Every section kind, valid and malformed; header, order, sizes, LEB128, names.

mod builder;
use builder::*;
use invisium_wasm::*;

fn ok(b: &[u8]) -> Module {
    decode(b, &Limits::default()).unwrap_or_else(|e| panic!("expected a valid module: {e}"))
}
fn kind(b: &[u8]) -> ErrorKind {
    match decode(b, &Limits::default()) {
        Ok(_) => panic!("expected an error"),
        Err(e) => e.kind,
    }
}
use ErrorKind::{Invalid, Malformed, Unsupported};

#[test]
fn module_header() {
    ok(&header());
    assert_eq!(kind(b"\0asn\x01\0\0\0"), Malformed);
    assert_eq!(kind(b"\0asm\x02\0\0\0"), Malformed);
    assert_eq!(kind(b"\0asm\x01\0"), Malformed);
    assert_eq!(kind(b""), Malformed);
}

#[test]
fn type_section() {
    let mut m = M::new();
    m.ty(&[], &[]);
    m.ty(&[I32, I64, F32, F64, FUNCREF, EXTERNREF], &[I32, I64]);
    let module = ok(&m.build());
    assert_eq!(module.types().len(), 2);
    assert_eq!(module.types()[1].params.len(), 6);
    assert_eq!(kind(&raw(&[(1, vec![1, 0x61, 0, 0])])), Malformed);
    assert_eq!(kind(&raw(&[(1, vec![1, 0x5F, 0, 0])])), Unsupported); // struct type: GC
    assert_eq!(ok(&raw(&[(1, vec![1, 0x60, 1, 0x7B, 0])])).types()[0].params[0], ValType::V128); // v128 (W4)
    assert_eq!(kind(&raw(&[(1, vec![1, 0x60, 1, 0x40, 0])])), Malformed);
    assert_eq!(kind(&raw(&[(1, vec![1, 0x60, 1])])), Malformed); // truncated
    assert_eq!(kind(&raw(&[(1, vec![5, 0x60, 0, 0])])), Malformed); // count beyond bytes
}

#[test]
fn import_section() {
    let mut m = M::new();
    let t = m.ty(&[I32], &[]);
    m.import_func(t)
        .import("env", "t", &[0x01, FUNCREF, 0x00, 1])
        .import("env", "m", &[0x02, 0x01, 1, 2])
        .import_global(I64, true);
    let module = ok(&m.build());
    let im = module.imports();
    assert_eq!(im.len(), 4);
    assert_eq!(im[0].kind, ExternKind::Func);
    assert_eq!(im[0].type_index, Some(0));
    assert_eq!(im[1].ty, ExternType::Table(TableType { elem: ValType::FuncRef, limits: SizeLimits { min: 1, max: None } }));
    assert_eq!(im[3].ty, ExternType::Global(GlobalType { val: ValType::I64, mutable: true }));
    assert!(module.memory_imported());

    let mut m = M::new();
    m.import("a", "b", &[0x05, 0]);
    assert_eq!(kind(&m.build()), Malformed);
    let mut m = M::new();
    m.import("a", "b", &[0x04, 0, 0]); // tag
    assert_eq!(kind(&m.build()), Unsupported);
    let mut m = M::new();
    m.import_func(0); // no such type
    assert_eq!(kind(&m.build()), Invalid);
    let mut m = M::new();
    m.imports.push(vec![1, 0xFF, 1, b'x', 0x03, I32, 0]); // module name not UTF-8
    assert_eq!(kind(&m.build()), Malformed);
}

#[test]
fn function_and_code_sections() {
    ok(&func_module(&[], &[], &[], &[END]));
    // Function section names an unknown type.
    assert_eq!(kind(&raw(&[(1, vec![1, 0x60, 0, 0]), (3, vec![1, 1])])), Invalid);
    // Function without code, code without function.
    assert_eq!(kind(&raw(&[(1, vec![1, 0x60, 0, 0]), (3, vec![1, 0])])), Malformed);
    assert_eq!(kind(&raw(&[(1, vec![1, 0x60, 0, 0]), (10, vec![1, 2, 0, END])])), Malformed);
    // Body bytes after the final end; body missing its end.
    assert_eq!(kind(&func_module(&[], &[], &[], &[END, 0x01])), Malformed);
    assert_eq!(kind(&func_module(&[], &[], &[], &[0x01])), Malformed);
    // Locals are expanded and kept.
    let module = ok(&func_module(&[I32], &[], &[(2, I64), (1, F32)], &[END]));
    assert_eq!(module.bodies()[0].locals, vec![(2, ValType::I64), (1, ValType::F32)]);
    assert_eq!(module.bodies()[0].local_count, 3);
    assert_eq!(module.bodies()[0].code, vec![END]);
    // Body size declared larger than the section.
    assert_eq!(kind(&raw(&[(1, vec![1, 0x60, 0, 0]), (3, vec![1, 0]), (10, vec![1, 9, 0, END])])), Malformed);
}

#[test]
fn table_section() {
    let mut m = M::new();
    m.table(FUNCREF, 1, Some(2)).table(EXTERNREF, 0, None);
    assert_eq!(ok(&m.build()).tables().len(), 2);
    let mut m = M::new();
    m.table(I32, 1, None);
    assert_eq!(kind(&m.build()), Malformed);
    let mut m = M::new();
    m.table(FUNCREF, 3, Some(2));
    assert_eq!(kind(&m.build()), Invalid);
    assert_eq!(kind(&raw(&[(4, vec![1, FUNCREF, 0x02, 0])])), Malformed);
    assert_eq!(kind(&raw(&[(4, vec![1, 0x40, 0, FUNCREF, 0, 0])])), Unsupported); // table initialiser
}

#[test]
fn memory_section() {
    let mut m = M::new();
    m.memory(1, Some(65536));
    assert_eq!(ok(&m.build()).memory().map(|t| t.limits.max), Some(Some(65536)));
    let mut m = M::new();
    m.memory(1, None).memory(1, None);
    assert_eq!(kind(&m.build()), Unsupported); // multiple memories
    assert_eq!(kind(&raw(&[(5, vec![1, 0x03, 1, 1])])), Unsupported); // shared: threads
    assert_eq!(kind(&raw(&[(5, vec![1, 0x04, 1])])), Unsupported); // memory64
    assert_eq!(kind(&raw(&[(5, vec![1, 0x08, 1])])), Malformed);
    let mut m = M::new();
    m.memory(2, Some(1));
    assert_eq!(kind(&m.build()), Invalid);
    let mut m = M::new();
    m.memory(0, Some(65537)); // spec 3.2.4: at most 2^16 pages
    assert_eq!(kind(&m.build()), Invalid);
    let mut m = M::new();
    m.import("a", "m", &[0x02, 0, 1]).memory(1, None);
    assert_eq!(kind(&m.build()), Unsupported);
}

#[test]
fn global_section() {
    let mut m = M::new();
    m.import_global(I32, false)
        .global(I32, false, &i32_const(-5))
        .global(I64, true, &[0x42, 0x7F])
        .global(F32, false, &[0x43, 0, 0, 0x80, 0x3F])
        .global(F64, false, &[0x44, 0, 0, 0, 0, 0, 0, 0xF0, 0x3F])
        .global(FUNCREF, false, &[0xD0, FUNCREF])
        .global(EXTERNREF, true, &[0xD0, EXTERNREF])
        .global(I32, false, &[0x23, 0]);
    let module = ok(&m.build());
    assert_eq!(module.global_types().len(), 8);
    assert_eq!(module.defined_globals()[0].init, ConstExpr::I32(-5));
    assert_eq!(module.defined_globals()[1].init, ConstExpr::I64(-1));
    assert_eq!(module.defined_globals()[6].init, ConstExpr::GlobalGet(0));

    let bad = |t: u8, init: &[u8]| {
        let mut m = M::new();
        m.import_global(I32, true).global(I32, false, &i32_const(1)).global(t, false, init);
        kind(&m.build())
    };
    assert_eq!(bad(I64, &i32_const(1)), Invalid); // type mismatch
    assert_eq!(bad(I32, &[0x41, 1, 0x41, 2, 0x6A]), Invalid); // i32.add: not constant
    assert_eq!(bad(I32, &[0x23, 1]), Invalid); // a defined global
    assert_eq!(bad(I32, &[0x23, 0]), Invalid); // a mutable import
    assert_eq!(bad(I32, &[]), Invalid); // empty
    assert_eq!(bad(I32, &[0x20, 0]), Invalid); // local.get
    assert_eq!(bad(I32, &[0xD2, 0]), Invalid); // no function 0
    let mut v128_const = vec![0xFD, 0x0C];
    v128_const.extend([7; 16]);
    assert_eq!(bad(I32, &v128_const), Invalid); // v128.const is not an i32
    assert_eq!(bad(I32, &[0xFD, 0x0C, 1, 2]), Malformed); // v128.const cut short
    assert_eq!(bad(V128, &[0xFD, 0x0F]), Invalid); // i8x16.splat: not constant
    assert_eq!(kind(&raw(&[(6, vec![1, I32, 2, 0x41, 0, END])])), Malformed); // mutability byte
}

#[test]
fn export_section() {
    let mut m = M::new();
    let t = m.ty(&[], &[]);
    m.import_global(I32, true)
        .func(t, &[], &[END])
        .table(FUNCREF, 1, None)
        .memory(1, None)
        .export("f", 0, 0)
        .export("t", 1, 0)
        .export("m", 2, 0)
        .export("g", 3, 0);
    let module = ok(&m.build());
    let ex = module.exports();
    assert_eq!(ex.len(), 4);
    assert_eq!(ex[0].ty, ExternType::Func(FuncType::default()));
    assert_eq!(ex[3].ty, ExternType::Global(GlobalType { val: ValType::I32, mutable: true }));

    let mut dup = m.clone();
    dup.export("f", 0, 0);
    assert_eq!(kind(&dup.build()), Invalid);
    for (k, idx) in [(0u8, 1u32), (1, 1), (2, 1), (3, 1)] {
        let mut bad = m.clone();
        bad.export("x", k, idx);
        assert_eq!(kind(&bad.build()), Invalid, "export kind {k}");
    }
    let mut bad = m.clone();
    bad.export("x", 5, 0);
    assert_eq!(kind(&bad.build()), Malformed);
    let mut bad = m.clone();
    bad.exports.push(vec![2, 0xC3, 0x28, 0, 0]); // invalid UTF-8
    assert_eq!(kind(&bad.build()), Malformed);
}

#[test]
fn start_section() {
    let mut m = M::new();
    let t = m.ty(&[], &[]);
    let t2 = m.ty(&[I32], &[]);
    m.func(t, &[], &[END]).func(t2, &[], &[END]);
    m.start = Some(0);
    assert_eq!(ok(&m.build()).start(), Some(0));
    m.start = Some(1);
    assert_eq!(kind(&m.build()), Invalid);
    m.start = Some(2);
    assert_eq!(kind(&m.build()), Invalid);
}
