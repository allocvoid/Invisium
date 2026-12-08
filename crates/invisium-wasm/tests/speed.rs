//! Interpreter speed on compute-heavy code (run in release:
//! `cargo test --release -p invisium-wasm --test speed -- --ignored --nocapture`).
//! Each benchmark is a hand-written module checked against the same algorithm in Rust,
//! so the not-ignored test `speed_modules_compute_the_right_values` runs them small.

mod builder;

use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

use builder::run::*;
use builder::*;
use invisium_wasm::*;

const N_WORDS: u32 = 262_144; // 1 MiB of i32
const K: u32 = 0x9E37_79B1;

fn cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

/// `x ^= x << 13; x ^= x >>> 17; x ^= x << 5` on i32 local `x`, the result left on the
/// stack (`local.tee`).
fn xorshift32(x: u8) -> Vec<u8> {
    vec![
        0x20, x, 0x20, x, 0x41, 13, 0x74, 0x73, 0x21, x, //
        0x20, x, 0x20, x, 0x41, 17, 0x76, 0x73, 0x21, x, //
        0x20, x, 0x20, x, 0x41, 5, 0x74, 0x73, 0x22, x,
    ]
}

fn xs32(mut x: u32) -> u32 {
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    x
}

/// `local.get 0; i32.const 1; i32.sub; local.tee 0; br_if 0` (the loop counter).
const COUNT_DOWN: [u8; 9] = [0x20, 0, 0x41, 1, 0x6B, 0x22, 0, 0x0D, 0];

/// int(n): xorshift32 n times, summing the low bytes.
fn int_module() -> Vec<u8> {
    let mut m = M::new();
    let t = m.ty(&[I32], &[I32]);
    let code = cat(&[
        &[0x41, 1, 0x21, 1, 0x03, 0x40],
        &xorshift32(1),
        &[0x41, 0xFF, 0x01, 0x71, 0x20, 2, 0x6A, 0x21, 2],
        &COUNT_DOWN,
        &[0x0B, 0x20, 2, 0x20, 1, 0x73, END],
    ]);
    m.func(t, &[(2, I32)], &code).export("f", 0, 0);
    m.build()
}

fn int_ref(n: u32) -> u32 {
    let (mut x, mut acc) = (1u32, 0u32);
    for _ in 0..n {
        x = xs32(x);
        acc = (x & 255).wrapping_add(acc);
    }
    acc ^ x
}

/// mem(reps): fill 1 MiB of i32 with i * K, then `reps` passes of a running sum stored
/// back (a load and a store per word).
fn mem_seq_module() -> Vec<u8> {
    let mut m = M::new();
    let t = m.ty(&[I32], &[I32]);
    let n = i32_const(N_WORDS as i32);
    let code = cat(&[
        &[0x03, 0x40, 0x20, 1, 0x41, 2, 0x74, 0x20, 1],
        &i32_const(K as i32),
        &[0x6C, 0x36, 2, 0, 0x20, 1, 0x41, 1, 0x6A, 0x22, 1],
        &n,
        &[0x49, 0x0D, 0, 0x0B],
        &[0x03, 0x40, 0x41, 0, 0x21, 1, 0x03, 0x40],
        &[0x20, 1, 0x41, 2, 0x74, 0x22, 3, 0x20, 3, 0x28, 2, 0, 0x20, 2, 0x6A, 0x22, 2, 0x36, 2, 0],
        &[0x20, 1, 0x41, 1, 0x6A, 0x22, 1],
        &n,
        &[0x49, 0x0D, 0, 0x0B],
        &COUNT_DOWN,
        &[0x0B, 0x20, 2, END],
    ]);
    m.memory(16, None).func(t, &[(3, I32)], &code).export("f", 0, 0);
    m.build()
}

fn mem_seq_ref(reps: u32) -> u32 {
    let mut w: Vec<u32> = (0..N_WORDS).map(|i| i.wrapping_mul(K)).collect();
    let mut acc = 0u32;
    for _ in 0..reps {
        for x in w.iter_mut() {
            acc = x.wrapping_add(acc);
            *x = acc;
        }
    }
    acc
}

