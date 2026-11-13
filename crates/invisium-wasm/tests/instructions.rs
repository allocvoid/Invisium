//! Instruction typing (spec 3.3) and the validation algorithm (spec appendix A.3).

mod builder;
use builder::*;
use invisium_wasm::*;
use ErrorKind::{Invalid, Malformed, Unsupported};

/// Validates `code` (without its final `end`) as the body of a `params -> results`
/// function in a module with one memory and a funcref table.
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

#[test]
fn control_instructions() {
    good(&[], &[], &[0x01]); // nop
    good(&[], &[I32], &[0x02, I32, 0x41, 1, END]); // block (result i32)
    bad(&[], &[I32], &[0x02, I32, END], Invalid); // block leaves nothing
    bad(&[], &[], &[0x02, 0x40, 0x41, 1, END], Invalid); // block leaves a value
    good(&[], &[], &[0x03, 0x40, 0x0C, 0, END]); // loop: br 0 needs no values
    good(&[I32], &[I32], &[0x20, 0, 0x04, I32, 0x41, 1, 0x05, 0x41, 2, END]); // if/else
    bad(&[I32], &[I32], &[0x20, 0, 0x04, I32, 0x41, 1, END], Invalid); // if without else changes type
    bad(&[], &[], &[0x04, 0x40, END], Invalid); // if needs a condition
    bad(&[], &[], &[0x41, 0, 0x05], Malformed); // else without if
    bad(&[], &[], &[0x02, 0x40, 0x41, 0, 0x04, 0x40, 0x05, 0x05, END, END], Malformed); // double else
    good(&[], &[I32], &[0x02, I32, 0x41, 7, 0x0C, 0, END]); // br with value
    bad(&[], &[I32], &[0x02, I32, 0x42, 7, 0x0C, 0, END], Invalid); // br with wrong type
    bad(&[], &[], &[0x0C, 1], Invalid); // unknown label
    good(&[I32], &[I32], &[0x02, I32, 0x41, 1, 0x20, 0, 0x0D, 0, END]); // br_if
    bad(&[I32], &[I32], &[0x02, I32, 0x41, 1, 0x0D, 0, END], Invalid); // br_if needs both
    good(&[I32], &[], &[0x02, 0x40, 0x20, 0, 0x0E, 2, 0, 1, 0, END]); // br_table
    bad(&[I32], &[], &[0x02, I32, 0x41, 0, 0x20, 0, 0x0E, 1, 0, 1, END, 0x1A], Invalid); // arities differ
    bad(&[I32], &[], &[0x20, 0, 0x0E, 1, 5, 0], Invalid); // unknown label in table
    good(&[], &[I64], &[0x42, 1, 0x0F]); // return
    bad(&[], &[I64], &[0x41, 1, 0x0F], Invalid);
    bad(&[], &[], &[0x41, 1], Invalid); // value left at function end
    good(&[], &[], &[0x10, 0]); // call self
    bad(&[], &[], &[0x10, 1], Invalid); // unknown function
    bad(&[I32], &[], &[0x10, 0], Invalid); // call needs its argument
    good(&[], &[], &[0x41, 0, 0x11, 0, 0]); // call_indirect type 0 table 0
    bad(&[], &[], &[0x11, 0, 0], Invalid); // no index operand
    bad(&[], &[], &[0x41, 0, 0x11, 1, 0], Invalid); // unknown type
    bad(&[], &[], &[0x41, 0, 0x11, 0, 1], Invalid); // unknown table
    good(&[], &[], &[0x41, 1, 0x1A]); // drop
    bad(&[], &[], &[0x1A], Invalid);
    good(&[], &[F64], &[0x44, 0, 0, 0, 0, 0, 0, 0, 0, 0x44, 0, 0, 0, 0, 0, 0, 0, 0, 0x41, 1, 0x1B]);
    bad(&[], &[I32], &[0x41, 1, 0x42, 1, 0x41, 1, 0x1B], Invalid); // select operands differ
}

