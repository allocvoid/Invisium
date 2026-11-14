//! `WebAssembly` in pages: run time (fuel), stops inside imports and start functions, and
//! buffers script detached itself.

use super::tests::T;
use super::tests_wasm::{body, export, func_type, import, js, leb, module, page, sec};
use super::StopHandle;

/// `(func $spin (loop br 0))`, exported as "spin"; with `start`, also the start function.
fn spin_module(start: bool) -> Vec<u8> {
    let mut s = vec![sec(1, vec![func_type(&[], &[])]), sec(3, vec![leb(0)]), sec(7, vec![export("spin", 0, 0)])];
    if start {
        s.push((8, leb(0)));
    }
    s.push(sec(10, vec![body(&[], &[0x03, 0x40, 0x0c, 0, 0x0b])]));
    module(s)
}

/// Imports `env.f: [] -> []`; exports "go", which calls it; with `start`, `go` is also the
/// start function.
fn import_module(start: bool) -> Vec<u8> {
    let mut s = vec![
        sec(1, vec![func_type(&[], &[])]),
        sec(2, vec![import("env", "f", &[0, 0])]),
        sec(3, vec![leb(0)]),
        sec(7, vec![export("go", 0, 1)]),
    ];
    if start {
        s.push((8, leb(1)));
    }
    s.push(sec(10, vec![body(&[], &[0x10, 0])]));
    module(s)
}

fn ran_too_long(t: &T) -> usize {
    t.log.iter().filter(|l| l.contains("Uncaught script ran too long and was stopped")).count()
}

#[test]
fn an_endless_loop_runs_out_of_fuel_like_the_step_budget() {
    let mut t = page(&format!(
        "var spin = {}, nested = {};
        window.onerror = function () {{ console.log('onerror'); }};
        setTimeout(function () {{
            var e = new WebAssembly.Instance(new WebAssembly.Module(spin)).exports;
            console.log('spinning');
            try {{ e.spin(); }} catch (x) {{ console.log('caught ' + x); }} finally {{ console.log('finally'); }}
            console.log('after');
        }}, 1);
        setTimeout(function () {{
            console.log('start');
            try {{ new WebAssembly.Instance(new WebAssembly.Module(nested)); }} catch (x) {{ console.log('caught ' + x); }}
        }}, 2);
        setTimeout(function () {{
            // wasm -> script -> wasm: the inner call shares the outer budget
            var inner = new WebAssembly.Instance(new WebAssembly.Module(spin)).exports;
            var e = new WebAssembly.Instance(new WebAssembly.Module({}), {{ env: {{ f: function () {{
                try {{ inner.spin(); }} catch (x) {{ console.log('caught inside ' + x); }}
            }} }} }}).exports;
            console.log('nested');
            try {{ e.go(); }} catch (x) {{ console.log('caught ' + x); }}
        }}, 3);
        setTimeout(function () {{ console.log('later timer ' + new WebAssembly.Instance(new WebAssembly.Module(spin)).exports.spin.length); }}, 4);",
        js(&spin_module(false)),
        js(&spin_module(true)),
        js(&import_module(false))
    ));
    t.p.script.as_mut().expect("engine").set_wasm_caps(|c| c.fuel = 2_000_000);
    for now in [1.0, 2.0, 3.0, 4.0] {
        t.step(now);
    }
    assert_eq!(t.logs(), vec!["spinning", "start", "nested", "later timer 0"], "{:?}", t.log);
    assert_eq!(ran_too_long(&t), 3, "{:?}", t.log);
    assert!(t.log.iter().all(|l| !l.contains("script was stopped") && !l.contains("RuntimeError")), "{:?}", t.log);
    assert!(!t.p.script.as_ref().expect("engine").stopped());
}

fn stop_after(t: &mut T, ms: u64, until: f64) {
    let h = StopHandle::new();
    t.p.script.as_mut().expect("engine").attach_stop(&h);
    let h2 = h.clone();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(ms));
        h2.stop();
    });
    t.step(until);
    stopper.join().expect("stopper");
    t.step(until + 100.0);
}

fn assert_stopped_once(t: &T) {
    assert!(t.log.iter().all(|l| !l.contains("Uncaught")), "{:?}", t.log);
    assert_eq!(t.log.iter().filter(|l| l.contains("script was stopped")).count(), 1, "{:?}", t.log);
    assert!(t.p.script.as_ref().expect("engine").stopped());
}

#[test]
fn a_stop_inside_an_import_cannot_be_caught() {
    let mut t = page(&format!(
        "var e = new WebAssembly.Instance(new WebAssembly.Module({}), {{ env: {{ f: function () {{
            try {{ for (;;) {{}} }} catch (x) {{ console.log('caught in import'); }}
        }} }} }}).exports;
        setTimeout(function () {{
            console.log('calling');
            try {{ e.go(); }} catch (x) {{ console.log('caught ' + x); }} finally {{ console.log('finally'); }}
        }}, 10);
        setTimeout(function () {{ console.log('later timer'); }}, 50);",
        js(&import_module(false))
    ));
    stop_after(&mut t, 150, 60.0);
    assert_eq!(t.logs(), vec!["calling"], "{:?}", t.log);
    assert_stopped_once(&t);
}

#[test]
fn a_stop_inside_a_start_function_cannot_be_caught() {
    let mut t = page(&format!(
        "var m = new WebAssembly.Module({}), w = new WebAssembly.Module({});
        setTimeout(function () {{
            console.log('instantiating');
            try {{ new WebAssembly.Instance(m); }} catch (x) {{ console.log('caught ' + x); }}
            console.log('after');
        }}, 10);
        setTimeout(function () {{ console.log('later timer'); }}, 50);",
        js(&spin_module(true)),
        js(&import_module(true))
    ));
    stop_after(&mut t, 150, 60.0);
    assert_eq!(t.logs(), vec!["instantiating"], "{:?}", t.log);
    assert_stopped_once(&t);

    // the start function calls a spinning script import
    let mut t = page(&format!(
        "var w = new WebAssembly.Module({});
        setTimeout(function () {{
            console.log('instantiating');
            try {{ WebAssembly.instantiate(w, {{ env: {{ f: function () {{ for (;;) {{}} }} }} }}).catch(function () {{ console.log('rejected'); }}); }}
            catch (x) {{ console.log('caught ' + x); }}
            console.log('after');
        }}, 10);",
        js(&import_module(true))
    ));
    stop_after(&mut t, 150, 60.0);
    assert_eq!(t.logs(), vec!["instantiating"], "{:?}", t.log);
    assert_stopped_once(&t);
}

#[test]
fn a_buffer_script_detached_is_replaced() {
    let mut t = page(
        "var mem = new WebAssembly.Memory({ initial: 1 });
        var b = mem.buffer;
        new Uint8Array(b)[3] = 9;
        try { structuredClone(b, { transfer: [b] }); console.log('transferred'); } catch (x) { console.log('refused ' + x.name); }
        var b2 = mem.buffer;
        console.log('buffer ' + b2.byteLength + ' ' + new Uint8Array(b2)[3] + ' ' + (b2 === mem.buffer) + ' ' + (b.byteLength === 0 ? (b2 !== b) : (b2 === b)));",
    );
    t.step(1.0);
    assert_eq!(t.errors(), Vec::<&String>::new(), "{:?}", t.log);
    let logs = t.logs();
    assert_eq!(logs.len(), 2, "{:?}", t.log);
    assert_eq!(logs[1], "buffer 65536 9 true true", "{:?}", t.log);
}
