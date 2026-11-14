//! W5: functions translated on first call, fused operators, accounting per store, and the
//! hostile cases (huge function counts, a body at the size limit, racing threads, a small
//! code budget meeting code another store translated).

mod builder;
mod large;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use builder::run::*;
use builder::*;
use invisium_wasm::*;

#[test]
fn fused_constant_operators_give_the_operators_results() {
    // f(a) = a OP k, with `i32.const k; OP` fused by the translator. Expected values by
    // hand from the definitions (spec 4.3.2), a = -7 = 0xFFFF_FFF9, k = 3.
    let cases: [(u8, i32); 19] = [
        (0x46, 0), (0x47, 1), (0x48, 1), (0x49, 0), (0x4A, 0), (0x4B, 1), (0x4C, 1), (0x4D, 0),
        (0x4E, 0), (0x4F, 1), (0x6A, -4), (0x6B, -10), (0x6C, -21), (0x71, 1), (0x72, -5),
        (0x73, -6), (0x74, -56), (0x75, -1), (0x76, 0x1FFF_FFFF),
    ];
    for (op, want) in cases {
        let r = apply(&[0x41, 3, op], &[Value::I32(-7)], I32).unwrap();
        assert_eq!(r, Value::I32(want), "op 0x{op:02x}");
    }
    // Shift counts are taken modulo 32: 1 << 35 = 8, -16 >> 33 (signed) = -8.
    assert_eq!(apply(&[0x41, 35, 0x74], &[Value::I32(1)], I32).unwrap(), Value::I32(8));
    assert_eq!(apply(&[0x41, 33, 0x75], &[Value::I32(-16)], I32).unwrap(), Value::I32(-8));
    // An i64 operator after an i32-sized constant is not fused and stays right.
    let r = apply(&[0x42, 5, 0x7C], &[Value::I64(-9)], I64).unwrap();
    assert_eq!(r, Value::I64(-4));
}

#[test]
fn no_fusion_across_a_branch_target() {
    // f(x, a, c) = x + (c ? a : 5): `block (result i32) a; c; br_if 0; drop; 5 end; add`.
    // The constant 5 ends the block; the add is at the block's end, where br_if lands.
    let code = [0x20, 0, 0x02, I32, 0x20, 1, 0x20, 2, 0x0D, 0, 0x1A, 0x41, 5, END, 0x6A, END];
    let (mut s, i) = one_func(&[I32, I32, I32], &[I32], &[], &code);
    let r = |s: &mut Store, c| call(s, i, "f", &[Value::I32(100), Value::I32(20), Value::I32(c)]).unwrap();
    assert_eq!(r(&mut s, 1), vec![Value::I32(120)]);
    assert_eq!(r(&mut s, 0), vec![Value::I32(105)]);
    // A loop whose first instruction is an operator after a constant before the loop:
    // n; 1; loop (param i32 i32)(result i32) add; tee s; s; s < 50; br_if 0; drop end.
    // The add runs on every iteration: s = n + 1, then doubles until it is 50 or more.
    let mut m = M::new();
    let t = m.ty(&[I32], &[I32]);
    m.ty(&[I32, I32], &[I32]);
    let code = [
        0x20, 0, 0x41, 1, 0x03, 1, 0x6A, 0x22, 1, 0x20, 1, 0x20, 1, 0x41, 50, 0x49, 0x0D, 0, 0x1A, END, END,
    ];
    m.func(t, &[(1, I32)], &code).export("f", 0, 0);
    let (mut s, i) = instance(&m.build());
    // 3 + 1 = 4, 8, 16, 32, 64.
    assert_eq!(call(&mut s, i, "f", &[Value::I32(3)]).unwrap(), vec![Value::I32(64)]);
}

/// One exported function `f` of type [] -> [i32] whose body is `n` x (i32.const 1;
/// drop), then i32.const 42.
fn long_body(n: usize) -> Vec<u8> {
    let mut code = Vec::with_capacity(3 * n + 3);
    for _ in 0..n {
        code.extend([0x41, 1, 0x1A]);
    }
    code.extend([0x41, 42, END]);
    let mut m = M::new();
    let t = m.ty(&[], &[I32]);
    m.func(t, &[], &code).export("f", 0, 0);
    m.build()
}

