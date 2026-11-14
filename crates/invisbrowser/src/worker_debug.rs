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
/// A failed write (a closed stderr) is ignored: page threads and workers call this.
pub fn line(worker: u32, text: std::fmt::Arguments<'_>) {
    if let Some(t0) = start() {
        write_line(&mut std::io::stderr().lock(), t0.elapsed().as_secs_f64(), worker, text);
    }
}

fn write_line(out: &mut dyn std::io::Write, secs: f64, worker: u32, text: std::fmt::Arguments<'_>) {
    let _ = writeln!(out, "[wdbg {secs:.3} w{worker}] {text}");
}

/// Longest text (in characters) that `redact` lets through.
pub const REDACT_MAX: usize = 160;

/// Text that may go into a debug line. It is taken token by token (tokens end at whitespace
/// or a quote); over-cutting is fine, leaking is not:
/// - a token that starts with `?` or `#` (a query or fragment cut off its address, say by a
///   line break) becomes that mark and `…`;
/// - `data:`, `javascript:` and `blob:` addresses say only their scheme: `data:…`;
/// - in any other token with a `:` or a `/` (an address, with or without `//`, or a path)
///   the user name and password of an authority (`//user:pass@host`) are dropped, and what
///   follows the first `?` or `#` becomes `…`.
///
/// The result is cut to `REDACT_MAX` characters.
pub fn redact(text: &str) -> String {
    let mut out = String::new();
    let mut token = String::new();
    for c in text.chars() {
        if c.is_whitespace() || matches!(c, '"' | '\'' | '`') {
            redact_token(&token, &mut out);
            token.clear();
            out.push(c);
        } else {
            token.push(c);
        }
    }
    redact_token(&token, &mut out);
    out.chars().take(REDACT_MAX).collect()
}

fn redact_token(t: &str, out: &mut String) {
    if t.starts_with(['?', '#']) {
        out.push_str(&t[..1]);
        out.push('…');
        return;
    }
    if !t.contains([':', '/']) {
        out.push_str(t);
        return;
    }
    // (the query is cut first, so what stays before an opaque scheme holds none)
    let t = without_userinfo(t);
    let t = match t.find(['?', '#']) {
        Some(i) => format!("{}…", &t[..=i]),
        None => t.into_owned(),
    };
    match opaque_scheme_end(&t) {
        Some(end) => {
            out.push_str(&t[..end]);
            out.push_str(":…");
        }
        None => out.push_str(&t),
    }
}

/// Where the name of the first `data:`, `javascript:` or `blob:` scheme in `t` (at the start
/// of a word) ends: what comes before it is kept, everything after it is cut.
fn opaque_scheme_end(t: &str) -> Option<usize> {
    let b = t.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.');
    for i in 0..b.len() {
        if !b[i].is_ascii_alphabetic() || (i > 0 && word(b[i - 1])) {
            continue;
        }
        let mut j = i;
        while j < b.len() && word(b[j]) {
            j += 1;
        }
        if b.get(j) == Some(&b':') {
            let name = &t[i..j];
            if ["data", "javascript", "blob"].iter().any(|s| name.eq_ignore_ascii_case(s)) {
                return Some(j);
            }
        }
    }
    None
}

/// `t` without the `user:pass@` of an authority (`//user:pass@host`).
fn without_userinfo(t: &str) -> std::borrow::Cow<'_, str> {
    if let Some(p) = t.find("//") {
        let start = p + 2;
        let end = t[start..].find(['/', '?', '#']).map_or(t.len(), |e| start + e);
        if let Some(at) = t[start..end].rfind('@') {
            return format!("{}{}", &t[..start], &t[start + at + 1..]).into();
        }
    }
    t.into()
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
        e => redact(&e.to_string()),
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

    #[test]
    fn redact_cuts_queries_and_fragments() {
        let t = "failed https://a.com/x?token=1&b=2 then 'http://b.org/p#frag' and blob:https://c.net/q?z ok";
        assert_eq!(redact(t), "failed https://a.com/x?… then 'http://b.org/p#…' and blob:… ok");
        // an address at the very end
        assert_eq!(redact("see wss://h.io/s?secret"), "see wss://h.io/s?…");
        assert_eq!(redact("see wss://h.io/s"), "see wss://h.io/s");
        // no address: unchanged (a word ending in ? stays; a token starting with # is cut)
        assert_eq!(redact("why? because"), "why? because");
        assert_eq!(redact("issue #1"), "issue #…");
        assert_eq!(redact(""), "");
    }

    #[test]
    fn redact_drops_credentials_in_the_authority() {
        assert_eq!(redact("at https://user:pass@host.com/p"), "at https://host.com/p");
        assert_eq!(redact("https://u:p@h.com:8080/a?x=1"), "https://h.com:8080/a?…");
        assert_eq!(redact("ftp://only@h.org"), "ftp://h.org");
        // an @ after the authority is no user name
        assert_eq!(redact("https://h.com/@me"), "https://h.com/@me");
    }

    #[test]
    fn redact_cuts_addresses_without_a_double_slash() {
        assert_eq!(redact("data:text/plain,secret?x"), "data:…");
        assert_eq!(redact("load javascript:alert(document.cookie)"), "load javascript:…");
        assert_eq!(redact("src=data:image/png;base64,AAAA"), "src=data:…");
        assert_eq!(redact("BLOB:https://h/uuid"), "BLOB:…");
        assert_eq!(redact("mailto:a@b?subject=hello"), "mailto:a@b?…");
        assert_eq!(redact("GET /path?q=1 done"), "GET /path?… done");
        assert_eq!(redact("//host/p?q"), "//host/p?…");
        // a query before an opaque scheme is cut first
        assert_eq!(redact("https://x/?u=data:abc"), "https://x/?…");
    }

    #[test]
    fn redact_cuts_a_query_split_from_its_address() {
        assert_eq!(redact("at https://a.com/x\n?token=1 end"), "at https://a.com/x\n?… end");
        assert_eq!(redact("x\n#frag"), "x\n#…");
        assert_eq!(redact("\"?a=1\""), "\"?…\"");
    }

    #[test]
    fn redact_cuts_length_on_a_char_boundary() {
        let t = "é".repeat(500);
        let r = redact(&t);
        assert_eq!(r.chars().count(), REDACT_MAX);
        assert!(r.chars().all(|c| c == 'é'));
        let mixed = format!("{}https://x.se/a?{}", "å".repeat(150), "q".repeat(100));
        assert_eq!(redact(&mixed), format!("{}https://x.", "å".repeat(150)));
        let short = format!("{}https://x.se/a?{}", "å".repeat(140), "q".repeat(100));
        assert_eq!(redact(&short), format!("{}https://x.se/a?…", "å".repeat(140)));
    }

    #[test]
    fn line_writes_and_never_panics() {
        struct Closed;
        impl std::io::Write for Closed {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "closed"))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "closed"))
            }
        }
        write_line(&mut Closed, 1.0, 3, format_args!("x"));
        let mut v = Vec::new();
        write_line(&mut v, 1.5, 3, format_args!("hi"));
        assert_eq!(String::from_utf8(v).unwrap(), "[wdbg 1.500 w3] hi\n");
        line(3, format_args!("x"));
    }
}
