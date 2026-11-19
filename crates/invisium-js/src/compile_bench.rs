//! JS-SPEED-4: compile benchmark. Generated bundle-shaped sources at 1, 4 and 16 MB; parse
//! and code generation are timed separately (MB of source per second). Run with:
//!   cargo test --release -p invisium-js --lib compile_bench -- --ignored --nocapture
//! `CB_SIZES=1,4` limits the sizes, `CB_SHAPE=flat` the shapes.

use std::time::Instant;

/// One huge function scope (an IIFE) with thousands of top-level `var`s and functions that
/// refer to each other: the shape of a minified app bundle.
pub fn flat_source(target: usize) -> String {
    let mut s = String::with_capacity(target + 256);
    s.push_str("(function(){\n");
    let mut i = 0usize;
    while s.len() < target {
        let j = i / 2;
        let k = (i * 7 + 3) % (i + 1);
        s.push_str(&format!(
            "var v{i} = {i} + v{j}; function f{i}(a, b) {{ if (a > v{k}) {{ return f{j}(b, a - 1) + v{i}; }} return a + b * v{j}; }}\n"
        ));
        i += 1;
    }
    s.push_str("})();\n");
    s
}

/// Deeply nested closures: each level reads parameters of the levels around it.
pub fn nested_source(target: usize) -> String {
    let mut s = String::with_capacity(target + 256);
    let mut i = 0usize;
    while s.len() < target {
        s.push_str(&format!("var m{i} = (function(a0){{ "));
        for d in 1..12 {
            s.push_str(&format!("var x{d} = a{p} + {d}; return function(a{d}){{ ", p = d - 1));
        }
        s.push_str("return a0 + a5 + a11 + x3 + x10;");
        for _ in 1..12 {
            s.push_str(" };");
        }
        s.push_str(" })(1);\n");
        i += 1;
    }
    s
}

/// Many small modules in a webpack-style registry.
pub fn modules_source(target: usize) -> String {
    let mut s = String::with_capacity(target + 256);
    s.push_str("var __m = {}; function __req(i){ return __m[i] ? {} : {}; }\n");
    let mut i = 0usize;
    while s.len() < target {
        s.push_str(&format!(
            "__m[{i}] = function(module, exports, req){{ \"use strict\"; const a = req({p}); let b = {{ k: {i}, s: 'mod{i}' }}; \
             class C{i} {{ constructor(x) {{ this.x = x; }} get y() {{ return this.x + b.k; }} m(z) {{ return a.f ? a.f(z) : z; }} }} \
             function g(x, ...r) {{ try {{ return a.f(x) + b.k + r.length; }} catch (e) {{ return e; }} }} \
             exports.f = (y = 1) => g(y) * 2; exports.C = C{i}; for (const [q, w] of Object.entries(b)) {{ exports[q] = w; }} }};\n",
            p = i.saturating_sub(1)
        ));
        i += 1;
    }
    s
}

/// (parse seconds, codegen seconds) for one compile of `src`.
fn time_once(src: &str) -> (f64, f64) {
    let t0 = Instant::now();
    let input: std::sync::Arc<str> = std::sync::Arc::from(src);
    let prog = crate::parser::parse_program(&input).expect("parses");
    let t1 = Instant::now();
    let c = crate::compiler::compile_program(&prog, input.clone(), "bench.js", false).expect("compiles");
    let t2 = Instant::now();
    drop(c);
    drop(prog);
    ((t1 - t0).as_secs_f64(), (t2 - t1).as_secs_f64())
}

fn run_bench() {
    let sizes: Vec<usize> = std::env::var("CB_SIZES")
        .ok()
        .map(|s| s.split(',').filter_map(|x| x.trim().parse().ok()).collect())
        .unwrap_or_else(|| vec![1, 4, 16]);
    let shape_filter = std::env::var("CB_SHAPE").unwrap_or_default();
    type Gen = fn(usize) -> String;
    let shapes: [(&str, Gen); 3] = [("flat", flat_source), ("nested", nested_source), ("modules", modules_source)];
    println!("{:<8} {:>5} {:>10} {:>10} {:>10} {:>10} {:>10}", "shape", "MB", "parse ms", "cgen ms", "parse MB/s", "cgen MB/s", "total MB/s");
    for (name, gen) in shapes {
        if !shape_filter.is_empty() && !name.contains(&shape_filter) {
            continue;
        }
        let mut per_mb_first = None;
        for &mb in &sizes {
            let src = gen(mb << 20);
            let runs = std::env::var("CB_RUNS").ok().and_then(|r| r.parse().ok()).unwrap_or(if mb >= 16 { 1 } else { 3 });
            let (mut bp, mut bc) = (f64::MAX, f64::MAX);
            for _ in 0..runs {
                let (p, c) = time_once(&src);
                bp = bp.min(p);
                bc = bc.min(c);
            }
            let real_mb = src.len() as f64 / (1 << 20) as f64;
            println!(
                "{:<8} {:>5} {:>10.1} {:>10.1} {:>10.2} {:>10.2} {:>10.2}",
                name, mb, bp * 1e3, bc * 1e3, real_mb / bp, real_mb / bc, real_mb / (bp + bc)
            );
            let per_mb = (bp + bc) / real_mb;
            match per_mb_first {
                None => per_mb_first = Some(per_mb),
                Some(f) => println!("{:<8} {:>5} growth: {:.2}x the per-MB time of the smallest size", name, mb, per_mb / f),
            }
        }
    }
}

