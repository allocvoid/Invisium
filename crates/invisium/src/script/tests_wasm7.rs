//! `WebAssembly` in pages, third pass: link failure decided by the store, imports made only
//! for instances that link, fuel per host entry, the stop race, and the binding's own state.

use super::tests_wasm::{body, export, func_type, import, js, leb, module, page, sec};

/// Imports `env.f: [] -> []` and `env.t` (a funcref table, at least 1); an element segment
/// puts `f` at index 0 of the table, and the start function calls `f`.
fn start_calls_import_module() -> Vec<u8> {
    module(vec![
        sec(1, vec![func_type(&[], &[])]),
        sec(2, vec![import("env", "f", &[0x00, 0]), import("env", "t", &[0x01, 0x70, 0x00, 1])]),
        sec(3, vec![leb(0)]),
        (8, leb(1)),
        sec(9, vec![vec![0x00, 0x41, 0x00, 0x0b, 0x01, 0x00]]),
        sec(10, vec![body(&[], &[0x10, 0])]),
    ])
}

/// Imports `env.f: [] -> []` and exports it again as "f".
fn reexport_module() -> Vec<u8> {
    module(vec![sec(1, vec![func_type(&[], &[])]), sec(2, vec![import("env", "f", &[0x00, 0])]), sec(7, vec![export("f", 0, 0)])])
}

/// Imports `env.f: [] -> []` and a memory of at least 2 pages (so a 1-page memory fails to
/// link after every script-side check passed).
fn needs_big_memory_module() -> Vec<u8> {
    module(vec![
        sec(1, vec![func_type(&[], &[])]),
        sec(2, vec![import("env", "f", &[0x00, 0]), import("env", "m", &[0x02, 0x00, 2])]),
    ])
}

/// Imports `env.g` (an immutable externref global), then `env.f: [] -> []`; exports "g".
fn extern_global_module() -> Vec<u8> {
    module(vec![
        sec(1, vec![func_type(&[], &[])]),
        sec(2, vec![import("env", "g", &[0x03, 0x6f, 0x00]), import("env", "f", &[0x00, 0])]),
        sec(7, vec![export("g", 3, 0)]),
    ])
}

#[test]
fn an_externref_global_import_makes_no_handle_for_a_failing_instantiation() {
    let mut t = page(&format!(
        "var m = new WebAssembly.Module({}), links = 0, other = 0;
        setTimeout(function () {{
            for (var i = 0; i < 50; i++) {{
                // f is missing: the instantiation fails after g was read
                try {{ new WebAssembly.Instance(m, {{ env: {{ g: {{ n: i }} }} }}); }}
                catch (x) {{ if (x instanceof WebAssembly.LinkError) links++; else {{ other++; console.log(x.name + ' ' + x.message); }} }}
            }}
            var v = {{ n: 'kept' }};
            var e = new WebAssembly.Instance(m, {{ env: {{ g: v, f: function () {{}} }} }}).exports;
            console.log('links ' + links + ' other ' + other + ' ' + (e.g.value === v));
        }}, 1);",
        js(&extern_global_module())
    ));
    t.p.script.as_mut().expect("engine").set_wasm_caps(|c| c.externs = 3);
    t.step(1.0);
    assert_eq!(t.logs(), vec!["links 50 other 0 true"], "{:?}", t.log);
}