/// rand(n): zero 1 MiB, then n random i64 read-modify-writes in it, xoring what was read.
fn mem_rand_module() -> Vec<u8> {
    let mut m = M::new();
    let t = m.ty(&[I32], &[I32]);
    let code = cat(&[
        &[0x41, 0, 0x41, 0],
        &i32_const(0x10_0000),
        &[0xFC, 11, 0], // memory.fill: every run starts from zeros
        &[0x41, 1, 0x21, 1, 0x03, 0x40],
        &xorshift32(1),
        &i32_const(0x1FFFF),
        &[0x71, 0x41, 3, 0x74, 0x22, 2],
        &[0x20, 2, 0x29, 3, 0, 0x22, 4, 0x20, 1, 0xAD, 0x7C, 0x37, 3, 0],
        &[0x20, 3, 0x20, 4, 0x85, 0x21, 3],
        &COUNT_DOWN,
        &[0x0B, 0x20, 3, 0x20, 3, 0x42, 32, 0x88, 0x85, 0xA7, END],
    ]);
    m.memory(16, None).func(t, &[(2, I32), (2, I64)], &code).export("f", 0, 0);
    m.build()
}

fn mem_rand_ref(n: u32) -> u32 {
    let mut w = vec![0u64; 0x20000];
    let (mut x, mut acc) = (1u32, 0u64);
    for _ in 0..n {
        x = xs32(x);
        let i = (x & 0x1FFFF) as usize;
        let v = w[i];
        w[i] = v.wrapping_add(u64::from(x));
        acc ^= v;
    }
    (acc ^ (acc >> 32)) as u32
}

/// calls(n): a loop calling `g(x) = x + 1`; fib(n) recursive; ind(n): a loop calling one
/// of four functions through the table by `n & 3`.
fn call_module() -> Vec<u8> {
    let mut m = M::new();
    let t = m.ty(&[I32], &[I32]);
    m.table(FUNCREF, 4, None);
    m.func(t, &[], &[0x20, 0, 0x41, 1, 0x6A, END]); // 0: x + 1
    m.func(t, &[], &[0x20, 0, 0x41, 3, 0x6C, END]); // 1: x * 3
    m.func(t, &[], &[0x20, 0, 0x41, 42, 0x73, END]); // 2: x ^ 42
    m.func(t, &[], &[0x20, 0, 0x41, 7, 0x6B, END]); // 3: x - 7
    let calls = cat(&[&[0x03, 0x40, 0x20, 1, 0x10, 0, 0x21, 1], &COUNT_DOWN, &[0x0B, 0x20, 1, END]]);
    m.func(t, &[(1, I32)], &calls); // 4
    #[rustfmt::skip]
    let fib = [
        0x20, 0, 0x41, 2, 0x48, 0x04, I32, 0x20, 0, 0x05,
        0x20, 0, 0x41, 1, 0x6B, 0x10, 5, 0x20, 0, 0x41, 2, 0x6B, 0x10, 5, 0x6A, END, END,
    ];
    m.func(t, &[], &fib); // 5
    let ind = cat(&[&[0x03, 0x40, 0x20, 1, 0x20, 0, 0x41, 3, 0x71, 0x11, t as u8, 0, 0x21, 1], &COUNT_DOWN, &[0x0B, 0x20, 1, END]]);
    m.func(t, &[(1, I32)], &ind); // 6
    m.elem(&[0x00, 0x41, 0x00, 0x0B, 4, 0, 1, 2, 3]);
    m.export("calls", 0, 4).export("fib", 0, 5).export("ind", 0, 6);
    m.build()
}

fn fib_ref(n: u32) -> u32 {
    if n < 2 { n } else { fib_ref(n - 1).wrapping_add(fib_ref(n - 2)) }
}

/// Calls fib(n) makes.
fn fib_calls(n: u32) -> u64 {
    2 * u64::from(fib_ref(n + 1)) - 1
}

