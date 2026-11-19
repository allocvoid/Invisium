//! Lazy compilation (JS-SPEED-5): every program gives exactly what eager compilation gives.

use crate::bytecode::FuncCode;
use crate::{Runtime, Script, Value};
use std::sync::Arc;

/// Every function, however small, goes through the lazy path in these tests.
fn all_lazy() {
    crate::compile_lazy::SMALL.store(0, std::sync::atomic::Ordering::Relaxed);
}

fn compile(src: &str, lazy: bool) -> Result<Arc<crate::bytecode::CompiledScript>, String> {
    all_lazy();
    let input: Arc<str> = Arc::from(src);
    let prog = crate::parser::parse_program(&input).map_err(|e| format!("SyntaxError {}:{} {}", e.line, e.column, e.message))?;
    crate::compiler::compile_program_mode(&prog, input.clone(), "t.js", false, lazy)
        .map(Arc::new)
        .map_err(|e| format!("SyntaxError {}:{} {}", e.line, e.column, e.message))
}

/// Runs `src` (its completion value, then `__out` after the job queue ran).
fn run(src: &str, lazy: bool) -> String {
    let s = match compile(src, lazy) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let mut rt = Runtime::new(Default::default());
    let v = match rt.run(&Script(s)) {
        Ok(v) => rt.to_string_lossy(v),
        Err(e) => format!("error {}:{} {} | {}", e.line, e.column, e.message, e.stack),
    };
    let _ = rt.run_jobs();
    let out = rt.get(rt.global(), "__out").unwrap_or(Value::Undefined);
    format!("{} || {}", v, rt.to_string_lossy(out))
}