#[test]
fn a_link_error_thrown_by_a_start_function_keeps_its_host_functions() {
    let mut t = page(&format!(
        "var tab = new WebAssembly.Table({{ element: 'anyfunc', initial: 1 }});
        try {{
            new WebAssembly.Instance(new WebAssembly.Module({}), {{ env: {{ t: tab, f: function () {{
                console.log('first');
                throw new WebAssembly.LinkError('forged');
            }} }} }});
        }} catch (x) {{ console.log('caught ' + x.name + ' ' + x.message); }}
        var kept = tab.get(0);
        // one instantiation that fails to link and one that links, both with an import of
        // the same type: neither may take over the kept host function
        var mem = new WebAssembly.Memory({{ initial: 1 }});
        try {{ new WebAssembly.Instance(new WebAssembly.Module({}), {{ env: {{ m: mem, f: function () {{ console.log('failed'); }} }} }}); }}
        catch (x) {{ console.log('link ' + x.name); }}
        var later = new WebAssembly.Instance(new WebAssembly.Module({}), {{ env: {{ f: function () {{ console.log('later'); }} }} }}).exports.f;
        try {{ kept(); }} catch (x) {{ console.log('kept threw ' + x.message); }}
        later();",
        js(&start_calls_import_module()),
        js(&needs_big_memory_module()),
        js(&reexport_module())
    ));
    t.step(1.0);
    assert_eq!(t.errors(), Vec::<&String>::new(), "{:?}", t.log);
    assert_eq!(
        t.logs(),
        vec!["first", "caught LinkError forged", "link LinkError", "first", "kept threw forged", "later"],
        "{:?}",
        t.log
    );
}

/// `(func (export "burn") (param i32) (loop local.get 0 i32.const 1 i32.sub local.tee 0 br_if 0))`:
/// about one tick of fuel per count.
fn burn_module() -> Vec<u8> {
    module(vec![
        sec(1, vec![func_type(&[0x7f], &[])]),
        sec(3, vec![leb(0)]),
        sec(7, vec![export("burn", 0, 0)]),
        sec(10, vec![body(&[], &[0x03, 0x40, 0x20, 0, 0x41, 1, 0x6b, 0x22, 0, 0x0d, 0, 0x0b])]),
    ])
}

fn uncaught(t: &super::tests::T, what: &str) -> usize {
    t.log.iter().filter(|l| l.contains(&format!("Uncaught {what}"))).count()
}

#[test]
fn fuel_is_a_budget_per_host_entry() {
    let mut t = page(&format!(
        "var burn = new WebAssembly.Instance(new WebAssembly.Module({})).exports.burn;
        setTimeout(function () {{
            console.log('start');
            // each call stays under the budget; together they do not
            try {{ for (var i = 0; i < 100; i++) {{ burn(600000); console.log('call ' + i); }} }}
            catch (x) {{ console.log('caught ' + x); }}
            console.log('after');
        }}, 1);
        setTimeout(function () {{
            burn(1500000);
            Promise.resolve().then(function () {{ burn(1500000); console.log('job'); }});
            console.log('fresh');
        }}, 2);",
        js(&burn_module())
    ));
    t.p.script.as_mut().expect("engine").set_wasm_caps(|c| c.fuel = 2_000_000);
    t.step(1.0);
    t.step(2.0);
    assert_eq!(t.logs(), vec!["start", "call 0", "call 1", "call 2", "fresh", "job"], "{:?}", t.log);
    assert_eq!(uncaught(&t, "script ran too long and was stopped"), 1, "{:?}", t.log);
    assert!(!t.p.script.as_ref().expect("engine").stopped());
}

#[test]
fn a_stop_that_races_the_fuel_clear_is_not_lost() {
    use invisium_js::ErrorKind;
    use std::sync::atomic::Ordering;
    let mut t = page("setTimeout(function () { console.log('timer'); }, 5);");
    {
        let e = t.p.script.as_mut().expect("engine");
        // WebAssembly ran out of fuel (the runtime interrupted to end the script), and a stop
        // handle raised its flag right after the engine looked for one
        e.cx.wasm.borrow_mut().abort = Some(ErrorKind::StepBudget);
        e.rt.interrupt_handle().interrupt();
        e.wasm_stop.store(true, Ordering::SeqCst);
        assert_eq!(e.take_abort(), None, "a stop is not 'ran too long'");
        assert!(e.rt.interrupted(), "the clear must not wipe the stop's interrupt");
    }
    t.step(10.0);
    assert!(t.logs().is_empty(), "{:?}", t.log);
    assert_eq!(t.log.iter().filter(|l| l.contains("script was stopped")).count(), 1, "{:?}", t.log);
    assert_eq!(uncaught(&t, ""), 0, "{:?}", t.log);
    assert!(t.p.script.as_ref().expect("engine").stopped());
}

