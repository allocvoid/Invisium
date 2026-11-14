//! `WebAssembly` in pages: the caps that bound what a document keeps (tests lower them).

use super::tests::T;
use super::tests_wasm::{body, export, func_type, import, js, leb, module, page, sec, I32};

fn add_module() -> Vec<u8> {
    module(vec![
        sec(1, vec![func_type(&[I32, I32], &[I32])]),
        sec(3, vec![leb(0)]),
        sec(7, vec![export("add", 0, 0)]),
        sec(10, vec![body(&[], &[0x20, 0, 0x20, 1, 0x6a])]),
    ])
}

/// A page whose script runs in a timer, after the test set the caps.
fn later(script: &str) -> T {
    page(&format!("setTimeout(function () {{ {script} }}, 1);"))
}

fn count_until_error(what: &str, make: &str) -> String {
    format!(
        "var k = 0; try {{ for (var i = 0; i < 100000; i++) {{ {make}; k++; }} console.log('{what} no cap'); }} catch (x) {{ console.log('{what} ' + k + ' ' + x.name); }}"
    )
}

#[test]
fn modules_are_counted_and_charged_at_least_4096_bytes() {
    let bytes = js(&add_module());
    let mut t = later(&format!(
        "var bytes = {bytes};
        {}
        try {{ WebAssembly.validate(bytes); console.log('validate still works'); }} catch (x) {{ console.log('validate ' + x.name); }}",
        count_until_error("modules", "new WebAssembly.Module(bytes)")
    ));
    t.p.script.as_mut().expect("engine").set_wasm_caps(|c| c.modules = 7);
    t.step(5.0);
    assert_eq!(t.logs(), vec!["modules 7 RangeError", "validate still works"], "{:?}", t.log);

    // a tiny module is charged 4096 bytes, not its length
    let mut t = later(&format!("var bytes = {bytes}; {}", count_until_error("bytes", "new WebAssembly.Module(bytes)")));
    t.p.script.as_mut().expect("engine").set_wasm_caps(|c| c.module_bytes = 4096 * 5);
    t.step(5.0);
    assert_eq!(t.logs(), vec!["bytes 5 RangeError"], "{:?}", t.log);
}

#[test]
fn instances_are_capped() {
    let mut t = later(&format!(
        "var m = new WebAssembly.Module({});
        {}
        WebAssembly.instantiate(m).catch(function (x) {{ console.log('async ' + x.name); }});",
        js(&add_module()),
        count_until_error("instances", "new WebAssembly.Instance(m)")
    ));
    t.p.script.as_mut().expect("engine").set_wasm_caps(|c| c.instances = 9);
    t.step(5.0);
    t.step(6.0);
    assert_eq!(t.logs(), vec!["instances 9 RangeError", "async RangeError"], "{:?}", t.log);
}

#[test]
fn externref_handles_are_capped() {
    let mut t = later(&format!(
        "var tab = new WebAssembly.Table({{ element: 'externref', initial: 1 }}, null);
        var keep = {{}};
        tab.set(0, keep);
        {}
        tab.set(0, keep);
        console.log('known values still go ' + (tab.get(0) === keep));",
        count_until_error("externs", "tab.set(0, {})")
    ));
    t.p.script.as_mut().expect("engine").set_wasm_caps(|c| c.externs = 30);
    t.step(5.0);
    assert_eq!(t.logs(), vec!["externs 29 RangeError", "known values still go true"], "{:?}", t.log);
}

#[test]
fn memories_tables_globals_and_functions_are_capped() {
    let mut t = later(&format!(
        "var W = WebAssembly, m = new W.Module({});
        {}
        {}
        {}
        {}",
        js(&add_module()),
        count_until_error("memories", "new W.Memory({ initial: 0 })"),
        count_until_error("tables", "new W.Table({ element: 'anyfunc', initial: 0 })"),
        count_until_error("globals", "new W.Global({ value: 'i32' }, 1)"),
        count_until_error("functions", "new W.Instance(m).exports.add")
    ));
    t.p.script.as_mut().expect("engine").set_wasm_caps(|c| {
        c.objects = 4;
        c.funcs = 6;
    });
    t.step(5.0);
    assert_eq!(
        t.logs(),
        vec!["memories 4 RangeError", "tables 4 RangeError", "globals 4 RangeError", "functions 6 RangeError"],
        "{:?}",
        t.log
    );
}

