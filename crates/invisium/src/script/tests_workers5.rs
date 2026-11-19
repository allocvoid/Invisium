//! Dedicated workers, the second pass (continued): a framed document's stop notices, close()
//! inside a timer, nested clones, the page forgetting a worker that closed itself, blob
//! bytes for the application, transfer lists that must be refused, and terminate() of a
//! worker stuck in WebAssembly or a regular expression.

use super::tests::{join, T};
use super::tests_workers::{texts, Env};
use super::tests_workers2::App;
use crate::script::StopHandle;
use crate::worker::{WorkerScope, WorkerStart};
use std::collections::HashMap;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

fn page(script: &str) -> String {
    format!("<!doctype html><body><script>{script}</script></body>")
}

/// `(module (func (export "spin") (loop br 0)))`
const SPIN_WASM: &str = "[0,97,115,109,1,0,0,0,1,4,1,96,0,0,3,2,1,0,7,8,1,4,115,112,105,110,0,0,10,9,1,7,0,3,64,12,0,11,11]";

fn scope(src: &str, stop: StopHandle) -> WorkerScope {
    let start = WorkerStart { id: 0, url: "https://example.test/w.js".into(), source: src.into(), module: false, name: String::new(), origin: "https://example.test".into(), bitmaps: Default::default() };
    WorkerScope::new(start, stop, Box::new(Env(HashMap::new())), join())
}

#[test]
fn a_navigated_frames_workers_are_reported_by_the_tab() {
    let mut t = T::new("<body><iframe id=f src='https://example.test/f.html'></iframe></body>");
    for r in t.p.take_frame_requests() {
        t.p.frame_loaded(r.node, &r.url, "<script>new Worker('https://example.test/w.js'); console.log('framed made');</script>", false);
    }
    for i in 1..5 {
        t.step(i as f64);
    }
    assert!(t.log.iter().any(|l| l == "log: framed made"), "{:#?}", t.log);
    let reqs = t.p.take_worker_requests();
    assert_eq!(reqs.len(), 1);
    // the frame gets another document: the old one (and its list of notices) is dropped
    t.p.eval("document.getElementById('f').srcdoc = '<p>next</p>';");
    for i in 5..10 {
        t.step(i as f64);
    }
    assert!(reqs[0].stop.is_stopped(), "the frame's worker was not stopped");
    assert_eq!(t.p.take_worker_stops(), vec![reqs[0].id]);
    assert_eq!(t.p.live_workers(), 0);
}

#[test]
fn close_inside_a_timer_ends_the_batch() {
    let mut w = scope(
        "setTimeout(function () { postMessage('a'); close(); postMessage('still this task'); }, 0);
         setTimeout(function () { postMessage('b'); }, 0);
         setInterval(function () { postMessage('c'); }, 0);",
        StopHandle::new(),
    );
    // (the script, then the timers due)
    let out = w.pump(0.0);
    assert_eq!(out.posts.len(), 2);
    assert!(out.closed);
    assert_eq!(out.next_timer_ms, None);
}

#[test]
fn a_clone_started_inside_another_keeps_its_stand_ins_apart() {
    let html = page(
        "var w = new Worker('w.js');
         w.onmessage = function (e) { console.log('got', e.data); };
         var g = { get x() { w.postMessage({ blob: new Blob(['inner']) }); return 1; } };
         w.postMessage({ first: new Blob(['outer']), g: g, last: new Blob(['outer2']) });",
    );
    let w = "onmessage = function (e) {
               var d = e.data, bs = [d.blob, d.first, d.last].filter(Boolean);
               Promise.all(bs.map(function (b) { return b.text(); })).then(function (t) { postMessage(t.join('+') + (d.g ? ' x=' + d.g.x : '')); });
             };";
    let mut app = App::new(&html, &[("w.js", w)]);
    app.expect("log: got inner");
    app.expect("log: got outer+outer2 x=1");
}

#[test]
fn the_page_forgets_a_worker_that_closed_itself() {
    let html = page("var w = new Worker('w.js'); w.onmessage = function (e) { console.log('m', e.data); };");
    let mut app = App::new(&html, &[("w.js", "postMessage('bye'); close();")]);
    app.expect("log: m bye");
    assert!(app.until(2000, |a| !a.closed.is_empty()));
    app.t.p.eval("console.log('before', w._id > 0); new Worker('w.js'); console.log('after', w._id);");
    app.turn();
    assert!(app.has("log: before true") && app.has("log: after 0"), "{:#?}", app.t.log);
}

#[test]
fn a_worker_whose_script_failed_fires_error_and_frees_its_slot() {
    let mut t = T::new(&page("var w = new Worker('w.js'); w.onerror = function (e) { console.log('error', e.type); };"));
    let id = t.p.take_worker_requests()[0].id;
    t.p.worker_failed(id, "404");
    t.step(1.0);
    assert_eq!(t.log, vec!["log: error error"]);
    assert_eq!(t.p.live_workers(), 0);
    t.p.eval("for (var i = 0; i < 16; i++) new Worker('w.js'); console.log('16 more');");
    t.step(2.0);
    assert_eq!(t.log[1], "log: 16 more");
}