#[test]
fn a_body_at_the_size_limit_is_translated_on_first_call_and_can_be_interrupted() {
    // 2,550,000 x 3 bytes + 3: just under the 7,654,321-byte body limit.
    let bytes = long_body(2_550_000);
    let module = module(&bytes);
    assert!(module.bodies()[0].code.len() > 7_600_000);
    // The interrupt flag stops the translation (the body has no loop or call, so
    // nothing else would look at it); the instance stays usable.
    let mut s = Store::new(Limits::default());
    let flag = Arc::new(AtomicBool::new(true));
    s.set_interrupt(flag.clone());
    let i = s.instantiate(module.clone(), &[], &mut NoHost).unwrap();
    let before = module.approx_bytes();
    let e = call(&mut s, i, "f", &[]).unwrap_err();
    assert_eq!(e.kind, TrapKind::Interrupted);
    assert_eq!(module.approx_bytes(), before, "nothing kept");
    flag.store(false, Ordering::Relaxed);
    let t = Instant::now();
    assert_eq!(call(&mut s, i, "f", &[]).unwrap(), vec![Value::I32(42)]);
    let first = t.elapsed().as_secs_f64();
    let t = Instant::now();
    call(&mut s, i, "f", &[]).unwrap();
    println!("body of 7.65 MB: first call {first:.3} s (translation), second {:.3} s", t.elapsed().as_secs_f64());
    assert!(first < 20.0, "translation time is linear and bounded");
}

#[test]
fn a_million_tiny_functions() {
    // 1,000,000 functions `[] -> []` with body `end`, the last one exported.
    let n: u32 = 1_000_000;
    let mut b = header();
    b.extend(section(1, &[1, 0x60, 0, 0]));
    let mut funcs = uleb(u64::from(n));
    funcs.extend(std::iter::repeat_n(0u8, n as usize));
    b.extend(section(3, &funcs));
    let mut exp = vec![1];
    exp.extend(name("f"));
    exp.push(0);
    exp.extend(uleb(u64::from(n - 1)));
    b.extend(section(7, &exp));
    let mut code = uleb(u64::from(n));
    for _ in 0..n {
        code.extend([2, 0, END]);
    }
    b.extend(section(10, &code));
    let t = Instant::now();
    let module = module(&b);
    let decoded = t.elapsed().as_secs_f64();
    let held = module.approx_bytes();
    let mut s = Store::new(Limits::default());
    let i = s.instantiate(module.clone(), &[], &mut NoHost).unwrap();
    let store = s.store_bytes_used();
    assert_eq!(module.approx_bytes(), held, "instantiation translates nothing");
    call(&mut s, i, "f", &[]).unwrap();
    let one = module.approx_bytes() - held;
    println!(
        "1,000,000 functions ({} bytes): decoded in {decoded:.2} s; module holds {} bytes ({} per function, \
         of which 16 are the code slot); store charged {} bytes at instantiation ({} per function); \
         one function translated: {one} bytes",
        b.len(),
        held,
        held / n as usize,
        store,
        store / u64::from(n)
    );
    assert!(held / (n as usize) < 160, "module bytes per tiny function");
    assert!(store / u64::from(n) < 100, "store bytes per tiny function");
    assert!(one < 200);
}

#[test]
fn threads_calling_the_same_cold_functions_at_once() {
    // A generated module shared by 4 threads, each with its own store; all call the same
    // functions in the same order at the same moment and must see the same results.
    let module = module(&large::large_module(3_000, 0xACE));
    let barrier = Arc::new(std::sync::Barrier::new(4));
    let run = |module: Arc<Module>, barrier: Arc<std::sync::Barrier>| {
        let mut s = Store::new(Limits::default());
        let i = s.instantiate(module, &[], &mut NoHost).unwrap();
        let Some(Extern::Table(t)) = s.export(i, "t") else { panic!() };
        barrier.wait();
        let mut out = Vec::new();
        for k in (0..3_000).rev().step_by(7) {
            let Some(Value::FuncRef(Some(f))) = s.table_get(t, k) else { panic!() };
            let args: Vec<Value> = s.func_type(f).params.iter().map(|t| Value::default_for(*t)).collect();
            s.set_fuel(Some(20_000));
            // Compared by bits: a NaN result is not equal to itself.
            out.push(s.invoke(f, &args, &mut NoHost).map(|v| v.iter().map(bits).collect::<Vec<u64>>()).map_err(|e| e.kind));
        }
        out
    };
    let threads: Vec<_> = (0..4)
        .map(|_| {
            let (m, b) = (module.clone(), barrier.clone());
            std::thread::spawn(move || run(m, b))
        })
        .collect();
    let results: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    for r in &results {
        for (k, (x, y)) in r.iter().zip(results[0].iter()).enumerate() {
            assert_eq!(x, y, "call {k}");
        }
    }
    assert!(results[0].iter().any(|r| r.is_ok()));
}

