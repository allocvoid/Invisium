//! JSFIX item 1: contextual keywords (`of`, `async`, `get`, `set`, `static`, `from`, `as`,
//! `target`, `meta`, `accessor`, `using`, `let`, `yield`, `await`) as binding identifiers, in
//! every binding position, and the forms the standard forbids.
//! Each case is (source, expected): the program's value as a string, or "SyntaxError".

use invisium_js::{Limits, Runtime};

fn run(src: &str) -> String {
    let mut rt = Runtime::new(Limits::default());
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
    }
    assert_eq!(failed, 0, "{} of {} cases failed in {}", failed, cases.len(), name);
}

const SE: &str = "SyntaxError";

#[test]
fn declarations_with_contextual_names() {
    check(
        "decl",
        &[
            ("let of = 1; of", "1"),
            (";let of=(0,function(f){return f})(()=>7);of()", "7"),
            ("let of = 1, async = 2, get = 3; of + async + get", "6"),
            ("let a = 1, of = 2; a + of", "3"),
            ("const of = 5; of", "5"),
            ("const a = 1, of = 5; a + of", "6"),
            ("var of = 1, async = 2, get = 3, set = 4, from = 5, as = 6, target = 7, meta = 8, accessor = 9, using = 10; [of, async, get, set, from, as, target, meta, accessor, using].join()", "1,2,3,4,5,6,7,8,9,10"),
            ("let async = 1; let get = 2; let set = 3; let from = 4; let as = 5; let target = 6; let meta = 7; let accessor = 8; let using = 9; [async, get, set, from, as, target, meta, accessor, using].join()", "1,2,3,4,5,6,7,8,9"),
            ("let static; static", "undefined"),
            ("var static = 3; static", "3"),
            ("var let = 4; let", "4"),
            ("var yield = 5; yield + 1", "6"),
            ("let yield = 5; yield + 1", "6"),
            ("var await = 6; await + 1", "7"),
            ("let await = 6; await", "6"),
            // a newline after `let` does not end the declaration
            ("let\nof = 1; of", "1"),
            ("let\n[a] = [4]; a", "4"),
            ("let\n{a} = {a: 5}; a", "5"),
            ("let\nx = 2; x", "2"),
            // destructuring
            ("let [of, async] = [1, 2]; of + async", "3"),
            ("let {of, async} = {of: 1, async: 2}; of + async", "3"),
            ("let {a: of, b: async = 9} = {a: 1}; of + async", "10"),
            ("let {...of} = {a: 1}; of.a", "1"),
            ("var [...async] = [1, 2]; async.length", "2"),
            ("const {get, set, from} = {get: 1, set: 2, from: 3}; get + set + from", "6"),
        ],
    );
}

#[test]
fn let_as_an_identifier_in_sloppy_code() {
    check(
        "let-ident",
        &[
            ("var let = 1; let = 2; let", "2"),
            ("var let = 1; let;", "1"),
            ("var let = 1; let + 1", "2"),
            ("var let = {x: 3}; let.x", "3"),
            ("var let = function() { return 8 }; let()", "8"),
            ("var let = 1; let\n= 3; let", "3"),
            ("var let = 1; let: for (;;) { break let; } let", "1"),
            ("var let = 1; (let)", "1"),
            ("var let = 1; var r = []; for (let in {a: 1}) r.push(let); r.join()", "a"),
            ("var let = 1; if (1) let\n; let", "1"),
            // `let` before something that cannot start a binding
            ("var let = 1; var x = let ? 5 : 6; x", "5"),
            ("var let = [1]; let[0]", SE),
            ("let [a] = [1]; a", "1"),
            // strict mode: `let` is reserved
            ("'use strict'; var let = 1", SE),
            ("'use strict'; let = 1", SE),
            ("'use strict'; let\n+ 1", SE),
            ("(function() { 'use strict'; var let; })", SE),
            ("class A { m() { var let; } }", SE),
            // lexical declarations cannot bind `let`
            ("let let = 1", SE),
            ("const let = 1", SE),
            ("let [let] = [1]", SE),
            ("let {let} = {}", SE),
            ("for (let let of []) ;", SE),
            ("for (const let of []) ;", SE),
        ],
    );
}

