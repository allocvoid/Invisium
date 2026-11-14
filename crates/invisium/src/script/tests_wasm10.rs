//! W6 follow-up: a cached `memory.buffer` detached by a transfer, and argument or result
//! conversions that run script (re-entry, a grow, a throw) around the fast call paths.

use crate::script::tests_wasm::{body, export, func_type, import, js, leb, module, page, sec, I32};

/// Import e.cb ()->i32; memory 1..10 pages (mem); exports get (i32)->i32 (i32.load),
/// set (i32 i32) (i32.store), grow (i32)->i32, add (i32 i32)->i32, spin (endless loop),
/// callcb ()->i32 (returns cb()).
fn mem_module() -> Vec<u8> {
    module(vec![
        sec(
            1,
            vec![
                func_type(&[I32], &[I32]),
                func_type(&[I32, I32], &[]),
                func_type(&[I32, I32], &[I32]),
                func_type(&[], &[]),
                func_type(&[], &[I32]),
            ],
        ),
        sec(2, vec![import("e", "cb", &[0, 4])]),
        sec(3, vec![leb(0), leb(1), leb(0), leb(2), leb(3), leb(4)]),
        sec(5, vec![vec![0x01, 0x01, 0x0a]]),
        sec(
            7,
            vec![
                export("get", 0, 1),
                export("set", 0, 2),
                export("grow", 0, 3),
                export("add", 0, 4),
                export("spin", 0, 5),
                export("callcb", 0, 6),
                export("mem", 2, 0),
            ],
        ),
        sec(
            10,
            vec![
                body(&[], &[0x20, 0, 0x28, 2, 0]),
                body(&[], &[0x20, 0, 0x20, 1, 0x36, 2, 0]),
                body(&[], &[0x20, 0, 0x40, 0]),
                body(&[], &[0x20, 0, 0x20, 1, 0x6a]),
                body(&[], &[0x03, 0x40, 0x0c, 0, 0x0b]),
                body(&[], &[0x10, 0]),
            ],
        ),
    ])
}

fn instance(imports: &str) -> String {
    format!("var x = new WebAssembly.Instance(new WebAssembly.Module({}), {{ e: {{ cb: {imports} }} }}).exports;", js(&mem_module()))
}

#[test]
fn a_cached_memory_buffer_cannot_be_transferred_and_keeps_sharing_the_bytes() {
    let mut t = page(&format!(
        "{}
        x.set(16, 1234);
        var b = x.mem.buffer;
        try {{ structuredClone(b, {{ transfer: [b] }}); console.log('clone transferred ' + b.byteLength); }}
        catch (e) {{ console.log('clone refused ' + e.name + ' ' + b.byteLength); }}
        var nb = x.mem.buffer;
        console.log('new ' + (nb !== b) + ' ' + nb.byteLength + ' ' + new Int32Array(nb)[4] + ' ' + (x.mem.buffer === nb));
        new Int32Array(nb)[5] = 77;
        console.log('module sees ' + x.get(20));
        x.set(24, 99);
        console.log('script sees ' + new Int32Array(x.mem.buffer)[6] + ' ' + new Int32Array(nb)[6]);
        var b2 = x.mem.buffer;
        try {{ new Worker('w.js').postMessage('m', [b2]); console.log('post transferred ' + b2.byteLength); }}
        catch (e) {{ console.log('post refused ' + e.name + ' ' + b2.byteLength); }}
        var nb2 = x.mem.buffer;
        new Int32Array(nb2)[7] = 55;
        x.set(32, 66);
        console.log('after post ' + (nb2 !== b2) + ' ' + nb2.byteLength + ' ' + new Int32Array(nb2)[4] + ' ' + x.get(28) + ' ' + new Int32Array(nb2)[8]);",
        instance("function () { return 0; }")
    ));
    t.step(1.0);
    assert_eq!(t.errors(), Vec::<&String>::new(), "{:?}", t.log);
    // The engine's rule (as in browsers): a WebAssembly memory's buffer cannot be
    // transferred. Both forms throw a DataCloneError and leave the buffer attached and current,
    // still sharing its bytes with the module both ways. (`window.postMessage` ignores
    // transfer lists altogether, so the transferring form on a page is `Worker.postMessage`.)
    assert_eq!(
        t.logs(),
        vec![
            "clone refused DataCloneError 65536",
            "new false 65536 1234 true",
            "module sees 77",
            "script sees 99 99",
            "post refused DataCloneError 65536",
            "after post false 65536 1234 55 66",
        ],
        "{:?}",
        t.log
    );
}

#[test]
fn conversions_that_run_script_leave_the_store_usable() {
    let mut t = page(&format!(
        "{}
        var mode = 0, boom = {{ tag: 'boom' }};
        setTimeout(function () {{
            console.log('a ' + x.add({{ valueOf: function () {{ return x.add(2, 3); }} }}, 10));
            var B = x.mem.buffer;
            var grown = {{ valueOf: function () {{
                x.grow(1);
                console.log('in valueOf ' + x.mem.buffer.byteLength + ' ' + B.byteLength);
                return 7;
            }} }};
            console.log('b ' + x.add(grown, 1) + ' ' + x.mem.buffer.byteLength + ' ' + B.byteLength);
            try {{ x.add({{ valueOf: function () {{ throw boom; }} }}, 1); }} catch (e) {{ console.log('c ' + (e === boom)); }}
            console.log('plain ' + x.add(1, 2));
            mode = 1;
            console.log('d ' + x.callcb());
            mode = 2;
            try {{ x.callcb(); }} catch (e) {{ console.log('e ' + (e === boom)); }}
            mode = 3;
            console.log('f ' + x.callcb() + ' ' + x.mem.buffer.byteLength);
            console.log('plain ' + x.add(3, 4));
        }}, 1);
        setTimeout(function () {{
            console.log('spinning');
            try {{ x.spin(); }} catch (e) {{ console.log('caught ' + e); }}
            console.log('not reached');
        }}, 2);
        setTimeout(function () {{ console.log('after ' + x.add(1, 1) + ' ' + x.callcb()); }}, 3);",
        instance(
            "function () {
                if (mode === 1) return { valueOf: function () { return x.add(40, 2); } };
                if (mode === 2) return { valueOf: function () { throw boom; } };
                if (mode === 3) return { valueOf: function () { x.grow(1); return x.mem.buffer.byteLength >>> 16; } };
                return 5;
            }"
        )
    ));
    t.p.script.as_mut().expect("engine").set_wasm_caps(|c| c.fuel = 2_000_000);
    for now in [1.0, 2.0, 3.0] {
        t.step(now);
    }
    assert_eq!(
        t.logs(),
        vec![
            "a 15",
            "in valueOf 131072 0",
            "b 8 131072 0",
            "c true",
            "plain 3",
            "d 42",
            "e true",
            "f 3 196608",
            "plain 7",
            "spinning",
            "after 2 4",
        ],
        "{:?}",
        t.log
    );
    let too_long = t.log.iter().filter(|l| l.contains("Uncaught script ran too long and was stopped")).count();
    assert_eq!(too_long, 1, "{:?}", t.log);
    assert!(!t.p.script.as_ref().expect("engine").stopped());
}
