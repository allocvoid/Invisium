//! Control flow, calls, globals and hand-assembled algorithms (W2 part 1). Expected
//! values are computed by hand.

mod builder;
use builder::run::*;
use builder::*;
use invisium_wasm::{Extern, Limits, NoHost, Store, TrapKind, Value};

fn i32_of(r: Vec<Value>) -> i32 {
    match r[..] {
        [Value::I32(x)] => x,
        _ => panic!("expected one i32, got {r:?}"),
    }
}

#[test]
fn branches_drop_and_keep() {
    // 1 + (block (result i32) 2 3 br 0) = 1 + 3
    let (mut s, i) = one_func(&[], &[I32], &[], &[0x41, 1, 0x02, 0x7F, 0x41, 2, 0x41, 3, 0x0C, 0, 0x0B, 0x6A, 0x0B]);
    assert_eq!(i32_of(call(&mut s, i, "f", &[]).unwrap()), 4);
    // br_if carries the value when taken, falls through otherwise.
    let code = [0x02, 0x7F, 0x41, 5, 0x20, 0, 0x0D, 0, 0x1A, 0x41, 6, 0x0B, 0x0B];
    let (mut s, i) = one_func(&[I32], &[I32], &[], &code);
    assert_eq!(i32_of(call(&mut s, i, "f", &[Value::I32(1)]).unwrap()), 5);
    assert_eq!(i32_of(call(&mut s, i, "f", &[Value::I32(0)]).unwrap()), 6);
    // return from two blocks deep.
    let (mut s, i) = one_func(&[], &[I32], &[], &[0x02, 0x40, 0x02, 0x40, 0x41, 9, 0x0F, 0x0B, 0x0B, 0x41, 0, 0x0B]);
    assert_eq!(i32_of(call(&mut s, i, "f", &[]).unwrap()), 9);
    // if without else.
    let code = [0x20, 0, 0x04, 0x40, 0x41, 7, 0x21, 1, 0x0B, 0x20, 1, 0x0B];
    let (mut s, i) = one_func(&[I32], &[I32], &[(1, I32)], &code);
    assert_eq!(i32_of(call(&mut s, i, "f", &[Value::I32(1)]).unwrap()), 7);
    assert_eq!(i32_of(call(&mut s, i, "f", &[Value::I32(0)]).unwrap()), 0);
}

#[test]
fn multi_value_blocks_and_calls() {
    let mut m = M::new();
    let t0 = m.ty(&[I32, I32], &[I32]);
    let t1 = m.ty(&[I32], &[I32]);
    let t2 = m.ty(&[], &[I32, I32]);
    let t3 = m.ty(&[], &[I32, I64]);
    let t4 = m.ty(&[], &[I32]);
    // if with a parameter: x c -> c ? x + 10 : x * 3
    m.func(t0, &[], &[0x20, 0, 0x20, 1, 0x04, t1 as u8, 0x41, 10, 0x6A, 0x05, 0x41, 3, 0x6C, 0x0B, 0x0B]);
    // a block with two results: 1 - 2
    m.func(t4, &[], &[0x02, t2 as u8, 0x41, 1, 0x41, 2, 0x0B, 0x6B, 0x0B]);
    // two results from a function, passed through a call
    m.func(t3, &[], &[0x41, 1, 0x42, 2, 0x0B]);
    m.func(t3, &[], &[0x10, 2, 0x0B]);
    // a loop with a parameter, branching back with its value until it is 0
    m.func(t4, &[(1, I32)], &[0x41, 10, 0x03, t1 as u8, 0x41, 1, 0x6B, 0x22, 0, 0x20, 0, 0x0D, 0, 0x0B, 0x0B]);
    m.export("if", 0, 0).export("block", 0, 1).export("pair", 0, 3).export("loop", 0, 4);
    let (mut s, i) = instance(&m.build());
    assert_eq!(i32_of(call(&mut s, i, "if", &[Value::I32(4), Value::I32(1)]).unwrap()), 14);
    assert_eq!(i32_of(call(&mut s, i, "if", &[Value::I32(4), Value::I32(0)]).unwrap()), 12);
    assert_eq!(i32_of(call(&mut s, i, "block", &[]).unwrap()), -1);
    assert_eq!(call(&mut s, i, "pair", &[]).unwrap(), vec![Value::I32(1), Value::I64(2)]);
    assert_eq!(i32_of(call(&mut s, i, "loop", &[]).unwrap()), 0);
}

