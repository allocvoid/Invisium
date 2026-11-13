//! Limits and hostility (W2 part 5): frame and value-stack depth, interrupt flag, fuel,
//! memory and table growth limits, and a seeded test that instantiates and runs every
//! mutated module `decode` accepts.

mod builder;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use builder::corpus::corpus;
use builder::run::*;
use builder::*;
use invisium_wasm::*;

fn kind<T: std::fmt::Debug>(r: Result<T, Trap>) -> TrapKind {
    r.expect_err("expected a trap").kind
}

/// rec(n) = n == 0 ? 0 : rec(n - 1) + 1, with `locals` extra i64 locals per frame.
fn recursion(locals: u32) -> Vec<u8> {
    let code = [0x20, 0, 0x45, 0x04, 0x7F, 0x41, 0, 0x05, 0x20, 0, 0x41, 1, 0x6B, 0x10, 0, 0x41, 1, 0x6A, 0x0B, END];
    let mut m = M::new();
    let t = m.ty(&[I32], &[I32]);
    m.func(t, &[(locals, I64)], &code).export("f", 0, 0);
    m.build()
}

#[test]
fn frame_and_value_stack_depth() {
    let (mut s, i) = instance(&recursion(0));
    assert_eq!(call(&mut s, i, "f", &[Value::I32(5_000)]).unwrap(), vec![Value::I32(5_000)]);
    assert_eq!(kind(call(&mut s, i, "f", &[Value::I32(20_000)])), TrapKind::StackExhausted);
    assert_eq!(kind(call(&mut s, i, "f", &[Value::I32(-1)])), TrapKind::StackExhausted);
    assert_eq!(call(&mut s, i, "f", &[Value::I32(3)]).unwrap(), vec![Value::I32(3)], "the store recovers");
    s.set_stack_limits(100, 1 << 20, 32);
    assert_eq!(call(&mut s, i, "f", &[Value::I32(99)]).unwrap(), vec![Value::I32(99)]);
    assert_eq!(kind(call(&mut s, i, "f", &[Value::I32(101)])), TrapKind::StackExhausted);
    // Frames of 1,000 locals hit the 8 MiB value stack (1M slots) long before 10,000 frames.
    let (mut s, i) = instance(&recursion(1_000));
    assert_eq!(call(&mut s, i, "f", &[Value::I32(500)]).unwrap(), vec![Value::I32(500)]);
    assert_eq!(kind(call(&mut s, i, "f", &[Value::I32(5_000)])), TrapKind::StackExhausted);
}

fn infinite_loop() -> (Store, InstanceId) {
    one_func(&[], &[], &[], &[0x03, 0x40, 0x0C, 0, 0x0B, END])
}

#[test]
fn interrupt_flag_stops_a_runaway_loop() {
    let (mut s, i) = infinite_loop();
    let flag = Arc::new(AtomicBool::new(false));
    s.set_interrupt(flag.clone());
    let setter = {
        let flag = flag.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            flag.store(true, Ordering::Relaxed);
        })
    };
    assert_eq!(kind(call(&mut s, i, "f", &[])), TrapKind::Interrupted);
    setter.join().unwrap();
    // Still set: the next call stops at its first back-edge.
    assert_eq!(kind(call(&mut s, i, "f", &[])), TrapKind::Interrupted);
    // Infinite recursion is stopped at calls too.
    let (mut s, i) = one_func(&[], &[], &[], &[0x10, 0, END]);
    s.set_interrupt(Arc::new(AtomicBool::new(true)));
    assert_eq!(kind(call(&mut s, i, "f", &[])), TrapKind::Interrupted);
}

#[test]
fn fuel_counts_back_edges_and_calls() {
    let countdown = [0x03, 0x40, 0x20, 0, 0x41, 1, 0x6B, 0x22, 0, 0x0D, 0, 0x0B, END];
    let (mut s, i) = one_func(&[I32], &[], &[], &countdown);
    // n = 10 takes the back-edge 9 times (at 9, 8, ..., 1).
    s.set_fuel(Some(9));
    call(&mut s, i, "f", &[Value::I32(10)]).unwrap();
    assert_eq!(s.fuel(), Some(0));
    s.set_fuel(Some(8));
    assert_eq!(kind(call(&mut s, i, "f", &[Value::I32(10)])), TrapKind::OutOfFuel);
    let (mut s, i) = infinite_loop();
    s.set_fuel(Some(1_000_000));
    assert_eq!(kind(call(&mut s, i, "f", &[])), TrapKind::OutOfFuel);
    // rec(5) makes 5 calls.
    let (mut s, i) = instance(&recursion(0));
    s.set_fuel(Some(5));
    call(&mut s, i, "f", &[Value::I32(5)]).unwrap();
    s.set_fuel(Some(4));
    assert_eq!(kind(call(&mut s, i, "f", &[Value::I32(5)])), TrapKind::OutOfFuel);
    s.set_fuel(None);
    call(&mut s, i, "f", &[Value::I32(5)]).unwrap();
}

