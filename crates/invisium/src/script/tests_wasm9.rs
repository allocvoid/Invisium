//! The fast call paths across the WebAssembly boundary (W6): numeric imports called straight
//! from the natives, numeric export wrappers, `memory.buffer` served from the binding's
//! cache, and how they keep the conversions, exceptions, nesting and detach timing.

use crate::script::tests_wasm::{body, export, func_type, import, js, leb, module, page, sec, I32};

const F32: u8 = 0x7d;
const F64: u8 = 0x7c;

fn get(k: u8) -> [u8; 2] {
    [0x20, k]
}

/// Imports e.i0 ()->(), e.i1 (i32)->i32, e.i8 (i32 x8)->i32, e.if (f32)->f32; exports c0,
/// c1, c8, cf (each passes its parameters to the import of the same shape), id8 (i32 x8)->i32
/// = the parameters as decimal digits, mix (f64 i32)->f64 = the sum.
fn calls_module() -> Vec<u8> {
    let eight = [I32; 8];
    let mut c8 = Vec::new();
    let mut id8 = get(0).to_vec();
    for k in 0..8u8 {
        c8.extend(get(k));
        if k > 0 {
            id8.extend([0x41, 10, 0x6c]);
            id8.extend(get(k));
            id8.push(0x6a);
        }
    }
    c8.extend([0x10, 2]);
    module(vec![
        sec(1, vec![func_type(&[], &[]), func_type(&[I32], &[I32]), func_type(&eight, &[I32]), func_type(&[F32], &[F32]), func_type(&[F64, I32], &[F64])]),
        sec(2, vec![import("e", "i0", &[0, 0]), import("e", "i1", &[0, 1]), import("e", "i8", &[0, 2]), import("e", "if", &[0, 3])]),
        sec(3, vec![leb(0), leb(1), leb(2), leb(3), leb(2), leb(4)]),
        sec(
            7,
            vec![export("c0", 0, 4), export("c1", 0, 5), export("c8", 0, 6), export("cf", 0, 7), export("id8", 0, 8), export("mix", 0, 9)],
        ),
        sec(
            10,
            vec![
                body(&[], &[0x10, 0]),
                body(&[], &[0x20, 0, 0x10, 1]),
                body(&[], &c8),
                body(&[], &[0x20, 0, 0x10, 3]),
                body(&[], &id8),
                body(&[], &[0x20, 0, 0x20, 1, 0xb7, 0xa0]),
            ],
        ),
    ])
}

#[test]
fn numeric_fast_paths_convert_count_and_throw_as_before() {
    let m = js(&calls_module());
    let mut t = page(&format!(
        "var thrown = {{ tag: 1 }};
        var x = new WebAssembly.Instance(new WebAssembly.Module({m}), {{ e: {{
            i0: function () {{ console.log('i0 ' + arguments.length + ' ' + (this === globalThis)); }},
            i1: function (a) {{
                console.log('i1 ' + arguments.length + ' ' + a);
                if (a === 99) throw thrown;
                if (a === 98) return 1n;
                return {{ valueOf: function () {{ console.log('valueOf'); return 4294967298; }} }};
            }},
            i8: function () {{ console.log('i8 ' + arguments.length + ' ' + Array.prototype.join.call(arguments, ',')); return '12'; }},
            if: function (v) {{ return '2.5'; }}
        }} }}).exports;
        x.c0();
        console.log('c1 ' + x.c1(7));
        try {{ x.c1(99); }} catch (e) {{ console.log('same value ' + (e === thrown)); }}
        try {{ x.c1(98); }} catch (e) {{ console.log('bigint result ' + e.name); }}
        console.log('c8 ' + x.c8(1, 2, 3, 4, 5, 6, 7, 8));
        console.log('cf ' + x.cf(1));
        console.log('id8 ' + x.id8(1, 2, 3, 4, 5, 6, 7, 8) + ' ' + x.id8(1, 2) + ' ' + x.id8(1, 2, 3, 4, 5, 6, 7, 8, 9));
        var v = function (tag, n) {{ return {{ valueOf: function () {{ console.log('v' + tag); return n; }} }}; }};
        console.log('id8 objects ' + x.id8(v(0, 1), 2, 3, 4, 5, 6, 7, v(7, 8)));
        console.log('id8 wrap ' + x.id8(4294967297, 0, 0, 0, 0, 0, 0, 0.9));
        console.log('mix ' + x.mix(0.5, '2') + ' ' + x.mix(1.5, 2.9) + ' ' + x.mix(undefined, 1));
        console.log('len ' + x.id8.length + ' ' + x.c0.length + ' ' + x.mix.length + ' ' + x.id8.name);
        try {{ new x.c1(1); }} catch (e) {{ console.log('construct ' + e.name); }}"
    ));
    t.step(1.0);
    assert_eq!(t.errors(), Vec::<&String>::new(), "{:?}", t.log);
    assert_eq!(
        t.logs(),
        vec![
            "i0 0 true",
            "i1 1 7",
            "valueOf",
            "c1 2",
            "i1 1 99",
            "same value true",
            "i1 1 98",
            "bigint result TypeError",
            "i8 8 1,2,3,4,5,6,7,8",
            "c8 12",
            "cf 2.5",
            "id8 12345678 12000000 12345678",
            "v0",
            "v7",
            "id8 objects 12345678",
            "id8 wrap 10000000",
            "mix 2.5 3.5 NaN",
            // an exported function is named by its index
            "len 8 0 2 8",
            "construct TypeError",
        ]
    );
}