#[test]
fn for_heads() {
    check(
        "for",
        &[
            ("var r = 0; for (let of = 0; of < 3; of++) r += of; r", "3"),
            ("var r = []; for (let of of [1, 2]) r.push(of); r.join()", "1,2"),
            ("var r = []; for (const async of [1, 2]) r.push(async); r.join()", "1,2"),
            ("var r = []; for (const of of [1, 2]) r.push(of); r.join()", "1,2"),
            ("var r = []; for (var of of [3]) r.push(of); r.join()", "3"),
            ("var r = []; for (var of in {a: 1, b: 2}) r.push(of); r.join()", "a,b"),
            ("var r = []; for (let of in {a: 1}) r.push(of); r.join()", "a"),
            ("var of, r = []; for (of of [1, 2]) r.push(of); r.join()", "1,2"),
            ("var of, r = []; for (of in {k: 1}) r.push(of); r.join()", "k"),
            ("var r = 0; for (let async = 1; async < 3; async++) r += async; r", "3"),
            ("var r = []; for (let [of, async] of [[1, 2]]) r.push(of + async); r.join()", "3"),
            ("var async, r = []; for ((async) of [4]) r.push(async); r.join()", "4"),
            ("var r = 0; for (async of => 1;;) { r = 1; break; } r", "1"),
            ("var r = 0; for (var async; r < 2; r++); r", "2"),
            ("var r = []; for (let get of [1]) r.push(get); for (let set of [2]) r.push(set); r.join()", "1,2"),
            // the forms the standard forbids
            ("for (let of xs) ;", SE),
            ("var xs = [], async; for (async of xs) ;", SE),
            ("var xs = []; for (let.x of xs) ;", SE),
            ("var xs = []; for (let of of xs, ys) ;", SE),
            ("for (let of;;) break;", "undefined"),
        ],
    );
}

#[test]
fn parameters_names_labels_and_catch() {
    check(
        "params",
        &[
            ("function f(of, async, get, set) { return of + async + get + set } f(1, 2, 3, 4)", "10"),
            ("function f(of = 1, async = of + 1) { return of + async } f()", "3"),
            ("function f({of, async}, [get, set]) { return of + async + get + set } f({of: 1, async: 2}, [3, 4])", "10"),
            ("function f(...of) { return of.length } f(1, 2)", "2"),
            ("(function(static) { return static })(3)", "3"),
            ("(of => of + 1)(1)", "2"),
            ("((of, async) => of + async)(1, 2)", "3"),
            ("var f = async => async + 1; f(1)", "2"),
            ("var f = async (x) => x + 1; typeof f", "function"),
            ("var f = async of => of; typeof f", "function"),
            ("var f = async (of, async) => of; typeof f", "function"),
            ("var async = function(x) { return x * 2 }; async(4)", "8"),
            ("var async = function(x) { return x * 2 }; async\n(4)", "8"),
            ("var async = 1; async\n+ 1", "2"),
            ("try { throw 1 } catch (of) { of }", "1"),
            ("try { throw 1 } catch (async) { async }", "1"),
            ("try { throw [1, 2] } catch ([of, get]) { of + get }", "3"),
            ("try { throw {of: 1} } catch ({of}) { of }", "1"),
            ("function of() { return 1 } of()", "1"),
            ("function async() { return 2 } async()", "2"),
            ("function get() { return 3 } get()", "3"),
            ("function* of() { yield 1 } of().next().value", "1"),
            ("async function of() { return 1 } typeof of", "function"),
            ("var f = function of() { return typeof of }; f()", "function"),
            ("class of { static m() { return 1 } } of.m()", "1"),
            ("class async { } typeof async", "function"),
            ("class get { } class set { } class from { } typeof get + typeof set + typeof from", "functionfunctionfunction"),
            ("of: for (;;) { break of; } 1", "1"),
            ("async: for (;;) { break async; } 2", "2"),
            ("get: { break get; } 3", "3"),
            ("yield: { break yield; } 4", "4"),
            ("await: { break await; } 5", "5"),
            ("var r = 0; of: for (var i = 0; i < 3; i++) { for (;;) { r++; continue of; } } r", "3"),
            ("(function() { 'use strict'; static: 1 })", SE),
            ("(function() { 'use strict'; var static })", SE),
            ("(function() { 'use strict'; function static() {} })", SE),
            ("(function() { 'use strict'; yield: 1 })", SE),
            ("(function() { 'use strict'; var yield })", SE),
        ],
    );
}