#[test]
#[ignore]
fn compile_bench() {
    std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(run_bench)
        .expect("bench thread")
        .join()
        .expect("bench ran");
}

/// JS-SPEED-5: parse time of a 4 MB ASCII bundle against the same bundle with one "é" in its
/// first comment (the non-ASCII position mapping must cost almost nothing), best of 7.
#[test]
#[ignore]
fn nonascii_parse_bench() {
    let ascii = format!("/* e */\n{}", flat_source(4 << 20));
    let accented = format!("/* é */\n{}", flat_source(4 << 20));
    let (mut a, mut b) = (f64::MAX, f64::MAX);
    for _ in 0..7 {
        let t = Instant::now();
        drop(crate::parser::parse_program(&ascii).expect("parses"));
        a = a.min(t.elapsed().as_secs_f64());
        let t = Instant::now();
        drop(crate::parser::parse_program(&accented).expect("parses"));
        b = b.min(t.elapsed().as_secs_f64());
    }
    println!("ascii {:.1} ms   one non-ascii char {:.1} ms   ratio {:.3}", a * 1e3, b * 1e3, b / a);
}

/// JS-SPEED-5: many small separate compiles (event-handler sized scripts) through the public
/// entry, helper thread included: microseconds per compile, best of 5 rounds of 2000.
#[test]
#[ignore]
fn small_compiles_bench() {
    let srcs: Vec<String> = (0..2000).map(|i| modules_source(600 + (i % 7) * 100)).collect();
    let mut best = f64::MAX;
    for _ in 0..5 {
        let t = Instant::now();
        for s in &srcs {
            drop(crate::Runtime::compile(s, "s.js").expect("compiles"));
        }
        best = best.min(t.elapsed().as_secs_f64());
    }
    println!("small compiles: {:.1} us each", best * 1e6 / srcs.len() as f64);
}

/// The generated sources are valid and run.
#[test]
fn compile_bench_sources_run() {
    for src in [flat_source(20_000), nested_source(20_000), modules_source(20_000)] {
        let mut rt = crate::Runtime::new(Default::default());
        rt.eval(&src, "gen.js").expect("generated source runs");
    }
}

/// Time of the one-pass capture analysis against analysing every function on its own (the
/// old way), interleaved in one process.
#[test]
#[ignore]
fn analysis_bench() {
    for (name, src) in [("flat", flat_source(1 << 20)), ("nested", nested_source(1 << 20)), ("modules", modules_source(1 << 20))] {
        let prog = crate::parser::parse_program(&src).expect("parses");
        let (mut one, mut each) = (f64::MAX, f64::MAX);
        for _ in 0..7 {
            let t = Instant::now();
            let (_, memo) = crate::analyze::analyze_tree(&[], None, &prog.body);
            one = one.min(t.elapsed().as_secs_f64());
            drop(memo);
            let t = Instant::now();
            let (_, _, seen) = crate::analyze::analyze_tree_seen(&[], None, &prog.body);
            let skip = t.elapsed().as_secs_f64();
            let t = Instant::now();
            let _ = crate::analyze::analyze(&[], None, &prog.body);
            for f in &seen {
                let _ = crate::analyze::analyze(&f.params, f.rest.as_ref(), &f.body);
            }
            each = each.min(t.elapsed().as_secs_f64());
            let _ = skip;
        }
        println!("{:<8} one pass {:>7.1} ms   per function {:>7.1} ms", name, one * 1e3, each * 1e3);
    }
}

/// Every function written in the source takes its capture analysis from the one-pass result
/// (only functions the compiler makes itself, such as class field initialisers, are
/// analysed on their own).
#[test]
fn source_functions_use_the_one_pass_analysis() {
    for src in [flat_source(20_000), nested_source(20_000), modules_source(20_000)] {
        let input: std::sync::Arc<str> = std::sync::Arc::from(src.as_str());
        let prog = crate::parser::parse_program(&input).expect("parses");
        crate::compiler::FALLBACKS.with(|n| n.set(0));
        crate::compiler::compile_program(&prog, input.clone(), "t.js", false).expect("compiles");
        assert_eq!(crate::compiler::FALLBACKS.with(|n| n.get()), 0);
    }
}