#[test]
fn unreachable_rule_is_stack_polymorphic() {
    good(&[], &[I32], &[0x00]); // unreachable satisfies any result
    good(&[], &[I32], &[0x00, 0x6A]); // i32.add on an empty polymorphic stack
    good(&[], &[], &[0x00, 0x1A, 0x1A, 0x1A]);
    good(&[], &[I32], &[0x00, 0x1B]); // select of unknowns
    good(&[], &[F32], &[0x43, 0, 0, 0, 0, 0x0C, 0, 0x8C]); // after br, f32.neg is fine
    bad(&[], &[I32], &[0x00, 0x42, 0, 0x6A], Invalid); // a known i64 still mismatches
    bad(&[], &[], &[0x00, 0x41, 0], Invalid); // known value left at end
    good(&[], &[I32], &[0x41, 0, 0x0F, 0x02, I32, 0x00, END]); // return then a block
    bad(&[], &[I32], &[0x0F], Invalid); // return still needs its values
    // br_table in unreachable code may target labels of different types with equal arity
    // (spec A.3: pop_vals of Unknown keeps Unknown).
    good(&[], &[], &[0x02, I32, 0x02, F32, 0x00, 0x0E, 1, 1, 0, END, 0x1A, 0x41, 0, END, 0x1A]);
    bad(&[I32], &[], &[0x02, I32, 0x02, F32, 0x43, 0, 0, 0, 0, 0x20, 0, 0x0E, 1, 1, 0, END, 0x1A, 0x41, 0, END, 0x1A], Invalid);
    // Unknown from unreachable may not satisfy a reference-only check incorrectly.
    good(&[], &[I32], &[0x00, 0xD1]);
}

#[test]
fn multi_value() {
    let mut m = M::new();
    let t2 = m.ty(&[I32, I32], &[I32, I32]); // 0
    let t_f = m.ty(&[], &[I32, I64]); // 1
    let t_p = m.ty(&[I32], &[I32]); // 2
    let swap = [0x20, 0, 0x20, 1, 0x02, t2 as u8, 0x21, 2, 0x21, 3, 0x20, 3, 0x20, 2, END, END];
    m.func(t2, &[(2, I32)], &swap); // swap through a block with params
    m.func(t_f, &[], &[0x41, 1, 0x42, 2, END]); // two results
    m.func(t_p, &[], &[0x20, 0, 0x03, t_p as u8, 0x41, 1, 0x6B, END, END]); // loop with a param
    m.func(t_p, &[], &[0x20, 0, 0x20, 0, 0x04, t_p as u8, 0x41, 1, 0x6A, 0x05, 0x41, 2, 0x6C, END, END]);
    m.func(t_f, &[], &[0x02, t_f as u8, 0x41, 1, 0x42, 2, 0x0C, 0, END, END]); // br with two values
    m.func(t_f, &[], &[0x10, 1, END]); // call returning two values
    let module = decode(&m.build(), &Limits::default()).expect("multi-value module");
    assert_eq!(module.bodies().len(), 6);
    assert!(module.bodies()[0].max_operand_depth >= 2);

    let mut bad_m = M::new();
    let t = bad_m.ty(&[I32, I32], &[I32]);
    bad_m.func(t, &[], &[0x41, 1, 0x02, t as u8, 0x6A, END, END]); // block needs two params
    assert_eq!(decode(&bad_m.build(), &Limits::default()).map_err(|e| e.kind).err(), Some(Invalid));
    let mut bad_m = M::new();
    let t = bad_m.ty(&[], &[]);
    bad_m.func(t, &[], &[0x02, 0x05, END, END]); // block type index 5 is unknown
    assert_eq!(decode(&bad_m.build(), &Limits::default()).map_err(|e| e.kind).err(), Some(Invalid));
}