#[test]
fn expressions_and_object_literals() {
    check(
        "expr",
        &[
            ("var of = 1; of + 1", "2"),
            ("var of = function() { return 5 }; of()", "5"),
            ("var of = [7]; of[0]", "7"),
            ("var of = 2; of ? 3 : 4", "3"),
            ("var of = {x: 1}; of.x", "1"),
            ("var of = 1, async = 2, get = 3, set = 4, from = 5; ({of, async, get, set, from}).from", "5"),
            ("var of = 1, async = 2; var {of: a, async: b} = {of, async}; a + b", "3"),
            ("var o = {of: 1, async: 2, get: 3, set: 4, static: 5, from: 6, as: 7, target: 8, meta: 9}; o.of + o.async + o.get + o.set + o.static + o.from + o.as + o.target + o.meta", "45"),
            ("var o = {get() { return 1 }, set() { return 2 }, async() { return 3 }, of() { return 4 }}; o.get() + o.set() + o.async() + o.of()", "10"),
            ("var o = {get a() { return 1 }, set a(v) {}, async b() { return 2 }, *c() {}}; o.a", "1"),
            ("var async = 1, get = 2; var o = {async, get}; o.async + o.get", "3"),
            ("var o = {async, get} = {async: 1, get: 2}; o.async", "1"),
            ("var of, async; ({of, async} = {of: 1, async: 2}); of + async", "3"),
            ("var of, async; [of, async] = [1, 2]; of + async", "3"),
            ("class C { get; set; static; async; of = 1; static of = 2; static static = 3; } var c = new C(); [c.of, C.of, C.static].join()", "1,2,3"),
            ("class C { get() { return 1 } set() { return 2 } static() { return 3 } async() { return 4 } } var c = new C(); c.get() + c.set() + c.static() + c.async()", "10"),
            ("class C { static get of() { return 1 } static set of(v) {} static async from() { return 2 } } C.of", "1"),
            ("function F() { return new.target === F } new F() instanceof F", "true"),
            ("var target = 1; function F() { return [new.target === F, target] } String(new F())", "true,1"),
            ("function F() { var meta = 2; return typeof new.target + meta } F()", "undefined2"),
            ("var o = {await: 1, yield: 2, let: 3, enum: 4, class: 5}; o.await + o.yield + o.let + o.enum + o.class", "15"),
            ("var o = {await: 1}; o.await", "1"),
            ("var of = 1; var s = `${of}`; s", "1"),
            ("var async = 1; async++; async", "2"),
            ("var yield = 1; function f() { return yield } f()", "1"),
            ("function f() { var await = 2; return await } f()", "2"),
            ("function* g() { yield 1 } function h() { var yield = 3; return yield } h()", "3"),
            ("async function g() { return 1 } function h() { var await = 4; return await } h()", "4"),
            // forbidden
            ("function* g() { var yield }", SE),
            ("function* g() { var o = {yield}; }", SE),
            ("async function g() { var await }", SE),
            ("async function g() { var o = {await}; }", SE),
            ("async function g() { function await() {} }", SE),
            ("async function g() { (await) => 1 }", SE),
            ("var o = {class}", SE),
            ("var o = {if}", SE),
            ("var o = {enum}", SE),
            ("'use strict'; var o = {static}", SE),
            ("'use strict'; var o = {yield}", SE),
            ("var o = {get a() {}, set a() {}}", SE),
            ("var f = async\n(x) => 1", SE),
            ("var f = async x\n=> 1", SE),
        ],
    );
}

#[test]
fn reserved_words_stay_reserved() {
    check(
        "reserved",
        &[
            ("var if = 1", SE),
            ("let class = 1", SE),
            ("let enum = 1", SE),
            ("var null = 1", SE),
            ("let new = 1", SE),
            ("const typeof = 1", SE),
            ("function if() {}", SE),
            ("for (let if of []) ;", SE),
            ("try {} catch (if) {}", SE),
            ("(function(var) {})", SE),
            ("var \\u0069f = 1", SE),
            ("var l\\u0065t = 1; l\\u0065t", "1"),
            ("'use strict'; var l\\u0065t = 1", SE),
            ("var \\u006ff = 1; of", "1"),
            ("var a\\u0073ync = 2; async", "2"),
        ],
    );
}
