//! The dedicated workers of a page (`new Worker`): one `WorkerPool` per page, owned by
//! whoever drives that page (`PageHost` on a page thread or on the window's thread, and the
//! headless loop). Each worker runs on a thread of its own (`worker_thread.rs`); the page's
//! thread never waits for one. What a worker says waits in the pool's `Outbox` (bounded per
//! worker) and a wake-up goes to the page's loop as `NetEvent::Workers`.

use crate::loader::{NetEvent, Sink};
use crate::worker_debug::wdbg;
use invisium::page::Page;
use invisium::script::{ConsoleLevel, ConsoleMessage};
use invisium::worker::{CloneData, WorkerError, WorkerId, WorkerRequest};
use invisium::StopHandle;
use invisium_net::{NetError, NetService, Response, WsEvent};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};

/// Messages, and their bytes, that may wait per worker and direction (to the worker, and from
/// it to the page). Beyond that the worker is stopped and its owner gets an `error` event.
pub const MAX_QUEUED_MESSAGES: usize = 100_000;
pub const MAX_QUEUED_BYTES: usize = 256 << 20;
/// Network bytes that may wait for a worker that does not take them in; beyond that its
/// requests are cancelled and its sockets closed.
pub const MAX_WORKER_NET: usize = 64 << 20;
/// Worker threads one page may have (the engine allows 16 workers per tab).
pub const MAX_THREADS: usize = 16;
/// The largest `blob:` script of the owner page a worker may import.
pub const MAX_IMPORT_BLOB: usize = 64 << 20;
/// What one turn of the page's loop takes from its workers at most (the rest waits for the
/// next turn, which is woken at once).
pub const DELIVER_MAX_MESSAGES: usize = 1024;
pub const DELIVER_MAX_BYTES: usize = 64 << 20;
/// Workers' console lines: bytes kept of each, and lines handed over per turn (then one
/// warning says how many were dropped).
pub const MAX_CONSOLE_LINE: usize = 2048;
pub const MAX_CONSOLE_LINES: usize = 200;
/// Message bytes that may wait in all of a page's workers together, both directions.
pub const MAX_POOL_BYTES: usize = 512 << 20;
/// Said to the owner when a worker is stopped for its queues.
pub const FLOOD_MESSAGE: &str = "The worker was stopped: too many messages were waiting";

/// Worker threads that may be alive in the process at once, also ones still ending.
pub const MAX_PROCESS_THREADS: usize = 64;
/// Worker threads running in the process (quit waits a moment for them).
pub static LIVE_THREADS: AtomicUsize = AtomicUsize::new(0);

/// The stop handles of a tab's workers, shared with whoever may stop the tab (the window,
/// through `Pages`): stopping the tab, closing it and quitting raise all of them.
#[derive(Clone, Default)]
pub struct WorkerStops(Arc<Mutex<HashMap<WorkerId, StopHandle>>>);

impl WorkerStops {
    pub fn stop_all(&self) {
        for h in self.0.lock().unwrap_or_else(|e| e.into_inner()).values() {
            h.stop();
        }
    }
    /// Tests only: the workers there are.
    #[cfg(test)]
    pub fn ids(&self) -> Vec<WorkerId> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).keys().copied().collect()
    }
    fn add(&self, id: WorkerId, h: StopHandle) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).insert(id, h);
    }
    fn remove(&self, id: WorkerId) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    }
}

/// Called (on a worker's thread) when results wait for the page.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// The wake-up of a page driven by a host or the headless loop: a network event for it.
pub fn sink_wake(sink: &Sink, tab: u64, nav: u64) -> Wake {
    let sink = sink.clone();
    Arc::new(move || sink(NetEvent::Workers { tab, nav }))
}

/// What a worker says to its page.
pub(crate) enum FromWorker {
    Post(CloneData),
    Error(WorkerError),
    Console(Vec<ConsoleMessage>),
    /// Its script could not be loaded (the thread is over).
    Failed(String),
    /// The worker is over and its thread ends (always its last word).
    Closed,
    /// `importScripts` of a `blob:` address: the owner page's bytes and type.
    Blob { url: String, reply: Sender<Option<(Vec<u8>, String)>> },
}

impl FromWorker {
    fn kind(&self) -> &'static str {
        match self {
            FromWorker::Post(_) => "a message",
            FromWorker::Error(_) => "an error",
            FromWorker::Console(_) => "console lines",
            FromWorker::Failed(_) => "a failure",
            FromWorker::Closed => "the end",
            FromWorker::Blob { .. } => "a blob question",
        }
    }
}

