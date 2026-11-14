//! `INVIS_WORKER_DEBUG=1`: one line on stderr per worker event, for finding out what a page
//! waits for from its workers. Hosts and sizes only: never bodies, query strings or cookies.
//! Lines look like `[wdbg 12.345 w3] fetch done id=2 GET example.com 200 1234B`.

use crate::workers::{Flight, Outbox};
use std::sync::atomic::{AtomicI64, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

static ON: OnceLock<Option<Instant>> = OnceLock::new();

fn start() -> Option<Instant> {
    *ON.get_or_init(|| std::env::var("INVIS_WORKER_DEBUG").ok().filter(|v| v.trim() == "1").map(|_| Instant::now()))
}

/// Is the diagnostic on?
pub fn on() -> bool {
    start().is_some()
}

/// Writes one line (call through `wdbg!`, which skips the formatting when it is off).
pub fn line(worker: u32, text: std::fmt::Arguments<'_>) {
    if let Some(t0) = start() {
        eprintln!("[wdbg {:.3} w{worker}] {text}", t0.elapsed().as_secs_f64());
    }
}

/// What an address may say in a debug line: its host, or its scheme when it has none.
pub fn host(url: &str) -> String {
    let t = url.trim();
    let scheme = t.split(':').next().unwrap_or("").to_ascii_lowercase();
    match scheme.as_str() {
        "blob" | "data" | "about" | "javascript" => return scheme,
        _ => {}
    }
    match invisium_net::Url::parse(t) {
        Ok(u) if !u.host().is_empty() => u.host().to_string(),
        Ok(u) => u.scheme().to_string(),
        Err(_) => "?".to_string(),
    }
}

/// Messages of one kind logged one by one per worker; beyond that every 1,000th.
pub fn sample(n: u64) -> bool {
    n <= 200 || n % 1000 == 0
}

/// A network error as a debug line may say it (no addresses).
pub fn net_error(e: &invisium_net::NetError) -> String {
    match e {
        invisium_net::NetError::InvalidUrl(_) => "invalid URL".into(),
        e => e.to_string().chars().take(120).collect(),
    }
}

/// What the status line of a live worker says, kept up to date by its thread (read by the
/// debug thread every `STATUS_EVERY`, also while the worker's script is running).
pub struct Probe {
    pub id: u32,
    pub flight: Arc<Flight>,
    pub out: Arc<Outbox>,
    /// Milliseconds since the debug clock started (+1) when the current pump began; 0: idle.
    pub busy_since: AtomicU64,
    /// What the thread is busy with (`PHASES`).
    pub phase: AtomicU8,
    /// Milliseconds spent in pumps so far.
    pub busy_total: AtomicU64,
    pub fetches: AtomicUsize,
    pub sockets: AtomicUsize,
    /// Milliseconds to the next timer when the thread last looked; -1: none.
    pub next_timer: AtomicI64,
    /// Messages the worker has taken in and posted.
    pub got: AtomicU64,
    pub posted: AtomicU64,
    /// What the worker's engine is inside (set once its scope is built).
    pub activity: OnceLock<Arc<invisium::worker::Activity>>,
}

/// What a busy worker thread may be doing, for `Probe::enter`.
pub const PHASES: [&str; 4] = ["pump: script, timers, messages", "taking in a message", "taking in a fetch result", "taking in a socket event"];
const STATUS_EVERY: Duration = Duration::from_secs(5);
static PROBES: Mutex<Vec<Weak<Probe>>> = Mutex::new(Vec::new());

impl Probe {
    /// A probe for a worker (None while the diagnostic is off), listed for the status lines.
    pub fn new(id: u32, flight: Arc<Flight>, out: Arc<Outbox>) -> Option<Arc<Probe>> {
        start()?;
        // the scope built next records which native it is inside
        invisium::worker::track_activity(true);
        let p = Arc::new(Probe {
            id,
            flight,
            out,
            busy_since: AtomicU64::new(0),
            phase: AtomicU8::new(0),
            busy_total: AtomicU64::new(0),
            fetches: AtomicUsize::new(0),
            sockets: AtomicUsize::new(0),
            next_timer: AtomicI64::new(-1),
            got: AtomicU64::new(0),
            posted: AtomicU64::new(0),
            activity: OnceLock::new(),
        });
        let mut all = PROBES.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|w| w.strong_count() > 0);
        all.push(Arc::downgrade(&p));
        static WATCH: OnceLock<()> = OnceLock::new();
        WATCH.get_or_init(|| {
            let _ = std::thread::Builder::new().name("invis-worker-debug".into()).spawn(watch);
        });
        Some(p)
    }

    /// The thread starts running the worker's script for `phase` (an index in `PHASES`).
    pub fn enter(&self, phase: u8) {
        self.phase.store(phase, Ordering::Relaxed);
        self.busy_since.store(now() + 1, Ordering::Relaxed);
    }

    pub fn leave(&self) {
        let s = self.busy_since.swap(0, Ordering::Relaxed);
        if s > 0 {
            self.busy_total.fetch_add(now().saturating_sub(s - 1), Ordering::Relaxed);
        }
    }

    fn status(&self) {
        let busy = self.busy_since.load(Ordering::Relaxed);
        let state = if busy > 0 {
            let what = PHASES.get(self.phase.load(Ordering::Relaxed) as usize).copied().unwrap_or("?");
            let inside = self.activity.get().map_or(String::new(), |a| format!(", {}", a.describe()));
            format!("running ({what}) for {}ms{inside}", now().saturating_sub(busy - 1))
        } else {
            "idle".to_string()
        };
        let timer = match self.next_timer.load(Ordering::Relaxed) {
            t if t < 0 => "none".to_string(),
            t => format!("{t}ms"),
        };
        let (to_page, to_page_bytes) = self.out.held(self.id);
        line(
            self.id,
            format_args!(
                "status {state}, busy total {}ms, fetches {} sockets {}, next timer {timer}, queued to worker {} ({}B) to page {to_page} ({to_page_bytes}B), taken in {} posted {}",
                self.busy_total.load(Ordering::Relaxed),
                self.fetches.load(Ordering::Relaxed),
                self.sockets.load(Ordering::Relaxed),
                self.flight.messages.load(Ordering::Relaxed),
                self.flight.bytes.load(Ordering::Relaxed),
                self.got.load(Ordering::Relaxed),
                self.posted.load(Ordering::Relaxed),
            ),
        );
    }
}

fn now() -> u64 {
    start().map_or(0, |t| t.elapsed().as_millis() as u64)
}

/// The debug thread: a status line for every live worker every `STATUS_EVERY`.
fn watch() {
    loop {
        std::thread::sleep(STATUS_EVERY);
        let live: Vec<Arc<Probe>> = {
            let mut all = PROBES.lock().unwrap_or_else(|e| e.into_inner());
            all.retain(|w| w.strong_count() > 0);
            all.iter().filter_map(Weak::upgrade).collect()
        };
        for p in live {
            p.status();
        }
    }
}

macro_rules! wdbg {
    ($w:expr, $($t:tt)*) => {
        if $crate::worker_debug::on() {
            $crate::worker_debug::line($w, format_args!($($t)*));
        }
    };
}
pub(crate) use wdbg;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_only() {
        assert_eq!(host("https://ex.com:8443/a/b?secret=1#x"), "ex.com");
        assert_eq!(host("blob:https://ex.com/123"), "blob");
        assert_eq!(host("data:text/javascript,1"), "data");
        assert_eq!(host("not a url"), "?");
    }
}
