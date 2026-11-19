//! JS-SPEED-4: the compiler's name resolution, capture analysis and pipeline give the same
//! results in scopes of every size. Each program is run twice: once as written and once with
//! dozens of extra bindings in every scope (`VPAD` = `var`s, `LPAD` = `let`s, `CPAD` =
//! captured `var`s), which moves name lookups onto the hashed path; the results must match
//! and equal the expected value.

use invisium_js::{Runtime, Value};

fn pad(kind: &str, prefix: &str, n: usize) -> String {
    (0..n).map(|i| format!("{} {}{} = {};", kind, prefix, i, i)).collect()
}

fn run(src: &str) -> String {
    let mut rt = Runtime::new(Default::default());
    let wrapped = format!("JSON.stringify((function(){{ {} }})())", src);
    match rt.eval(&wrapped, "t.js") {
        Ok(v) => rt.to_string_lossy(v),
        Err(e) => format!("error: {}", e.message),
    }
}

fn check(src: &str, want: &str) {
    let small = run(&src.replace("VPAD", "").replace("LPAD", "").replace("CPAD", ""));
    let big = run(
        &src.replace("VPAD", &pad("var", "pv", 40))
            .replace("LPAD", &pad("let", "pl", 40))
            .replace("CPAD", &format!("{} (() => pc0 + pc39);", pad("var", "pc", 40))),
    );
    assert_eq!(small, want, "without padding: {}", src);
    assert_eq!(big, want, "with padding: {}", src);
}

#[test]
fn shadowing_and_block_scopes() {
    check("VPAD var x = 1; const r = []; { LPAD let x = 2; { LPAD const x = 3; r.push(x); } r.push(x); } r.push(x); return r;", "[3,2,1]");
    check("CPAD var x = 1; const r = []; { LPAD let x = 2; r.push(() => x); } r.push(() => x); return r.map(f => f());", "[2,1]");
}

#[test]
fn temporal_dead_zone() {
    check("VPAD const r = []; { LPAD try { x; } catch (e) { r.push(e instanceof ReferenceError); } let x = 1; r.push(x); } return r;", "[true,1]");
    check("CPAD const r = []; { LPAD const f = () => y; try { f(); } catch (e) { r.push(e.name); } const y = 5; r.push(f()); } return r;", "[\"ReferenceError\",5]");
    check("VPAD const r = []; for (let i = 0; i < 3; i++) { LPAD r.push(() => i); } return r.map(f => f());", "[0,1,2]");
}

#[test]
fn var_hoisting_and_functions() {
    check("function g() { const r = [typeof h, v]; VPAD var v = 5; function h() {} r.push(v); return r; } return g();", "[\"function\",null,5]");
    check("function k() { VPAD { LPAD function bf() { return 7; } } return bf(); } return k();", "7");
    check("function k() { 'use strict'; VPAD { function bf() { return 7; } } return typeof bf; } return k();", "\"undefined\"");
    check("function k() { VPAD var r = typeof bf; { let bf = 1; { function bf() {} } } return [r, typeof bf]; } return k();", "[\"undefined\",\"undefined\"]");
}

#[test]
fn eval_and_with_are_dynamic() {
    check("function e() { VPAD var a = 1; eval('var a2 = a + 1'); return a2; } return e();", "2");
    check("function e() { CPAD var a = 1; return eval('a + 10'); } return e();", "11");
    check("function e() { VPAD var a = 1; { LPAD let a = 3; return eval('a'); } } return e();", "3");
    check("function w() { VPAD var x = 1; with ({ x: 2 }) { return x; } } return w();", "2");
    check("function w() { VPAD var x = 1, o = {}; with (o) { x = 4; } return [x, o.x]; } return w();", "[4,null]");
}

#[test]
fn parameters_and_arguments() {
    check("function d(a = 2, b = a + 1) { VPAD return [a, b]; } return d();", "[2,3]");
    // (the spec gives [9,1]: with parameter expressions a body `var` named like a parameter
    // is a separate binding; the engine shares it, before and after this work)
    check("function d(a, b = () => a) { VPAD var a = 9; return [a, b()]; } return d(1);", "[9,9]");
    let params: Vec<String> = (0..20).map(|i| format!("a{}", i)).collect();
    let src = format!("function m({}) {{ VPAD arguments[15] = 99; return a15; }} return m(...Array.from({{length: 20}}, (_, i) => i));", params.join(","));
    check(&src, "99");
    let src = format!("function m({}) {{ 'use strict'; VPAD arguments[15] = 99; return a15; }} return m(...Array.from({{length: 20}}, (_, i) => i));", params.join(","));
    check(&src, "15");
}

#[test]
fn classes_catch_and_closures() {
    check("class C { static m() { VPAD return C.name; } } return C.m();", "\"C\"");
    let privs: String = (0..20).map(|i| format!("#p{} = {};", i, i)).collect();
    let src = format!("class P {{ {} sum() {{ VPAD return this.#p0 + this.#p19; }} }} return new P().sum();", privs);
    check(&src, "19");
    check("VPAD try { throw 1; } catch (e) { LPAD let y = e + 1; return y; }", "2");
    check("VPAD try { throw { a: 1, b: [2] }; } catch ({ a, b: [c] }) { LPAD return a + c; }", "3");
    check("CPAD let n = 0; const inc = () => ++n; inc(); inc(); return [n];", "[2]");
    check("const C = class Named { static who() { VPAD return Named.name; } }; return C.who();", "\"Named\"");
}