#[test]
fn growth_is_clamped_by_the_limits() {
    let limits = Limits { max_memory_pages: 4, max_table_elems: 10, ..Limits::default() };
    let mut m = M::new();
    let t = m.ty(&[I32], &[I32]);
    // A declared maximum above the limit is legal; growth past the limit is refused.
    m.memory(1, Some(65_536)).table(FUNCREF, 2, None);
    m.func(t, &[], &[0x20, 0, 0x40, 0, END]).export("grow", 0, 0);
    m.func(t, &[], &[0xD0, 0x70, 0x20, 0, 0xFC, 15, 0, END]).export("tgrow", 0, 1);
    let module = Arc::new(decode(&m.build(), &limits).unwrap());
    let mut s = Store::new(limits);
    let i = s.instantiate(module, &[], &mut NoHost).unwrap();
    let g = |s: &mut Store, name: &str, n: i32| call(s, i, name, &[Value::I32(n)]).unwrap()[0];
    assert_eq!(g(&mut s, "grow", 4), Value::I32(-1));
    assert_eq!(g(&mut s, "grow", 3), Value::I32(1));
    assert_eq!(g(&mut s, "grow", 1), Value::I32(-1));
    assert_eq!(g(&mut s, "grow", 0), Value::I32(4));
    assert_eq!(g(&mut s, "tgrow", 9), Value::I32(-1));
    assert_eq!(g(&mut s, "tgrow", 8), Value::I32(2));
    assert_eq!(g(&mut s, "tgrow", 1), Value::I32(-1));
    // Default limits: 32,768 pages; a request for 65,536 more is -1, not an abort.
    let mut m = M::new();
    let t = m.ty(&[I32], &[I32]);
    m.memory(0, None).func(t, &[], &[0x20, 0, 0x40, 0, END]).export("grow", 0, 0);
    let (mut s, i) = instance(&m.build());
    assert_eq!(call(&mut s, i, "grow", &[Value::I32(65_536)]).unwrap()[0], Value::I32(-1));
    assert_eq!(call(&mut s, i, "grow", &[Value::I32(-1)]).unwrap()[0], Value::I32(-1));
    // A store refuses memories and tables over its limits.
    let mut s = Store::new(Limits { max_memory_pages: 4, ..Limits::default() });
    assert!(s.new_memory(MemoryType { limits: SizeLimits { min: 5, max: None } }).is_err());
}

/// Modules whose exported functions run loops, memory, tables and calls.
fn run_corpus() -> Vec<Vec<u8>> {
    let mut out = corpus();
    let mut m = M::new();
    let i_i = m.ty(&[I32], &[I32]);
    let v_i = m.ty(&[], &[I32]);
    m.memory(1, Some(4)).table(FUNCREF, 4, None);
    m.func(i_i, &[], &[0x03, 0x40, 0x20, 0, 0x41, 1, 0x6B, 0x22, 0, 0x0D, 0, 0x0B, 0x20, 0, END]);
    m.func(i_i, &[(1, I32)], &[
        0x02, 0x40, 0x03, 0x40, 0x20, 0, 0x45, 0x0D, 1, 0x20, 1, 0x20, 0, 0x2D, 0, 0, 0x6A, 0x21, 1, 0x20, 0, 0x41, 1,
        0x6B, 0x21, 0, 0x0C, 0, 0x0B, 0x0B, 0x20, 1, END,
    ]);
    m.func(i_i, &[], &[0x20, 0, 0x41, 0x2A, 0x20, 0, 0xFC, 11, 0, 0x20, 0, 0x40, 0, END]);
    m.func(i_i, &[], &[0x20, 0, 0x11, v_i as u8, 0, END]);
    m.func(v_i, &[], &[0x41, 9, END]);
    m.func(i_i, &[], &[0x20, 0, 0x45, 0x04, 0x7F, 0x41, 0, 0x05, 0x20, 0, 0x41, 1, 0x6B, 0x10, 5, 0x41, 1, 0x6A, 0x0B, END]);
    m.func(i_i, &[], &[0x02, 0x40, 0x02, 0x40, 0x20, 0, 0x0E, 1, 0, 1, 0x0B, 0x41, 1, 0x0F, 0x0B, 0x41, 2, END]);
    for k in 0..7 {
        m.export(&format!("f{k}"), 0, k);
    }
    m.elem(&[0x00, 0x41, 0, END, 2, 4, 3]);
    m.data(&[0x00, 0x41, 0, END, 4, 1, 2, 3, 4]);
    out.push(m.build());
    out
}

