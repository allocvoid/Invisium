//! W5 measurements on a large synthetic module (run with `--ignored --nocapture`):
//! decode speed, time to a first call, what is held after instantiation and after calling
//! 1% of the functions, and bytes of translated code per byte of function body.

mod builder;
mod large;

use std::sync::Arc;
use std::time::Instant;

use builder::corpus::corpus;
use invisium_wasm::*;
use large::large_module;

fn n_funcs() -> u32 {
    std::env::var("W5_FUNCS").ok().and_then(|s| s.parse().ok()).unwrap_or(140_000)
}

fn mb(n: usize) -> f64 {
    n as f64 / 1e6
}

/// Calls table element `i` with default arguments under `fuel`.
fn call_elem(s: &mut Store, t: TableId, i: u32, fuel: u64) -> Result<Vec<Value>, Trap> {
    let Some(Value::FuncRef(Some(f))) = s.table_get(t, i) else { panic!("element {i}") };
    let args: Vec<Value> = s.func_type(f).params.iter().map(|t| Value::default_for(*t)).collect();
    s.set_fuel(Some(fuel));
    s.invoke(f, &args, &mut NoHost)
}

#[test]
#[ignore]
fn w5_measure() {
    let n = n_funcs();
    let t = Instant::now();
    let bytes = large_module(n, 0x5EED_1234);
    println!("module: {n} functions, {:.1} MB, generated in {:.2} s", mb(bytes.len()), t.elapsed().as_secs_f64());
    let limits = Limits::default();
    let mut best = f64::MAX;
    for _ in 0..3 {
        let t = Instant::now();
        let m = decode(&bytes, &limits).expect("decodes");
        best = best.min(t.elapsed().as_secs_f64());
        drop(m);
    }
    println!("decode (parse + validate): {:.3} s = {:.1} MB/s", best, mb(bytes.len()) / best);

    let t = Instant::now();
    let module = Arc::new(decode(&bytes, &limits).unwrap());
    let decoded = t.elapsed().as_secs_f64();
    let body_bytes: usize = module.bodies().iter().map(|b| b.code.len()).sum();
    let base = module.approx_bytes();
    let mut s = Store::new(Limits::default());
    s.set_resource_limits(u64::MAX, usize::MAX);
    let inst = s.instantiate(module.clone(), &[], &mut NoHost).expect("instantiates");
    let instantiated = t.elapsed().as_secs_f64();
    let Some(Extern::Table(tab)) = s.export(inst, "t") else { panic!("table") };
    let r = call_elem(&mut s, tab, 0, 1_000_000);
    let first = t.elapsed().as_secs_f64();
    println!(
        "bytes to first call returning: {first:.3} s (decode {decoded:.3}, instantiate {:.3}, call {:.6}; {r:?})",
        instantiated - decoded,
        first - instantiated
    );
    println!("body bytes: {:.1} MB; module before instantiation: {:.1} MB", mb(body_bytes), mb(base));
    println!(
        "after instantiation: module {:.1} MB, store charged {:.1} MB",
        mb(module.approx_bytes()),
        mb(s.store_bytes_used() as usize)
    );
    let t = Instant::now();
    let (mut ok, mut traps) = (0, 0);
    for i in (0..n).step_by(100) {
        match call_elem(&mut s, tab, i, 10_000) {
            Ok(_) => ok += 1,
            Err(_) => traps += 1,
        }
    }
    println!(
        "after calling 1% ({ok} returned, {traps} trapped, {:.3} s): module {:.1} MB, store charged {:.1} MB",
        t.elapsed().as_secs_f64(),
        mb(module.approx_bytes()),
        mb(s.store_bytes_used() as usize)
    );
    let t = Instant::now();
    for i in 0..n {
        let _ = call_elem(&mut s, tab, i, 0);
    }
    let code = module.approx_bytes() - base;
    println!(
        "every function entered ({:.2} s): translated code {:.1} MB = {:.2} bytes per body byte; store charged {:.1} MB",
        t.elapsed().as_secs_f64(),
        mb(code),
        code as f64 / body_bytes as f64,
        mb(s.store_bytes_used() as usize)
    );
    corpus_ratio();
}

