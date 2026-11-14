//! Cost of one call across the WebAssembly <-> script boundary (W6). Ignored by default:
//! `cargo test -p invisium --release --lib wasm_bench -- --ignored --nocapture`.
//!
//! Each case runs on a fresh page (or worker): after a warm-up the script times `work(n)`
//! with `performance.now()` for a small and a large count; the difference of the two times
//! over the difference of the counts is the cost of one iteration (loop overhead included,
//! see the baselines). The best of five pages counts.

use crate::script::tests_wasm::{body, export, func_type, import, js, leb, module, page, sec, I32};

const F64: u8 = 0x7c;

/// A loop over `call $f` with arguments `args` (code that pushes them), dropping a result
/// when `drop` is set: `(func (param $n i32) loop args call f [drop] n-- br_if end)`.
fn loop_body(args: &[u8], f: u8, drop: bool) -> Vec<u8> {
    let mut c = vec![0x03, 0x40];
    c.extend_from_slice(args);
    c.extend_from_slice(&[0x10, f]);
    if drop {
        c.push(0x1a);
    }
    c.extend_from_slice(&[0x20, 0, 0x41, 1, 0x6b, 0x22, 0, 0x0d, 0, 0x0b]);
    body(&[], &c)
}

/// Imports e.f0 ()->(), e.f2 (i32 i32)->i32, e.fd (f64)->f64, e.inv (i32 i32)->i32,
/// e.f5 (i32 x5)->i32; exports nop, add, run0, run2, runD, runInv, run5 (loops calling
/// those imports `n` times), add5 (i32 x5)->i32, add64 (i64 i64)->i64, table t (holding
/// inc: i32->i32) and memory mem.
pub(crate) fn bench_module() -> Vec<u8> {
    const I64: u8 = 0x7e;
    let five = [0x20, 0, 0x20, 0, 0x20, 0, 0x20, 0, 0x20, 0];
    module(vec![
        sec(
            1,
            vec![
                func_type(&[], &[]),
                func_type(&[I32, I32], &[I32]),
                func_type(&[F64], &[F64]),
                func_type(&[I32], &[]),
                func_type(&[I32], &[I32]),
                func_type(&[I32, I32, I32, I32, I32], &[I32]),
                func_type(&[I64, I64], &[I64]),
            ],
        ),
        sec(
            2,
            vec![
                import("e", "f0", &[0, 0]),
                import("e", "f2", &[0, 1]),
                import("e", "fd", &[0, 2]),
                import("e", "inv", &[0, 1]),
                import("e", "f5", &[0, 5]),
            ],
        ),
        // 5 nop, 6 add, 7 run0, 8 run2, 9 runD, 10 runInv, 11 inc, 12 run5, 13 add5, 14 add64
        sec(3, vec![leb(0), leb(1), leb(3), leb(3), leb(3), leb(3), leb(4), leb(3), leb(5), leb(6)]),
        sec(4, vec![vec![0x70, 0x00, 0x01]]),
        sec(5, vec![vec![0x00, 0x01]]),
        sec(
            7,
            vec![
                export("nop", 0, 5),
                export("add", 0, 6),
                export("run0", 0, 7),
                export("run2", 0, 8),
                export("runD", 0, 9),
                export("runInv", 0, 10),
                export("run5", 0, 12),
                export("add5", 0, 13),
                export("add64", 0, 14),
                export("t", 1, 0),
                export("mem", 2, 0),
            ],
        ),
        // table[0] = inc
        sec(9, vec![vec![0x00, 0x41, 0x00, 0x0b, 0x01, 11]]),
        sec(
            10,
            vec![
                body(&[], &[]),
                body(&[], &[0x20, 0, 0x20, 1, 0x6a]),
                loop_body(&[], 0, false),
                loop_body(&[0x20, 0, 0x20, 0], 1, true),
                loop_body(&[0x20, 0, 0xb7], 2, true),
                loop_body(&[0x41, 0, 0x20, 0], 3, true),
                body(&[], &[0x20, 0, 0x41, 1, 0x6a]),
                loop_body(&five, 4, true),
                body(&[], &[0x20, 0, 0x20, 4, 0x6a]),
                body(&[], &[0x20, 0, 0x20, 1, 0x7c]),
            ],
        ),
    ])
}

/// About a million live objects, as a large application keeps: shows whether a call's cost
/// grows with the script heap (garbage collection work per call).
const BIG_HEAP: &str = "var big = []; for (var k = 0; k < 1000000; k++) big.push({ a: k, b: [k] });";

const SMALL: u32 = 10_000;
const LARGE: u32 = 210_000;

