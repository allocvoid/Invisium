//! Stopping a running script from another thread.

use crate::runtime::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Stops the runtime it came from at its next safepoint. `Send + Sync`; clone it freely.
#[derive(Clone, Debug)]
pub struct InterruptHandle {
    flag: Arc<AtomicBool>,
}

const _: fn() = || {
    fn shared<T: Send + Sync>() {}
    shared::<InterruptHandle>();
};

impl InterruptHandle {
    /// Requests the stop: the running script aborts at its next safepoint, uncatchably.
    /// The flag stays raised until `Runtime::clear_interrupt`; one raised while no script
    /// runs makes the next evaluation (or `call`, `run_jobs`, ...) abort at its first
    /// safepoint.
    pub fn interrupt(&self) {
        self.flag.store(true, Ordering::Relaxed);
    }
}

impl Runtime {
    /// A handle another thread can use to stop this runtime's script.
    pub fn interrupt_handle(&self) -> InterruptHandle {
        InterruptHandle { flag: self.interrupt.clone() }
    }

    /// True from `interrupt()` until `clear_interrupt()`.
    pub fn interrupted(&self) -> bool {
        self.interrupt.load(Ordering::Relaxed)
    }

    /// Makes the runtime usable again after an interrupt.
    pub fn clear_interrupt(&mut self) {
        self.interrupt.store(false, Ordering::Relaxed);
    }

    /// The uncatchable abort for a pending interrupt.
    #[inline(always)]
    pub(crate) fn check_interrupt(&self) -> JsResult<()> {
        if self.interrupt.load(Ordering::Relaxed) {
            return Err(Exc::Abort(crate::ErrorKind::Interrupted));
        }
        Ok(())
    }
}
