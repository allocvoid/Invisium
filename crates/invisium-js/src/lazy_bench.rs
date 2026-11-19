//! JS-SPEED-5: lazy against eager compilation on the compile benchmark's shapes. Run with:
//!   cargo test --release -p invisium-js --lib lazy_bench -- --ignored --nocapture
//! Per shape and size: load (parse + early errors + compile at load), the time to compile
//! every function that load left uncompiled (as if each were called once), the bytes of
//! compiled code, and the bytes kept for uncompiled functions.

use crate::bytecode::{CompiledScript, FuncCode, Op};
use crate::compile_bench::{flat_source, modules_source, nested_source};
use crate::lazy::{LazyStub, Rec};

use std::sync::Arc;
use std::time::Instant;

/// Bytes of compiled code (structure, ops, line table, descriptions...), children included.
fn code_bytes(f: &FuncCode) -> usize {
    let mut n = std::mem::size_of::<FuncCode>()
        + 16
        + f.ops.capacity() * std::mem::size_of::<Op>()
        + f.lines.capacity() * 12
        + f.name.capacity() * 2
        + f.children.capacity() * 8
        + f.descs.iter().map(|d| 24 + d.1.len()).sum::<usize>()
        + f.dyn_refs.iter().map(|d| 40 + d.objs.len() * 12).sum::<usize>()
        + f.templates.iter().map(|t| 48 + t.raw.iter().map(|r| 24 + r.len() * 2).sum::<usize>() * 2).sum::<usize>();
    for c in &f.children {
        n += code_bytes(c);
    }
    n
}
#[derive(Default)]
struct Kept {
    stubs: usize,
    /// Charged to the heap (`lazy::KeptCount`): records, snapshots, stub data.
    charged: usize,
    /// Also the stub `FuncCode`s themselves (not charged: compiled code is not either).
    bytes: usize,
    count: crate::lazy::KeptCount,
}

/// Bytes kept by the stubs of `f`'s tree (a record set or a scope snapshot counted once).
fn kept(f: &FuncCode, k: &mut Kept) {
    for c in &f.children {
        if c.lazy.is_some() {
            k.stubs += 1;
            let n = k.count.charge(c);
            k.charged += n;
            k.bytes += n + std::mem::size_of::<FuncCode>() + 16 + c.name.capacity() * 2;
        } else {
            kept(c, k);
        }
    }
}
/// Compiles every stub of the tree, as if every function were called once; returns how many.
fn compile_all(f: &FuncCode) -> usize {
    let mut n = 0;
    for c in &f.children {
        if c.lazy.is_some() {
            let s = crate::compile_lazy::compile_stub(c).expect("stub compiles");
            n += 1 + compile_all(&s.top);
        } else {
            n += compile_all(c);
        }
    }
    n
}

fn load(src: &str, lazy: bool) -> (f64, CompiledScript) {
    let t = Instant::now();
    let input: Arc<str> = Arc::from(src);
    let prog = crate::parser::parse_program(&input).expect("parses");
    let c = crate::compiler::compile_program_mode(&prog, input.clone(), "bench.js", false, lazy).expect("compiles");
    drop(prog);
    (t.elapsed().as_secs_f64(), c)
}

fn run_bench() {
    crate::compile_lazy::SMALL.store(64, std::sync::atomic::Ordering::Relaxed);
    println!("sizes: FuncCode {} LazyStub {} Rec {}", std::mem::size_of::<FuncCode>(), std::mem::size_of::<LazyStub>(), std::mem::size_of::<Rec>());
    let sizes: Vec<usize> = std::env::var("CB_SIZES")
        .ok()
        .map(|s| s.split(',').filter_map(|x| x.trim().parse().ok()).collect())
        .unwrap_or_else(|| vec![1, 4]);
    type Gen = fn(usize) -> String;
    let shapes: [(&str, Gen); 5] = [("flat", flat_source), ("nested", nested_source), ("modules", modules_source), ("tiny", tiny_source), ("shared", shared_source)];
    println!(
        "{:<8} {:>3} {:>9} {:>9} {:>9} {:>9} {:>11} {:>8} {:>10} {:>9} {:>10}",
        "shape", "MB", "eager ms", "lazy ms", "+all ms", "all/eagr", "code KB", "stubs", "kept KB", "B/stub", "charged KB"
    );
    for (name, gen) in shapes {
        for &mb in &sizes {
            let src = gen(mb << 20);
            let (mut te, mut tl, mut ta) = (f64::MAX, f64::MAX, f64::MAX);
            let (mut code, mut k, mut fns) = (0, Kept::default(), 0);
            for _ in 0..3 {
                let (t, c) = load(&src, false);
                te = te.min(t);
                code = code_bytes(&c.top);
                let (t, c) = load(&src, true);
                tl = tl.min(t);
                k = Kept::default();
                kept(&c.top, &mut k);
                let t = Instant::now();
                fns = compile_all(&c.top);
                ta = ta.min(t.elapsed().as_secs_f64());
            }
            println!(
                "{:<8} {:>3} {:>9.1} {:>9.1} {:>9.1} {:>9.2} {:>11} {:>8} {:>10} {:>9} {:>10}",
                name,
                mb,
                te * 1e3,
                tl * 1e3,
                ta * 1e3,
                (tl + ta) / te,
                code / 1024,
                k.stubs,
                k.bytes / 1024,
                k.bytes / k.stubs.max(1),
                k.charged / 1024
            );
            let _ = fns;
        }
    }
}

