//! Dedicated workers, the second pass: opaque documents, the table of posted modules, the
//! byte bounds of messages, the tab's slots and stop notices, nested clones, and stopping a
//! worker stuck in WebAssembly or a regular expression.

use super::natives_clone::{claim, park, parked_on, Channel, MAX_PARKED};
use super::tests::{join, T};
use super::tests_workers::{texts, Env};
use crate::page::workers::WorkerRequest;
use crate::script::StopHandle;
use crate::worker::{WorkerOutput, WorkerScope, WorkerStart, PUMP_MAX_POSTS};
use std::collections::HashMap;
use std::sync::Arc;

fn page(script: &str) -> String {
    format!("<!doctype html><body><script>{script}</script></body>")
}

/// `(module (func (export "add") (param i32 i32) (result i32) local.get 0 local.get 1 i32.add))`
const ADD_WASM: &str = "[0,97,115,109,1,0,0,0,1,7,1,96,2,127,127,1,127,3,2,1,0,7,7,1,3,97,100,100,0,0,10,9,1,7,0,32,0,32,1,106,11]";

/// A scope for `req` with `source`, as the application makes it.
fn scope_for(req: &WorkerRequest, source: &str) -> WorkerScope {
    WorkerScope::new(req.start(req.url.clone(), source.to_string()), req.stop.clone(), Box::new(Env(HashMap::new())), join())
}

/// A framed document that tries a same-origin, a `blob:` and a `data:` worker.
fn frame_doc(label: &str) -> String {
    format!(
        r#"<script>try {{ new Worker("https://example.test/w.js"); console.log("{label} same made"); }} catch (e) {{ console.log("{label} same " + e.name); }}
        new Worker(URL.createObjectURL(new Blob(["1"])), {{ name: "{label}-blob" }});
        new Worker("data:text/javascript,1", {{ name: "{label}-data" }});
        console.log("{label} made");</script>"#
    )
}

#[test]
fn an_opaque_document_starts_only_blob_and_data_workers_and_they_are_null() {
    let inline = frame_doc("inline").replace("</script>", "<\\/script>").replace('\n', " ");
    let html = format!(
        "<body><iframe id=boxed sandbox='allow-scripts' src='https://example.test/boxed.html'></iframe><iframe id=inline sandbox='allow-scripts'></iframe>
         <script>new Worker('https://example.test/w.js', {{ name: 'parent' }}); document.getElementById('inline').srcdoc = '{inline}';</script></body>"
    );
    let mut t = T::new(&html);
    for r in t.p.take_frame_requests() {
        t.p.frame_loaded(r.node, &r.url, &frame_doc("boxed"), false);
    }
    for i in 1..10 {
        t.step(i as f64);
    }
    for want in ["log: boxed same SecurityError", "log: boxed made", "log: inline same SecurityError", "log: inline made"] {
        assert!(t.log.iter().any(|l| l == want), "missing {want:?} in {:#?}", t.log);
    }
    let reqs = t.p.take_worker_requests();
    assert_eq!(reqs.len(), 5, "{reqs:?}");
    for r in &reqs {
        if r.name == "parent" {
            assert_eq!(r.origin, "https://example.test");
            assert!(r.source.is_none());
        } else {
            // no address the application would fetch with the real origin's cookies
            assert_eq!(r.origin, "null", "{r:?}");
            assert!(r.source.is_some(), "{r:?}");
            assert!(!r.url.starts_with("https:"), "{r:?}");
        }
    }
}

fn module() -> Arc<invisium_wasm::Module> {
    let bytes: Vec<u8> = ADD_WASM.trim_matches(|c| c == '[' || c == ']').split(',').map(|b| b.parse().unwrap()).collect();
    Arc::new(invisium_wasm::decode(&bytes, &invisium_wasm::Limits::default()).expect("valid"))
}

#[test]
fn the_module_table_binds_each_entry_to_its_channel() {
    let (a, b) = (Channel { worker: 900_001, to_worker: true }, Channel { worker: 900_002, to_worker: true });
    let m = module();
    let mine: Vec<u128> = (0..3).map(|_| park(m.clone(), b)).collect();
    // one sender at its cap evicts only its own
    let keys: Vec<u128> = (0..MAX_PARKED + 10).map(|_| park(m.clone(), a)).collect();
    assert_eq!(parked_on(a), MAX_PARKED);
    assert_eq!(parked_on(b), 3);
    assert!(claim(keys[0], Some(a)).is_err(), "the oldest was evicted");
    // keys are not guessable from each other
    assert!(keys.windows(2).all(|w| w[1] != w[0].wrapping_add(1)));
    // the wrong receiver gets nothing and leaves it; the right one gets it once
    let k = keys[MAX_PARKED + 5];
    assert_eq!(claim(k, Some(b)).err(), Some("the WebAssembly.Module in the message is not for this receiver"));
    assert_eq!(claim(k, Some(Channel { worker: 900_001, to_worker: false })).err(), Some("the WebAssembly.Module in the message is not for this receiver"));
    assert!(claim(k, None).is_err());
    assert!(claim(k, Some(a)).is_ok());
    assert_eq!(claim(k, Some(a)).err(), Some("the WebAssembly.Module in the message is gone"));
    super::natives_clone::purge_worker(900_001);
    assert_eq!(parked_on(a), 0);
    assert!(claim(mine[0], Some(b)).is_ok());
    super::natives_clone::purge_worker(900_002);
    assert_eq!(parked_on(b), 0);
}

fn posted(out: &WorkerOutput) -> usize {
    out.posts.len()
}