/// Import e.down (i32)->i32; export rec (i32)->i32 = down(n).
fn nest_module() -> Vec<u8> {
    module(vec![
        sec(1, vec![func_type(&[I32], &[I32])]),
        sec(2, vec![import("e", "down", &[0, 0])]),
        sec(3, vec![leb(0)]),
        sec(7, vec![export("rec", 0, 1)]),
        sec(10, vec![body(&[], &[0x20, 0, 0x10, 0])]),
    ])
}

#[test]
fn nesting_through_the_fast_paths_keeps_values_and_exceptions() {
    let m = js(&nest_module());
    let mut t = page(&format!(
        "var marker = new Error('deep'), x, throwAt = -1;
        x = new WebAssembly.Instance(new WebAssembly.Module({m}), {{ e: {{ down: function (k) {{
            if (k === throwAt) throw marker;
            if (k === 0) return 0;
            if (k === 10) {{ try {{ return x.rec(k - 1) + 1; }} catch (e) {{ return e === marker ? -1000 : -1; }} }}
            return x.rec(k - 1) + 1;
        }} }} }}).exports;
        console.log('plain ' + x.rec(20));
        throwAt = 3;
        console.log('caught midway ' + x.rec(20));
        throwAt = 15;
        try {{ x.rec(20); }} catch (e) {{ console.log('reaches the caller ' + (e === marker)); }}
        throwAt = -1;
        try {{ x.rec(100000); }} catch (e) {{ console.log('too deep ' + e.name); }}
        console.log('usable after ' + x.rec(5));"
    ));
    t.step(1.0);
    assert_eq!(t.errors(), Vec::<&String>::new(), "{:?}", t.log);
    assert_eq!(t.logs(), vec!["plain 20", "caught midway -990", "reaches the caller true", "too deep RangeError", "usable after 5"]);
}

/// Memory 1..10 pages exported as mem; imports e.cb, e.cb2 ()->(); exports growcb (grows by 1
/// page, then calls cb), grow (i32)->i32, callcb2 (calls cb2).
fn grow_module() -> Vec<u8> {
    module(vec![
        sec(1, vec![func_type(&[], &[]), func_type(&[I32], &[I32])]),
        sec(2, vec![import("e", "cb", &[0, 0]), import("e", "cb2", &[0, 0])]),
        sec(3, vec![leb(0), leb(1), leb(0)]),
        sec(5, vec![vec![0x01, 0x01, 0x0a]]),
        sec(7, vec![export("growcb", 0, 2), export("grow", 0, 3), export("callcb2", 0, 4), export("mem", 2, 0)]),
        sec(
            10,
            vec![
                body(&[], &[0x41, 1, 0x40, 0, 0x1a, 0x10, 0]),
                body(&[], &[0x20, 0, 0x40, 0]),
                body(&[], &[0x10, 1]),
            ],
        ),
    ])
}

#[test]
fn a_cached_buffer_is_detached_before_script_can_see_a_grown_memory() {
    let m = js(&grow_module());
    let mut t = page(&format!(
        "var B0, x;
        x = new WebAssembly.Instance(new WebAssembly.Module({m}), {{ e: {{
            cb: function () {{ console.log('in import ' + B0.byteLength + ' ' + x.mem.buffer.byteLength + ' ' + (x.mem.buffer !== B0)); }},
            cb2: function () {{
                var b = x.mem.buffer;
                x.grow(1);
                console.log('nested ' + b.byteLength + ' ' + x.mem.buffer.byteLength);
            }}
        }} }}).exports;
        B0 = x.mem.buffer;
        console.log('same ' + (x.mem.buffer === B0) + ' ' + B0.byteLength);
        x.growcb();
        var B1 = x.mem.buffer;
        console.log('stable ' + (x.mem.buffer === B1));
        x.grow(1);
        console.log('export grew ' + B1.byteLength + ' ' + x.mem.buffer.byteLength + ' ' + (x.mem.buffer !== B1));
        var B2 = x.mem.buffer;
        x.callcb2();
        console.log('after nested ' + B2.byteLength + ' ' + x.mem.buffer.byteLength);
        var B3 = x.mem.buffer;
        x.mem.grow(1);
        console.log('script grew ' + B3.byteLength + ' ' + x.mem.buffer.byteLength);
        var B4 = x.mem.buffer;
        x.mem.grow(0);
        console.log('grow by 0 ' + B4.byteLength + ' ' + (x.mem.buffer !== B4) + ' ' + x.mem.buffer.byteLength);
        try {{ x.grow(100); }} catch (e) {{}}
        console.log('failed grow keeps ' + (x.mem.buffer === x.mem.buffer) + ' ' + x.mem.buffer.byteLength);
        var z = new WebAssembly.Memory({{ initial: 0, maximum: 2 }}), Z0 = z.buffer;
        console.log('zero pages ' + Z0.byteLength + ' ' + (z.buffer === Z0));
        z.grow(1);
        console.log('zero grew ' + Z0.byteLength + ' ' + z.buffer.byteLength + ' ' + (z.buffer !== Z0));
        try {{ Object.getOwnPropertyDescriptor(WebAssembly.Memory.prototype, 'buffer').get.call({{}}); }} catch (e) {{ console.log('brand ' + e.name); }}"
    ));
    t.step(1.0);
    assert_eq!(t.errors(), Vec::<&String>::new(), "{:?}", t.log);
    assert_eq!(
        t.logs(),
        vec![
            "same true 65536",
            "in import 0 131072 true",
            "stable true",
            "export grew 0 196608 true",
            "nested 0 262144",
            "after nested 0 262144",
            "script grew 0 327680",
            "grow by 0 0 true 327680",
            "failed grow keeps true 327680",
            "zero pages 0 true",
            "zero grew 0 65536 true",
            "brand TypeError",
        ]
    );
}