#[test]
fn blob_bytes_answers_the_owners_addresses() {
    let mut t = T::new(&page("var u = URL.createObjectURL(new Blob(['importScripts body'], { type: 'text/javascript' })); console.log(u); new Worker(u);"));
    let url = t.log[0].strip_prefix("log: ").unwrap().to_string();
    assert_eq!(t.p.blob_bytes(&url), Some((b"importScripts body".to_vec(), "text/javascript".to_string())));
    assert_eq!(t.p.blob_bytes("blob:https://example.test/00000000-0000-4000-8000-000000000000"), None);
    let id = t.p.take_worker_requests()[0].id;
    assert_eq!(t.p.worker_blob_bytes(id, &url).map(|b| b.0.len()), Some(18));
}

#[test]
fn transfer_lists_that_cannot_be_honoured_detach_nothing() {
    let t = T::new(&page(
        "var w = new Worker('w.js'), mem = new WebAssembly.Memory({ initial: 1 }), b = new ArrayBuffer(8);
         try { w.postMessage(mem.buffer, [mem.buffer]); } catch (e) { console.log(e.name, mem.buffer.byteLength); }
         try { w.postMessage(b, [b, b]); } catch (e) { console.log(e.name, b.byteLength); }
         try { w.postMessage(1, [b, 5]); } catch (e) { console.log(e.name, b.byteLength); }",
    ));
    assert_eq!(t.log, vec!["log: DataCloneError 65536", "log: DataCloneError 8", "log: DataCloneError 8"]);
}

#[test]
fn the_same_buffer_twice_in_a_transfer_list_detaches_nothing() {
    let t = T::new(&page(
        "var w = new Worker('w.js'), a = new ArrayBuffer(8), b = new ArrayBuffer(16);
         try { w.postMessage({ a: a, b: b }, [b, a, a]); console.log('sent'); } catch (e) { console.log(e.name, a.byteLength, b.byteLength); }
         try { w.postMessage(a, { transfer: [a, a] }); console.log('sent'); } catch (e) { console.log(e.name, a.byteLength); }
         w.postMessage(a, [a]); console.log('then sent', a.byteLength);",
    ));
    assert_eq!(t.log, vec!["log: DataCloneError 8 16", "log: DataCloneError 8", "log: then sent 0"]);
}

#[test]
fn many_large_blobs_are_refused_before_the_one_over_the_bound_is_copied() {
    use crate::script::natives_clone::{CLONE_LIMIT, COPIED};
    const MIB130: usize = 130 << 20;
    COPIED.with(|c| c.set(0));
    // four Blobs of 130 MiB (one buffer underneath, to keep the test small) make 520 MiB,
    // over the 512 MiB a clone's stand-ins may hold
    let t = T::new(&page(
        "var w = new Worker('w.js'), big = new ArrayBuffer(130 * 1024 * 1024), bs = [];
         for (var i = 0; i < 4; i++) { var b = new Blob([]); b._buf = big; bs.push(b); }
         try { w.postMessage(bs); console.log('sent'); } catch (e) { console.log(e.name, e.message); }
         w.postMessage(new Blob(['small'])); console.log('next sent');",
    ));
    assert_eq!(t.log, vec![format!("log: RangeError The value is too large to clone (over {CLONE_LIMIT} bytes)."), "log: next sent".to_string()]);
    // The three Blobs that fit were copied into stand-ins (390 MiB, needed to send them);
    // the fourth was refused on its length alone, so the refusal cost no copy of it (before,
    // its 130 MiB were copied and then thrown away). Then the small one.
    assert_eq!(COPIED.with(|c| c.get()), 3 * MIB130 + 5);
}

/// Runs `src` in a worker on its own thread, raises its stop handle after 100 ms and
/// returns how long the scope took to come back from then.
fn time_to_stop(src: &str) -> Duration {
    let stop = StopHandle::new();
    let (tx, rx) = channel();
    let (s, src) = (stop.clone(), src.to_string());
    std::thread::spawn(move || {
        let mut w = scope(&src, s);
        let out = w.pump(0.0);
        let _ = tx.send((texts(&out), out.closed, out.posts.len()));
    });
    std::thread::sleep(Duration::from_millis(100));
    assert!(rx.try_recv().is_err(), "the worker was not busy");
    let at = Instant::now();
    stop.stop();
    let (log, closed, posts) = rx.recv_timeout(Duration::from_secs(5)).expect("the worker did not stop");
    assert!(closed && posts == 0, "{log:?}");
    at.elapsed()
}

#[test]
fn terminate_ends_a_spinning_webassembly_loop() {
    let took = time_to_stop(&format!("postMessage(1); new WebAssembly.Instance(new WebAssembly.Module(new Uint8Array({SPIN_WASM}))).exports.spin();"));
    assert!(took < Duration::from_millis(200), "took {took:?}");
}

#[test]
fn terminate_ends_a_long_regular_expression_match() {
    let took = time_to_stop("postMessage(1); /(a+)+$/.test('a'.repeat(60) + 'b');");
    assert!(took < Duration::from_millis(200), "took {took:?}");
}
