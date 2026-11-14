//! Stopping every script engine of a tab from another thread (the application's "stop this
//! page" for a runaway script or WebAssembly module).

use invisium_js::InterruptHandle;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

/// One attached engine: its script runtime's interrupt, its WebAssembly store's flag, and a
/// token that dies with the engine (so the list never keeps engines that are gone).
struct Attached {
    alive: Weak<()>,
    js: InterruptHandle,
    wasm: Arc<AtomicBool>,
}

impl Attached {
    /// The WebAssembly flag first: the engine clears the script interrupt when WebAssembly
    /// ran out of fuel and then re-checks this flag (`ScriptEngine::take_fuel_out`), so a
    /// stop whose interrupt that clear wiped is always seen there.
    fn raise(&self) {
        self.wasm.store(true, Ordering::SeqCst);
        std::sync::atomic::fence(Ordering::SeqCst);
        self.js.interrupt();
    }
}

#[derive(Default)]
struct Inner {
    stopped: AtomicBool,
    engines: Mutex<Vec<Attached>>,
}

/// Stops every script engine of a tab (script and WebAssembly) from any thread.
#[derive(Clone, Default)]
pub struct StopHandle {
    inner: Arc<Inner>,
}

const _: fn() = || {
    fn shared<T: Send + Sync>() {}
    shared::<StopHandle>();
};

impl StopHandle {
    pub fn new() -> StopHandle {
        StopHandle::default()
    }

    /// Every engine attached to this handle stops at its next safepoint. Stays set until
    /// `clear`.
    pub fn stop(&self) {
        self.inner.stopped.store(true, Ordering::SeqCst);
        let mut list = self.inner.engines.lock().unwrap_or_else(|e| e.into_inner());
        list.retain(|a| a.alive.strong_count() > 0);
        for a in list.iter() {
            a.raise();
        }
    }

    pub fn is_stopped(&self) -> bool {
        self.inner.stopped.load(Ordering::SeqCst)
    }

    /// The page's own thread calls this when it deliberately goes on (a new document).
    /// Engines that were stopped stay stopped; engines attached from now on run.
    pub fn clear(&self) {
        let mut list = self.inner.engines.lock().unwrap_or_else(|e| e.into_inner());
        self.inner.stopped.store(false, Ordering::SeqCst);
        list.retain(|a| a.alive.strong_count() > 0 && !a.wasm.load(Ordering::Relaxed));
    }

    /// Registers an engine. If the handle is already stopped, the engine stops at once.
    pub(crate) fn attach(&self, alive: &Arc<()>, js: InterruptHandle, wasm: Arc<AtomicBool>) {
        let a = Attached { alive: Arc::downgrade(alive), js, wasm };
        let mut list = self.inner.engines.lock().unwrap_or_else(|e| e.into_inner());
        list.retain(|a| a.alive.strong_count() > 0);
        if self.inner.stopped.load(Ordering::SeqCst) {
            a.raise();
        }
        list.push(a);
    }
}
