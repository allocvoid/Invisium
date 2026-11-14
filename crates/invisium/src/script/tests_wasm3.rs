//! `WebAssembly` in pages: streaming from `blob:` addresses, limits and hostile modules.

use super::tests_wasm::{body, export, func_type, i32c, import, js, leb, module, page, sec, I32};
use super::StopHandle;

fn add_module() -> Vec<u8> {
    module(vec![
        sec(1, vec![func_type(&[I32, I32], &[I32])]),
        sec(3, vec![leb(0)]),
        sec(7, vec![export("add", 0, 0)]),
        sec(10, vec![body(&[], &[0x20, 0, 0x20, 1, 0x6a])]),
    ])
}

#[test]
fn streaming_from_blob_addresses_checks_the_type() {
    let mut t = page(&format!(
        "var bytes = {};
        var good = URL.createObjectURL(new Blob([bytes], {{ type: 'application/wasm' }}));
        var bad = URL.createObjectURL(new Blob([bytes], {{ type: 'text/plain' }}));
        WebAssembly.instantiateStreaming(fetch(good)).then(function (r) {{ console.log('streamed ' + r.instance.exports.add(20, 22) + ' ' + (r.module instanceof WebAssembly.Module)); }});
        WebAssembly.compileStreaming(fetch(bad)).then(function () {{ console.log('wrong type compiled'); }}, function (x) {{ console.log('wrong type ' + x.name); }});
        fetch(good).then(function (r) {{ return WebAssembly.compileStreaming(r); }}).then(function (m) {{ console.log('from a response ' + WebAssembly.Module.exports(m)[0].name); }});
        WebAssembly.compileStreaming(5).catch(function (x) {{ console.log('not a response ' + x.name); }});
        console.log('sync end');",
        js(&add_module())
    ));
    for now in [5.0, 10.0, 20.0, 30.0] {
        t.step(now);
    }
    assert_eq!(t.errors(), Vec::<&String>::new(), "{:?}", t.log);
    let mut logs = t.logs();
    assert_eq!(logs[0], "sync end");
    logs.sort();
    assert_eq!(logs, vec!["from a response add", "not a response TypeError", "streamed 42 true", "sync end", "wrong type TypeError"]);
}

#[test]
fn deep_recursion_and_reentry_are_range_errors_and_the_page_goes_on() {
    // rec(n) = n == 0 ? 0 : rec(n - 1) + 1
    let mut rec = vec![0x20, 0, 0x04, I32, 0x20, 0];
    rec.extend(i32c(1));
    rec.extend([0x6b, 0x10, 0]);
    rec.extend(i32c(1));
    rec.extend([0x6a, 0x05]);
    rec.extend(i32c(0));
    rec.push(0x0b);
    let deep = module(vec![
        sec(1, vec![func_type(&[I32], &[I32])]),
        sec(3, vec![leb(0)]),
        sec(7, vec![export("rec", 0, 0)]),
        sec(10, vec![body(&[], &rec)]),
    ]);
    let reenter = module(vec![
        sec(1, vec![func_type(&[I32], &[I32])]),
        sec(2, vec![import("env", "again", &[0, 0])]),
        sec(3, vec![leb(0)]),
        sec(7, vec![export("go", 0, 1)]),
        sec(10, vec![body(&[], &[0x20, 0, 0x10, 0])]),
    ]);
    let mut t = page(&format!(
        "var r = new WebAssembly.Instance(new WebAssembly.Module({})).exports;
        console.log('shallow ' + r.rec(1000));
        try {{ r.rec(100000); }} catch (x) {{ console.log('deep ' + x.name); }}
        console.log('again ' + r.rec(10));
        var e = new WebAssembly.Instance(new WebAssembly.Module({}), {{ env: {{ again: function (n) {{ return n === 0 ? 0 : e.go(n - 1) + 1; }} }} }}).exports;
        console.log('reentry ' + e.go(10));
        try {{ e.go(100000); }} catch (x) {{ console.log('deep reentry ' + x.name); }}
        console.log('reentry again ' + e.go(5));
        setTimeout(function () {{ console.log('timer ran'); }}, 1);",
        js(&deep),
        js(&reenter)
    ));
    t.step(5.0);
    assert_eq!(t.errors(), Vec::<&String>::new(), "{:?}", t.log);
    assert_eq!(
        t.logs(),
        vec!["shallow 1000", "deep RangeError", "again 10", "reentry 10", "deep reentry RangeError", "reentry again 5", "timer ran"]
    );
}

#[test]
fn memory_over_the_limit_is_a_range_error() {
    let mut t = page(
        "try { new WebAssembly.Memory({ initial: 40000 }); } catch (x) { console.log('initial ' + x.name); }
        var m = new WebAssembly.Memory({ initial: 1 });
        try { m.grow(40000); } catch (x) { console.log('grow ' + x.name + ' ' + m.buffer.byteLength); }
        try { new WebAssembly.Memory({ initial: 70000 }); } catch (x) { console.log('over 4 GiB ' + x.name); }
        try { new WebAssembly.Memory({ initial: -1 }); } catch (x) { console.log('negative ' + x.name); }
        try { new WebAssembly.Table({ element: 'anyfunc', initial: 4294967295 }); } catch (x) { console.log('table ' + x.name); }",
    );
    t.step(1.0);
    assert_eq!(t.errors(), Vec::<&String>::new(), "{:?}", t.log);
    assert_eq!(t.logs(), vec!["initial RangeError", "grow RangeError 65536", "over 4 GiB RangeError", "negative TypeError", "table RangeError"]);
}

#[test]
fn a_spinning_module_is_stopped_from_another_thread() {
    // (func (export "spin") (loop br 0))
    let spin = module(vec![
        sec(1, vec![func_type(&[], &[])]),
        sec(3, vec![leb(0)]),
        sec(7, vec![export("spin", 0, 0)]),
        sec(10, vec![body(&[], &[0x03, 0x40, 0x0c, 0, 0x0b])]),
    ]);
    let mut t = page(&format!(
        "var e = new WebAssembly.Instance(new WebAssembly.Module({})).exports;
        window.onerror = function () {{ console.log('onerror'); }};
        setTimeout(function () {{
            console.log('spinning');
            try {{ e.spin(); }} catch (x) {{ console.log('caught ' + x); }}
            console.log('after');
        }}, 10);
        setTimeout(function () {{ console.log('later timer'); }}, 50);",
        js(&spin)
    ));
    let h = StopHandle::new();
    t.p.script.as_mut().expect("engine").attach_stop(&h);
    let h2 = h.clone();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(150));
        h2.stop();
    });
    t.step(20.0);
    stopper.join().expect("stopper");
    t.step(100.0);
    assert_eq!(t.logs(), vec!["spinning"], "{:?}", t.log);
    assert!(t.log.iter().all(|l| !l.contains("Uncaught")), "{:?}", t.log);
    assert_eq!(t.log.iter().filter(|l| l.contains("script was stopped")).count(), 1, "{:?}", t.log);
}
