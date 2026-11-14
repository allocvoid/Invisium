//! `INVIS_NET_DEBUG=1`: one line on stderr per network event that matters for diagnosing
//! stalls (HTTP/2 streams opened and closed, stream limits, windows at zero, GOAWAY/RST, pool
//! waits, a stalled runtime, slow callbacks). Hosts only: never paths, query strings, header
//! values, cookies or bodies.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

static ON: OnceLock<bool> = OnceLock::new();
static START: OnceLock<Instant> = OnceLock::new();
static NEXT_CONN: AtomicU64 = AtomicU64::new(1);
/// Requests started and not finished yet (counted only while debugging).
pub(crate) static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn on() -> bool {
    *ON.get_or_init(|| {
        START.get_or_init(Instant::now);
        std::env::var("INVIS_NET_DEBUG").is_ok_and(|v| v == "1")
    })
}

/// Milliseconds since the first debug check (the line prefix).
pub(crate) fn stamp() -> u128 {
    START.get_or_init(Instant::now).elapsed().as_millis()
}

/// A number for a new HTTP/2 connection, used in its lines.
pub(crate) fn conn_id() -> u64 {
    NEXT_CONN.fetch_add(1, Ordering::Relaxed)
}

macro_rules! netlog {
    ($($arg:tt)*) => {
        if $crate::netdebug::on() {
            eprintln!("[net {:>7} ms] {}", $crate::netdebug::stamp(), format_args!($($arg)*));
        }
    };
}
pub(crate) use netlog;

/// Logs a callback of the embedder that held a network thread for long.
pub(crate) fn slow_callback(what: &str, host: &str, took: Duration) {
    if took >= Duration::from_millis(20) {
        netlog!("{what} callback for {host} took {} ms", took.as_millis());
    }
}

/// Ticks every 250 ms on the network runtime; a late tick means every worker thread was busy
/// or blocked (then no connection task, timer or timeout runs either).
pub(crate) async fn watchdog() {
    const TICK: Duration = Duration::from_millis(250);
    let mut last_report = Instant::now();
    loop {
        let t = Instant::now();
        tokio::time::sleep(TICK).await;
        let late = t.elapsed().saturating_sub(TICK);
        if late >= Duration::from_millis(200) {
            netlog!("runtime stalled: a 250 ms timer fired {} ms late (network threads busy or blocked)", late.as_millis());
        }
        if last_report.elapsed() >= Duration::from_secs(2) {
            last_report = Instant::now();
            let n = IN_FLIGHT.load(Ordering::Relaxed);
            if n > 0 {
                netlog!("requests in flight: {n}");
            }
        }
    }
}
