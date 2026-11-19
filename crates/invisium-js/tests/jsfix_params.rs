//! JSFIX item 2: a function whose parameter list has expressions (defaults, computed keys)
//! gets a variable environment of its own for the body (FunctionDeclarationInstantiation,
//! steps 27-28): closures and defaults in the parameter list do not see the body's
//! declarations, and a `var` named like a parameter starts with the parameter's value.

use invisium_js::{Limits, Runtime};

fn run(src: &str) -> String {
    let mut rt = Runtime::new(Limits::default());
    let r = rt.eval(src, "case.js").and_then(|v| {
        rt.run_jobs()?;
        Ok(v)
    });
    match r {
        Ok(v) => rt.to_string_lossy(v),
        Err(e) => e.name,
    }
}

fn run_stress(src: &str) -> String {
    let mut rt = Runtime::new(Limits::default());
    rt.set_gc_stress(5);
    match rt.eval(src, "case.js") {
        Ok(v) => rt.to_string_lossy(v),
        Err(e) => e.name,
    }
}

fn check(name: &str, cases: &[(&str, &str)]) {
    let mut failed = 0;
    for (src, want) in cases {
        let got = run(src);
        if got != *want {
            failed += 1;
            eprintln!("FAIL [{}]: {:?}\n   want: {:?}\n    got: {:?}", name, src, want, got);
        }
        let g = run_stress(src);
        if g != *want {
            failed += 1;
            eprintln!("FAIL (gc stress) [{}]: {:?}\n   want: {:?}\n    got: {:?}", name, src, want, g);
        }
    }
    assert_eq!(failed, 0, "{} of {} cases failed in {}", failed, cases.len(), name);
}

#[test]
fn var_named_like_a_parameter_copies_its_value() {
    check(
        "copy",
        &[
            ("function f(a = 1) { var a; return a; } [f(), f(5), f(undefined)].join()", "1,5,1"),
            ("function f(a, b = () => a) { var a = 2; return [a, b()].join() } f(1)", "2,1"),
            ("function f(a, b = () => a) { var a; return [a, b()].join() } f(1)", "1,1"),
            ("function f(a = 1, g = () => ++a) { var a; g(); return [a, g()].join() } f()", "1,3"),
            ("function f(a = 1, g = () => ++a) { var a; a = 10; g(); return [a, g()].join() } f()", "10,3"),
            ("function f(a = 1) { var a; return () => a++ } var c = f(); String([c(), c(), c()])", "1,2,3"),
            ("function f(a = 1, ...r) { var r; return r.length } f(1, 2, 3)", "2"),
            ("function f({a, b = 2}, c = () => a) { var a = 9; return [a, b, c()].join() } f({a: 1})", "9,2,1"),
            ("function f([a], b = () => a) { var a = 7; return [a, b()].join() } f([3])", "7,3"),
            ("function f(a = 1) { var a, a; return a } f(4)", "4"),
            ("function f(a = 1) { for (var a = a + 1; a < 5; a++); return a } f(2)", "5"),
            ("function f(a = 1) { { var a = 8; } return a } f()", "8"),
            ("function f(a = 1, b = () => a) { try { throw 0 } catch (e) { var a = 5 } return [a, b()].join() } f()", "5,1"),
            ("function f(a, b = () => a) { var a = 2; return b() } f(1)", "1"),
            ("function f(a, b = () => a) { var a = 2; a++; return [a, b()].join() } f(1)", "3,1"),
            ("var f = (a, b = () => a) => { var a = 2; return b() + a }; f(1)", "3"),
            ("({m(a, b = () => a) { var a = 2; return b() + a }}).m(1)", "3"),
            ("({get g() { return 1 }, set s(v) { var v; this.q = v }}).g", "1"),
            ("class C { m(a, b = () => a) { var a = 2; return b() + a } static s(a, b = () => a) { var a = 3; return b() + a } } new C().m(1) + C.s(1)", "7"),
            ("class C { constructor(a, b = () => a) { var a = 2; this.r = b() + a } } new C(1).r", "3"),
            ("class A {} class B extends A { constructor(a, b = () => a) { super(); var a = 2; this.r = b() + a } } new B(1).r", "3"),
            ("class A {} class B extends A { constructor(a = 5, b = () => this) { super(); var a; this.r = a + (b() === this) } } new B().r", "6"),
            ("function* g(a, b = () => a) { var a = 2; yield b(); yield a } [...g(1)].join()", "1,2"),
            ("function* g(a = 3) { var a; yield a } [...g()].join()", "3"),
            ("var o = {*g(a, b = () => a) { var a = 2; yield b(); yield a }}; [...o.g(1)].join()", "1,2"),
        ],
    );
}

#[test]
fn async_functions() {
    let mut rt = Runtime::new(Limits::default());
    rt.eval(
        "var out = []; async function f(a, b = () => a) { var a = 2; return b() + a } f(1).then(v => out.push(v));
         var g = async (a, b = () => a) => { var a = 2; return b() + a }; g(1).then(v => out.push(v));
         async function* ag(a, b = () => a) { var a = 2; yield b(); yield a }
         (async () => { for await (var v of ag(1)) out.push(v) })();",
        "t.js",
    )
    .expect("run");
    rt.run_jobs().expect("jobs");
    let v = rt.eval("out.join()", "r.js").expect("read");
    assert_eq!(rt.to_string_lossy(v), "3,3,1,2");
}

#[test]
fn early_errors_stay() {
    check(
        "errors",
        &[
            ("function f(a, b = () => a) { 'use strict'; return 1 } 1", "SyntaxError"),
            ("function f(a = 1) { 'use strict'; } 1", "SyntaxError"),
            ("function f(a = 1) { let a; } 1", "SyntaxError"),
            ("function f(a) { let a; } 1", "SyntaxError"),
        ],
    );
}

