//! J-E part C: runtimes on many threads, and stopping one from another thread.

use invisium_js::{ErrorKind, Limits, Runtime, Value};
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn big_budget() -> Limits {
    Limits { step_budget: u64::MAX / 4, max_heap_bytes: 1 << 30, ..Limits::default() }
}

#[test]
fn eight_threads_each_with_a_runtime() {
    let src = r#"
        (() => { let out = [];
        for (let r = 0; r < 200; r++) {
            const o = { n: r, s: "x".repeat(r % 50), d: new Date(r * 86400000).toISOString() };
            const j = JSON.parse(JSON.stringify(o));
            const m = /(\d{4})-(\d\d)-(\d\d)/.exec(j.d);
            out.push(m[1] + m[2] + m[3] + j.s.length);
            if (out.length > 50) out = out.slice(25);
        }
        return out.join(",").length; })()
    "#;
    let handles: Vec<_> = (0..8)
        .map(|t| {
            std::thread::spawn(move || {
                let mut rt = Runtime::new(Limits::default());
                let mut last = Value::Undefined;
                for _ in 0..5 {
                    last = rt.eval(src, "t.js").expect("runs");
                    rt.gc();
                }
                let v = rt.eval(&format!("{t} + 1"), "t.js").unwrap();
                (last, v)
            })
        })
        .collect();
    let mut firsts = Vec::new();
    for (t, h) in handles.into_iter().enumerate() {
        let (last, v) = h.join().expect("thread ok");
        assert_eq!(v, Value::Number(t as f64 + 1.0));
        firsts.push(last);
    }
    assert!(firsts.windows(2).all(|w| w[0] == w[1]), "{:?}", firsts);
}

/// Runs `src` on a fresh thread's runtime, interrupts it after `after`, and checks it stopped
/// promptly, `finally` did not run, and `1+1` works afterwards.
fn stop_from_outside(src: &'static str) {
    stop_within(src, Duration::from_millis(100));
}

fn stop_within(src: &'static str, max_lag: Duration) {
    let (htx, hrx) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let mut rt = Runtime::new(big_budget());
        rt.eval("var finallyRan = false;", "setup.js").unwrap();
        htx.send(rt.interrupt_handle()).unwrap();
        let r = rt.eval(src, "loop.js");
        let stopped_at = Instant::now();
        assert!(rt.interrupted());
        let finally_ran = rt.eval("finallyRan", "check.js");
        rt.clear_interrupt();
        let finally_ran_after = rt.eval("finallyRan", "check.js").unwrap();
        let two = rt.eval("1+1", "check.js").unwrap();
        (r.map(|_| ()), stopped_at, finally_ran.is_err(), finally_ran_after, two)
    });
    let handle = hrx.recv().unwrap();
    std::thread::sleep(Duration::from_millis(150));
    let asked = Instant::now();
    handle.interrupt();
    let (r, stopped_at, blocked_while_set, finally_ran, two) = worker.join().unwrap();
    let e = r.expect_err("interrupted");
    assert!(e.is_interrupt(), "{:?}", e);
    assert_eq!(e.kind, ErrorKind::Interrupted);
    let lag = stopped_at.saturating_duration_since(asked);
    assert!(lag < max_lag, "{src}: stopped {:?} after the request", lag);
    assert!(blocked_while_set, "a still-interrupted runtime must refuse to run");
    assert_eq!(finally_ran, Value::Bool(false), "{src}");
    assert_eq!(two, Value::Number(2.0));
}

#[test]
fn interrupt_endless_for() {
    stop_from_outside("for(;;){}");
}

#[test]
fn interrupt_while_in_try_finally() {
    stop_from_outside("try { let i = 0; while (true) { i++; } } catch (e) { finallyRan = 'caught'; } finally { finallyRan = true; }");
}

#[test]
fn interrupt_long_regex() {
    // The matcher looks at the interrupt flag every few thousand steps
    stop_within("try { /^(a+)+$/.test('a'.repeat(40) + 'b'); } finally { finallyRan = true; }", Duration::from_millis(100));
}

#[test]
fn interrupt_native_loops() {
    stop_from_outside("try { const a = new Array(3e6).fill(1); for (;;) { a.indexOf(2); a.sort(); a.map(x => x); } } finally { finallyRan = true; }");
}

#[test]
fn interrupt_keeps_queued_jobs() {
    let mut rt = Runtime::new(big_budget());
    rt.eval("var log = []; Promise.resolve().then(() => log.push('a')); Promise.resolve().then(() => log.push('b'));", "q.js").unwrap();
    let h = rt.interrupt_handle();
    h.interrupt();
    let e = rt.run_jobs().expect_err("interrupted");
    assert!(e.is_interrupt());
    assert!(rt.has_pending_jobs());
    rt.clear_interrupt();
    rt.run_jobs().unwrap();
    let v = rt.eval("log.join()", "q.js").unwrap();
    assert_eq!(rt.to_string_lossy(v), "a,b");
}

