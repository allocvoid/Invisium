//! `WebAssembly` in pages: the second review's list (exceptions through two instances,
//! funcref and i64 conversions, grow inside an import, wrapper identity, MIME parameters,
//! multi-value, nested calls under collector stress).

use super::tests::T;
use super::tests_wasm::{body, export, func_type, i32c, import, js, leb, module, page, sec, FUNCREF, I32, I64};

fn ok(t: &T) {
    assert_eq!(t.errors(), Vec::<&String>::new(), "{:?}", t.log);
}

/// Imports `env.f: [] -> []`; exports "go", which calls it.
fn caller() -> Vec<u8> {
    module(vec![
        sec(1, vec![func_type(&[], &[])]),
        sec(2, vec![import("env", "f", &[0, 0])]),
        sec(3, vec![leb(0)]),
        sec(7, vec![export("go", 0, 1)]),
        sec(10, vec![body(&[], &[0x10, 0])]),
    ])
}

#[test]
fn an_exception_crosses_two_instances_unchanged() {
    let mut t = page(&format!(
        "var m = new WebAssembly.Module({});
        var thrown = {{ mine: true }};
        var inner = new WebAssembly.Instance(m, {{ env: {{ f: function () {{ throw thrown; }} }} }}).exports;
        var outer = new WebAssembly.Instance(m, {{ env: {{ f: function () {{ inner.go(); }} }} }}).exports;
        var direct = new WebAssembly.Instance(m, {{ env: {{ f: inner.go }} }}).exports;
        try {{ outer.go(); }} catch (x) {{ console.log('through script ' + (x === thrown)); }}
        try {{ direct.go(); }} catch (x) {{ console.log('wasm to wasm ' + (x === thrown)); }}",
        js(&caller())
    ));
    t.step(1.0);
    ok(&t);
    assert_eq!(t.logs(), vec!["through script true", "wasm to wasm true"]);
}

#[test]
fn funcref_and_i64_conversions_are_checked() {
    let m = module(vec![
        sec(1, vec![func_type(&[FUNCREF], &[]), func_type(&[I64], &[I64])]),
        sec(3, vec![leb(0), leb(1)]),
        sec(7, vec![export("take", 0, 0), export("id64", 0, 1)]),
        sec(10, vec![body(&[], &[]), body(&[], &[0x20, 0])]),
    ]);
    let mut t = page(&format!(
        "var e = new WebAssembly.Instance(new WebAssembly.Module({})).exports;
        function name(f) {{ try {{ f(); return 'ok'; }} catch (x) {{ return x.name; }} }}
        console.log([name(function () {{ e.take(function () {{}}); }}), name(function () {{ e.take(5); }}), name(function () {{ e.take(null); }}),
            name(function () {{ e.take(e.take); }}), name(function () {{ new WebAssembly.Global({{ value: 'anyfunc' }}, 5); }}),
            name(function () {{ new WebAssembly.Global({{ value: 'anyfunc' }}, Math.max); }})].join(' '));
        console.log([name(function () {{ e.id64(5); }}), name(function () {{ e.id64({{ valueOf: function () {{ return 5; }} }}); }}),
            name(function () {{ e.id64(Symbol()); }}), String(e.id64({{ valueOf: function () {{ return 6n; }} }})), String(e.id64('-7')),
            name(function () {{ new WebAssembly.Global({{ value: 'i64' }}, 1); }})].join(' '));",
        js(&m)
    ));
    t.step(1.0);
    ok(&t);
    assert_eq!(
        t.logs(),
        vec!["TypeError TypeError ok ok TypeError TypeError", "TypeError TypeError TypeError 6 -7 TypeError"]
    );
}

#[test]
fn grow_inside_an_import_and_one_wrapper_per_memory() {
    // imports env.mem and env.f; exports the memory again, and "go": calls f, then loads 0
    let m = module(vec![
        sec(1, vec![func_type(&[], &[]), func_type(&[], &[I32])]),
        sec(2, vec![import("env", "mem", &[2, 0, 1]), import("env", "f", &[0, 0])]),
        sec(3, vec![leb(1)]),
        sec(7, vec![export("mem", 2, 0), export("go", 0, 1)]),
        sec(10, vec![body(&[], &[0x10, 0, 0x41, 0, 0x28, 2, 0])]),
    ]);
    let own = module(vec![sec(5, vec![vec![0, 1]]), sec(7, vec![export("a", 2, 0), export("b", 2, 0)])]);
    let mut t = page(&format!(
        "var mem = new WebAssembly.Memory({{ initial: 1 }}), before = mem.buffer, view = new Uint8Array(before);
        var mod = new WebAssembly.Module({});
        var e = new WebAssembly.Instance(mod, {{ env: {{ mem: mem, f: function () {{
            mem.grow(1);
            new Uint8Array(mem.buffer)[0] = 42;
        }} }} }}).exports;
        console.log('go ' + e.go() + ' ' + view.length + ' ' + before.byteLength + ' ' + (mem.buffer !== before) + ' ' + mem.buffer.byteLength);
        var e2 = new WebAssembly.Instance(mod, {{ env: {{ mem: e.mem, f: function () {{}} }} }}).exports;
        var o = new WebAssembly.Instance(new WebAssembly.Module({})).exports;
        console.log('same ' + (e.mem === mem) + ' ' + (e2.mem === mem) + ' ' + (o.a === o.b) + ' ' + (o.a instanceof WebAssembly.Memory));",
        js(&m),
        js(&own)
    ));
    t.step(1.0);
    ok(&t);
    assert_eq!(t.logs(), vec!["go 42 0 0 true 131072", "same true true true true"]);
}