#[test]
fn variable_instructions() {
    good(&[I32], &[I32], &[0x20, 0]);
    bad(&[I32], &[I32], &[0x20, 1], Invalid);
    good(&[I64], &[], &[0x42, 0, 0x21, 0]);
    bad(&[I64], &[], &[0x41, 0, 0x21, 0], Invalid);
    good(&[F32], &[F32], &[0x43, 0, 0, 0, 0, 0x22, 0]);
    // Declared locals follow the parameters.
    let ok = decode(&func_module(&[I32], &[F64], &[(3, F64)], &[0x20, 3, END]), &Limits::default());
    assert!(ok.is_ok());
    let mut m = M::new();
    let t = m.ty(&[], &[]);
    m.import_global(I32, false).global(I64, true, &[0x42, 0]);
    m.func(t, &[], &[0x23, 0, 0x1A, 0x23, 1, 0x24, 1, END]);
    assert!(decode(&m.build(), &Limits::default()).is_ok());
    let mut m2 = m.clone();
    m2.codes.clear();
    m2.funcs.clear();
    m2.func(t, &[], &[0x41, 0, 0x24, 0, END]); // immutable
    assert_eq!(decode(&m2.build(), &Limits::default()).map_err(|e| e.kind).err(), Some(Invalid));
    m2.codes.clear();
    m2.funcs.clear();
    m2.func(t, &[], &[0x23, 2, 0x1A, END]); // unknown global
    assert_eq!(decode(&m2.build(), &Limits::default()).map_err(|e| e.kind).err(), Some(Invalid));
}

#[test]
fn memory_instructions() {
    // (opcode, value type, natural alignment, is store) for every load and store.
    let table: &[(u8, u8, u32, bool)] = &[
        (0x28, I32, 2, false), (0x29, I64, 3, false), (0x2A, F32, 2, false), (0x2B, F64, 3, false),
        (0x2C, I32, 0, false), (0x2D, I32, 0, false), (0x2E, I32, 1, false), (0x2F, I32, 1, false),
        (0x30, I64, 0, false), (0x31, I64, 0, false), (0x32, I64, 1, false), (0x33, I64, 1, false),
        (0x34, I64, 2, false), (0x35, I64, 2, false), (0x36, I32, 2, true), (0x37, I64, 3, true),
        (0x38, F32, 2, true), (0x39, F64, 3, true), (0x3A, I32, 0, true), (0x3B, I32, 1, true),
        (0x3C, I64, 0, true), (0x3D, I64, 1, true), (0x3E, I64, 2, true),
    ];
    for &(op, t, natural, store) in table {
        let value = match t {
            I32 => vec![0x41, 0],
            I64 => vec![0x42, 0],
            F32 => vec![0x43, 0, 0, 0, 0],
            _ => vec![0x44, 0, 0, 0, 0, 0, 0, 0, 0],
        };
        let n = natural as u8;
        if store {
            good(&[], &[], &[&[0x41, 0][..], &value, &[op, n, 0]].concat());
            let wrong: &[u8] = if t == I32 { &[0x42, 0] } else { &[0x41, 0] };
            bad(&[], &[], &[&[0x41, 0][..], wrong, &[op, n, 0]].concat(), Invalid);
            bad(&[], &[], &[&[0x41, 0][..], &value, &[op, n + 1, 0]].concat(), Invalid); // over-aligned
        } else {
            good(&[], &[t], &[0x41, 0, op, n, 8]);
            bad(&[], &[t], &[0x42, 0, op, n, 8], Invalid); // i64 address
            bad(&[], &[t], &[0x41, 0, op, n + 1, 8], Invalid);
        }
        // Without a memory.
        let mut c = vec![0x41, 0, op, 0, 0];
        if store {
            c = [&[0x41, 0][..], &value, &[op, 0, 0]].concat();
        } else {
            c.push(0x1A);
        }
        c.push(END);
        assert_eq!(decode(&func_module(&[], &[], &[], &c), &Limits::default()).map_err(|e| e.kind).err(), Some(Invalid));
    }
    good(&[], &[I32], &[0x3F, 0]);
    good(&[], &[I32], &[0x41, 1, 0x40, 0]);
    bad(&[], &[I32], &[0x42, 1, 0x40, 0], Invalid);
    bad(&[], &[I32], &[0x3F, 1], Unsupported); // memory index 1
    bad(&[], &[I32], &[0x41, 0, 0x28, 0x42, 0, 1], Unsupported); // memarg with a memory index
}