#[test]
fn interrupt_stops_promise_reactions() {
    let (htx, hrx) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let mut rt = Runtime::new(big_budget());
        rt.eval("var after = 0; (async () => { try { await null; for(;;){} } finally { after = 1; } })(); Promise.resolve().then(() => { after = 2; });", "p.js").unwrap();
        htx.send(rt.interrupt_handle()).unwrap();
        let r = rt.run_jobs();
        rt.clear_interrupt();
        let after = rt.eval("after", "p.js").unwrap();
        (r.is_err_and(|e| e.is_interrupt()), after, rt.has_pending_jobs())
    });
    let h = hrx.recv().unwrap();
    std::thread::sleep(Duration::from_millis(100));
    h.interrupt();
    let (stopped, after, pending) = worker.join().unwrap();
    assert!(stopped);
    assert_eq!(after, Value::Number(0.0));
    assert!(pending, "the reaction queued behind the loop stays queued");
}

#[test]
fn interrupt_large_sorts() {
    stop_from_outside("try { const a = []; for (let i = 0; i < 2e6; i++) a.push('k' + ((i * 7919) % 2e6)); for (;;) { a.sort(); a.reverse(); } } finally { finallyRan = true; }");
    stop_from_outside("try { const f = new Float64Array(8e6); for (let i = 0; i < f.length; i++) f[i] = (i * 7919) % 1e6; for (;;) { f.sort(); f.reverse(); } } finally { finallyRan = true; }");
    stop_from_outside("try { const b = new BigInt64Array(4e6); for (let i = 0; i < b.length; i++) b[i] = BigInt((i * 7919) % 1e6); for (;;) { b.sort(); b.reverse(); } } finally { finallyRan = true; }");
}

#[test]
fn interrupt_caught_by_no_native() {
    // a typed-array define whose valueOf loops: the native swallowing the failure must not
    // let `catch` run
    stop_from_outside("try { Object.defineProperty(new Uint8Array(1), 0, { value: { valueOf() { for (;;) {} } } }); } catch (e) { finallyRan = 'caught'; } finally { finallyRan = true; }");
}

#[test]
fn keys_of_a_huge_shared_view() {
    // under the heap limit: refused up front
    let mut rt = Runtime::new(Limits::default());
    let bytes: invisium_js::SharedBytes = std::rc::Rc::new(std::cell::RefCell::new(vec![0u8; 256 << 20]));
    let b = rt.new_shared_array_buffer(bytes);
    let g = rt.global();
    rt.set(g, "big", b).unwrap();
    for src in ["Object.keys(new Uint8Array(big)).length", "for (const k in new Uint8Array(big)) {}", "JSON.stringify(new Uint8Array(big)).length", "Object.entries(new Uint8Array(big))", "Array.from(new Uint8Array(big)).length", "[...new Uint8Array(big)].length", "new Float64Array(new Uint8Array(big)).length"] {
        let e = rt.eval(src, "t.js").unwrap_err();
        assert!(matches!(e.kind, ErrorKind::OutOfMemory | ErrorKind::Thrown), "{src}: {e:?}");
    }
    assert_eq!(rt.eval("1+1", "t.js").unwrap(), Value::Number(2.0));
    // with room to spare in the heap: the key listing can be interrupted
    stop_from_outside("try { const u = new Uint8Array(new ArrayBuffer(8 << 20)); Object.keys(u); } finally { finallyRan = true; }");
}

#[test]
fn interrupt_clone_of_many_numbers() {
    stop_from_outside("try { const a = new Array(1e7).fill(1.5); for (;;) structuredClone(a); } finally { finallyRan = true; }");
    let (htx, hrx) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let mut rt = Runtime::new(big_budget());
        let v = rt.eval("new Array(5e6).fill(2.5)", "t.js").unwrap();
        htx.send(rt.interrupt_handle()).unwrap();
        struct H;
        impl invisium_js::CloneHost for H {
            fn write_host(&mut self, _: &mut Runtime, _: Value) -> Option<(u32, Vec<u8>)> { None }
            fn read_host(&mut self, _: &mut Runtime, _: u32, _: &[u8]) -> Result<Value, invisium_js::JsError> { Ok(Value::Undefined) }
        }
        let mut n = 0;
        loop {
            match rt.clone_out(v, &[], &mut H) {
                Ok(_) => n += 1,
                Err(invisium_js::CloneFailure::Thrown(e)) => return (n, e.is_interrupt(), Instant::now()),
                Err(e) => panic!("{e:?}"),
            }
        }
    });
    let h = hrx.recv().unwrap();
    std::thread::sleep(Duration::from_millis(150));
    let asked = Instant::now();
    h.interrupt();
    let (_, was_interrupt, at) = worker.join().unwrap();
    assert!(was_interrupt);
    assert!(at.saturating_duration_since(asked) < Duration::from_millis(100));
}