/// The body of `work(n)` for a case, and whether the case builds the big heap first.
fn work(case: &str) -> (&'static str, bool) {
    let w = match case {
        "js call (baseline)" | "worker: js call (baseline)" => "for (var i = 0; i < n; i++) nf();",
        "builtin call (baseline)" => "for (var i = 0; i < n; i++) Math.abs(i);",
        "a. import ()" | "a. import (), big heap" | "e. worker: import ()" => "x.run0(n);",
        "a. import (i32,i32)->i32" | "e. worker: import (i32,i32)->i32" => "x.run2(n);",
        "a. import (f64)->f64" => "x.runD(n);",
        "b. export ()" | "b. export (), big heap" | "e. worker: export ()" => "for (var i = 0; i < n; i++) x.nop();",
        "b. export (i32,i32)->i32" | "e. worker: export (i32,i32)->i32" => "var s = 0; for (var i = 0; i < n; i++) s = x.add(s, i);",
        "c. invoke (import->table.get->export)" | "e. worker: invoke" => "x.runInv(n);",
        "d. buffer check + export ()" => {
            "var H = new Int8Array(x.mem.buffer); for (var i = 0; i < n; i++) { if (H.buffer !== x.mem.buffer) H = new Int8Array(x.mem.buffer); x.nop(); }"
        }
        "a. import (i32 x5)->i32" => "x.run5(n);",
        "b. export (i32 x5)->i32" => "var s = 0; for (var i = 0; i < n; i++) s = x.add5(s, i, 1, 2, 3);",
        "b. export (i64,i64)->i64" => "var s = 0n; for (var i = 0; i < n; i++) s = x.add64(s, 1n);",
        "b. export (i32,i32), general path" => "var s = 0; for (var i = 0; i < n; i++) s = x.add(true, i);",
        "parts: memory.buffer" => "for (var i = 0; i < n; i++) x.mem.buffer;",
        "parts: table.get" => "for (var i = 0; i < n; i++) x.t.get(0);",
        "parts: export inc (i32)->i32" => "var f = x.t.get(0); for (var i = 0; i < n; i++) f(i);",
        _ => unreachable!(),
    };
    (w, case.contains("big heap"))
}

/// The script for `case`: logs `R <ms for SMALL iterations> <ms for LARGE iterations>`.
fn script(case: &str) -> String {
    let m = js(&bench_module());
    let (w, big) = work(case);
    let heap = if big { BIG_HEAP } else { "" };
    format!(
        "var tbl; var x = new WebAssembly.Instance(new WebAssembly.Module({m}), {{ e: {{
            f0: function () {{}},
            f2: function (a, b) {{ return (a + b) | 0; }},
            fd: function (d) {{ return d; }},
            inv: function (i, a) {{ try {{ return tbl.get(i)(a); }} catch (e) {{ if (e !== e + 0) throw e; return 0; }} }},
            f5: function (a, b, c, d, e) {{ return (a + b + c + d + e) | 0; }}
        }} }}).exports; tbl = x.t;
        function nf() {{}}
        function work(n) {{ {w} }}
        {heap}
        work({SMALL});
        var t0 = performance.now(); work({SMALL}); var t1 = performance.now(); work({LARGE}); var t2 = performance.now();
        console.log('R ' + (t1 - t0) + ' ' + (t2 - t1));"
    )
}

/// Microseconds per iteration from an `R a b` line.
fn per_iteration(line: &str) -> f64 {
    let ms: Vec<f64> = line.trim_start_matches("R ").split(' ').filter_map(|s| s.parse().ok()).collect();
    assert_eq!(ms.len(), 2, "{line}");
    (ms[1] - ms[0]) * 1000.0 / f64::from(LARGE - SMALL)
}

fn run_page(case: &str) -> f64 {
    let mut t = page(&script(case));
    t.step(1.0);
    let logs = t.logs();
    assert!(logs.len() == 1 && logs[0].starts_with("R "), "{case}: {:?}", t.log);
    per_iteration(logs[0])
}

/// The same in a dedicated worker (no fuel there, no step budget).
fn run_worker(case: &str) -> f64 {
    let src = script(case);
    let mut app = super::super::tests_workers2::App::new("<body><script>new Worker('w.js');</script>", &[("w.js", src.as_str())]);
    let done = |a: &super::super::tests_workers2::App| a.t.log.iter().any(|l| l.starts_with("worker: R "));
    assert!(app.until(120_000, done), "{case}: {:?}", app.t.log);
    let line = app.t.log.iter().find(|l| l.starts_with("worker: R ")).cloned().unwrap_or_default();
    for s in &app.stops {
        s.stop();
    }
    per_iteration(line.trim_start_matches("worker: "))
}

pub(crate) const CASES: &[&str] = &[
    "js call (baseline)",
    "builtin call (baseline)",
    "a. import ()",
    "a. import (i32,i32)->i32",
    "a. import (f64)->f64",
    "b. export ()",
    "b. export (i32,i32)->i32",
    "c. invoke (import->table.get->export)",
    "d. buffer check + export ()",
    "a. import (i32 x5)->i32",
    "b. export (i32 x5)->i32",
    "b. export (i64,i64)->i64",
    "b. export (i32,i32), general path",
    "parts: memory.buffer",
    "parts: table.get",
    "parts: export inc (i32)->i32",
    "a. import (), big heap",
    "b. export (), big heap",
    "worker: js call (baseline)",
    "e. worker: import ()",
    "e. worker: import (i32,i32)->i32",
    "e. worker: export ()",
    "e. worker: export (i32,i32)->i32",
    "e. worker: invoke",
];

#[test]
#[ignore]
fn wasm_bench() {
    let only = std::env::var("W6_CASE").unwrap_or_default();
    for case in CASES.iter().filter(|c| c.contains(only.as_str())) {
        let worker = case.contains("worker");
        let best = (0..5).map(|_| if worker { run_worker(case) } else { run_page(case) }).fold(f64::INFINITY, f64::min);
        println!("BENCH {case:<40} {best:>8.3} us per iteration");
    }
}