/// The existing tests' modules: translated bytes after entering every exported function.
fn corpus_ratio() {
    let (mut code, mut all, mut exported) = (0usize, 0usize, 0usize);
    for bytes in corpus() {
        let Ok(m) = decode(&bytes, &Limits::default()) else { continue };
        if !m.imports().is_empty() || m.start().is_some() {
            continue;
        }
        let m = Arc::new(m);
        let base = m.approx_bytes();
        let mut s = Store::new(Limits::default());
        let Ok(inst) = s.instantiate(m.clone(), &[], &mut NoHost) else { continue };
        let imported = m.imported_func_count();
        let mut seen = std::collections::BTreeSet::new();
        for e in m.exports() {
            if e.kind != ExternKind::Func || e.index < imported || !seen.insert(e.index) {
                continue;
            }
            exported += m.bodies()[(e.index - imported) as usize].code.len();
            let Some(Extern::Func(f)) = s.export(inst, &e.name) else { continue };
            let args: Vec<Value> = s.func_type(f).params.iter().map(|t| Value::default_for(*t)).collect();
            s.set_fuel(Some(0));
            let _ = s.invoke(f, &args, &mut NoHost);
        }
        all += m.bodies().iter().map(|b| b.code.len()).sum::<usize>();
        code += m.approx_bytes() - base;
    }
    println!(
        "corpus: {code} bytes translated; {all} body bytes in all ({:.2}/byte), {exported} in exported functions ({:.2}/byte)",
        code as f64 / all as f64,
        code as f64 / exported as f64
    );
}

/// Calls per second: a loop calling a tiny function, and recursive fibonacci.
#[test]
#[ignore]
fn w5_call_speed() {
    use builder::run::*;
    use builder::*;
    let best = |f: &mut dyn FnMut()| {
        (0..5).map(|_| {
            let t = Instant::now();
            f();
            t.elapsed().as_secs_f64()
        }).fold(f64::MAX, f64::min)
    };
    let mut m = M::new();
    let t = m.ty(&[I32], &[I32]);
    // g(x) = x + 1
    m.func(t, &[], &[0x20, 0, 0x41, 1, 0x6A, END]);
    // f(n): acc = 0; loop { acc = g(acc); n -= 1; br_if n } acc
    m.func(t, &[(1, I32)], &[0x03, 0x40, 0x20, 1, 0x10, 0, 0x21, 1, 0x20, 0, 0x41, 1, 0x6B, 0x22, 0, 0x0D, 0, END, 0x20, 1, END]);
    // fib(n) = n < 2 ? n : fib(n-1) + fib(n-2)
    m.func(t, &[], &[
        0x20, 0, 0x41, 2, 0x48, 0x04, I32, 0x20, 0, 0x05,
        0x20, 0, 0x41, 1, 0x6B, 0x10, 2, 0x20, 0, 0x41, 2, 0x6B, 0x10, 2, 0x6A, END, END,
    ]);
    m.export("f", 0, 1).export("fib", 0, 2);
    let (mut s, i) = instance(&m.build());
    let n = 10_000_000;
    let secs = best(&mut || assert_eq!(call(&mut s, i, "f", &[Value::I32(n)]).unwrap(), vec![Value::I32(n)]));
    println!("call loop: {:.1} M calls/s", f64::from(n) / secs / 1e6);
    let secs = best(&mut || assert_eq!(call(&mut s, i, "fib", &[Value::I32(27)]).unwrap(), vec![Value::I32(196_418)]));
    // fib(27) makes 2 * fib(28) - 1 = 635,621 calls.
    println!("fib(27): {:.1} M calls/s", 635_621.0 / secs / 1e6);
}