#[test]
fn failing_instantiations_make_no_host_functions() {
    // imports a function and a memory of at least 2 pages; exports a caller of the function
    let m = module(vec![
        sec(1, vec![func_type(&[], &[I32])]),
        sec(2, vec![import("env", "f", &[0, 0]), import("env", "mem", &[2, 0, 2])]),
        sec(3, vec![leb(0)]),
        sec(7, vec![export("call", 0, 1)]),
        sec(10, vec![body(&[], &[0x10, 0])]),
    ]);
    let mut t = later(&format!(
        "var W = WebAssembly, m = new W.Module({});
        var small = new W.Memory({{ initial: 1 }}), big = new W.Memory({{ initial: 2 }});
        var links = 0, other = 0;
        for (var i = 0; i < 50; i++) {{
            try {{ new W.Instance(m, {{ env: {{ f: function () {{ return i; }}, mem: small }} }}); }}
            catch (x) {{ if (x instanceof W.LinkError) links++; else {{ other++; console.log(x.name + ' ' + x.message); }} }}
            try {{ new W.Instance(m, {{ env: {{ f: function () {{ return i; }} }} }}); }}
            catch (x) {{ if (x instanceof W.LinkError) links++; else other++; }}
        }}
        console.log('links ' + links + ' other ' + other);
        var a = new W.Instance(m, {{ env: {{ f: function () {{ return 7; }}, mem: big }} }}).exports;
        var b = new W.Instance(m, {{ env: {{ f: function () {{ return 8; }}, mem: big }} }}).exports;
        console.log('calls ' + a.call() + ' ' + b.call() + ' ' + (a.call !== b.call));",
        js(&m)
    ));
    // three function numbers: one spare host function, then one per live instance and its export
    t.p.script.as_mut().expect("engine").set_wasm_caps(|c| c.funcs = 5);
    t.step(5.0);
    assert_eq!(t.logs(), vec!["links 100 other 0", "calls 7 8 true"], "{:?}", t.log);
}

#[test]
fn code_over_the_budget_is_a_range_error_at_its_first_call() {
    assert_eq!(super::natives_wasm::Caps::default().code_bytes, 512 << 20);
    // the same function exported, and run as the start function
    let start = module(vec![
        sec(1, vec![func_type(&[], &[])]),
        sec(3, vec![leb(0)]),
        (8, leb(0)),
        sec(10, vec![body(&[], &[0x01])]),
    ]);
    let mut t = later(&format!(
        "var W = WebAssembly, m = new W.Module({}), s = new W.Module({});
        var inst = new W.Instance(m);
        console.log('instantiated without translating');
        try {{ inst.exports.add(1, 2); console.log('no limit'); }} catch (x) {{ console.log('call ' + x.name + ' ' + /translated code/.test(x.message)); }}
        try {{ inst.exports.add(1, 2); }} catch (x) {{ console.log('again ' + x.name); }}
        try {{ new W.Instance(s); console.log('no limit'); }} catch (x) {{ console.log('start ' + x.name); }}
        W.instantiate(s).catch(function (x) {{ console.log('async ' + x.name); }});",
        js(&add_module()),
        js(&start)
    ));
    t.p.script.as_mut().expect("engine").set_wasm_caps(|c| c.code_bytes = 1);
    t.step(5.0);
    t.step(6.0);
    assert_eq!(
        t.logs(),
        vec!["instantiated without translating", "call RangeError true", "again RangeError", "start RangeError", "async RangeError"],
        "{:?}",
        t.log
    );

    // within the budget the same calls run
    let mut t = later(&format!("console.log(new WebAssembly.Instance(new WebAssembly.Module({})).exports.add(1, 2));", js(&add_module())));
    t.p.script.as_mut().expect("engine").set_wasm_caps(|c| c.code_bytes = 1 << 20);
    t.step(5.0);
    assert_eq!(t.logs(), vec!["3"], "{:?}", t.log);
}