#[test]
fn posted_modules_reach_only_their_worker_and_go_when_it_ends() {
    let html = page(&format!(
        "var m = new WebAssembly.Module(new Uint8Array({ADD_WASM}));
         var a = new Worker('a.js'), b = new Worker('b.js');
         for (var i = 0; i < {}; i++) a.postMessage(m);",
        MAX_PARKED + 6
    ));
    let mut t = T::new(&html);
    let reqs = t.p.take_worker_requests();
    let (ra, rb) = (&reqs[0], &reqs[1]);
    let to_a = Channel { worker: ra.id, to_worker: true };
    assert_eq!(parked_on(to_a), MAX_PARKED);
    let src = "onmessage = function (e) { console.log('module', e.data instanceof WebAssembly.Module); };
               onmessageerror = function () { console.log('messageerror'); };";
    let (mut wa, mut wb) = (scope_for(ra, src), scope_for(rb, src));
    wa.pump(0.0);
    wb.pump(0.0);
    let mut posts: Vec<_> = t.p.take_worker_posts().into_iter().map(|p| p.1).collect();
    assert_eq!(posts.len(), MAX_PARKED + 6);
    // the first six lost their module to the cap: messageerror
    let last = posts.pop().unwrap();
    let first = posts.remove(0);
    wa.message(first);
    assert_eq!(texts(&wa.pump(1.0)), vec!["messageerror"]);
    // a message for `a` handed to `b`: b cannot claim the module (and the message, used
    // up, releases it)
    let stray = posts.pop().unwrap();
    wb.message(stray);
    assert_eq!(texts(&wb.pump(1.0)), vec!["messageerror"]);
    assert_eq!(parked_on(to_a), MAX_PARKED - 1);
    wa.message(last);
    assert_eq!(texts(&wa.pump(2.0)), vec!["module true"]);
    assert_eq!(parked_on(to_a), MAX_PARKED - 2);
    // a's end drops what waits for it
    t.p.eval("a.terminate();");
    assert_eq!(parked_on(to_a), 0);
    drop(posts);
}

#[test]
fn bytes_to_a_worker_are_bounded_before_anything_is_detached() {
    let html = page(
        "var w = new Worker('w.js'), M = 1 << 20;
         var one = new ArrayBuffer(100 * M), two = new ArrayBuffer(100 * M), three = new ArrayBuffer(100 * M);
         w.postMessage(one, [one]); w.postMessage(two, [two]);
         try { w.postMessage(three, [three]); } catch (e) { console.log(e.name, e instanceof DOMException, three.byteLength / M); }
         try { w.postMessage(new Uint8Array(60 * M)); } catch (e) { console.log(e.name); }
         w.postMessage('small');
         console.log('sent', one.byteLength, two.byteLength);",
    );
    let mut t = T::new(&html);
    assert_eq!(t.log, vec!["log: QuotaExceededError true 100", "log: QuotaExceededError", "log: sent 0 0"]);
    assert_eq!(t.p.take_worker_posts().len(), 3);
    // taken by the application: room again
    t.log.clear();
    t.p.eval("w.postMessage(three, [three]); console.log('later', three.byteLength);");
    t.step(1.0);
    assert_eq!(t.log, vec!["log: later 0"]);
}

#[test]
fn bytes_from_a_worker_are_bounded_and_one_pump_hands_out_a_bounded_batch() {
    let src = "var M = 1 << 20, one = new ArrayBuffer(100 * M), two = new ArrayBuffer(100 * M), three = new ArrayBuffer(100 * M);
               postMessage(one, [one]); postMessage(two, [two]);
               try { postMessage(three, [three]); } catch (e) { console.log(e.name, three.byteLength / M); }
               for (var i = 0; i < 3000; i++) postMessage(i);";
    let mut w = scope_for_start(src);
    let out = w.pump(0.0);
    assert_eq!(texts(&out), vec!["QuotaExceededError 100"]);
    // 100 MiB is over a pump's bytes: one post (the first always goes), then the next pump
    assert_eq!(posted(&out), 1);
    assert_eq!(out.next_timer_ms, Some(0.0));
    let mut sizes = vec![];
    for i in 1..10 {
        let out = w.pump(i as f64);
        sizes.push(posted(&out));
    }
    assert_eq!(sizes[..5], [1, PUMP_MAX_POSTS, PUMP_MAX_POSTS, 3000 - 2 * PUMP_MAX_POSTS, 0]);
}

fn scope_for_start(src: &str) -> WorkerScope {
    let start = WorkerStart { id: 0, url: "https://example.test/w.js".into(), source: src.into(), module: false, name: String::new(), origin: "https://example.test".into(), bitmaps: Default::default() };
    WorkerScope::new(start, StopHandle::new(), Box::new(Env(HashMap::new())), join())
}

#[test]
fn a_flooded_echoing_worker_still_returns_from_pump() {
    let mut w = scope_for_start("onmessage = function (e) { postMessage(e.data); postMessage(e.data); };");
    w.pump(0.0);
    let html = page("var w = new Worker('w.js'); for (var i = 0; i < 5000; i++) w.postMessage(i);");
    let mut t = T::new(&html);
    for (_, d) in t.p.take_worker_posts() {
        w.message(d);
    }
    let out = w.pump(1.0);
    assert!(posted(&out) <= PUMP_MAX_POSTS, "{}", posted(&out));
    assert_eq!(out.next_timer_ms, Some(1.0));
    let mut total = posted(&out);
    for i in 2..40 {
        total += posted(&w.pump(i as f64));
    }
    assert_eq!(total, 10_000);
}
