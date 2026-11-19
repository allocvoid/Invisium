//! Dedicated workers: a worker's global on its own, without a page.

use crate::script::StopHandle;
use crate::worker::{WorkerEnv, WorkerOutput, WorkerScope, WorkerStart};
use std::collections::HashMap;

/// Answers `importScripts` from a table.
pub(super) struct Env(pub HashMap<String, Result<String, String>>);

impl WorkerEnv for Env {
    fn import_script(&mut self, url: &str) -> Result<String, String> {
        self.0.get(url).cloned().unwrap_or_else(|| Err("not found".to_string()))
    }
}

pub(super) fn start(url: &str, source: &str) -> WorkerStart {
    WorkerStart { id: 0, url: url.to_string(), source: source.to_string(), module: false, name: "w1".to_string(), origin: "https://example.test".to_string(), bitmaps: Default::default() }
}

pub(super) fn scope(source: &str) -> WorkerScope {
    WorkerScope::new(start("https://example.test/w.js", source), StopHandle::new(), Box::new(Env(HashMap::new())), super::tests::join())
}

pub(super) fn texts(out: &WorkerOutput) -> Vec<String> {
    out.console.iter().map(|m| m.text.clone()).collect()
}

#[test]
fn a_worker_runs_its_script_and_logs_without_a_document() {
    let mut w = scope(
        "console.log(self === globalThis, typeof document, typeof window, typeof Node, self.name);
         console.log(location.href, location.origin, location.pathname, String(location));
         console.log(navigator.userAgent.indexOf('Mozilla') === 0, navigator.hardwareConcurrency, navigator.language);
         console.log(typeof fetch, typeof WebSocket, typeof WebAssembly, typeof TextEncoder, typeof URL, typeof Blob, typeof structuredClone);
         console.log(atob(btoa('hi')), new URL('a/b', 'https://x.test/c/').href, crypto.getRandomValues(new Uint8Array(4)).length);
         console.log(self instanceof EventTarget, self instanceof WorkerGlobalScope, Object.prototype.toString.call(self));
         try { new Worker('x.js'); } catch (e) { console.log(e.name); }",
    );
    let out = w.pump(0.0);
    let log = texts(&out);
    assert_eq!(
        log,
        vec![
            "true undefined undefined undefined w1",
            "https://example.test/w.js https://example.test /w.js https://example.test/w.js",
            "true 4 en-US",
            "function function object function function function function",
            // (the tests' resolver joins every relative address to the origin)
            "hi https://x.test/a/b 4",
            "true true [object DedicatedWorkerGlobalScope]",
            "NotSupportedError",
        ],
        "{log:?}"
    );
    assert!(!out.closed);
}

#[test]
fn a_worker_runs_on_another_thread() {
    let h = std::thread::spawn(|| {
        let mut w = scope("console.log('from', 'thread', 6 * 7)");
        texts(&w.pump(0.0))
    });
    assert_eq!(h.join().unwrap(), vec!["from thread 42"]);
}