fn ind_ref(n: u32) -> u32 {
    let k = 42;
    let mut acc = 0u32;
    for i in (1..=n).rev() {
        acc = match i & 3 {
            0 => acc.wrapping_add(1),
            1 => acc.wrapping_mul(3),
            2 => acc ^ k,
            _ => acc.wrapping_sub(7),
        };
    }
    acc
}

/// bits(n): n random 64-bit boards; for each set bit (lowest first): ctz, popcnt, shifts.
fn bits_module() -> Vec<u8> {
    let mut m = M::new();
    let t = m.ty(&[I32], &[I32]);
    let mut seed = vec![0x42];
    seed.extend(sleb(0x0123_4567_89AB_CDEF));
    #[rustfmt::skip]
    let code = cat(&[
        &seed, &[0x21, 1, 0x03, 0x40],
        &[0x20, 1, 0x20, 1, 0x42, 13, 0x86, 0x85, 0x21, 1,
          0x20, 1, 0x20, 1, 0x42, 7, 0x88, 0x85, 0x21, 1,
          0x20, 1, 0x20, 1, 0x42, 17, 0x86, 0x85, 0x22, 1, 0x21, 2],
        &[0x02, 0x40, 0x03, 0x40,
          0x20, 2, 0x50, 0x0D, 1,
          0x20, 2, 0x7A, 0x21, 4,
          0x20, 3, 0x20, 2, 0x20, 2, 0x42, 1, 0x7D, 0x85, 0x7B, 0x7C,
          0x20, 4, 0x42, 2, 0x86, 0x7C, 0x21, 3,
          0x20, 2, 0x20, 2, 0x42, 1, 0x7D, 0x83, 0x21, 2,
          0x0C, 0, 0x0B, 0x0B],
        &COUNT_DOWN,
        &[0x0B, 0x20, 3, 0x20, 3, 0x42, 32, 0x88, 0x85, 0xA7, END],
    ]);
    m.func(t, &[(4, I64)], &code).export("f", 0, 0);
    m.build()
}

fn bits_ref(n: u32) -> u32 {
    let (mut s, mut acc) = (0x0123_4567_89AB_CDEFu64, 0u64);
    for _ in 0..n {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        let mut b = s;
        while b != 0 {
            let sq = u64::from(b.trailing_zeros());
            acc = acc.wrapping_add(u64::from((b ^ b.wrapping_sub(1)).count_ones()));
            acc = acc.wrapping_add(sq << 2);
            b &= b - 1;
        }
    }
    (acc ^ (acc >> 32)) as u32
}

/// state(n): a four-state machine dispatched by `br_table`.
fn state_module() -> Vec<u8> {
    let mut m = M::new();
    let t = m.ty(&[I32], &[I32]);
    #[rustfmt::skip]
    let code = cat(&[
        &[0x03, 0x40, 0x02, 0x40, 0x02, 0x40, 0x02, 0x40, 0x02, 0x40, 0x02, 0x40,
          0x20, 1, 0x0E, 4, 0, 1, 2, 3, 4, 0x0B,
          0x20, 2, 0x41, 7, 0x6A, 0x21, 2, 0x41, 2, 0x21, 1, 0x0C, 3, 0x0B,
          0x20, 2, 0x41, 3, 0x6C, 0x21, 2, 0x41, 0, 0x21, 1, 0x0C, 2, 0x0B,
          0x20, 2, 0x20, 0, 0x73, 0x21, 2, 0x41, 3, 0x21, 1, 0x0C, 1, 0x0B,
          0x20, 2, 0x20, 0, 0x6B, 0x22, 2, 0x41, 7, 0x76, 0x41, 3, 0x71, 0x21, 1, 0x0B],
        &COUNT_DOWN,
        &[0x0B, 0x20, 2, END],
    ]);
    m.func(t, &[(2, I32)], &code).export("f", 0, 0);
    m.build()
}

fn state_ref(n: u32) -> u32 {
    let (mut state, mut acc) = (0u32, 0u32);
    for i in (1..=n).rev() {
        match state {
            0 => (acc, state) = (acc.wrapping_add(7), 2),
            1 => (acc, state) = (acc.wrapping_mul(3), 0),
            2 => (acc, state) = (acc ^ i, 3),
            3 => {
                acc = acc.wrapping_sub(i);
                state = (acc >> 7) & 3;
            }
            _ => {}
        }
    }
    acc
}

