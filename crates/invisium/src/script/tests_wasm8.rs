//! `WebAssembly` in pages: 128-bit SIMD. A v128 never crosses to script (TypeError), modules
//! that use SIMD inside work, and compiled modules are charged what they hold.

use super::tests_wasm::{body, export, func_type, import, js, leb, module, page, sec, I32};

const V128: u8 = 0x7b;

/// `v128.const` with four i32 lanes.
fn v128c(lanes: [i32; 4]) -> Vec<u8> {
    let mut c = vec![0xfd, 0x0c];
    for l in lanes {
        c.extend_from_slice(&l.to_le_bytes());
    }
    c
}

/// Exports "f": (i32 a, i32 b) -> i32, splat both, i32x4.add, extract lane 2 (a + b);
/// "takes": (v128) -> i32 and "gives": () -> v128, both of which first add 1 to the
/// exported mutable i32 global "count"; "vg": an immutable v128 global [5, 6, 7, 8].
fn simd_module() -> Vec<u8> {
    let mut gives = vec![0x41, 1, 0x23, 0, 0x6a, 0x24, 0];
    gives.extend(v128c([1, 2, 3, 4]));
    let mut vg = vec![V128, 0x00];
    vg.extend(v128c([5, 6, 7, 8]));
    vg.push(0x0b);
    module(vec![
        sec(1, vec![func_type(&[I32, I32], &[I32]), func_type(&[V128], &[I32]), func_type(&[], &[V128])]),
        sec(3, vec![leb(0), leb(1), leb(2)]),
        sec(6, vec![vec![I32, 0x01, 0x41, 0x00, 0x0b], vg]),
        sec(
            7,
            vec![export("f", 0, 0), export("takes", 0, 1), export("gives", 0, 2), export("count", 3, 0), export("vg", 3, 1)],
        ),
        sec(
            10,
            vec![
                // local.get 0, i32x4.splat, local.get 1, i32x4.splat, i32x4.add, i32x4.extract_lane 2
                body(&[], &[0x20, 0, 0xfd, 0x11, 0x20, 1, 0xfd, 0x11, 0xfd, 0xae, 0x01, 0xfd, 0x1b, 2]),
                body(&[], &[0x41, 1, 0x23, 0, 0x6a, 0x24, 0, 0x20, 0, 0xfd, 0x1b, 0]),
                body(&[], &gives),
            ],
        ),
    ])
}

/// Imports `env.h: [] -> [v128]` and `env.k: [v128] -> []`; "run" calls h and returns lane 0,
/// "run2" calls k with a constant and returns 7.
fn import_module() -> Vec<u8> {
    let mut run2 = v128c([9, 9, 9, 9]);
    run2.extend_from_slice(&[0x10, 1, 0x41, 7]);
    module(vec![
        sec(1, vec![func_type(&[], &[V128]), func_type(&[V128], &[]), func_type(&[], &[I32])]),
        sec(2, vec![import("env", "h", &[0x00, 0]), import("env", "k", &[0x00, 1])]),
        sec(3, vec![leb(2), leb(2)]),
        sec(7, vec![export("run", 0, 2), export("run2", 0, 3)]),
        sec(10, vec![body(&[], &[0x10, 0, 0xfd, 0x1b, 0]), body(&[], &run2)]),
    ])
}

/// Imports `env.g`, an immutable v128 global; "lane" returns its i32 lane 0.
fn global_import_module() -> Vec<u8> {
    module(vec![
        sec(1, vec![func_type(&[], &[I32])]),
        sec(2, vec![import("env", "g", &[0x03, V128, 0x00])]),
        sec(3, vec![leb(0)]),
        sec(7, vec![export("lane", 0, 0)]),
        sec(10, vec![body(&[], &[0x23, 0, 0xfd, 0x1b, 0])]),
    ])
}

/// A function using `i8x16.relaxed_swizzle` (0xfd 0x100), which is not supported.
fn relaxed_module() -> Vec<u8> {
    let mut code = v128c([0; 4]);
    code.extend(v128c([0; 4]));
    code.extend_from_slice(&[0xfd, 0x80, 0x02, 0x1a]);
    module(vec![sec(1, vec![func_type(&[], &[])]), sec(3, vec![leb(0)]), sec(10, vec![body(&[], &code)])])
}

#[test]
fn simd_inside_a_module_works_and_v128_exports_throw_before_running() {
    let t = page(&format!(
        "var e = new WebAssembly.Instance(new WebAssembly.Module({})).exports;
        console.log('f ' + e.f(40, 2) + ' ' + e.f(-1, 1) + ' ' + e.f(0x7fffffff, 1));
        var touched = 0, arg = {{ valueOf: function () {{ touched++; return 1; }} }};
        try {{ e.takes(arg); console.log('takes returned'); }} catch (x) {{ console.log('takes ' + x.name + ' ' + (x instanceof TypeError)); }}
        try {{ e.gives(); console.log('gives returned'); }} catch (x) {{ console.log('gives ' + x.name + ' ' + (x instanceof TypeError)); }}
        console.log('ran ' + e.count.value + ' touched ' + touched + ' lengths ' + e.takes.length + ' ' + e.gives.length);
        console.log('again ' + e.f(5, 6));",
        js(&simd_module())
    ));
    assert_eq!(
        t.logs(),
        vec!["f 42 0 -2147483648", "takes TypeError true", "gives TypeError true", "ran 0 touched 0 lengths 1 0", "again 11"],
        "{:?}",
        t.log
    );
}