#[test]
fn a_small_budget_meets_code_another_store_translated() {
    let wasm = module(&long_body(2_000));
    let mut a = Store::new(Limits::default());
    let i = a.instantiate(wasm.clone(), &[], &mut NoHost).unwrap();
    let base = a.store_bytes_used();
    call(&mut a, i, "f", &[]).unwrap();
    let charged = a.store_bytes_used() - base;
    // 4,002 ops of 8 bytes at least.
    assert!(charged >= 32_000, "{charged}");
    // A second store is charged the same for the shared code, once, also with two
    // instances of the module.
    let mut b = Store::new(Limits::default());
    let j = b.instantiate(wasm.clone(), &[], &mut NoHost).unwrap();
    let k = b.instantiate(wasm.clone(), &[], &mut NoHost).unwrap();
    let base_b = b.store_bytes_used();
    call(&mut b, j, "f", &[]).unwrap();
    call(&mut b, k, "f", &[]).unwrap();
    assert_eq!(b.store_bytes_used() - base_b, charged);
    // A store whose code budget is below it is refused, at the call, and can go on.
    let mut c = Store::new(Limits::default());
    c.set_resource_limits(u64::MAX, charged as usize - 1);
    let l = c.instantiate(wasm.clone(), &[], &mut NoHost).unwrap();
    let base_c = c.store_bytes_used();
    let e = call(&mut c, l, "f", &[]).unwrap_err();
    assert_eq!(e.kind, TrapKind::ResourceLimit);
    assert_eq!(c.store_bytes_used(), base_c);
    // The same through the store-wide budget.
    let mut d = Store::new(Limits::default());
    let m = d.instantiate(wasm.clone(), &[], &mut NoHost).unwrap();
    d.set_resource_limits(d.store_bytes_used() + charged - 1, usize::MAX);
    assert_eq!(call(&mut d, m, "f", &[]).unwrap_err().kind, TrapKind::ResourceLimit);
    d.set_resource_limits(d.store_bytes_used() + charged, usize::MAX);
    assert_eq!(call(&mut d, m, "f", &[]).unwrap(), vec![Value::I32(42)]);
}

#[test]
fn fused_local_loads_and_no_fusion_across_a_branch_target() {
    // Memory bytes 0..16 = 0, 1, .., 15 (a data segment); loads at an address in a local.
    let mut m = M::new();
    let t1 = m.ty(&[I32], &[I32]);
    let t3 = m.ty(&[I32, I32, I32], &[I32]);
    m.memory(1, None).data(&[&[0x00, 0x41, 0, END, 16][..], &(0u8..16).collect::<Vec<_>>()].concat());
    // f(a) = i32.load offset=4 (a), g(a) = i32.load16_u offset=1 (a)
    m.func(t1, &[], &[0x20, 0, 0x28, 2, 4, END]).export("f", 0, 0);
    m.func(t1, &[], &[0x20, 0, 0x2F, 1, 1, END]).export("g", 0, 1);
    // h(x, a, c) = load(c ? a : x): the load is at the end of a block where br_if lands.
    let code = [0x02, I32, 0x20, 1, 0x20, 2, 0x0D, 0, 0x1A, 0x20, 0, END, 0x2D, 0, 0, END];
    m.func(t3, &[], &code).export("h", 0, 2);
    let (mut s, i) = instance(&m.build());
    // Little-endian: bytes 6..10 = 6, 7, 8, 9.
    assert_eq!(call(&mut s, i, "f", &[Value::I32(2)]).unwrap(), vec![Value::I32(0x0908_0706)]);
    assert_eq!(call(&mut s, i, "g", &[Value::I32(3)]).unwrap(), vec![Value::I32(0x0504)]);
    assert_eq!(call(&mut s, i, "f", &[Value::I32(65_533)]).unwrap_err().kind, TrapKind::MemoryOutOfBounds);
    let h = |s: &mut Store, c| call(s, i, "h", &[Value::I32(3), Value::I32(11), Value::I32(c)]).unwrap();
    assert_eq!(h(&mut s, 1), vec![Value::I32(11)]);
    assert_eq!(h(&mut s, 0), vec![Value::I32(3)]);
}