fn same(src: &str) -> String {
    all_lazy();
    let eager = run(src, false);
    let lazy = run(src, true);
    assert!(lazy == eager, "lazy and eager differ for: {}
lazy:  {}
eager: {}", &src[..src.len().min(200)], &lazy[..lazy.len().min(400)], &eager[..eager.len().min(400)]);
    eager
}

const PROGRAMS: &[&str] = &[
    // toString before and after the first call
    "function f(a, b = 1) { return a + b; } const g = (x) => x * 2; class C { m() { return 1; } static s() {} get p() { return 1; } } \
     var all = () => [f, g, C, C.prototype.m, Object.getOwnPropertyDescriptor(C.prototype, 'p').get, async function af() {}, function* gf() {}, async x => x].map(String).join('#'); \
     var before = all(); f(1); g(2); new C().m(); new C().p; [before === all(), before].join('|')",
    // positions in errors and stack traces
    "function outer() { return inner(); }\nfunction inner() {\n  return null.x;\n}\ntry { outer(); } catch (e) { e.stack + '|' + e.message }",
    "var s = '日本語'; function f() {\n\t  return undefinedFn(); }\ntry { f(); } catch (e) { e.stack }",
    "function thrower() { throw new Error('boom'); }\nconst arrow = () =>\n  thrower();\ntry { arrow(); } catch (e) { e.stack }",
    // arguments
    "function f(a) { arguments[0] = 9; return a + arguments.length; } function s(a) { 'use strict'; arguments[0] = 9; return a; } \
     function g() { return (() => arguments[1])(); } [f(1, 2), s(1), g(1, 2)].join()",
    // direct eval inside lazily compiled functions
    "var x = 'global'; function f() { var x = 'local'; return eval('x'); } function g() { eval('var y = 5'); return y; } \
     function h(a) { return (() => eval('a + 1'))(); } function k() { var q = 1; return function () { return eval('q + 1'); }; } [f(), g(), h(1), k()()].join()",
    // generators and async functions
    "function* gen(n) { for (let i = 0; i < n; i++) yield i * 2; } async function a(x) { return (await x) + 1; } \
     var __out = ''; a(1).then(v => { __out += 'a' + v; }); const aa = async () => 7; aa().then(v => { __out += 'b' + v; }); [...gen(3)].join()",
    // classes and private names
    "class A { #x = 1; static #s = 2; #m() { return this.#x; } get v() { return this.#m() + A.#s; } static has(o) { return #x in o; } } \
     class B extends A { constructor() { super(); this.y = () => this.v; } } [new B().y(), A.has(new A()), A.has({})].join()",
    // default parameters
    "function d(a, b = () => a, c = a + 1) { return [a, b(), c]; } function e({ p, q = p * 2 } = { p: 3 }, ...r) { return [p, q, r.length]; } [d(5), e(), e({ p: 1 }, 1, 2)].join('|')",
    // getters / setters
    "var o = { _v: 1, get v() { return this._v; }, set v(x) { this._v = x * 2; } }; o.v = 3; o.v",
    // arrows capturing this / arguments / new.target
    "function F() { this.a = 1; const g = () => [this.a, new.target === F, typeof arguments]; this.g = g; } String(new F().g())",
    // closures over block scopes, temporal dead zone
    "function t() { const out = []; for (let i = 0; i < 3; i++) out.push(() => i); try { (() => z)(); } catch (e) { out.push(() => e.name); } let z = 1; return out.map(f => f()); } t().join()",
    // with and sloppy eval make scopes dynamic
    "function w(o) { with (o) { var f = function () { return a + b; }; return f(); } } function e2() { eval('var q = 3'); return function () { return q; }; } [w({ a: 1, b: 2 }), e2()()].join()",
    // nested lazy functions, siblings, block functions, self names
    "function a() { let x = 1; function b() { let y = 2; function c() { return x + y; } return c; } x = 10; return b()(); } \
     function k() { { function inner() { return 1; } } return inner(); } var fe = function fact(n) { return n <= 1 ? 1 : n * fact(n - 1); }; [a(), k(), fe(5)].join()",
    // code made by script
    "var nf = new Function('a', 'return function (b) { return a + b; }'); [nf(1)(2), eval('function ev() { return 7; } ev()')].join()",
    // names and lengths
    "function nm(a, b) {} var o = { ['co' + 'mp']() { return 1; } }; [nm.name, nm.length, o.comp.name, ((a, b = 1, c) => 0).length, (function (...r) {}).length].join()",
    // class field arrows, strict functions
    "class K { f = async () => this.z; z = 4; } var __out; new K().f().then(v => { __out = v; }); function s() { 'use strict'; return this; } s() === undefined",
    // labels, regular expressions and division after skipped functions, templates
    "function r() { const f = (a) => a / 2; const g = () => /x/g.test('x'); let n = 0; outer: for (let i = 0; i < 3; i++) { for (;;) { n++; continue outer; } } return [f(4), g(), n, `${(() => 1)()}-${[1].map(x => x + 1)}`]; } r().join()",
    // object methods and classes inside a lazily compiled function
    "function om() { const o = { m() { return 1; }, get g() { return 2; }, async am() {}, *gm() { yield 3; } }; class P { constructor(v) { this.v = v; } } class Q extends P { constructor() { super(3); } } return [o.m(), o.g, [...o.gm()][0], new Q().v]; } om().join()",
    // functions called on the spot inside lazily compiled code
    "function host() { var v = (function () { return 41; })() + 1; var w = (() => 1)(); var u = (function () { return this.k; }).call({ k: 2 }); return [v, w, u]; } host().join()",
    // toString of Function-made code; names with and without a name hint in stack traces
    "var nf = new Function('a', 'b', 'return a + b'); var s1 = String(nf); nf(1, 2); [s1, String(nf), nf.name].join('|')",
    "var named = function () { return new Error('x').stack; }; var o = { k: function () { return new Error('y').stack; } }; var arr = [function () { return new Error('z').stack; }]; [named(), o.k(), arr[0](), arr[0].name, named.name].join('|')",
    // class static blocks and field initialisers inside a lazily compiled function (the
    // compiler compiles those from a copy): closures over their block bindings
    "function outer() { class C { static { let secret = 42; C.get = function () { var pad0 = 0, pad1 = 0, pad2 = 0, pad3 = 0; return secret + pad0 + pad1 + pad2 + pad3; }; } } return C.get(); } outer()",
    "function outer() { class C { static { let s = 7; C.get = function () { return function () { var p0 = 0, p1 = 0, p2 = 0; return s + p0 + p1 + p2; }; }; } } return C.get()(); } outer()",
    "function outer() { class C { static { let s = 5; C.get = function () { var p0 = 0, p1 = 0, p2 = 0; return eval('s + 1') + p0 + p1 + p2; }; } } return C.get(); } outer()",
    "function outer() { let base = 3; class C { f = (() => { let k = 4; return function () { var p0 = 0, p1 = 0, p2 = 0; return k + base + p0 + p1 + p2; }; })(); [(() => 'key')()] = 1; } return new C().f(); } outer()",
    // early errors the compiler raises: still reported at load
    "function f() { return 1; } function g() { this.#nope; }",
    "function f() { return { __proto__: 1, __proto__: 2 }; }",
    "class M { m() { return function () { super.x += 1; }; } }",
];

#[test]
fn lazy_and_eager_give_the_same_results() {
    for p in PROGRAMS {
        same(p);
    }
}

#[test]
fn compiler_early_errors_are_still_reported_at_load() {
    for p in &PROGRAMS[PROGRAMS.len() - 3..] {
        let r = run(p, true);
        assert!(r.starts_with("SyntaxError"), "{} gave {}", p, r);
    }
}

/// Every function of `code`, compiled ones included (stubs compiled here).
fn compile_all(code: &FuncCode, count: &mut (usize, usize)) {
    for c in &code.children {
        if c.lazy.is_some() {
            count.0 += 1;
            let s = crate::compile_lazy::compile_stub(c).unwrap_or_else(|e| panic!("stub compile failed: {}", e.message));
            compile_all(&s.top, count);
        } else {
            count.1 += 1;
            compile_all(c, count);
        }
    }
}

#[test]
fn functions_are_lazy_and_every_stub_compiles() {
    let s = compile("function a() { return function b() { return () => 1; }; } var c = function () {}; (function d() {})();", true).expect("compiles");
    let kids = &s.top.children;
    assert_eq!(kids.len(), 3);
    assert!(kids[0].lazy.is_some() && kids[0].ops.is_empty(), "a declaration is lazy");
    assert!(kids[1].lazy.is_some(), "an expression is lazy");
    assert!(kids[2].lazy.is_none() && !kids[2].ops.is_empty(), "a function called on the spot is compiled at once");
    for p in PROGRAMS.iter().take(PROGRAMS.len() - 3) {
        let s = compile(p, true).expect("compiles");
        let mut count = (0, 0);
        compile_all(&s.top, &mut count);
        assert!(count.0 > 0 || p.starts_with("var nf"), "no lazy function in {}", p);
    }
}

#[test]
fn hostile_sources() {
    // many tiny functions: all stubs, a few called
    // (90 000: at 100 000 eager measures 57.8 MB of the 64 MB default heap and lazy 66.0 MB:
    // its records, about 80 bytes per uncompiled function, are charged; bytecode is not)
    let mut src: String = (0..90_000).map(|i| format!("function f{}(a){{return a+{};}}", i, i)).collect();
    src.push_str("f0(1) + f89999(1)");
    assert_eq!(same(&src), "90001 || undefined");
    // nesting the parser refuses: the same error at load either way
    let deep = format!("{}1{}", "function a(){ return ".repeat(100_000), "}".repeat(100_000));
    let mut rt = Runtime::new(Default::default());
    let e = rt.eval(&deep, "deep.js").expect_err("too deep");
    assert_eq!(e.kind, crate::ErrorKind::Syntax);
    // a deep chain of arrow functions, each called: compiled on the helper thread
    let arrows = format!("var f = {}0{}; var g = f; while (typeof g === 'function') g = g(); g", "() => ".repeat(300), "");
    assert_eq!(same(&arrows), "0 || undefined");
    // an expression nested past the compiler's limit inside a function: still an error at load
    let chain = format!("function big(a) {{ return {}a; }}", "a + ".repeat(25_000));
    let r = Runtime::compile(&chain, "chain.js").map(|_| ()).expect_err("too deeply nested");
    assert!(r.message.contains("too deeply nested"), "{}", r.message);
}

/// What an uncompiled function keeps is charged to the heap while a closure of it lives.
#[test]
fn uncompiled_functions_are_charged_to_the_heap() {
    let src: String = (0..2000).map(|i| format!("var v{} = function (a) {{ return a + {}; }};", i, i)).collect();
    let heap = |lazy: bool| {
        let mut rt = Runtime::new(Default::default());
        rt.run(&Script(compile(&src, lazy).expect("compiles"))).expect("runs");
        rt.measure_heap()
    };
    let (eager, lazy) = (heap(false), heap(true));
    assert!(lazy > eager + 2000 * 24, "eager {} lazy {}", eager, lazy);
}

#[test]
fn static_block_closure_sees_its_block_binding() {
    assert_eq!(same(PROGRAMS.iter().find(|p| p.contains("secret")).expect("program")), "42 || undefined");
}

/// A refused construct deep inside nested functions: one check walk for the whole subtree,
/// not one per nesting level.
#[test]
fn nested_refused_functions_are_checked_in_one_walk() {
    std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(|| {
            let visits = |n: usize| {
                let src = format!("{}return {{ __proto__: 1, __proto__: 2 }};{}", "function f() { var p = 1; ".repeat(n), " }".repeat(n));
                crate::lazy_check::VISITS.with(|v| v.set(0));
                let e = compile(&src, true).err().expect("refused at load");
                assert!(e.starts_with("SyntaxError"), "{}", e);
                crate::lazy_check::VISITS.with(|v| v.get())
            };
            let (a, b) = (visits(150), visits(300));
            assert!(b < a * 3, "visits grow faster than the size: {} then {}", a, b);
        })
        .expect("thread")
        .join()
        .expect("test ran");
}

/// Many closures of one uncompiled function: what it keeps is charged once, not per closure.
#[test]
fn kept_bytes_are_charged_once_per_stub() {
    let inner: String = (0..200).map(|i| format!("function g{}(a) {{ var x = a + {}; return x * 2 + a - 1 + {}; }}", i, i, i)).collect();
    let src = format!("function mk() {{ return function big() {{ {} return 1; }}; }} var a = []; for (var i = 0; i < 20000; i++) a.push(mk()); a.length", inner);
    let heap = |lazy: bool| {
        let mut rt = Runtime::new(Default::default());
        let v = rt.run(&Script(compile(&src, lazy).expect("compiles"))).expect("stays under the heap limit");
        assert!(matches!(v, Value::Number(n) if n == 20000.0));
        rt.measure_heap()
    };
    let (eager, lazy) = (heap(false), heap(true));
    assert!(lazy < eager + (1 << 20), "eager {} lazy {}", eager, lazy);
}

/// Prints the heap of N tiny functions eager and lazy (diagnostic).
#[test]
#[ignore]
fn tiny_functions_heap() {
    let src: String = (0..100_000).map(|i| format!("function f{}(a){{return a+{};}}", i, i)).collect();
    for lazy in [false, true] {
        let mut rt = Runtime::new(crate::Limits { max_heap_bytes: 1 << 30, max_call_depth: 400, step_budget: u64::MAX / 4 });
        rt.run(&Script(compile(&src, lazy).expect("compiles"))).expect("runs");
        println!("lazy {} heap {}", lazy, rt.measure_heap());
    }
}

/// A first-call compile on the calling thread at the recorded depth limit, with only a little
/// more real stack than the 256 KB the engine asks for (this is a debug build in tests).
#[test]
fn calling_thread_compile_at_the_depth_limit_fits_its_stack() {
    let src = |k: usize| format!("var f = function () {{ return {}1{}; }}; f()", "(".repeat(k), ")".repeat(k));
    let mut k = 80;
    let script = loop {
        let s = compile(&src(k), true).expect("compiles");
        let d = crate::compile_lazy::stub_depth(&s.top.children[0]).expect("a stub");
        if d <= crate::lazy::INLINE_DEPTH {
            assert!(d + 2 >= crate::lazy::INLINE_DEPTH, "depth {} not at the limit", d);
            break s;
        }
        k -= 1;
    };
    let budget = crate::lazy::INLINE_STACK + (32 << 10);
    let v = std::thread::Builder::new()
        .stack_size(budget + (16 << 10))
        .spawn(move || {
            let mut rt = Runtime::new(Default::default());
            rt.set_native_stack_budget(budget);
            let v = rt.run(&Script(script)).expect("runs");
            assert_eq!(INLINE.with(|n| n.get()), 1, "compiled on the calling thread");
            rt.to_string_lossy(v)
        })
        .expect("thread")
        .join()
        .expect("no stack overflow");
    assert_eq!(v, "1");
}

thread_local! {
    /// First-call compiles done on the calling thread (`compile_lazy_code`).
    pub static INLINE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
