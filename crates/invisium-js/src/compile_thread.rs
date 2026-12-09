//! The compile helper thread. Parsing and code generation recurse over the source's nesting,
//! so they run on a helper thread with a large stack (256 MB reserved; only the pages a compile
//! touches are committed). Hostile nesting still ends in a clean SyntaxError: the parser stops
//! at `parser::MAX_DEPTH` and the compiler at depth 20000, both far inside that stack.
//!
//! Each thread that compiles keeps one helper and reuses it (it used to start a new thread
//! per compile). A helper that ran a deep compile, a failed one or one that panicked is retired
//! instead of reused, so the stack pages a deep input made it commit are given back; the next
//! compile starts a fresh helper. An idle helper ends after `IDLE` without work (and when its
//! owner thread ends); the next compile then starts a new one.

use crate::parser::ParseError;
use std::cell::{Cell, RefCell};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const COMPILE_STACK: usize = 256 << 20;
/// Nesting depths past which a compile counts as deep (see `mark_deep`).
pub const DEEP_PARSE: u32 = 200;
pub const DEEP_COMPILE: u32 = 2000;
/// How long an idle helper waits for the next compile before it ends.
const IDLE: Duration = Duration::from_secs(30);

type Job = Box<dyn FnOnce() + Send>;

/// A helper: its job queue, and whether it still takes jobs (it sets this to false, under the
/// lock, when it ends for idleness; a job is only sent under the same lock, so none is lost).
struct Helper {
    tx: Sender<Job>,
    open: Arc<Mutex<bool>>,
}

thread_local! {
    /// This thread's idle helper.
    static HELPER: RefCell<Option<Helper>> = const { RefCell::new(None) };
    /// On a helper: the running compile went deep.
    static DEEP: Cell<bool> = const { Cell::new(false) };
    /// The idle period helpers started by this thread use (tests shorten it).
    static IDLE_FOR: Cell<Duration> = const { Cell::new(IDLE) };
}

/// Called by the parser and compiler when their nesting passes `DEEP_PARSE` / `DEEP_COMPILE`.
#[cold]
pub fn mark_deep() {
    let _ = DEEP.try_with(|d| d.set(true));
}

fn spawn() -> Option<Helper> {
    let (tx, rx) = channel::<Job>();
    let open = Arc::new(Mutex::new(true));
    let flag = open.clone();
    let idle = IDLE_FOR.try_with(|i| i.get()).unwrap_or(IDLE);
    std::thread::Builder::new()
        .name("invisium-js-compile".into())
        .stack_size(COMPILE_STACK)
        .spawn(move || loop {
            match rx.recv_timeout(idle) {
                Ok(job) => job(),
                Err(RecvTimeoutError::Timeout) => {
                    let Ok(mut open) = flag.lock() else { return };
                    match rx.try_recv() {
                        Ok(job) => {
                            drop(open);
                            job();
                        }
                        Err(_) => {
                            *open = false;
                            return;
                        }
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
        })
        .ok()?;
    Some(Helper { tx, open })
}

/// Sends `job` to `h` unless it has ended; gives the job back when it has.
fn send(h: &Helper, job: Job) -> Result<(), Job> {
    let Ok(open) = h.open.lock() else { return Err(job) };
    if !*open {
        return Err(job);
    }
    h.tx.send(job).map_err(|e| e.0)
}

/// Runs `job` on this thread's compile helper and waits for its result.
pub fn run<T: Send + 'static>(job: impl FnOnce() -> Result<T, ParseError> + Send + 'static) -> Result<T, ParseError> {
    run_then_drop(move || (job(), None::<()>))
}

/// `run` for a job that leaves something behind (the syntax tree a compile was made from):
/// the result is handed back first, and the leftover is dropped on the helper while the
/// caller goes on. Freeing a large tree is a sizable part of a compile (JSPERF: about 13% of
/// parse + compile + drop for a bundle-shaped script), and nothing waits for it.
pub fn run_then_drop<T: Send + 'static, L: 'static>(job: impl FnOnce() -> (Result<T, ParseError>, Option<L>) + Send + 'static) -> Result<T, ParseError> {
    let internal = || ParseError { message: "internal compiler error".into(), line: 0, column: 0 };
    let (rtx, rrx) = channel();
    let mut wrapped: Job = Box::new(move || {
        DEEP.with(|d| d.set(false));
        let (r, left) = match catch_unwind(AssertUnwindSafe(job)) {
            Ok((r, left)) => (Ok(r), left),
            Err(e) => (Err(e), None),
        };
        let deep = DEEP.with(|d| d.get());
        let _ = rtx.send((r, deep));
        let _ = catch_unwind(AssertUnwindSafe(move || drop(left)));
    });
    let mut helper = HELPER.try_with(|h| h.borrow_mut().take()).ok().flatten();
    // an idle helper that ended for idleness is replaced by a new one
    let h = loop {
        let Some(h) = helper.take().or_else(spawn) else { return Err(internal()) };
        match send(&h, wrapped) {
            Ok(()) => break h,
            Err(back) => wrapped = back,
        }
    };
    match rrx.recv() {
        Ok((Ok(r), deep)) => {
            if !deep && r.is_ok() {
                let _ = HELPER.try_with(|slot| *slot.borrow_mut() = Some(h));
            }
            r
        }
        // the job panicked (the helper is dropped: it ends)
        Ok((Err(_), _)) | Err(_) => Err(internal()),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn helper_is_reused_and_deep_compiles_retire_it() {
        let name = || super::run(|| Ok(std::thread::current().id()));
        let a = name().expect("runs");
        let b = name().expect("runs");
        assert_eq!(a, b, "the idle helper is reused");
        let deep = super::run(|| {
            super::mark_deep();
            Ok(std::thread::current().id())
        })
        .expect("runs");
        assert_eq!(deep, a);
        let c = name().expect("runs");
        assert_ne!(c, a, "a helper that ran a deep compile is not reused");
        let failed: Result<(), _> = super::run(|| Err(crate::parser::ParseError { message: "x".into(), line: 1, column: 1 }));
        assert!(failed.is_err());
        assert_ne!(name().expect("runs"), c, "a helper whose compile failed is not reused");
    }

    #[test]
    fn idle_helper_ends_and_the_next_compile_starts_a_new_one() {
        super::IDLE_FOR.with(|i| i.set(std::time::Duration::from_millis(20)));
        let name = || super::run(|| Ok(std::thread::current().id())).expect("runs");
        let a = name();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let b = name();
        assert_ne!(a, b, "the idle helper ended");
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_ne!(name(), b);
    }
}