/// host(n): a loop calling the imported `env.f(a, b) -> a + b`; add(a, b) exported.
fn host_module() -> Vec<u8> {
    let mut m = M::new();
    let t2 = m.ty(&[I32, I32], &[I32]);
    let t1 = m.ty(&[I32], &[I32]);
    m.import_func(t2);
    let code = cat(&[&[0x03, 0x40, 0x20, 1, 0x20, 0, 0x10, 0, 0x21, 1], &COUNT_DOWN, &[0x0B, 0x20, 1, END]]);
    m.func(t1, &[(1, I32)], &code).func(t2, &[], &[0x20, 0, 0x20, 1, 0x6A, END]);
    m.export("host", 0, 1).export("add", 0, 2);
    m.build()
}

struct AddHost;

impl Host for AddHost {
    fn call(&mut self, _: &mut Store, _: u32, args: &[Value], results: &mut Vec<Value>) -> Result<(), Trap> {
        let (Some(Value::I32(a)), Some(Value::I32(b))) = (args.first(), args.get(1)) else {
            return Err(Trap::new(TrapKind::Host, "bad arguments"));
        };
        results.push(Value::I32(a.wrapping_add(*b)));
        Ok(())
    }
}

fn host_instance() -> (Store, InstanceId) {
    let mut s = Store::new(Limits::default());
    let ty = FuncType { params: vec![ValType::I32, ValType::I32].into(), results: vec![ValType::I32].into() };
    let hf = s.host_func(ty, 0);
    let i = s.instantiate(module(&host_module()), &[Extern::Func(hf)], &mut AddHost).expect("instantiate");
    (s, i)
}

fn run1(s: &mut Store, i: InstanceId, name: &str, n: u32) -> u32 {
    let f = func(s, i, name);
    match s.invoke(f, &[Value::I32(n as i32)], &mut AddHost) {
        Ok(v) if v.len() == 1 => match v[0] {
            Value::I32(x) => x as u32,
            ref other => panic!("{name}: {other:?}"),
        },
        other => panic!("{name}: {other:?}"),
    }
}

#[test]
fn speed_modules_compute_the_right_values() {
    let (mut s, i) = instance(&int_module());
    assert_eq!(run1(&mut s, i, "f", 1000), int_ref(1000));
    let (mut s, i) = instance(&mem_seq_module());
    assert_eq!(run1(&mut s, i, "f", 2), mem_seq_ref(2));
    let (mut s, i) = instance(&mem_rand_module());
    assert_eq!(run1(&mut s, i, "f", 5000), mem_rand_ref(5000));
    let (mut s, i) = instance(&call_module());
    assert_eq!(run1(&mut s, i, "calls", 1000), 1000);
    assert_eq!(run1(&mut s, i, "fib", 15), fib_ref(15));
    assert_eq!(run1(&mut s, i, "ind", 1001), ind_ref(1001));
    let (mut s, i) = instance(&bits_module());
    assert_eq!(run1(&mut s, i, "f", 200), bits_ref(200));
    let (mut s, i) = instance(&state_module());
    assert_eq!(run1(&mut s, i, "f", 5000), state_ref(5000));
    let (mut s, i) = host_instance();
    assert_eq!(run1(&mut s, i, "host", 1000), (1..=1000u32).sum::<u32>());
    let add = func(&s, i, "add");
    assert_eq!(s.invoke(add, &[Value::I32(2), Value::I32(3)], &mut AddHost).unwrap(), vec![Value::I32(5)]);
}

/// Best of 5 runs, in seconds.
fn best(mut f: impl FnMut()) -> f64 {
    (0..5)
        .map(|_| {
            let t = Instant::now();
            f();
            t.elapsed().as_secs_f64()
        })
        .fold(f64::MAX, f64::min)
}

