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
    // (100 000 at the default 64 MB heap: eager ends just under the limit and lazy, charged its
    // records, just over it)
    let mut src: String = (0..40_000).map(|i| format!("function f{}(a){{return a+{};}}", i, i)).collect();
    src.push_str("f0(1) + f39999(1)");
    assert_eq!(same(&src), "40001 || undefined");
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
    assert!(lazy >= eager + 2000 * 64, "eager {} lazy {}", eager, lazy);
}