#[test]
fn streaming_ignores_mime_parameters() {
    let add = module(vec![
        sec(1, vec![func_type(&[], &[I32])]),
        sec(3, vec![leb(0)]),
        sec(7, vec![export("seven", 0, 0)]),
        sec(10, vec![body(&[], &i32c(7))]),
    ]);
    let mut t = page(&format!(
        "var bytes = {};
        ['application/wasm; charset=binary', 'Application/WASM ; x=y', 'application/wasm;', 'application/wasmx', 'text/plain; application/wasm'].forEach(function (ty, i) {{
            var u = URL.createObjectURL(new Blob([bytes], {{ type: ty }}));
            WebAssembly.instantiateStreaming(fetch(u)).then(function (r) {{ console.log(i + ' ' + r.instance.exports.seven()); }}, function (x) {{ console.log(i + ' ' + x.name); }});
        }});",
        js(&add)
    ));
    for now in [5.0, 10.0, 20.0, 30.0] {
        t.step(now);
    }
    ok(&t);
    let mut logs = t.logs();
    logs.sort();
    assert_eq!(logs, vec!["0 7", "1 7", "2 7", "3 TypeError", "4 TypeError"]);
}

#[test]
fn multi_value_results_both_ways() {
    // f: [] -> [i32 i32] imported; "sum" adds f's two results; "pair" returns (1, 2)
    let m = module(vec![
        sec(1, vec![func_type(&[], &[I32, I32]), func_type(&[], &[I32])]),
        sec(2, vec![import("env", "f", &[0, 0])]),
        sec(3, vec![leb(1), leb(0)]),
        sec(7, vec![export("sum", 0, 1), export("pair", 0, 2)]),
        sec(10, vec![body(&[], &[0x10, 0, 0x6a]), body(&[], &[i32c(1), i32c(2)].concat())]),
    ]);
    let mut t = page(&format!(
        "var ret;
        var e = new WebAssembly.Instance(new WebAssembly.Module({}), {{ env: {{ f: function () {{ return ret; }} }} }}).exports;
        function sum(r) {{ ret = r; try {{ return e.sum(); }} catch (x) {{ return x.name; }} }}
        function* gen() {{ yield 10; yield 20; }}
        console.log([sum([3, 4]), sum(gen()), sum(new Set([5, 6])), sum(5), sum([1]), sum([1, 2, 3]), sum({{ [Symbol.iterator]: function () {{ throw new RangeError('mine'); }} }})].join(' '));
        var p = e.pair();
        console.log('pair ' + Array.isArray(p) + ' ' + p.join(','));",
        js(&m)
    ));
    t.step(1.0);
    ok(&t);
    assert_eq!(t.logs(), vec!["7 30 11 TypeError TypeError TypeError RangeError", "pair true 1,2"]);
}

#[test]
fn nested_calls_with_growth_survive_collector_stress() {
    // imports env.f: (i32) -> i32 and env.mem; "go"(n) stores n at 0, then returns f(n)
    let m = module(vec![
        sec(1, vec![func_type(&[I32], &[I32])]),
        sec(2, vec![import("env", "f", &[0, 0]), import("env", "mem", &[2, 0, 1])]),
        sec(3, vec![leb(0)]),
        sec(7, vec![export("go", 0, 1)]),
        sec(10, vec![body(&[], &[0x41, 0, 0x20, 0, 0x36, 2, 0, 0x20, 0, 0x10, 0])]),
    ]);
    let mut t = page(&format!(
        "var bytes = {};
        setTimeout(function () {{
            var mem = new WebAssembly.Memory({{ initial: 1 }}), bad = 0, e;
            e = new WebAssembly.Instance(new WebAssembly.Module(bytes), {{ env: {{ mem: mem, f: function (n) {{
                if (new Uint8Array(mem.buffer)[0] !== n) bad++;
                var v = new Uint8Array(mem.buffer);
                mem.grow(1);
                if (v.length !== 0 || mem.buffer.byteLength !== 65536 * (2 + 12 - n) || new Uint8Array(mem.buffer)[0] !== n) bad++;
                var objs = [];
                for (var i = 0; i < 50; i++) objs.push({{ i: i, s: 'x' + i }});
                return n === 0 ? 0 : e.go(n - 1) + objs[n].i - n + 1;
            }} }} }}).exports;
            console.log('nested ' + e.go(12) + ' bad ' + bad + ' pages ' + mem.buffer.byteLength / 65536);
        }}, 1);",
        js(&m)
    ));
    t.p.script.as_mut().expect("engine").set_gc_stress(3);
    t.step(5.0);
    ok(&t);
    assert_eq!(t.logs(), vec!["nested 12 bad 0 pages 14"]);
}

#[test]
fn sources_over_256_mib_are_range_errors_before_decoding() {
    let mut t = page(
        "var big = new Uint8Array(256 * 1024 * 1024 + 1);
        function name(f) { try { f(); return 'ok'; } catch (x) { return x.name; } }
        console.log([name(function () { WebAssembly.validate(big); }), name(function () { new WebAssembly.Module(big); }),
            name(function () { WebAssembly.validate(big.subarray(0, 8)); })].join(' '));
        WebAssembly.compile(big).catch(function (x) { console.log('compile ' + x.name); });",
    );
    t.step(1.0);
    ok(&t);
    assert_eq!(t.logs(), vec!["RangeError RangeError ok", "compile RangeError"]);
}