fn factorials() -> (Store, invisium_wasm::InstanceId) {
    let mut m = M::new();
    let t = m.ty(&[I64], &[I64]);
    let rec = [
        0x20, 0, 0x42, 1, 0x57, 0x04, 0x7E, 0x42, 1, 0x05, 0x20, 0, 0x20, 0, 0x42, 1, 0x7D, 0x10, 0, 0x7E, 0x0B, 0x0B,
    ];
    let iter = [
        0x42, 1, 0x21, 1, 0x02, 0x40, 0x03, 0x40, 0x20, 0, 0x50, 0x0D, 1, 0x20, 1, 0x20, 0, 0x7E, 0x21, 1, 0x20, 0,
        0x42, 1, 0x7D, 0x21, 0, 0x0C, 0, 0x0B, 0x0B, 0x20, 1, 0x0B,
    ];
    m.func(t, &[], &rec).func(t, &[(1, I64)], &iter);
    m.export("rec", 0, 0).export("iter", 0, 1);
    instance(&m.build())
}

#[test]
fn factorial_recursive_and_iterative() {
    let (mut s, i) = factorials();
    for name in ["rec", "iter"] {
        assert_eq!(call(&mut s, i, name, &[Value::I64(0)]).unwrap(), vec![Value::I64(1)]);
        assert_eq!(call(&mut s, i, name, &[Value::I64(5)]).unwrap(), vec![Value::I64(120)]);
        assert_eq!(call(&mut s, i, name, &[Value::I64(20)]).unwrap(), vec![Value::I64(2_432_902_008_176_640_000)]);
    }
    // Wrong argument types are a trap, not a panic.
    let f = func(&s, i, "rec");
    assert_eq!(s.invoke(f, &[Value::I32(5)], &mut NoHost).unwrap_err().kind, TrapKind::Misuse);
    assert_eq!(s.invoke(f, &[], &mut NoHost).unwrap_err().kind, TrapKind::Misuse);
}

#[test]
fn fibonacci_recursive_and_iterative() {
    let mut m = M::new();
    let t0 = m.ty(&[I32], &[I32]);
    let t1 = m.ty(&[I32], &[I64]);
    let rec = [
        0x20, 0, 0x41, 2, 0x48, 0x04, 0x7F, 0x20, 0, 0x05, 0x20, 0, 0x41, 1, 0x6B, 0x10, 0, 0x20, 0, 0x41, 2, 0x6B,
        0x10, 0, 0x6A, 0x0B, 0x0B,
    ];
    let iter = [
        0x42, 0, 0x21, 1, 0x42, 1, 0x21, 2, 0x02, 0x40, 0x03, 0x40, 0x20, 0, 0x45, 0x0D, 1, 0x20, 1, 0x20, 2, 0x7C,
        0x21, 3, 0x20, 2, 0x21, 1, 0x20, 3, 0x21, 2, 0x20, 0, 0x41, 1, 0x6B, 0x21, 0, 0x0C, 0, 0x0B, 0x0B, 0x20, 1,
        0x0B,
    ];
    m.func(t0, &[], &rec).func(t1, &[(3, I64)], &iter);
    m.export("rec", 0, 0).export("iter", 0, 1);
    let (mut s, i) = instance(&m.build());
    assert_eq!(i32_of(call(&mut s, i, "rec", &[Value::I32(1)]).unwrap()), 1);
    assert_eq!(i32_of(call(&mut s, i, "rec", &[Value::I32(20)]).unwrap()), 6765);
    assert_eq!(call(&mut s, i, "iter", &[Value::I32(50)]).unwrap(), vec![Value::I64(12_586_269_025)]);
    assert_eq!(call(&mut s, i, "iter", &[Value::I32(90)]).unwrap(), vec![Value::I64(2_880_067_194_370_816_120)]);
}

