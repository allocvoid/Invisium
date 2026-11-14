//! `WebAssembly` in pages: imports, traps, memories, tables, globals.

use super::tests_wasm::{body, export, func_type, i32c, import, js, leb, module, page, sec, F32, FUNCREF, I32};

fn ok(t: &super::tests::T) {
    assert_eq!(t.errors(), Vec::<&String>::new(), "{:?}", t.log);
}

#[test]
fn imports_are_called_and_exceptions_keep_their_identity() {
    let m = module(vec![
        sec(1, vec![func_type(&[I32, I32], &[I32]), func_type(&[], &[])]),
        sec(2, vec![import("env", "f", &[0, 0]), import("env", "thrower", &[0, 1])]),
        sec(3, vec![leb(0), leb(1)]),
        sec(7, vec![export("callf", 0, 2), export("callthrow", 0, 3), export("f", 0, 0)]),
        sec(10, vec![body(&[], &[0x20, 0, 0x20, 1, 0x10, 0, 0x41, 1, 0x6a]), body(&[], &[0x10, 1])]),
    ]);
    let mut t = page(&format!(
        "var m = new WebAssembly.Module({});
        var thrown = new Error('mine'), what = thrown;
        var env = {{
            f: function (a, b) {{ 'use strict'; console.log('import ' + (this === undefined) + ' ' + a + ' ' + b + ' ' + arguments.length); return a * b; }},
            thrower: function () {{ throw what; }}
        }};
        var e = new WebAssembly.Instance(m, {{ env: env }}).exports;
        console.log('result ' + e.callf(6, 7));
        try {{ e.callthrow(); }} catch (x) {{ console.log('same ' + (x === thrown)); }}
        what = 42;
        try {{ e.callthrow(); }} catch (x) {{ console.log('value ' + x); }}
        console.log('reexported ' + (e.f !== env.f) + ' ' + e.f(2, 3));
        var e2 = new WebAssembly.Instance(m, {{ env: {{ f: e.callf, thrower: function () {{}} }} }}).exports;
        console.log('wasm import ' + e2.callf(2, 3));
        try {{ new WebAssembly.Instance(m, {{ env: {{ thrower: env.thrower }} }}); }} catch (x) {{ console.log('missing ' + x.name + ' ' + /\"env\" \"f\"/.test(x.message)); }}
        try {{ new WebAssembly.Instance(m, {{ env: {{ f: 1, thrower: env.thrower }} }}); }} catch (x) {{ console.log('not callable ' + x.name); }}
        try {{ new WebAssembly.Instance(m); }} catch (x) {{ console.log('no imports ' + x.name); }}
        try {{ new WebAssembly.Instance(m, {{}}); }} catch (x) {{ console.log('no module ' + x.name); }}",
        js(&m)
    ));
    t.step(1.0);
    ok(&t);
    assert_eq!(
        t.logs(),
        vec![
            "import true 6 7 2",
            "result 43",
            "same true",
            "value 42",
            "import true 2 3 2",
            "reexported true 6",
            "import true 2 3 2",
            "wasm import 8",
            "missing LinkError true",
            "not callable LinkError",
            "no imports TypeError",
            "no module TypeError",
        ]
    );
}

#[test]
fn each_trap_has_its_message() {
    let call_indirect = |slot: i32, ty: u8| {
        let mut c = i32c(slot);
        c.extend([0x11, ty, 0]);
        c
    };
    let mut nan = vec![0x43, 0, 0, 0xc0, 0x7f];
    nan.push(0xa8);
    let m = module(vec![
        sec(1, vec![func_type(&[], &[]), func_type(&[], &[I32])]),
        sec(3, vec![leb(0), leb(1), leb(1), leb(1), leb(1), leb(0), leb(0), leb(0)]),
        sec(4, vec![vec![FUNCREF, 0, 2]]),
        sec(5, vec![vec![0, 1]]),
        sec(7, (0..8).map(|i| export(&format!("t{i}"), 0, i)).collect()),
        sec(9, vec![vec![0, 0x41, 0, 0x0b, 1, 0]]),
        sec(
            10,
            vec![
                body(&[], &[0x00]),
                body(&[], &[0x41, 0x80, 0x80, 0x04, 0x28, 2, 0]),
                body(&[], &[0x41, 1, 0x41, 0, 0x6d]),
                body(&[], &[i32c(i32::MIN), i32c(-1), vec![0x6d]].concat()),
                body(&[], &nan),
                body(&[], &call_indirect(1, 0)),
                body(&[], &[call_indirect(0, 1), vec![0x1a]].concat()),
                body(&[], &call_indirect(5, 0)),
            ],
        ),
    ]);
    let mut t = page(&format!(
        "var e = new WebAssembly.Instance(new WebAssembly.Module({})).exports;
        for (var i = 0; i < 8; i++) {{
            try {{ e['t' + i](); console.log('no trap ' + i); }}
            catch (x) {{ console.log((x instanceof WebAssembly.RuntimeError) + ' ' + x.message); }}
        }}",
        js(&m)
    ));
    t.step(1.0);
    ok(&t);
    assert_eq!(
        t.logs(),
        vec![
            "true unreachable",
            "true memory access out of bounds",
            "true integer divide by zero",
            "true integer overflow",
            "true invalid conversion to integer",
            "true indirect call to null",
            "true indirect call signature mismatch",
            "true table index is out of bounds",
        ]
    );
    let _ = F32;
}

#[test]
fn memory_buffer_is_shared_and_detached_on_growth() {
    let load = [0x20, 0, 0x28, 2, 0];
    let store = [0x20, 0, 0x20, 1, 0x36, 2, 0];
    let grow = [0x20, 0, 0x40, 0];
    let mut growpeek = i32c(1);
    growpeek.extend([0x40, 0, 0x1a, 0x10, 0]);
    let m = module(vec![
        sec(1, vec![func_type(&[], &[]), func_type(&[I32], &[I32]), func_type(&[I32, I32], &[])]),
        sec(2, vec![import("env", "peek", &[0, 0])]),
        sec(3, vec![leb(1), leb(2), leb(1), leb(0)]),
        sec(5, vec![vec![1, 1, 4]]),
        sec(7, vec![export("mem", 2, 0), export("load", 0, 1), export("store", 0, 2), export("grow", 0, 3), export("growpeek", 0, 4)]),
        sec(10, vec![body(&[], &load), body(&[], &store), body(&[], &grow), body(&[], &growpeek)]),
    ]);
    let mut t = page(&format!(
        "var e, before;
        var env = {{ peek: function () {{ console.log('in import ' + before.byteLength + ' ' + e.mem.buffer.byteLength); }} }};
        e = new WebAssembly.Instance(new WebAssembly.Module({}), {{ env: env }}).exports;
        var b = e.mem.buffer;
        console.log('same ' + (b === e.mem.buffer) + ' ' + b.byteLength + ' ' + (b instanceof ArrayBuffer));
        new Uint32Array(b)[1] = 0x01020304;
        e.store(8, 99);
        var view = new Uint8Array(b);
        console.log('both ways ' + e.load(4).toString(16) + ' ' + view[8]);
        console.log('grow ' + e.mem.grow(1) + ' ' + b.byteLength + ' ' + view.length + ' ' + e.mem.buffer.byteLength + ' ' + (e.mem.buffer !== b) + ' ' + new Uint8Array(e.mem.buffer)[8]);
        var b2 = e.mem.buffer;
        console.log('wasm grow ' + e.grow(1) + ' ' + b2.byteLength + ' ' + e.mem.buffer.byteLength);
        before = e.mem.buffer;
        e.growpeek();
        console.log('after ' + e.mem.buffer.byteLength);
        try {{ e.mem.grow(1); }} catch (x) {{ console.log('over max ' + x.name); }}
        console.log('wasm over max ' + e.grow(1));
        try {{ e.load(65536 * 4); }} catch (x) {{ console.log('oob ' + x.message); }}",
        js(&m)
    ));
    t.step(1.0);
    ok(&t);
    assert_eq!(
        t.logs(),
        vec![
            "same true 65536 true",
            "both ways 1020304 99",
            "grow 1 0 0 131072 true 99",
            "wasm grow 2 0 196608",
            "in import 0 262144",
            "after 262144",
            "over max RangeError",
            "wasm over max -1",
            "oob memory access out of bounds",
        ]
    );
}

#[test]
fn shared_memory_tables_and_globals() {
    let shared = module(vec![
        sec(1, vec![func_type(&[I32, I32], &[]), func_type(&[I32], &[I32])]),
        sec(2, vec![import("env", "mem", &[2, 0, 1])]),
        sec(3, vec![leb(0), leb(1)]),
        sec(7, vec![export("store", 0, 0), export("load", 0, 1)]),
        sec(10, vec![body(&[], &[0x20, 0, 0x20, 1, 0x36, 2, 0]), body(&[], &[0x20, 0, 0x28, 2, 0])]),
    ]);
    let funcs = module(vec![
        sec(1, vec![func_type(&[], &[I32])]),
        sec(3, vec![leb(0), leb(0)]),
        sec(7, vec![export("ten", 0, 0), export("twenty", 0, 1)]),
        sec(10, vec![body(&[], &i32c(10)), body(&[], &i32c(20))]),
    ]);
    let caller = module(vec![
        sec(1, vec![func_type(&[], &[I32]), func_type(&[I32], &[I32])]),
        sec(2, vec![import("env", "tab", &[1, FUNCREF, 0, 2])]),
        sec(3, vec![leb(1)]),
        sec(7, vec![export("call", 0, 0)]),
        sec(10, vec![body(&[], &[0x20, 0, 0x11, 0, 0])]),
    ]);
    let globals = module(vec![
        sec(1, vec![func_type(&[], &[I32]), func_type(&[I32], &[])]),
        sec(2, vec![import("env", "g", &[3, I32, 1]), import("env", "c", &[3, I32, 0])]),
        sec(3, vec![leb(0), leb(1), leb(0)]),
        sec(7, vec![export("get", 0, 0), export("set", 0, 1), export("getc", 0, 2)]),
        sec(10, vec![body(&[], &[0x23, 0]), body(&[], &[0x20, 0, 0x24, 0]), body(&[], &[0x23, 1])]),
    ]);
    let mut t = page(&format!(
        "var W = WebAssembly;
        var mem = new W.Memory({{ initial: 1 }});
        var sm = new W.Module({});
        var a = new W.Instance(sm, {{ env: {{ mem: mem }} }}).exports, b = new W.Instance(sm, {{ env: {{ mem: mem }} }}).exports;
        a.store(16, 5);
        console.log('shared ' + b.load(16) + ' ' + new Int32Array(mem.buffer)[4]);
        try {{ new W.Memory({{ initial: 2, maximum: 1 }}); }} catch (x) {{ console.log('bad memory ' + x.name); }}
        var tab = new W.Table({{ element: 'anyfunc', initial: 2 }});
        var f = new W.Instance(new W.Module({})).exports;
        var c = new W.Instance(new W.Module({}), {{ env: {{ tab: tab }} }}).exports;
        tab.set(0, f.ten); tab.set(1, f.twenty);
        console.log('table ' + c.call(0) + ' ' + c.call(1) + ' ' + (tab.get(0) === f.ten) + ' ' + tab.length + ' ' + tab.grow(1) + ' ' + tab.length + ' ' + tab.get(2));
        try {{ c.call(2); }} catch (x) {{ console.log('null slot ' + x.message); }}
        try {{ tab.set(0, function () {{}}); }} catch (x) {{ console.log('not wasm ' + x.name); }}
        try {{ tab.get(9); }} catch (x) {{ console.log('out of range ' + x.name); }}
        var ext = new W.Table({{ element: 'externref', initial: 1 }}, 'hi');
        var o = {{}}; ext.set(0, o);
        console.log('externref ' + (ext.get(0) === o) + ' ' + new W.Table({{ element: 'externref', initial: 1 }}).get(0));
        var g = new W.Global({{ value: 'i32', mutable: true }}, 5);
        var gm = new W.Instance(new W.Module({}), {{ env: {{ g: g, c: 42 }} }}).exports;
        console.log('global ' + gm.get() + ' ' + gm.getc());
        g.value = 7; gm.set(9);
        console.log('global after ' + g.value + ' ' + g.valueOf() + ' ' + gm.get());
        var k = new W.Global({{ value: 'i64' }}, 3n);
        try {{ k.value = 4n; }} catch (x) {{ console.log('immutable ' + x.name + ' ' + String(k.value)); }}
        try {{ new W.Instance(new W.Module({}), {{ env: {{ g: 1, c: 42 }} }}); }} catch (x) {{ console.log('mutable needs a Global ' + x.name); }}
        console.log('defaults ' + new W.Global({{ value: 'f32' }}).value + ' ' + new W.Global({{ value: 'f32' }}, 0.1).value);",
        js(&shared),
        js(&funcs),
        js(&caller),
        js(&globals),
        js(&globals)
    ));
    t.step(1.0);
    ok(&t);
    assert_eq!(
        t.logs(),
        vec![
            "shared 5 5",
            "bad memory RangeError",
            "table 10 20 true 2 2 3 null",
            "null slot indirect call to null",
            "not wasm TypeError",
            "out of range RangeError",
            "externref true undefined",
            "global 5 42",
            "global after 9 9 9",
            "immutable TypeError 3",
            "mutable needs a Global LinkError",
            "defaults 0 0.10000000149011612",
        ]
    );
}