#[test]
fn parameter_expressions_do_not_see_the_body() {
    check(
        "isolation",
        &[
            ("var x = 'outer'; function f(a = x) { var x = 'inner'; return a + x } f()", "outerinner"),
            ("var x = 1; function f(a = typeof x) { var x = 's'; return a } f()", "number"),
            ("var y = 'o'; function f(a = () => y) { let y = 'i'; return a() + y } f()", "oi"),
            ("var y = 'o'; function f(a = () => y) { const y = 'i'; return a() + y } f()", "oi"),
            ("var g = 'outer'; function f(a = () => g) { function g() {} return typeof a() + typeof g } f()", "stringfunction"),
            ("var C = 'outer'; function f(a = () => C) { class C {} return typeof a() + typeof C } f()", "stringfunction"),
            ("var x = 'o'; function f(a = x, b = () => x) { var x = 'i'; return [a, b(), x].join() } f()", "o,o,i"),
            ("var x = 'o'; var f = (a = x) => { var x = 'i'; return a + x }; f()", "oi"),
            ("var x = 'o'; function f({[x]: v = x}) { var x = 'i'; return v + x } f({o: undefined})", "oi"),
            ("var x = 'o'; function f({[x]: v}) { var x = 'i'; return v + x } f({o: 'v'})", "vi"),
            ("function f(a = 1) { function a() {} return typeof a } f()", "function"),
            ("function f(a = 1, g = () => typeof a) { function a() {} return [typeof a, g()].join() } f()", "function,number"),
            ("var b = 'outer'; function f(a = () => b) { { function b() {} } return [typeof b, a()].join() } f()", "function,outer"),
            ("function f(a = 1) { { function a() {} } return typeof a } f()", "number"),
            ("var v = 'o'; function f(a = () => v) { var v = 'i'; return (function() { return a() + v })() } f()", "oi"),
            ("var v = 'o'; function f(a = () => v) { var v = 'i'; return (() => a() + v)() } f()", "oi"),
            ("function f(a = b, b = 1) { var b; return a } f()", "ReferenceError"),
            ("function f(a = 1) { var b = a + 1; return b } f()", "2"),
            ("function f(a = 1) { let b = a + 1; return b } f()", "2"),
            ("function f(a = 1) { return typeof b; var b = 2 } f()", "undefined"),
            ("function f(a = 1) { const b = 2; return () => a + b } f()()", "3"),
            ("function f(a = 1) { b = 5; var b; return b } f()", "5"),
            ("function f(a = 1) { return g(); function g() { return a } } f()", "1"),
            ("function f(a = 1) { var a = a + 1; return a } f()", "2"),
            ("function f(a = 1) { function g() { a = 9 } g(); return a } f()", "9"),
        ],
    );
}

#[test]
fn arguments_object() {
    check(
        "arguments",
        &[
            ("function f(a = 1) { var arguments; return typeof arguments + arguments.length } f(7, 8)", "object2"),
            ("function f(a = 1) { var arguments = 5; return arguments } f()", "5"),
            ("function f(a = arguments.length) { var arguments; return [a, arguments.length].join() } f(undefined, 2, 3)", "3,3"),
            ("function f(a = () => arguments.length) { var arguments = 'x'; return a() + arguments } f(undefined, 2)", "2x"),
            ("function f(a = 1) { function arguments() {} return typeof arguments } f()", "function"),
            ("function f(a = () => typeof arguments) { function arguments() {} return a() + typeof arguments } f()", "objectfunction"),
            ("function f(a = 1) { let arguments = 3; return arguments } f()", "3"),
            ("function f(a = () => arguments[1]) { var arguments = 0; return a() } f(undefined, 'second')", "second"),
            // without parameter expressions (one environment)
            ("function f() { var arguments; return typeof arguments } f()", "object"),
            ("function f() { var arguments = 1; return arguments } f()", "1"),
            ("function f() { function arguments() {} return typeof arguments } f()", "function"),
            ("function f(arguments) { var arguments; return arguments } f(4)", "4"),
            ("function f(arguments, b = 1) { var arguments; return arguments } f(4)", "4"),
            ("function f(a, b) { var a; arguments[0] = 9; return a } f(1)", "9"),
            ("function f(a, b = 2) { var a; arguments[0] = 9; return a } f(1)", "1"),
            ("function f(a, b = 2) { var a = 5; return arguments[0] } f(1)", "1"),
        ],
    );
}

#[test]
fn self_name_and_eval() {
    check(
        "self",
        &[
            ("var r = function g(a = g) { var g; return [typeof a, typeof g].join() }; r()", "function,undefined"),
            ("var r = function g(a = () => g) { return typeof a() }; r()", "function"),
            ("var r = function g(g = 1) { return g }; r()", "1"),
            ("var r = function g(a = 1) { var g = 2; return g }; r()", "2"),
            ("function f(a, b = () => a) { var a = 2; return [a, b(), eval('a')].join() } f(1)", "2,1,2"),
            ("function f(a, b = () => a) { var a = 2; eval('var z = 5'); return [a, b(), z].join() } f(1)", "2,1,5"),
            ("function f(a, b = () => a) { var a = 2; eval('a = 3'); return [a, b()].join() } f(1)", "3,1"),
            ("function f(a = eval('1'), b = () => a) { var a; return b() } f()", "1"),
            ("'use strict'; function f(a, b = () => a) { var a = 2; return [a, b(), eval('var q = 1; q')].join() } f(1)", "2,1,1"),
        ],
    );
}
