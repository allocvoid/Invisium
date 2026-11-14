//! What a worker's engine is doing right now, readable from another thread: the native
//! (binding function) it is inside and since when, the outermost one of that nesting, how
//! deep it is in WebAssembly calls, and counters that show whether anything moves. Made only
//! when the embedder turned it on (`set_tracking`) before the engine was built; otherwise no
//! native pays anything for it (the plain wrapper is installed).

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

static TRACKING: AtomicBool = AtomicBool::new(false);
/// Names of the natives seen so far (an index + 1 is what the cells hold; 0 = none).
static NAMES: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// Turns tracking on (or off) for worker engines built from now on.
pub fn set_tracking(on: bool) {
    TRACKING.store(on, Ordering::SeqCst);
}

pub(crate) fn tracking() -> bool {
    TRACKING.load(Ordering::SeqCst)
}

/// The number standing for a native's name (registered once, when it is installed).
pub(crate) fn name_id(name: &str) -> u32 {
    let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(i) = names.iter().position(|n| *n == name) {
        return i as u32 + 1;
    }
    names.push(Box::leak(name.to_string().into_boxed_str()));
    names.len() as u32
}

fn name_of(id: u32) -> &'static str {
    let names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    id.checked_sub(1).and_then(|i| names.get(i as usize).copied()).unwrap_or("?")
}

/// Natives that run WebAssembly (an instantiation runs the start function).
pub(crate) fn runs_wasm(name: &str) -> bool {
    matches!(name, "wasmCall" | "wasmInstantiate")
}

/// One engine's activity (see the module comment). Shared with the embedder's threads.
pub struct Activity {
    epoch: Instant,
    inner: AtomicU32,
    inner_since: AtomicU64,
    outer: AtomicU32,
    outer_since: AtomicU64,
    depth: AtomicU32,
    wasm_depth: AtomicU32,
    /// Natives entered so far.
    calls: AtomicU64,
    /// Calls from WebAssembly into script (imports) so far.
    imports: AtomicU64,
    /// Imports running now (nested), and when the innermost began (+1; 0: none).
    import_depth: AtomicU32,
    import_since: AtomicU64,
}

impl Activity {
    pub(crate) fn new() -> Arc<Activity> {
        Arc::new(Activity {
            epoch: Instant::now(),
            inner: AtomicU32::new(0),
            inner_since: AtomicU64::new(0),
            outer: AtomicU32::new(0),
            outer_since: AtomicU64::new(0),
            depth: AtomicU32::new(0),
            wasm_depth: AtomicU32::new(0),
            calls: AtomicU64::new(0),
            imports: AtomicU64::new(0),
            import_depth: AtomicU32::new(0),
            import_since: AtomicU64::new(0),
        })
    }

    fn now(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64
    }

    /// The engine enters native `id`; the guard puts back what was current before.
    pub(crate) fn enter(&self, id: u32, wasm: bool) -> Entered<'_> {
        let now = self.now();
        let prev = (self.inner.swap(id, Ordering::Relaxed), self.inner_since.swap(now, Ordering::Relaxed));
        if self.depth.fetch_add(1, Ordering::Relaxed) == 0 {
            self.outer.store(id, Ordering::Relaxed);
            self.outer_since.store(now, Ordering::Relaxed);
        }
        if wasm {
            self.wasm_depth.fetch_add(1, Ordering::Relaxed);
        }
        self.calls.fetch_add(1, Ordering::Relaxed);
        Entered { a: self, prev, wasm }
    }

    /// WebAssembly calls an import (script) until the guard goes.
    pub(crate) fn import_enter(&self) -> InImport<'_> {
        self.imports.fetch_add(1, Ordering::Relaxed);
        let prev = self.import_since.swap(self.now() + 1, Ordering::Relaxed);
        self.import_depth.fetch_add(1, Ordering::Relaxed);
        InImport { a: self, prev }
    }

    /// One line: `inside native wasmInstantiate for 13700ms (wasm depth 1; outermost ...)`
    /// or `inside script (no native) ...`, plus the counters.
    pub fn describe(&self) -> String {
        let now = self.now();
        let (inner, since) = (self.inner.load(Ordering::Relaxed), self.inner_since.load(Ordering::Relaxed));
        let depth = self.depth.load(Ordering::Relaxed);
        let mut s = if inner == 0 {
            "inside script or idle (no native)".to_string()
        } else {
            format!("inside native {} for {}ms", name_of(inner), now.saturating_sub(since))
        };
        if depth > 1 {
            let outer = self.outer.load(Ordering::Relaxed);
            let os = self.outer_since.load(Ordering::Relaxed);
            s.push_str(&format!(" (nesting {depth}, outermost {} for {}ms)", name_of(outer), now.saturating_sub(os)));
        }
        let imports = self.import_depth.load(Ordering::Relaxed);
        if imports > 0 {
            let since = self.import_since.load(Ordering::Relaxed).saturating_sub(1);
            s.push_str(&format!(", in a wasm import (script) {imports} deep, the innermost for {}ms", now.saturating_sub(since)));
        }
        s.push_str(&format!(
            ", wasm depth {}, natives called {}, wasm imports called {}",
            self.wasm_depth.load(Ordering::Relaxed),
            self.calls.load(Ordering::Relaxed),
            self.imports.load(Ordering::Relaxed)
        ));
        s
    }
}

