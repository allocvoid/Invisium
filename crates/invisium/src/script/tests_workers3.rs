//! Dedicated workers: where a worker's script may come from, the limits, the page going away,
//! importScripts, WebSockets and WebAssembly.

use super::tests::T;
use super::tests_workers::{scope, start, texts, Env};
use super::tests_workers2::App;
use crate::page::SocketEvent;
use crate::script::StopHandle;
use crate::worker::WorkerScope;
use std::collections::HashMap;
use std::time::{Duration, Instant};

fn page(script: &str) -> String {
    format!("<!doctype html><body><script>{script}</script></body>")
}

/// `(module (func (export "add") (param i32 i32) (result i32) local.get 0 local.get 1 i32.add))`
const ADD_WASM: &str = "[0,97,115,109,1,0,0,0,1,7,1,96,2,127,127,1,127,3,2,1,0,7,7,1,3,97,100,100,0,0,10,9,1,7,0,32,0,32,1,106,11]";

#[test]
fn import_scripts_loads_fails_and_passes_on_exceptions() {
    let files: HashMap<String, Result<String, String>> = [
        ("https://example.test/lib.js".to_string(), Ok("var LIB = 3; function twice(x) { return 2 * x; }".to_string())),
        ("https://example.test/bad.js".to_string(), Ok("throw new Error('in lib')".to_string())),
        ("https://example.test/mime.js".to_string(), Err("wrong MIME type".to_string())),
    ]
    .into_iter()
    .collect();
    let src = "importScripts('lib.js');
               console.log(LIB, twice(LIB));
               try { importScripts('missing.js'); } catch (e) { console.log(e.name); }
               try { importScripts('mime.js'); } catch (e) { console.log(e.name, e.message.indexOf('wrong MIME type') > 0); }
               try { importScripts('bad.js'); } catch (e) { console.log('threw', e.message); }";
    let mut w = WorkerScope::new(start("https://example.test/w.js", src), StopHandle::new(), Box::new(Env(files)), super::tests::join());
    let out = w.pump(0.0);
    assert_eq!(texts(&out), vec!["3 6", "NetworkError", "NetworkError true", "threw in lib"]);
    assert!(out.errors.is_empty());
}

#[test]
fn a_module_worker_loads_its_imports_through_the_env() {
    let files: HashMap<String, Result<String, String>> =
        [("https://example.test/lib.js".to_string(), Ok("export const v = 40; export function more() { return import('/two.js'); }".to_string())), ("https://example.test/two.js".to_string(), Ok("export default 2;".to_string()))]
            .into_iter()
            .collect();
    let src = "import { v, more } from '/lib.js';
               more().then(function (m) { console.log('module', v + m.default); });
               try { importScripts('lib.js'); } catch (e) { console.log(e.name); }";
    let mut s = start("https://example.test/m.js", src);
    s.module = true;
    let mut w = WorkerScope::new(s, StopHandle::new(), Box::new(Env(files)), super::tests::join());
    let mut log = texts(&w.pump(0.0));
    log.extend(texts(&w.pump(1.0)));
    assert_eq!(log, vec!["TypeError", "module 42"]);
}

#[test]
fn a_worker_script_that_throws_reports_where() {
    let mut w = scope("var x = 1;\nnull.f();");
    let out = w.pump(0.0);
    assert_eq!(out.errors.len(), 1, "{out:?}");
    let e = &out.errors[0];
    assert!(e.message.starts_with("TypeError"), "{e:?}");
    assert_eq!((e.filename.as_str(), e.lineno), ("https://example.test/w.js", 2));
}

#[test]
fn a_worker_from_a_blob_address_and_from_a_data_address() {
    let html = page(
        "var u = URL.createObjectURL(new Blob(['postMessage(location.protocol + self.name)'], { type: 'text/javascript' }));
         var a = new Worker(u, { name: 'B' });
         a.onmessage = function (e) { console.log('blob worker', e.data); };
         var b = new Worker('data:text/javascript,postMessage(40%2B2)');
         b.onmessage = function (e) { console.log('data worker', e.data); };
         var c = new Worker('blob:https://example.test/0000');
         c.onerror = function (e) { console.log('gone', e.type); };",
    );
    let mut app = App::new(&html, &[]);
    app.expect("log: blob worker blob:B");
    app.expect("log: data worker 42");
    app.expect("log: gone error");
}

#[test]
fn a_cross_origin_or_odd_address_throws_security_error() {
    let html = page(
        "['https://other.test/w.js', 'ftp://example.test/w.js', 'wss://example.test/w.js'].forEach(function (u) {
           try { new Worker(u); console.log('made'); } catch (e) { console.log(e.name); }
         });
         try { new Worker('w.js', { type: 'shared' }); } catch (e) { console.log(e.name); }",
    );
    let t = T::new(&html);
    assert_eq!(t.log, vec!["log: SecurityError", "log: SecurityError", "log: SecurityError", "log: TypeError"]);
}