#[test]
fn br_table_state_machine() {
    // States 0 -> 1 -> 2 -> 0 ..., each step: s0 acc += 1, s1 acc *= 2, s2 acc -= 3.
    let code = [
        0x02, 0x40, 0x03, 0x40, 0x20, 1, 0x45, 0x0D, 1, 0x20, 1, 0x41, 1, 0x6B, 0x21, 1, 0x02, 0x40, 0x02, 0x40, 0x02,
        0x40, 0x20, 2, 0x0E, 3, 0, 1, 2, 2, 0x0B, 0x20, 0, 0x41, 1, 0x6A, 0x21, 0, 0x41, 1, 0x21, 2, 0x0C, 2, 0x0B,
        0x20, 0, 0x41, 2, 0x6C, 0x21, 0, 0x41, 2, 0x21, 2, 0x0C, 1, 0x0B, 0x20, 0, 0x41, 3, 0x6B, 0x21, 0, 0x41, 0,
        0x21, 2, 0x0C, 0, 0x0B, 0x0B, 0x20, 0, 0x0B,
    ];
    let (mut s, i) = one_func(&[I32, I32], &[I32], &[(1, I32)], &code);
    // 5 -> 6 12 9 10 20 17 18 36
    assert_eq!(i32_of(call(&mut s, i, "f", &[Value::I32(5), Value::I32(8)]).unwrap()), 36);
    assert_eq!(i32_of(call(&mut s, i, "f", &[Value::I32(5), Value::I32(3)]).unwrap()), 9);
    assert_eq!(i32_of(call(&mut s, i, "f", &[Value::I32(5), Value::I32(0)]).unwrap()), 5);
    // Out-of-range indices take the default.
    let code = [
        0x02, 0x40, 0x02, 0x40, 0x02, 0x40, 0x20, 0, 0x0E, 2, 0, 1, 2, 0x0B, 0x41, 0xE4, 0x00, 0x0F, 0x0B, 0x41, 0xC8,
        0x01, 0x0F, 0x0B, 0x41, 0xAC, 0x02, 0x0B,
    ];
    let (mut s, i) = one_func(&[I32], &[I32], &[], &code);
    for (x, want) in [(0, 100), (1, 200), (2, 300), (99, 300), (-1, 300)] {
        assert_eq!(i32_of(call(&mut s, i, "f", &[Value::I32(x)]).unwrap()), want, "x = {x}");
    }
}

#[test]
fn globals_and_traps() {
    let mut m = M::new();
    let t = m.ty(&[], &[I32]);
    m.global(I32, true, &i32_const(41)).global(I64, false, &[0x42, 7]);
    m.func(t, &[], &[0x23, 0, 0x41, 1, 0x6A, 0x24, 0, 0x23, 0, 0x0B]);
    m.func(t, &[], &[0x00, 0x0B]);
    m.export("inc", 0, 0).export("trap", 0, 1).export("g", 3, 0).export("k", 3, 1);
    let (mut s, i) = instance(&m.build());
    assert_eq!(i32_of(call(&mut s, i, "inc", &[]).unwrap()), 42);
    assert_eq!(call(&mut s, i, "trap", &[]).unwrap_err().kind, TrapKind::Unreachable);
    // The store keeps working after a trap.
    assert_eq!(i32_of(call(&mut s, i, "inc", &[]).unwrap()), 43);
    let (Some(Extern::Global(g)), Some(Extern::Global(k))) = (s.export(i, "g"), s.export(i, "k")) else { panic!() };
    assert_eq!(s.global_get(g), Some(Value::I32(43)));
    assert_eq!(s.global_get(k), Some(Value::I64(7)));
    s.global_set(g, Value::I32(100)).unwrap();
    assert_eq!(i32_of(call(&mut s, i, "inc", &[]).unwrap()), 101);
    assert!(s.global_set(k, Value::I64(1)).is_err(), "immutable");
    assert!(s.global_set(g, Value::I64(1)).is_err(), "wrong type");
    assert!(s.export(i, "missing").is_none());
}

#[test]
fn tight_loop_speed() {
    // local 0 counts down to zero: local.get, i32.const, i32.sub, local.tee, br_if per iteration.
    let code = [0x03, 0x40, 0x20, 0, 0x41, 1, 0x6B, 0x22, 0, 0x0D, 0, 0x0B, 0x20, 0, 0x0B];
    let (mut s, i) = one_func(&[I32], &[I32], &[], &code);
    let n = 50_000_000;
    let started = std::time::Instant::now();
    assert_eq!(i32_of(call(&mut s, i, "f", &[Value::I32(n)]).unwrap()), 0);
    let secs = started.elapsed().as_secs_f64();
    println!("tight loop: {n} iterations in {secs:.3} s = {:.1} M iterations/s", n as f64 / secs / 1e6);
    let _ = Store::new(Limits::default());
}