/// xorshift64*: deterministic, no dependency.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

fn small_limits() -> Limits {
    Limits {
        max_module_bytes: 1 << 20,
        max_types: 1_000,
        max_functions: 1_000,
        max_imports: 1_000,
        max_exports: 1_000,
        max_globals: 1_000,
        max_tables: 10,
        max_table_elems: 10_000,
        max_memory_pages: 16,
        max_data_segments: 1_000,
        max_elem_segments: 1_000,
        max_function_body_bytes: 100_000,
        max_locals: 1_000,
        max_params: 100,
        max_results: 100,
    }
}

/// Instantiates with imports made to match, then calls every exported function with
/// default arguments under a fuel budget. Returns how many calls ran.
fn run_module(module: Module) -> usize {
    let module = Arc::new(module);
    let mut s = Store::new(small_limits());
    s.set_fuel(Some(20_000));
    let mut imports = Vec::new();
    for imp in module.imports() {
        let e = match &imp.ty {
            ExternType::Func(ft) => Extern::Func(s.host_func(ft.clone(), 0)),
            ExternType::Memory(mt) => match s.new_memory(*mt) {
                Ok(m) => Extern::Memory(m),
                Err(_) => return 0,
            },
            ExternType::Table(tt) => match s.new_table(*tt, Value::default_for(tt.elem)) {
                Ok(t) => Extern::Table(t),
                Err(_) => return 0,
            },
            ExternType::Global(gt) => Extern::Global(s.new_global(*gt, Value::default_for(gt.val)).unwrap()),
        };
        imports.push(e);
    }
    let Ok(i) = s.instantiate(module.clone(), &imports, &mut NoHost) else { return 0 };
    let mut calls = 0;
    for e in module.exports() {
        if let Some(Extern::Func(f)) = s.export(i, &e.name) {
            let args: Vec<Value> = s.func_type(f).params.iter().map(|t| Value::default_for(*t)).collect();
            s.set_fuel(Some(20_000));
            let _ = s.invoke(f, &args, &mut NoHost);
            calls += 1;
        }
    }
    calls
}

#[test]
fn mutated_modules_run_without_panic_or_hang() {
    const CASES: usize = 200_000;
    let corpus = run_corpus();
    let limits = small_limits();
    let mut rng = Rng(0xFEED_FACE_CAFE_BEEF);
    let (mut decoded, mut calls) = (0usize, 0usize);
    let started = std::time::Instant::now();
    for case in 0..CASES {
        // Half the cases start from the run-heavy module (the last one).
        let pick = if case % 2 == 0 { corpus.len() - 1 } else { case % corpus.len() };
        let mut b = corpus[pick].clone();
        for _ in 0..1 + rng.below(3) {
            if b.len() <= 8 {
                break;
            }
            let i = 8 + rng.below(b.len() - 8);
            let picks = [0x00, 0x01, 0x0B, 0x0C, 0x0D, 0x10, 0x11, 0x20, 0x41, 0x40, 0x7F, 0xFC, 0x80, 0xFF];
            b[i] = match rng.below(3) {
                0 => b[i] ^ (1 << rng.below(8)),
                1 => rng.next() as u8,
                _ => picks[rng.below(picks.len())],
            };
        }
        let r = std::panic::catch_unwind(|| match decode(&b, &limits) {
            Ok(m) => (1, run_module(m)),
            Err(_) => (0, 0),
        });
        match r {
            Ok((d, c)) => {
                decoded += d;
                calls += c;
            }
            Err(_) => panic!("case {case}: panicked on {b:02x?}"),
        }
    }
    let secs = started.elapsed().as_secs_f64();
    println!("run mutation: {CASES} cases, {decoded} decoded, {calls} calls, {secs:.1} s");
    assert!(decoded > 10_000 && calls > 50_000, "decoded {decoded}, calls {calls}");
}
