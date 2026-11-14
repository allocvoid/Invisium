//! Milestone W2b: the review's list, memory shared with the embedder, the code cache.

mod builder;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use builder::run::*;
use builder::*;
use invisium_wasm::{
    Extern, FuncType, InstantiateError, Limits, MemoryType, NoHost, SizeLimits, Store, TableType, TrapKind, ValType,
    Value,
};

fn ft(params: &[ValType], results: &[ValType]) -> FuncType {
    FuncType { params: params.to_vec().into(), results: results.to_vec().into() }
}

fn mem_type(min: u32, max: Option<u32>) -> MemoryType {
    MemoryType { limits: SizeLimits { min, max } }
}

/// Functions, a global, a table, then a memory of 2 pages.
fn module_with_memory_last() -> Vec<u8> {
    let mut m = M::new();
    let t = m.ty(&[], &[]);
    m.func(t, &[], &[END]).func(t, &[], &[END]);
    m.global(I32, true, &[0x41, 5]).table(FUNCREF, 10, None).memory(2, None);
    m.build()
}

#[test]
fn failed_instantiation_leaves_nothing_behind() {
    // The memory is over this store's page limit: everything allocated before it goes.
    let mut s = Store::new(Limits { max_memory_pages: 1, ..Limits::default() });
    let wasm = module(&module_with_memory_last());
    let used = s.store_bytes_used();
    for _ in 0..1000 {
        match s.instantiate(wasm.clone(), &[], &mut NoHost) {
            Err(InstantiateError::Trap(t)) => assert_eq!(t.kind, TrapKind::ResourceLimit),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(s.store_bytes_used(), used);
    // No function was left: the next one gets index 0.
    assert_eq!(s.host_func(ft(&[], &[]), 0).index(), 0);
    // A link error after the imports were matched leaves nothing either.
    let mut m = M::new();
    let t = m.ty(&[], &[]);
    m.import_func(t).func(t, &[], &[END]);
    let wrong = s.host_func(ft(&[ValType::I32], &[]), 1);
    let r = s.instantiate(module(&m.build()), &[Extern::Func(wrong)], &mut NoHost);
    assert!(matches!(r, Err(InstantiateError::Link(_))), "{r:?}");
    assert_eq!(s.store_bytes_used(), used);
}

#[test]
fn the_store_budget_bounds_everything() {
    let mut s = Store::new(Limits::default());
    s.set_resource_limits(2 * 65_536 + 4096, 1 << 30);
    let wasm = module(&module_with_memory_last());
    // One instance fits (2 pages + 10 table slots + bookkeeping), the second does not.
    s.instantiate(wasm.clone(), &[], &mut NoHost).unwrap();
    let used = s.store_bytes_used();
    assert!(used > 2 * 65_536 && used < 3 * 65_536, "{used}");
    match s.instantiate(wasm, &[], &mut NoHost) {
        Err(InstantiateError::Trap(t)) => assert_eq!(t.kind, TrapKind::ResourceLimit),
        other => panic!("{other:?}"),
    }
    assert_eq!(s.store_bytes_used(), used);
    // Direct allocations and growth meet the same budget.
    let e = s.new_memory(mem_type(1, None)).unwrap_err();
    assert_eq!(e.kind, TrapKind::ResourceLimit);
    let t = s.new_table(TableType { elem: ValType::FuncRef, limits: SizeLimits { min: 0, max: None } }, Value::FuncRef(None));
    let t = t.unwrap();
    assert_eq!(s.table_grow(t, 100, Value::FuncRef(None)), Some(0));
    assert_eq!(s.table_grow(t, 1_000_000, Value::FuncRef(None)), None, "over the budget");
    assert_eq!(s.table_size(t), Some(100));
}

#[test]
fn growing_one_page_at_a_time_is_not_quadratic() {
    // grow(1) 1000 times: exact reallocation copies ~32 GB, amortised ~128 MB.
    let code = [0x03, 0x40, 0x41, 1, 0x40, 0, 0x1A, 0x20, 0, 0x41, 1, 0x6B, 0x22, 0, 0x0D, 0, END, 0x3F, 0, END];
    let mut m = M::new();
    let t = m.ty(&[I32], &[I32]);
    m.memory(1, None).func(t, &[], &code).export("f", 0, 0);
    let (mut s, i) = instance(&m.build());
    let started = std::time::Instant::now();
    assert_eq!(call(&mut s, i, "f", &[Value::I32(1000)]).unwrap(), vec![Value::I32(1001)]);
    let secs = started.elapsed().as_secs_f64();
    assert!(secs < if cfg!(debug_assertions) { 30.0 } else { 3.0 }, "{secs} s");
    // Tables too.
    let code = [0x03, 0x40, 0xD0, FUNCREF, 0x41, 1, 0xFC, 15, 0, 0x1A, 0x20, 0, 0x41, 1, 0x6B, 0x22, 0, 0x0D, 0, END, 0xFC, 16, 0, END];
    let mut m = M::new();
    let t = m.ty(&[I32], &[I32]);
    m.table(FUNCREF, 0, None).func(t, &[], &code).export("f", 0, 0);
    let (mut s, i) = instance(&m.build());
    assert_eq!(call(&mut s, i, "f", &[Value::I32(100_000)]).unwrap(), vec![Value::I32(100_000)]);
}

#[test]
fn new_table_checks_its_initial_value() {
    let mut other = Store::new(Limits::default());
    let mut foreign = None;
    for k in 0..5 {
        foreign = Some(other.host_func(ft(&[], &[]), k));
    }
    let mut s = Store::new(Limits::default());
    let tt = TableType { elem: ValType::FuncRef, limits: SizeLimits { min: 3, max: None } };
    let e = s.new_table(tt, Value::FuncRef(foreign)).unwrap_err();
    assert_eq!(e.kind, TrapKind::Misuse);
    assert_eq!(s.new_table(tt, Value::ExternRef(None)).unwrap_err().kind, TrapKind::Misuse);
    assert_eq!(s.store_bytes_used(), 0);
}

#[test]
fn translated_code_over_the_limit_traps_at_the_call() {
    // W5: code is translated and charged at a function's first call, not at instantiation.
    let mut s = Store::new(Limits::default());
    s.set_resource_limits(u64::MAX, 64);
    let mut m = M::new();
    let t = m.ty(&[], &[]);
    let code: Vec<u8> = (0..20).flat_map(|_| [0x41, 1, 0x1A]).chain([END]).collect();
    m.func(t, &[], &code).export("f", 0, 0);
    let wasm = module(&m.build());
    let i = s.instantiate(wasm, &[], &mut NoHost).unwrap();
    let used = s.store_bytes_used();
    let e = call(&mut s, i, "f", &[]).unwrap_err();
    assert_eq!(e.kind, TrapKind::ResourceLimit, "{e:?}");
    assert!(e.message.contains("over the limit"), "{e:?}");
    assert_eq!(s.store_bytes_used(), used, "nothing charged");
    s.set_resource_limits(u64::MAX, 1 << 20);
    call(&mut s, i, "f", &[]).unwrap();
    assert!(s.store_bytes_used() > used + 64, "charged at the call");
}

#[test]
fn dead_code_is_translated_but_never_run() {
    // unreachable; i32.add (no operands: dead)
    let (mut s, i) = one_func(&[], &[I32], &[], &[0x00, 0x6A, END]);
    assert_eq!(call(&mut s, i, "f", &[]).unwrap_err().kind, TrapKind::Unreachable);
    // block (result i32) i32.const 1; br 0; i32.add; i32.mul end
    let (mut s, i) = one_func(&[], &[I32], &[], &[0x02, I32, 0x41, 1, 0x0C, 0, 0x6A, 0x6C, END, END]);
    assert_eq!(call(&mut s, i, "f", &[]).unwrap(), vec![Value::I32(1)]);
    // if (result i32) with a dead else-arm after return
    let code = [0x20, 0, 0x04, I32, 0x41, 3, 0x0F, 0x6A, 0x05, 0x41, 4, END, END];
    let (mut s, i) = one_func(&[I32], &[I32], &[], &code);
    assert_eq!(call(&mut s, i, "f", &[Value::I32(1)]).unwrap(), vec![Value::I32(3)]);
    assert_eq!(call(&mut s, i, "f", &[Value::I32(0)]).unwrap(), vec![Value::I32(4)]);
}

#[test]
fn return_from_nested_blocks_with_extra_operands() {
    // 7; block (result i32) 8; block (result i32) 9 42 return end drop end; i32.add
    let code = [0x41, 7, 0x02, I32, 0x41, 8, 0x02, I32, 0x41, 9, 0x41, 42, 0x0F, END, 0x1A, END, 0x6A, END];
    let (mut s, i) = one_func(&[], &[I32], &[], &code);
    assert_eq!(call(&mut s, i, "f", &[]).unwrap(), vec![Value::I32(42)]);
    // Two results, three operands below them in two blocks.
    let code = [0x41, 1, 0x02, 0x40, 0x41, 2, 0x02, 0x40, 0x41, 3, 0x41, 4, 0x41, 5, 0x0F, END, 0x1A, END, 0x1A, 0x41, 0, 0x41, 0, END];
    let (mut s, i) = one_func(&[], &[I32, I32], &[], &code);
    assert_eq!(call(&mut s, i, "f", &[]).unwrap(), vec![Value::I32(4), Value::I32(5)]);
    // The caller's operands survive a callee's early return.
    let mut m = M::new();
    let t = m.ty(&[], &[I32]);
    m.func(t, &[], &code_of_callee()).func(t, &[], &[0x41, 0xE4, 0x00, 0x10, 0, 0x6A, END]).export("f", 0, 1);
    let (mut s, i) = instance(&m.build());
    assert_eq!(call(&mut s, i, "f", &[]).unwrap(), vec![Value::I32(142)]);
}

fn code_of_callee() -> Vec<u8> {
    vec![0x41, 7, 0x02, I32, 0x41, 8, 0x02, I32, 0x41, 9, 0x41, 42, 0x0F, END, 0x1A, END, 0x6A, END]
}

#[test]
fn memory_grow_then_interrupt() {
    // grow(1), then an endless loop: the grow stays, the loop is interrupted.
    let mut m = M::new();
    let t = m.ty(&[], &[]);
    let size = m.ty(&[], &[I32]);
    m.memory(1, None).func(t, &[], &[0x41, 1, 0x40, 0, 0x1A, 0x03, 0x40, 0x0C, 0, END, END]);
    m.func(size, &[], &[0x3F, 0, END]).export("f", 0, 0).export("size", 0, 1);
    let (mut s, i) = instance(&m.build());
    let flag = Arc::new(AtomicBool::new(true));
    s.set_interrupt(flag.clone());
    assert_eq!(call(&mut s, i, "f", &[]).unwrap_err().kind, TrapKind::Interrupted);
    flag.store(false, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(call(&mut s, i, "size", &[]).unwrap(), vec![Value::I32(2)]);
}

/// Best of seven runs (other builds share the machine): a tight arithmetic loop (5 ops
/// per iteration, as in run_control.rs) and a load/store loop (19 ops, 2 memory accesses).
#[test]
fn loop_speeds() {
    let best = |f: &mut dyn FnMut()| {
        (0..7).map(|_| {
            let t = std::time::Instant::now();
            f();
            t.elapsed().as_secs_f64()
        }).fold(f64::MAX, f64::min)
    };
    let tight = [0x03, 0x40, 0x20, 0, 0x41, 1, 0x6B, 0x22, 0, 0x0D, 0, 0x0B, 0x20, 0, 0x0B];
    let (mut s, i) = one_func(&[I32], &[I32], &[], &tight);
    let n = 20_000_000;
    let secs = best(&mut || assert_eq!(call(&mut s, i, "f", &[Value::I32(n)]).unwrap(), vec![Value::I32(0)]));
    println!("tight loop: {:.1} M iterations/s", f64::from(n) / secs / 1e6);
    // As pages run: with an interrupt flag set (and not raised).
    s.set_interrupt(Arc::new(AtomicBool::new(false)));
    let secs = best(&mut || assert_eq!(call(&mut s, i, "f", &[Value::I32(n)]).unwrap(), vec![Value::I32(0)]));
    println!("tight loop with interrupt flag: {:.1} M iterations/s", f64::from(n) / secs / 1e6);
    // for k = n down to 1: mem[k & 0xFFFC] = k; acc += mem[k & 0xFFFC]
    #[rustfmt::skip]
    let code = [
        0x03, 0x40,
        0x20, 0, 0x41, 0xFC, 0xFF, 0x03, 0x71, 0x20, 0, 0x36, 2, 0,
        0x20, 0, 0x41, 0xFC, 0xFF, 0x03, 0x71, 0x28, 2, 0, 0x20, 1, 0x6A, 0x21, 1,
        0x20, 0, 0x41, 1, 0x6B, 0x22, 0, 0x0D, 0,
        END,
        0x20, 1, END,
    ];
    let mut m = M::new();
    let t = m.ty(&[I32], &[I32]);
    m.memory(1, None).func(t, &[(1, I32)], &code).export("f", 0, 0);
    let (mut s, i) = instance(&m.build());
    let n: u64 = 10_000_000;
    let want = vec![Value::I32((n * (n + 1) / 2) as u32 as i32)];
    let secs = best(&mut || assert_eq!(call(&mut s, i, "f", &[Value::I32(n as i32)]).unwrap(), want));
    println!("load/store loop: {:.1} M iterations/s", n as f64 / secs / 1e6);
}

#[test]
fn a_module_with_its_code_goes_to_other_threads() {
    fn send_sync<T: Send + Sync>() {}
    send_sync::<invisium_wasm::Module>();
    send_sync::<Arc<invisium_wasm::Module>>();
    // fac(n) iteratively, instantiated here first (translating it), then on four threads.
    #[rustfmt::skip]
    let code = [
        0x41, 1, 0x21, 1,
        0x02, 0x40, 0x03, 0x40,
        0x20, 0, 0x45, 0x0D, 1,
        0x20, 1, 0x20, 0, 0x6C, 0x21, 1,
        0x20, 0, 0x41, 1, 0x6B, 0x21, 0,
        0x0C, 0, END, END,
        0x20, 1, END,
    ];
    let mut m = M::new();
    let t = m.ty(&[I32], &[I32]);
    m.func(t, &[(1, I32)], &code).export("fac", 0, 0);
    let wasm = module(&m.build());
    let mut s = Store::new(Limits::default());
    let i = s.instantiate(wasm.clone(), &[], &mut NoHost).unwrap();
    assert_eq!(call(&mut s, i, "fac", &[Value::I32(5)]).unwrap(), vec![Value::I32(120)]);
    let threads: Vec<_> = (0..4)
        .map(|k| {
            let wasm = Arc::clone(&wasm);
            std::thread::spawn(move || {
                let mut s = Store::new(Limits::default());
                let i = s.instantiate(wasm, &[], &mut NoHost).unwrap();
                call(&mut s, i, "fac", &[Value::I32(k + 3)]).unwrap()
            })
        })
        .collect();
    let got: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    let want: Vec<_> = [6, 24, 120, 720].iter().map(|v| vec![Value::I32(*v)]).collect();
    assert_eq!(got, want);
    // A module no store has translated yet, raced by two threads.
    let fresh = module(&m.build());
    let threads: Vec<_> = (0..2)
        .map(|_| {
            let wasm = Arc::clone(&fresh);
            std::thread::spawn(move || {
                let mut s = Store::new(Limits::default());
                let i = s.instantiate(wasm, &[], &mut NoHost).unwrap();
                call(&mut s, i, "fac", &[Value::I32(6)]).unwrap()
            })
        })
        .collect();
    for t in threads {
        assert_eq!(t.join().unwrap(), vec![Value::I32(720)]);
    }
}