#[test]
fn a_stop_from_another_thread_survives_the_fuel_clear() {
    use invisium_js::ErrorKind;
    use std::sync::atomic::Ordering;
    let mut t = page("var x = 1;");
    let e = t.p.script.as_mut().expect("engine");
    for _ in 0..300 {
        e.rt.clear_interrupt();
        e.wasm_stop.store(false, Ordering::SeqCst);
        let h = super::StopHandle::new();
        e.attach_stop(&h);
        e.cx.wasm.borrow_mut().abort = Some(ErrorKind::StepBudget);
        e.rt.interrupt_handle().interrupt();
        let stopper = std::thread::spawn(move || h.stop());
        let _ = e.take_abort();
        stopper.join().expect("stopper");
        assert!(e.rt.interrupted() && e.stop_requested());
    }
}

#[test]
fn running_out_of_script_heap_inside_an_import_cannot_be_caught() {
    let mut t = page(&format!(
        "var e = new WebAssembly.Instance(new WebAssembly.Module({}), {{ env: {{ f: function () {{
            var keep = [];
            try {{ for (;;) keep.push(new ArrayBuffer(8 << 20)); }} catch (x) {{ console.log('caught in import ' + x); }}
        }} }} }}).exports;
        window.onerror = function () {{ console.log('onerror'); }};
        setTimeout(function () {{
            console.log('calling');
            try {{ e.go(); }} catch (x) {{ console.log('caught ' + x); }} finally {{ console.log('finally'); }}
            console.log('after');
        }}, 1);
        setTimeout(function () {{ console.log('later ' + (e.go.length)); }}, 2);",
        js(&import_module())
    ));
    t.step(1.0);
    t.step(2.0);
    assert_eq!(t.logs(), vec!["calling", "later 0"], "{:?}", t.log);
    assert_eq!(uncaught(&t, "script used too much memory and was stopped"), 1, "{:?}", t.log);
    assert!(!t.p.script.as_ref().expect("engine").stopped());
}

/// Imports `env.f: [] -> []`; exports "go", which calls it.
fn import_module() -> Vec<u8> {
    module(vec![
        sec(1, vec![func_type(&[], &[])]),
        sec(2, vec![import("env", "f", &[0, 0])]),
        sec(3, vec![leb(0)]),
        sec(7, vec![export("go", 0, 1)]),
        sec(10, vec![body(&[], &[0x10, 0])]),
    ])
}

/// Imports `env.f: [] -> []`; its start function calls it.
fn start_import_module() -> Vec<u8> {
    module(vec![
        sec(1, vec![func_type(&[], &[])]),
        sec(2, vec![import("env", "f", &[0, 0])]),
        sec(3, vec![leb(0)]),
        (8, leb(1)),
        sec(10, vec![body(&[], &[0x10, 0])]),
    ])
}

/// `n` empty functions `[] -> []`, exported as "f0", "f1", ...
fn exports_module(n: u32) -> Vec<u8> {
    module(vec![
        sec(1, vec![func_type(&[], &[])]),
        sec(3, (0..n).map(|_| leb(0)).collect()),
        sec(7, (0..n).map(|i| export(&format!("f{i}"), 0, i)).collect()),
        sec(10, (0..n).map(|_| body(&[], &[])).collect()),
    ])
}

#[test]
fn an_instance_counts_before_its_start_function_runs() {
    let mut t = page(&format!(
        "setTimeout(function () {{
            var inner = new WebAssembly.Module({});
            new WebAssembly.Instance(new WebAssembly.Module({}), {{ env: {{ f: function () {{
                try {{ new WebAssembly.Instance(inner); console.log('inner made'); }} catch (x) {{ console.log('inner ' + x.name); }}
            }} }} }});
            console.log('outer made');
            try {{ new WebAssembly.Instance(inner); }} catch (x) {{ console.log('after ' + x.name); }}
        }}, 1);",
        js(&module(vec![])),
        js(&start_import_module())
    ));
    t.p.script.as_mut().expect("engine").set_wasm_caps(|c| c.instances = 1);
    t.step(1.0);
    assert_eq!(t.logs(), vec!["inner RangeError", "outer made", "after RangeError"], "{:?}", t.log);
}