pub(crate) struct InImport<'a> {
    a: &'a Activity,
    prev: u64,
}

impl Drop for InImport<'_> {
    fn drop(&mut self) {
        self.a.import_since.store(self.prev, Ordering::Relaxed);
        self.a.import_depth.fetch_sub(1, Ordering::Relaxed);
    }
}

pub(crate) struct Entered<'a> {
    a: &'a Activity,
    prev: (u32, u64),
    wasm: bool,
}

impl Drop for Entered<'_> {
    fn drop(&mut self) {
        self.a.inner.store(self.prev.0, Ordering::Relaxed);
        self.a.inner_since.store(self.prev.1, Ordering::Relaxed);
        if self.a.depth.fetch_sub(1, Ordering::Relaxed) == 1 {
            self.a.outer.store(0, Ordering::Relaxed);
        }
        if self.wasm {
            self.a.wasm_depth.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nesting_is_named_and_restored() {
        let a = Activity::new();
        assert!(a.describe().starts_with("inside script or idle"));
        let (inst, log) = (name_id("wasmInstantiate"), name_id("log"));
        {
            let _o = a.enter(inst, true);
            assert!(a.describe().starts_with("inside native wasmInstantiate for "), "{}", a.describe());
            {
                let _i = a.enter(log, false);
                let d = a.describe();
                assert!(d.starts_with("inside native log for ") && d.contains("outermost wasmInstantiate") && d.contains("wasm depth 1"), "{d}");
            }
            assert!(a.describe().starts_with("inside native wasmInstantiate"));
        }
        let d = a.describe();
        assert!(d.starts_with("inside script or idle") && d.contains("wasm depth 0") && d.contains("natives called 2"), "{d}");
    }

    /// What `importScripts` looks like while the embedder blocks in it (the shape of a worker
    /// whose thread waits on a network answer with no CPU used).
    struct Seen(Arc<Mutex<Option<Arc<Activity>>>>, Arc<Mutex<Vec<String>>>);

    impl crate::worker::WorkerEnv for Seen {
        fn import_script(&mut self, _url: &str) -> Result<String, String> {
            let a = self.0.lock().unwrap().clone();
            self.1.lock().unwrap().push(a.map_or("untracked".into(), |a| a.describe()));
            Ok("console.log('imported')".into())
        }
    }

    #[test]
    fn a_worker_blocked_in_import_scripts_says_so() {
        set_tracking(true);
        let (slot, seen) = (Arc::new(Mutex::new(None)), Arc::new(Mutex::new(Vec::new())));
        let env = Seen(slot.clone(), seen.clone());
        let start = super::super::tests_workers::start("https://example.test/w.js", "importScripts('x.js'); console.log('after')");
        let mut w = crate::worker::WorkerScope::new(start, super::super::StopHandle::new(), Box::new(env), super::super::tests::join());
        *slot.lock().unwrap() = w.activity();
        let out = w.pump(0.0);
        assert_eq!(super::super::tests_workers::texts(&out), vec!["imported", "after"]);
        let seen = seen.lock().unwrap();
        assert!(seen.len() == 1 && seen[0].starts_with("inside native importScript for "), "{seen:?}");
        assert!(w.activity().is_some_and(|a| a.describe().starts_with("inside script or idle")));
    }
}