#[test]
fn a_script_import_with_a_v128_signature_throws_a_type_error_when_called() {
    let t = page(&format!(
        "var m = new WebAssembly.Module({});
        console.log(JSON.stringify(WebAssembly.Module.imports(m)));
        var calls = 0;
        var e = new WebAssembly.Instance(m, {{ env: {{ h: function () {{ calls++; return 1; }}, k: function () {{ calls++; }} }} }}).exports;
        try {{ e.run(); console.log('run returned'); }} catch (x) {{ console.log('run ' + x.name + ' ' + (x instanceof TypeError)); }}
        try {{ e.run2(); console.log('run2 returned'); }} catch (x) {{ console.log('run2 ' + x.name + ' ' + (x instanceof TypeError)); }}
        console.log('calls ' + calls);",
        js(&import_module())
    ));
    assert_eq!(
        t.logs(),
        vec![
            r#"[{"module":"env","name":"h","kind":"function"},{"module":"env","name":"k","kind":"function"}]"#,
            "run TypeError true",
            "run2 TypeError true",
            "calls 0"
        ],
        "{:?}",
        t.log
    );
}

#[test]
fn v128_globals_hold_only_their_default_for_script_and_link_as_objects() {
    let t = page(&format!(
        "function name(f) {{ try {{ f(); return 'none'; }} catch (x) {{ return x.name; }} }}
        var g = new WebAssembly.Global({{ value: 'v128' }});
        var gm = new WebAssembly.Global({{ value: 'v128', mutable: true }}, undefined);
        console.log('made ' + (g instanceof WebAssembly.Global) + ' ' + (gm instanceof WebAssembly.Global));
        console.log('read ' + name(function () {{ return g.value; }}) + ' ' + name(function () {{ return gm.value; }}) + ' ' + name(function () {{ return g.valueOf(); }}));
        console.log('write ' + name(function () {{ gm.value = 0; }}) + ' ' + name(function () {{ g.value = 0; }}));
        console.log('init ' + name(function () {{ new WebAssembly.Global({{ value: 'v128' }}, 0); }}) + ' ' + name(function () {{ new WebAssembly.Global({{ value: 'v128' }}, null); }}));
        var a = new WebAssembly.Instance(new WebAssembly.Module({})).exports;
        console.log('exported ' + (a.vg instanceof WebAssembly.Global) + ' ' + name(function () {{ return a.vg.value; }}));
        var c = new WebAssembly.Module({});
        console.log('lanes ' + new WebAssembly.Instance(c, {{ env: {{ g: g }} }}).exports.lane() + ' ' + new WebAssembly.Instance(c, {{ env: {{ g: a.vg }} }}).exports.lane());
        console.log('plain ' + name(function () {{ new WebAssembly.Instance(c, {{ env: {{ g: 5 }} }}); }}) + ' ' + name(function () {{ new WebAssembly.Instance(c, {{ env: {{ g: new WebAssembly.Global({{ value: 'i32' }}, 5) }} }}); }}));
        console.log(JSON.stringify(WebAssembly.Module.imports(c)));",
        js(&simd_module()),
        js(&global_import_module())
    ));
    assert_eq!(
        t.logs(),
        vec![
            "made true true",
            "read TypeError TypeError TypeError",
            "write TypeError TypeError",
            "init TypeError TypeError",
            "exported true TypeError",
            "lanes 0 5",
            "plain LinkError LinkError",
            r#"[{"module":"env","name":"g","kind":"global"}]"#,
        ],
        "{:?}",
        t.log
    );
}

#[test]
fn validate_accepts_simd_and_refuses_relaxed_simd() {
    let t = page(&format!(
        "console.log('simd ' + WebAssembly.validate({}) + ' relaxed ' + WebAssembly.validate({}));
        try {{ new WebAssembly.Module({}); console.log('compiled'); }} catch (x) {{ console.log('compile ' + (x instanceof WebAssembly.CompileError)); }}",
        js(&simd_module()),
        js(&relaxed_module()),
        js(&relaxed_module())
    ));
    assert_eq!(t.logs(), vec!["simd true relaxed false", "compile true"], "{:?}", t.log);
}

#[test]
fn modules_are_charged_what_they_hold() {
    // 2000 functions `i32.const 0`: far more than 4096 bytes once compiled
    let n = 2000usize;
    let bytes = module(vec![
        sec(1, vec![func_type(&[], &[I32])]),
        sec(3, (0..n).map(|_| leb(0)).collect()),
        sec(10, (0..n).map(|_| body(&[], &[0x41, 0])).collect()),
    ]);
    let cost = invisium_wasm::decode(&bytes, &invisium_wasm::Limits::default()).expect("valid").approx_bytes();
    assert!(cost > 4096, "{cost}");
    let mut t = page(&format!(
        "var bytes = {}, k = 0;
        setTimeout(function () {{
            try {{ for (var i = 0; i < 100; i++) {{ new WebAssembly.Module(bytes); k++; }} console.log('no cap'); }} catch (x) {{ console.log(k + ' ' + x.name); }}
        }}, 1);",
        js(&bytes)
    ));
    t.p.script.as_mut().expect("engine").set_wasm_caps(|c| c.module_bytes = cost * 3 + cost / 2);
    t.step(1.0);
    assert_eq!(t.logs(), vec!["3 RangeError"], "{:?}", t.log);
}