fn report(name: &str, secs: f64, units: f64, unit: &str) {
    println!("BENCH {name:<26} {:>8.1} ms  {:>8.2} M {unit}/s", secs * 1e3, units / secs / 1e6);
}

/// Runs export `name(n)` of a fresh instance, checks it against `want`, reports. `page`:
/// with an interrupt flag and fuel set, as the script engine runs WebAssembly.
fn bench(bytes: &[u8], name: &str, label: &str, n: u32, want: u32, (units, unit): (f64, &str), page: bool) {
    let (mut s, i) = instance(bytes);
    if page {
        s.set_interrupt(Arc::new(AtomicBool::new(false)));
    }
    let secs = best(|| {
        if page {
            s.set_fuel(Some(u64::MAX));
        }
        assert_eq!(run1(&mut s, i, name, n), want, "{label}")
    });
    report(label, secs, units, unit);
}

#[test]
#[ignore]
fn speed() {
    let n = 2_000_000;
    bench(&int_module(), "f", "int loop", n, int_ref(n), (f64::from(n), "it"), true);
    bench(&int_module(), "f", "int loop, no stop checks", n, int_ref(n), (f64::from(n), "it"), false);
    let reps = 8;
    let words = f64::from(reps * N_WORDS);
    bench(&mem_seq_module(), "f", "memory sequential", reps, mem_seq_ref(reps), (words, "words"), true);
    let n = 2_000_000;
    bench(&mem_rand_module(), "f", "memory random i64", n, mem_rand_ref(n), (f64::from(n), "it"), true);
    let c = call_module();
    let n = 10_000_000;
    bench(&c, "calls", "call loop", n, n, (f64::from(n), "calls"), true);
    let k = 30;
    bench(&c, "fib", "fib(30)", k, fib_ref(k), (fib_calls(k) as f64, "calls"), true);
    let n = 5_000_000;
    bench(&c, "ind", "call_indirect loop", n, ind_ref(n), (f64::from(n), "calls"), true);
    let n = 50_000;
    bench(&bits_module(), "f", "i64 bit boards", n, bits_ref(n), (f64::from(n), "boards"), true);
    let n = 5_000_000;
    bench(&state_module(), "f", "br_table state machine", n, state_ref(n), (f64::from(n), "it"), true);
    // The boundary: wasm calling a host function, and the embedder calling an export.
    let (mut s, i) = host_instance();
    s.set_interrupt(Arc::new(AtomicBool::new(false)));
    s.set_fuel(Some(u64::MAX));
    let n = 2_000_000;
    let secs = best(|| assert_eq!(run1(&mut s, i, "host", n), (1..=n).fold(0u32, u32::wrapping_add)));
    report("wasm -> host call", secs, f64::from(n), "calls");
    let add = func(&s, i, "add");
    let n = 1_000_000;
    let secs = best(|| {
        let mut acc = 0;
        for k in 0..n {
            match s.invoke(add, &[Value::I32(acc), Value::I32(k)], &mut AddHost).as_deref() {
                Ok([Value::I32(x)]) => acc = *x,
                other => panic!("{other:?}"),
            }
        }
    });
    report("embedder -> export call", secs, f64::from(n), "calls");
}

/// Bytes of translated code of the benchmark modules after running each export once.
#[test]
#[ignore]
fn speed_code_size() {
    let mut total = 0;
    for (bytes, names) in [
        (int_module(), &["f"][..]),
        (mem_seq_module(), &["f"]),
        (mem_rand_module(), &["f"]),
        (call_module(), &["calls", "fib", "ind"]),
        (bits_module(), &["f"]),
        (state_module(), &["f"]),
    ] {
        let m = module(&bytes);
        let before = m.approx_bytes();
        let mut s = Store::new(Limits::default());
        let i = s.instantiate(m.clone(), &[], &mut NoHost).unwrap();
        for name in names {
            let f = func(&s, i, name);
            s.invoke(f, &[Value::I32(1)], &mut NoHost).unwrap();
        }
        total += m.approx_bytes() - before;
    }
    println!("BENCH translated code of the benchmark modules: {total} bytes");
}