#[test]
fn the_seventeenth_worker_throws() {
    let html = page(
        "var all = [];
         for (var i = 0; i < 16; i++) all.push(new Worker('w.js'));
         try { new Worker('w.js'); } catch (e) { console.log(e.name); }
         all[0].terminate();
         all[0] = new Worker('w.js');
         console.log('made one more');",
    );
    let mut t = T::new(&html);
    assert_eq!(t.log, vec!["log: QuotaExceededError", "log: made one more"]);
    // the terminated worker's request was never taken: the embedder never hears of it
    let reqs = t.p.take_worker_requests();
    assert_eq!(reqs.len(), 16);
    assert!(t.p.take_worker_stops().is_empty());
    assert_eq!(t.p.live_workers(), 16);
    // a worker the embedder started keeps its slot after terminate() until it is confirmed over
    // (all[1] is the first request now)
    t.log.clear();
    t.p.eval(
        "all[1].terminate();
         try { new Worker('w.js'); console.log('made'); } catch (e) { console.log(e.name); }",
    );
    t.step(1.0);
    assert_eq!(t.log, vec!["log: QuotaExceededError"]);
    assert_eq!(t.p.take_worker_stops(), vec![reqs[0].id]);
    assert!(reqs[0].stop.is_stopped());
    t.p.worker_closed(reqs[0].id);
    t.log.clear();
    t.p.eval("new Worker('w.js'); console.log('made');");
    t.step(2.0);
    assert_eq!(t.log, vec!["log: made"]);
}

#[test]
fn new_worker_then_terminate_in_a_loop_starts_nothing() {
    let html = page("for (var i = 0; i < 1000; i++) new Worker('w.js').terminate(); console.log('done');");
    let mut t = T::new(&html);
    assert_eq!(t.log, vec!["log: done"]);
    assert!(t.p.take_worker_requests().is_empty());
    assert!(t.p.take_worker_stops().is_empty());
    assert_eq!(t.p.live_workers(), 0);
}

#[test]
fn dropping_the_page_stops_its_workers() {
    let html = page("var w = new Worker('w.js'); w.onmessage = function (e) { console.log('got', e.data); };");
    let mut app = App::new(&html, &[("w.js", "onmessage = function (e) { postMessage(e.data); }; postMessage('up');")]);
    app.expect("log: got up");
    let stop = app.stops[0].clone();
    assert!(!stop.is_stopped());
    let rx_done = Instant::now();
    // the tab goes to another document: the old one is dropped
    let old = std::mem::replace(&mut app.t, T::new("<p>next</p>"));
    drop(old);
    assert!(stop.is_stopped());
    assert!(app.until(2000, |a| !a.closed.is_empty()), "the worker's thread did not see the stop");
    assert!(app.closed[0].1.saturating_duration_since(rx_done) < Duration::from_millis(500));
}

#[test]
fn a_worker_instantiates_webassembly() {
    let src = format!("var i = new WebAssembly.Instance(new WebAssembly.Module(new Uint8Array({ADD_WASM})));
                       postMessage(i.exports.add(20, 22));
                       WebAssembly.instantiate(new Uint8Array({ADD_WASM})).then(function (r) {{ postMessage(r.instance.exports.add(1, 1)); }});");
    let html = page("var w = new Worker('w.js'); w.onmessage = function (e) { console.log('wasm', e.data); };");
    let mut app = App::new(&html, &[("w.js", &src)]);
    app.expect("log: wasm 42");
    app.expect("log: wasm 2");
}

#[test]
fn a_module_compiled_on_the_page_is_posted_to_a_worker() {
    let html = page(&format!(
        "var w = new Worker('w.js');
         w.onmessage = function (e) {{ console.log('from module', e.data.join(' ')); }};
         w.postMessage({{ m: new WebAssembly.Module(new Uint8Array({ADD_WASM})) }});"
    ));
    let w = "onmessage = function (e) {
               var m = e.data.m;
               postMessage([m instanceof WebAssembly.Module, WebAssembly.Module.exports(m)[0].name, new WebAssembly.Instance(m).exports.add(2, 3)]);
             };";
    let mut app = App::new(&html, &[("w.js", w)]);
    app.expect("log: from module true add 5");
}

#[test]
fn a_worker_opens_a_websocket() {
    let mut w = scope(
        "var ws = new WebSocket('wss://example.test/s');
         ws.onopen = function () { ws.send('hi'); };
         ws.onmessage = function (e) { postMessage(e.data); };",
    );
    let out = w.pump(0.0);
    assert_eq!(out.sockets.len(), 1);
    assert_eq!(out.sockets[0].url, "wss://example.test/s");
    let id = out.sockets[0].id;
    w.socket_event(id, SocketEvent::Open { protocol: String::new() });
    w.socket_event(id, SocketEvent::Text("pong".into()));
    let out = w.pump(1.0);
    assert_eq!(out.posts.len(), 1);
}