#[test]
fn exports_over_the_cap_take_no_numbers() {
    let mut t = page(&format!(
        "setTimeout(function () {{
            try {{ new WebAssembly.Instance(new WebAssembly.Module({})); console.log('three made'); }} catch (x) {{ console.log('three ' + x.name); }}
            var e = new WebAssembly.Instance(new WebAssembly.Module({})).exports;
            console.log('two ' + Object.keys(e).length + ' ' + e.f0.name + ' ' + e.f1.name);
        }}, 1);",
        js(&exports_module(3)),
        js(&exports_module(2))
    ));
    t.p.script.as_mut().expect("engine").set_wasm_caps(|c| c.funcs = 2);
    t.step(1.0);
    assert_eq!(t.logs(), vec!["three RangeError", "two 2 0 1"], "{:?}", t.log);
}

/// `(func (export "add") (param i32 i32) (result i32) local.get 0 local.get 1 i32.add)`
fn add_module() -> Vec<u8> {
    module(vec![
        sec(1, vec![func_type(&[0x7f, 0x7f], &[0x7f])]),
        sec(3, vec![leb(0)]),
        sec(7, vec![export("add", 0, 0)]),
        sec(10, vec![body(&[], &[0x20, 0, 0x20, 1, 0x6a])]),
    ])
}

#[test]
fn the_binding_does_not_use_what_the_page_patched() {
    let mut t = page(&format!(
        "var bytes = {}, RealTypeError = TypeError, RealRangeError = RangeError;
        var resp = new Response(bytes, {{ headers: {{ 'content-type': ' Application/Wasm ; charset=binary' }} }});
        String.prototype.indexOf = String.prototype.slice = String.prototype.replace = String.prototype.trim = function () {{ throw new Error('string method used'); }};
        // Headers (not the binding) lower-cases the name it is asked for
        var lower0 = String.prototype.toLowerCase;
        String.prototype.toLowerCase = function () {{ if (String(this) !== 'content-type') throw new Error('toLowerCase used'); return lower0.call(this); }};
        Array = function () {{ throw new Error('Array used'); }};
        Math.trunc = function () {{ throw new Error('trunc used'); }};
        isFinite = function () {{ throw new Error('isFinite used'); }};
        TypeError = function () {{ console.log('TypeError used'); }};
        RangeError = function () {{ console.log('RangeError used'); }};
        var then0 = Promise.prototype.then, seen = 0;
        WebAssembly.instantiateStreaming(resp).then(function (r) {{
            console.log('add ' + r.instance.exports.add(2, 3));
            console.log('memory ' + new WebAssembly.Memory({{ initial: 1.7 }}).buffer.byteLength);
            try {{ new WebAssembly.Memory({{ initial: -1 }}); }} catch (x) {{ console.log('bad ' + (x instanceof RealTypeError)); }}
            try {{ new WebAssembly.Memory({{ initial: 70000 }}); }} catch (x) {{ console.log('big ' + (x instanceof RealRangeError)); }}
            try {{ new WebAssembly.Global({{ value: 'toString' }}); }} catch (x) {{ console.log('global ' + (x instanceof RealTypeError)); }}
            var reads = 0;
            var g = new WebAssembly.Global({{ value: {{ toString: function () {{ return reads++ ? 'f64' : 'i32'; }} }}, mutable: true }}, 7.5);
            console.log('global ' + g.value + ' ' + reads);
            Promise.prototype.then = function (a, b) {{ seen++; return then0.call(this, a, b); }};
            var p = WebAssembly.compile(bytes);
            then0.call(p, function (m) {{ console.log('compiled ' + (m instanceof WebAssembly.Module) + ' seen ' + seen); }});
        }}, function (x) {{ console.log('failed ' + x); }});",
        js(&add_module())
    ));
    t.step(1.0);
    t.step(2.0);
    assert_eq!(
        t.logs(),
        vec!["add 5", "memory 65536", "bad true", "big true", "global true", "global 7 1", "compiled true seen 0"],
        "{:?}",
        t.log
    );
}