#[test]
fn const_assignment_and_globals() {
    check("VPAD const c = 1; try { c = 2; } catch (e) { return e instanceof TypeError; }", "true");
    check("VPAD globalThis.gz = 4; return gz + (typeof undeclared_name);", "\"4undefined\"");
}

/// Code generation for one scope with many bindings grows linearly (it was quadratic: every
/// name lookup scanned the scope's bindings).
#[test]
fn big_flat_scope_compiles_in_linear_time() {
    fn src(n: usize) -> String {
        let mut s = String::from("(function(){");
        for i in 0..n {
            s.push_str(&format!("var v{i} = v{j}; function f{i}() {{ return v{i} + f{j}; }}", j = i / 2));
        }
        s.push_str("})();");
        s
    }
    let time = |n: usize| {
        let s = src(n);
        (0..3)
            .map(|_| {
                let t = std::time::Instant::now();
                Runtime::compile(&s, "flat.js").expect("compiles");
                t.elapsed().as_secs_f64()
            })
            .fold(f64::MAX, f64::min)
    };
    let small = time(2_000);
    let big = time(32_000);
    // 16x the bindings: linear is ~16x the time, quadratic ~256x
    assert!(big < small * 60.0, "2k bindings {:.3}s, 32k bindings {:.3}s", small, big);
}

#[test]
fn padded_programs_return_values() {
    let mut rt = Runtime::new(Default::default());
    let v = rt.eval(&format!("(function(){{ {} return pv39 + pv0; }})()", pad("var", "pv", 40)), "p.js").expect("runs");
    assert!(matches!(v, Value::Number(n) if n == 39.0));
}

fn eval_str(src: &str) -> String {
    let mut rt = Runtime::new(Default::default());
    let v = rt.eval(src, "u.js").unwrap_or_else(|e| panic!("{}: {}", src, e.message));
    rt.to_string_lossy(v)
}

/// The scanner reads the UTF-8 text in place (no `char` copy): non-ASCII text in every token
/// kind, comments and line terminators behaves as before; columns still count characters.
#[test]
fn non_ascii_source_text() {
    assert_eq!(eval_str("var ünïcödé = 'åäö€😀'; ünïcödé.length + ':' + ünïcödé"), "6:åäö€😀");
    assert_eq!(eval_str("// ü ✓ 😀\n/* ö\u{2028} 😀 */ var x = `ö${1+1}😀`; x"), "ö2😀");
    assert_eq!(eval_str("String.raw`ö\\n😀`"), "ö\\n😀");
    assert_eq!(eval_str("/ö+😀/u.test('xööö😀') + '' + /[é]/.test('é')"), "truetrue");
    assert_eq!(eval_str("'\\u00e9\\u{1F600}\\x41' === 'é😀A'"), "true");
    assert_eq!(eval_str("var a = 1;\u{2028}var b = 2;\u{2029}a + b"), "3");
    // Function.prototype.toString gives the exact text, non-ASCII included
    let f = "function ü(a, ö = 'é') { return '€😀' + a; }";
    assert_eq!(eval_str(&format!("({}).toString()", f)), f);
    assert_eq!(eval_str("class Ä { m() { return 'ö'; } }; Ä.toString()"), "class Ä { m() { return 'ö'; } }");
    assert_eq!(eval_str("(() => '😀').toString()"), "() => '😀'");
}

#[test]
fn non_ascii_error_positions_count_characters() {
    let cases = [
        ("var s = 'åäö😀'; var t = ;", 1),
        ("var a = 'é';\nvar ü = 'ö😀ö' + ;", 2),
        ("var a = 1;\u{2028}var é = ;", 2),
        ("'😀😀😀'; @", 1),
    ];
    for (src, line) in cases {
        let e = Runtime::compile(src, "e.js").err().expect("syntax error");
        let line_text = src.split(['\n', '\u{2028}']).nth(line - 1).expect("line");
        let bad = line_text.rfind([';', '@']).expect("bad token");
        let col = line_text[..bad].chars().count() as u32 + 1;
        assert_eq!((e.line, e.column), (line as u32, col), "{:?}: {}", src, e.message);
    }
    // runtime errors carry the same positions
    let mut rt = Runtime::new(Default::default());
    let e = rt.eval("var ö = '😀😀';\n  ö.x.y", "r.js").err().expect("throws");
    assert_eq!(e.line, 2);
}

/// Compiles keep working across many sources on one thread (the helper thread is reused),
/// and a deeply nested source still ends in a clean SyntaxError.
#[test]
fn many_compiles_and_deep_nesting() {
    let mut rt = Runtime::new(Default::default());
    for i in 0..300 {
        let v = rt.eval(&format!("(function(x){{ return x * {i}; }})(2)"), "m.js").expect("runs");
        assert!(matches!(v, Value::Number(n) if n == 2.0 * i as f64));
    }
    let deep = format!("{}1{}", "(".repeat(100_000), ")".repeat(100_000));
    let e = rt.eval(&deep, "deep.js").err().expect("too deep");
    assert_eq!(e.name, "SyntaxError");
    let chain = format!("var z = 0{};", " + 1".repeat(200_000));
    let r = rt.eval(&chain, "chain.js");
    assert!(r.is_ok() || r.as_ref().err().is_some_and(|e| e.name == "SyntaxError"));
    assert!(matches!(rt.eval("1 + 1", "after.js"), Ok(Value::Number(n)) if n == 2.0));
}
