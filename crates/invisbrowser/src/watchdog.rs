//! Knowing when a tab's page has been busy for too long, from another thread.
//!
//! Each host marks when it starts and ends handling a message (`Busy`). A page thread's
//! owner reads that to say "not responding". While pages still run on the window's thread
//! (where nothing else can happen until the call returns), one watchdog thread stops a
//! script that has held the window for `INVIS_SCRIPT_LIMIT_MS` (default 20 s) through the
//! tab's `StopHandle`.

use invisium::StopHandle;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

fn clock_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

/// When the host started handling the message it is on (0: it is idle).
pub struct Busy {
    since: AtomicU64,
    /// The watchdog stops a long call by itself (only while pages share the window's thread;
    /// a page thread's owner asks the user instead).
    auto_stop: std::sync::atomic::AtomicBool,
}

impl Default for Busy {
    fn default() -> Busy {
        Busy { since: AtomicU64::new(0), auto_stop: std::sync::atomic::AtomicBool::new(true) }
    }
}

impl Busy {
    pub fn set_auto_stop(&self, on: bool) {
        self.auto_stop.store(on, Ordering::SeqCst);
    }
    pub fn enter(&self) {
        self.since.store(clock_ms(), Ordering::SeqCst);
    }
    pub fn leave(&self) {
        self.since.store(0, Ordering::SeqCst);
    }
    /// How long the current message has been running, if one is.
    pub fn for_how_long(&self) -> Option<Duration> {
        match self.since.load(Ordering::SeqCst) {
            0 => None,
            t => Some(Duration::from_millis(clock_ms().saturating_sub(t))),
        }
    }
}

type Watched = Vec<(Weak<Busy>, StopHandle)>;

fn list() -> &'static Mutex<Watched> {
    static LIST: OnceLock<Mutex<Watched>> = OnceLock::new();
    LIST.get_or_init(|| Mutex::new(Vec::new()))
}

fn limit() -> Duration {
    static LIMIT: OnceLock<Duration> = OnceLock::new();
    *LIMIT.get_or_init(|| Duration::from_millis(std::env::var("INVIS_SCRIPT_LIMIT_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(20_000)))
}

/// A `Busy` for a new host, watched together with its stop handle.
pub fn watch(stop: &StopHandle) -> Arc<Busy> {
    let busy = Arc::new(Busy::default());
    list().lock().unwrap_or_else(|e| e.into_inner()).push((Arc::downgrade(&busy), stop.clone()));
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new().name("invis-watchdog".into()).spawn(|| loop {
            std::thread::sleep(Duration::from_millis(250));
            let mut l = list().lock().unwrap_or_else(|e| e.into_inner());
            l.retain(|(b, _)| b.strong_count() > 0);
            for (b, stop) in l.iter() {
                let long = b.upgrade().filter(|b| b.auto_stop.load(Ordering::SeqCst)).and_then(|b| b.for_how_long()).is_some_and(|d| d >= limit());
                if long && !stop.is_stopped() {
                    stop.stop();
                }
            }
        });
    });
    busy
}