/// What goes to a worker's thread.
pub(crate) enum ToWorker {
    Message(CloneData),
    Fetch(u32, Result<Response, NetError>),
    Socket(u32, WsEvent),
}

/// Messages and network bytes on their way to one worker.
#[derive(Default)]
pub(crate) struct Flight {
    pub messages: AtomicUsize,
    pub bytes: AtomicUsize,
    pub net: AtomicUsize,
    pub net_over: AtomicBool,
}

#[derive(Default)]
struct OutQueue {
    /// With the bytes each counts for (`None`: an end or a question, not counted).
    items: VecDeque<(WorkerId, FromWorker, Option<usize>)>,
    /// Per worker: posts, errors and console lines waiting, and their bytes.
    held: HashMap<WorkerId, (usize, usize)>,
}

/// The results of a page's workers on their way to the page.
pub(crate) struct Outbox {
    q: Mutex<OutQueue>,
    woken: AtomicBool,
    wake: Wake,
    /// The pool (and its page) is gone: nobody takes what is queued any more.
    gone: AtomicBool,
    /// Message bytes waiting in either direction, all of the pool's workers together.
    total: AtomicUsize,
}

impl Outbox {
    pub fn new(wake: Wake) -> Arc<Outbox> {
        Arc::new(Outbox { q: Mutex::default(), woken: AtomicBool::new(false), wake, gone: AtomicBool::new(false), total: AtomicUsize::new(0) })
    }