#[test]
#[ignore]
fn lazy_bench() {
    std::thread::Builder::new().stack_size(256 << 20).spawn(run_bench).expect("bench thread").join().expect("bench ran");
}

/// Where lazy load time goes: parse, analysis, the check walk of every function.
#[test]
#[ignore]
fn lazy_split_bench() {
    for (name, src) in [("flat", flat_source(1 << 20)), ("nested", nested_source(1 << 20)), ("modules", modules_source(1 << 20))] {
        let (mut tp, mut ta, mut tc) = (f64::MAX, f64::MAX, f64::MAX);
        for _ in 0..5 {
            let t = Instant::now();
            let prog = crate::parser::parse_program(&src).expect("parses");
            tp = tp.min(t.elapsed().as_secs_f64());
            let t = Instant::now();
            let (_, memo, seen) = crate::analyze::analyze_tree_seen(&[], None, &prog.body);
            ta = ta.min(t.elapsed().as_secs_f64());
            drop(memo);
            // every function checked on its own (an upper bound: load checks only lazy roots)
            let t = Instant::now();
            let mut n = 0;
            for f in &seen {
                n += crate::lazy_check::check(f, 0, crate::lazy::DEPTH_LIMIT, &|_| true).len();
            }
            tc = tc.min(t.elapsed().as_secs_f64());
            let _ = n;
        }
        println!("{:<8} parse {:>6.1} ms  analysis {:>6.1} ms  check(all fns) {:>6.1} ms", name, tp * 1e3, ta * 1e3, tc * 1e3);
    }
}

/// Many tiny top-level functions (a hostile shape: one stub per 30 bytes of text).
fn tiny_source(target: usize) -> String {
    let mut s = String::with_capacity(target + 64);
    let mut i = 0;
    while s.len() < target {
        s.push_str(&format!("function f{}(a){{return a+{};}}\n", i, i));
        i += 1;
    }
    s
}

/// One function scope with 20 000 heap bindings and, between its many lazy functions, small
/// ones compiled at once (the shape that made every stub copy the whole scope before the
/// fix round): `target` sets how many pairs.
fn shared_source(target: usize) -> String {
    let mut s = String::from("(function(){ var ");
    s.push_str(&(0..20_000).map(|i| format!("v{}", i)).collect::<Vec<_>>().join(", "));
    s.push_str("; function all(){ return [");
    s.push_str(&(0..20_000).map(|i| format!("v{}", i)).collect::<Vec<_>>().join(", "));
    s.push_str("]; }\n");
    let mut i = 0;
    while s.len() < target {
        s.push_str(&format!("var f{i} = function(){{ var a = v1 + 1, b = a * 2, c = b - a; return a + b + c + v1 * {i}; }}; var s{i} = function(){{ return v2; }};\n"));
        i += 1;
    }
    s.push_str("})();\n");
    s
}

/// How many stubs would go to the compile helper on their first call (recorded depth over
/// `INLINE_DEPTH`), counting every function of the tree.
fn deep_stubs(f: &FuncCode, n: &mut (usize, usize)) {
    for c in &f.children {
        if c.lazy.is_some() {
            n.0 += 1;
            if crate::compile_lazy::stub_depth(c).is_some_and(|d| d > crate::lazy::INLINE_DEPTH) {
                n.1 += 1;
            }
            let s = crate::compile_lazy::compile_stub(c).expect("stub compiles");
            deep_stubs(&s.top, n);
        } else {
            deep_stubs(c, n);
        }
    }
}

#[test]
#[ignore]
fn helper_share_bench() {
    crate::compile_lazy::SMALL.store(64, std::sync::atomic::Ordering::Relaxed);
    for (name, src) in [("flat", flat_source(1 << 20)), ("nested", nested_source(1 << 20)), ("modules", modules_source(1 << 20))] {
        let (_, c) = load(&src, true);
        let mut n = (0, 0);
        deep_stubs(&c.top, &mut n);
        println!("{:<8} stubs {:>6}  deeper than {}: {:>6}", name, n.0, crate::lazy::INLINE_DEPTH, n.1);
    }
}