    /// Tests only: `take`, without a page.
    #[cfg(test)]
    pub fn take_for_test(&self) -> Vec<(WorkerId, FromWorker)> {
        self.take()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, OutQueue> {
        self.q.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Counts `bytes` more against the pool's total: false (nothing counted) if they do not fit.
    pub fn reserve(&self, bytes: usize) -> bool {
        self.total.try_update(Ordering::SeqCst, Ordering::SeqCst, |t| t.checked_add(bytes).filter(|&n| n <= MAX_POOL_BYTES)).is_ok()
    }

    /// Counts one item of `bytes` in a queue holding `n` items of `held` bytes, against both
    /// bounds (the queue's and the pool's). The bounds are for a backlog, not for one item: an
    /// item alone in its queue passes the queue's bound however large, and one alone in the
    /// whole pool passes the pool's (what makes it is bounded by its own limits).
    pub fn admit(&self, n: usize, held: usize, bytes: usize) -> bool {
        if n > 0 && (n >= MAX_QUEUED_MESSAGES || held.saturating_add(bytes) > MAX_QUEUED_BYTES) {
            return false;
        }
        self.reserve(bytes) || self.total.compare_exchange(0, bytes, Ordering::SeqCst, Ordering::SeqCst).is_ok()
    }

    /// `bytes` counted with `reserve` were taken in.
    pub fn release(&self, bytes: usize) {
        let _ = self.total.try_update(Ordering::SeqCst, Ordering::SeqCst, |t| Some(t.saturating_sub(bytes)));
    }

    /// Posts, errors and console lines of worker `id` waiting for the page, and their bytes.
    pub fn held(&self, id: WorkerId) -> (usize, usize) {
        self.lock().held.get(&id).copied().unwrap_or((0, 0))
    }

    /// The page is gone (said in the debug lines when a result is dropped for it).
    fn page_gone(&self, id: WorkerId, item: &FromWorker) -> bool {
        let gone = self.gone.load(Ordering::SeqCst);
        if gone {
            match item {
                // (the count only: never the text of a page that is gone)
                FromWorker::Console(lines) => wdbg!(id, "{} console lines dropped: its page is gone", lines.len()),
                _ => wdbg!(id, "{} dropped: its page is gone", item.kind()),
            }
        }
        gone
    }

    /// A post, error or console line of `bytes`: false (nothing queued) if the worker has too
    /// much waiting already.
    pub fn push_counted(&self, id: WorkerId, item: FromWorker, bytes: usize) -> bool {
        if self.page_gone(id, &item) {
            return true;
        }
        let mut q = self.lock();
        let h = q.held.entry(id).or_insert((0, 0));
        if !self.admit(h.0, h.1, bytes) {
            return false;
        }
        h.0 += 1;
        h.1 += bytes;
        q.items.push_back((id, item, Some(bytes)));
        true
    }

    /// The end of a worker or a question: never refused (one per worker at a time).
    pub fn push(&self, id: WorkerId, item: FromWorker) {
        if self.page_gone(id, &item) {
            return;
        }
        self.lock().items.push_back((id, item, None));
    }

    /// Wake the page's loop, once until it has taken what waits.
    pub fn wake(&self) {
        if !self.woken.swap(true, Ordering::SeqCst) {
            (self.wake)();
        }
    }

    /// One turn's share of what waits, in order: at most `DELIVER_MAX_MESSAGES` posts, errors
    /// and console batches, `DELIVER_MAX_BYTES` bytes (the first always goes); ends and
    /// questions ride along. If anything is left the page's loop is woken again.
    fn take(&self) -> Vec<(WorkerId, FromWorker)> {
        self.woken.store(false, Ordering::SeqCst);
        let (batch, more) = {
            let mut q = self.lock();
            let mut batch = Vec::new();
            let (mut n, mut bytes) = (0usize, 0usize);
            loop {
                let Some(&(_, _, b)) = q.items.front() else { break };
                if let Some(b) = b {
                    if n > 0 && (n >= DELIVER_MAX_MESSAGES || bytes.saturating_add(b) > DELIVER_MAX_BYTES) {
                        break;
                    }
                }
                let Some((id, item, b)) = q.items.pop_front() else { break };
                if let Some(b) = b {
                    n += 1;
                    bytes = bytes.saturating_add(b);
                    self.release(b);
                    if let Some(h) = q.held.get_mut(&id) {
                        h.0 = h.0.saturating_sub(1);
                        h.1 = h.1.saturating_sub(b);
                        if h.0 == 0 {
                            q.held.remove(&id);
                        }
                    }
                }
                batch.push((id, item));
            }
            (batch, !q.items.is_empty())
        };
        if more {
            self.wake();
        }
        batch
    }
}

struct Slot {
    to: Sender<ToWorker>,
    flight: Arc<Flight>,
    stop: StopHandle,
    /// How its console lines are marked.
    label: String,
    url: String,
    /// It was stopped for its queue (said once).
    flooded: bool,
    /// Messages carried to it, and handed from it to the page (for the debug lines).
    sent: u64,
    got: u64,
}

/// The workers of one page (and the documents framed in it).
pub struct WorkerPool {
    net: Arc<NetService>,
    out: Arc<Outbox>,
    stops: WorkerStops,
    slots: HashMap<WorkerId, Slot>,
    /// The page is shown (its tab in front, the window visible): its workers' animation
    /// frames run. Read by every worker thread before each pump.
    shown: Arc<AtomicBool>,
}

/// What `WorkerPool::deliver` handed the page.
#[derive(Default)]
pub struct Delivered {
    /// Something reached the page's script (it should get its turn).
    pub any: bool,
    /// The workers' console lines, marked as theirs.
    pub console: Vec<ConsoleMessage>,
}

impl WorkerPool {
    pub fn new(net: Arc<NetService>, wake: Wake, stops: WorkerStops) -> WorkerPool {
        let out = Outbox::new(wake);
        WorkerPool { net, out, stops, slots: HashMap::new(), shown: Arc::new(AtomicBool::new(true)) }
    }

    /// Whether the page is shown (as the host's ticks say: its tab in front and the window
    /// visible). Its workers' `requestAnimationFrame` callbacks wait while it is not.
    pub fn set_shown(&self, shown: bool) {
        self.shown.store(shown, Ordering::Relaxed);
    }

    /// Workers whose thread has not said it is over.
    pub fn live(&self) -> usize {
        self.slots.len()
    }

    /// After the page ran: start the workers it asked for, carry its messages to them and
    /// forget the ones it stopped. `top_local`: the page was served from a local address (as
    /// the network stack said of its navigation).
    pub fn sync(&mut self, page: &mut Page, top_local: bool) {
        for req in page.take_worker_requests() {
            self.start(page, req, top_local);
        }
        for (id, data) in page.take_worker_posts() {
            let bytes = data.byte_size();
            let Some(s) = self.slots.get_mut(&id) else {
                wdbg!(id, "page post {bytes}B dropped: no live worker with this id");
                continue;
            };
            if s.flooded {
                wdbg!(id, "page post {bytes}B dropped: the worker was stopped for its queue");
                continue;
            }
            let n = s.flight.messages.load(Ordering::SeqCst);
            let b = s.flight.bytes.load(Ordering::SeqCst);
            if !self.out.admit(n, b, bytes) {
                s.flooded = true;
                s.stop.stop();
                let e = WorkerError { message: FLOOD_MESSAGE.to_string(), filename: s.url.clone(), lineno: 0, colno: 0 };
                page.worker_error(id, e);
                continue;
            }
            s.flight.messages.fetch_add(1, Ordering::SeqCst);
            s.flight.bytes.fetch_add(bytes, Ordering::SeqCst);
            s.sent += 1;
            if crate::worker_debug::sample(s.sent) {
                wdbg!(id, "page -> worker message #{} {bytes}B (queued to worker {})", s.sent, s.flight.messages.load(Ordering::Relaxed));
            }
            if s.to.send(ToWorker::Message(data)).is_err() {
                wdbg!(id, "page post dropped: the worker's thread is over");
            }
        }
        // (their handles are raised already; the thread confirms with `Closed`)
        for id in page.take_worker_stops() {
            if let Some(s) = self.slots.get(&id) {
                wdbg!(id, "stop asked by the page (terminate() or its document went away)");
                s.stop.stop();
            } else {
                page.worker_closed(id);
            }
        }
    }

    fn start(&mut self, page: &mut Page, req: WorkerRequest, top_local: bool) {
        let id = req.id;
        wdbg!(
            id,
            "started name={:?} {} script={} source={}",
            crate::worker_debug::redact(&req.name).chars().take(40).collect::<String>(),
            if req.module { "module" } else { "classic" },
            crate::worker_debug::host(&req.url),
            req.source.as_ref().map_or_else(|| "to fetch".to_string(), |s| format!("{}B", s.len()))
        );
        if self.slots.len() >= MAX_THREADS {
            wdbg!(id, "refused: too many workers in this page");
            req.stop.stop();
            page.worker_failed(id, "too many workers");
            return;
        }
        // (the tab's top as for the page's own requests: `loader::tab_top`)
        let top = crate::loader::tab_top(&page.url);
        let owner_local = owner_local(page, &req.document_url, top_local);
        let (referrer_policy, foreign_ancestor) = owner_facts(page, &req.document_url);
        let (to, rx) = channel::<ToWorker>();
        let flight = Arc::new(Flight::default());
        let label = if req.name.is_empty() { format!("#{id}") } else { req.name.chars().take(40).collect() };
        let ctx = crate::worker_thread::Ctx {
            req: req.clone(),
            net: self.net.clone(),
            out: self.out.clone(),
            rx,
            tx: to.clone(),
            flight: flight.clone(),
            top,
            top_local,
            owner_local,
            shown: self.shown.clone(),
            referrer_policy,
            foreign_ancestor,
        };
        // registered before its thread runs, so a tab-wide stop from now on reaches it
        self.stops.add(id, req.stop.clone());
        match crate::worker_thread::spawn(ctx) {
            Ok(()) => {
                self.slots.insert(id, Slot { to, flight, stop: req.stop.clone(), label, url: req.url.clone(), flooded: false, sent: 0, got: 0 });
            }
            Err(e) => {
                wdbg!(id, "could not start a thread: {}", crate::worker_debug::redact(&e));
                self.stops.remove(id);
                req.stop.stop();
                page.worker_failed(id, &e);
            }
        }
    }

    /// Hand the page what its workers said, in order (a worker's posts and errors before its
    /// end), and answer their questions.
    pub fn deliver(&mut self, page: &mut Page) -> Delivered {
        let mut d = Delivered::default();
        let mut dropped = 0usize;
        for (id, item) in self.out.take() {
            match item {
                FromWorker::Post(data) => {
                    d.any = true;
                    match self.slots.get_mut(&id) {
                        Some(s) => {
                            s.got += 1;
                            if crate::worker_debug::sample(s.got) {
                                wdbg!(id, "worker -> page message #{} {}B delivered", s.got, data.byte_size());
                            }
                        }
                        None => wdbg!(id, "worker -> page message {}B for a worker the pool forgot", data.byte_size()),
                    }
                    page.worker_message(id, data);
                }
                FromWorker::Error(e) => {
                    d.any = true;
                    wdbg!(id, "error to page: {} ({}:{}:{})", crate::worker_debug::redact(&e.message), crate::worker_debug::host(&e.filename), e.lineno, e.colno);
                    page.worker_error(id, e);
                }
                FromWorker::Console(lines) => {
                    let label = self.slots.get(&id).map_or_else(|| format!("#{id}"), |s| s.label.clone());
                    for m in lines {
                        if d.console.len() >= MAX_CONSOLE_LINES {
                            dropped += 1;
                            continue;
                        }
                        d.console.push(ConsoleMessage { level: m.level, text: format!("[worker {label}] {}", cut_line(&m.text)) });
                    }
                }
                FromWorker::Failed(why) => {
                    d.any = true;
                    wdbg!(id, "failed, told the page: {}", crate::worker_debug::redact(&why));
                    self.forget(id);
                    page.worker_failed(id, &why);
                }
                FromWorker::Closed => {
                    d.any = true;
                    wdbg!(id, "over, told the page (its slot is free)");
                    self.forget(id);
                    page.worker_closed(id);
                }
                FromWorker::Blob { url, reply } => {
                    // (the size first: a larger one is never copied)
                    let small = page.worker_blob_len(id, &url).is_some_and(|n| n <= MAX_IMPORT_BLOB);
                    let found = if small { page.worker_blob_bytes(id, &url) } else { None };
                    wdbg!(id, "owner blob asked: {}", found.as_ref().map_or_else(|| "none".to_string(), |(b, t)| format!("{}B type {t:?}", b.len())));
                    let _ = reply.send(found);
                }
            }
        }
        if dropped > 0 {
            d.console.push(warning(&format!("[workers] {dropped} console lines of workers were dropped (at most {MAX_CONSOLE_LINES} a turn)")));
        }
        d
    }

    fn forget(&mut self, id: WorkerId) {
        // (its thread is over: what it never took in no longer counts)
        if let Some(s) = self.slots.remove(&id) {
            self.out.release(s.flight.bytes.swap(0, Ordering::SeqCst));
        }
        self.stops.remove(id);
    }

    /// Stop every worker (their threads end by themselves and are not waited for).
    pub fn stop_all(&mut self) {
        for (id, s) in self.slots.drain() {
            s.stop.stop();
            self.stops.remove(id);
        }
    }
}

impl Drop for WorkerPool {
    fn drop(&mut self) {
        self.out.gone.store(true, Ordering::SeqCst);
        self.stop_all();
    }
}

/// Was the document at `doc_url` (the tab's own or a framed one) served from a local
/// address? Only what the network stack said; false when in doubt.
fn owner_local(page: &mut Page, doc_url: &str, top_local: bool) -> bool {
    let mut all = None;
    page.for_each_page(&mut |p| {
        if p.url == doc_url {
            let local = if p.is_frame() { p.served_local } else { top_local };
            all = Some(all.unwrap_or(true) && local);
        }
    });
    all.unwrap_or(false)
}

/// The referrer policy of the document at `doc_url` and whether a document above it is
/// foreign (`doc_facts.rs`). Several documents at that address: the strictest of them; none:
/// no referrer, and foreign.
pub(crate) fn owner_facts(page: &mut Page, doc_url: &str) -> (Option<invisium_net::RefPolicy>, bool) {
    let mut found: Option<(Option<invisium_net::RefPolicy>, bool)> = None;
    page.for_each_page(&mut |p| {
        if p.url == doc_url {
            let policy = p.referrer_policy().map(crate::nav_referrer::net_policy);
            let foreign = crate::doc_facts::foreign_above(&p.origin(), p.above_origins());
            found = Some(match found {
                Some((q, f)) => (if q == policy { q } else { Some(invisium_net::RefPolicy::NoReferrer) }, f || foreign),
                None => (policy, foreign),
            });
        }
    });
    found.unwrap_or((Some(invisium_net::RefPolicy::NoReferrer), true))
}

/// A worker's console line, cut to `MAX_CONSOLE_LINE` bytes (on a character boundary).
pub(crate) fn cut_line(text: &str) -> std::borrow::Cow<'_, str> {
    if text.len() <= MAX_CONSOLE_LINE {
        return text.into();
    }
    let mut end = MAX_CONSOLE_LINE;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end]).into()
}

/// A warning line for the console of a worker's page.
pub(crate) fn warning(text: &str) -> ConsoleMessage {
    ConsoleMessage { level: ConsoleLevel::Warn, text: text.to_string() }
}
