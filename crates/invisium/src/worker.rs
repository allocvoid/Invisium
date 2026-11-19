//! Dedicated web workers: the engine side.
//!
//! A `WorkerScope` is a script engine with a worker's global and no document. The embedder
//! makes one on a thread of its own for every `WorkerRequest` a page hands out
//! (`Page::take_worker_requests`) and drives it with plain data, as it drives a page:
//! messages from the owner (`message`), answers to the requests the worker made
//! (`fetch_done`, `socket_*`), and `pump` for everything else. Everything that goes in or
//! out is `Send` data; the scope itself stays on its thread.

use crate::dom::NO_NODE;
use crate::page::{FetchResult, PageSocket, ScriptFetch, SocketEvent, SocketRequest, UrlJoin};
use crate::script::natives_worker::{Channel, WorkerSide, MAX_PORTS};
use crate::script::{ConsoleMessage, ScriptEngine, StopHandle};
/// A message between engines: a structured clone and the MessagePorts it carries (the
/// embedder carries it between threads and may ask only its `byte_size`).
pub use crate::script::natives_worker::Message as CloneData;
use std::collections::{HashSet, VecDeque};
/// The page side's names, for the embedder (`Page::take_worker_requests`).
pub use crate::page::workers::{WorkerId, WorkerRequest};
/// What a worker's engine is inside right now (a diagnostic; see `track_activity`).
pub use crate::script::activity::Activity;

/// Worker scopes built from now on record which native they are inside and how deep in
/// WebAssembly (`WorkerScope::activity`). Off by default: then natives pay nothing for it.
pub fn track_activity(on: bool) {
    crate::script::activity::set_tracking(on);
}

/// Bytes of pixels the `ImageBitmap`s of one tab hold: its documents and its workers (on
/// their own threads) count against one budget. A page hands its counter to every worker it
/// starts (`WorkerRequest::start`).
#[derive(Clone, Default, Debug)]
pub struct BitmapShare(std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl BitmapShare {
    pub(crate) fn get(&self) -> usize {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Count `n` more bytes if the total stays within `budget`.
    // (`fetch_update`: stable since Rust 1.45; newer compilers call it `try_update` and mark
    // the old name deprecated, which the project's minimum, 1.92, does not have)
    #[allow(deprecated)]
    pub(crate) fn try_add(&self, n: usize, budget: usize) -> bool {
        use std::sync::atomic::Ordering::Relaxed;
        self.0.fetch_update(Relaxed, Relaxed, |v| v.checked_add(n).filter(|&t| t <= budget)).is_ok()
    }

    /// Count `n` more bytes whatever the total (a document joining its tab with what it has).
    pub(crate) fn add(&self, n: usize) {
        self.0.fetch_add(n, std::sync::atomic::Ordering::Relaxed);
    }

    #[allow(deprecated)]
    pub(crate) fn sub(&self, n: usize) {
        use std::sync::atomic::Ordering::Relaxed;
        let _ = self.0.fetch_update(Relaxed, Relaxed, |v| Some(v.saturating_sub(n)));
    }
}

/// The most modules a module worker's graph (or one dynamic `import()`) may load.
const MAX_MODULES: usize = 2000;
/// What one `pump` hands out at most (posts, and their bytes; the first always goes) and
/// delivers from the inbox at most; the rest waits for the next `pump`.
pub const PUMP_MAX_POSTS: usize = 1024;
pub const PUMP_MAX_BYTES: usize = 64 << 20;

/// What a worker starts from (`WorkerRequest::start` makes one).
#[derive(Clone, Debug)]
pub struct WorkerStart {
    /// `WorkerRequest::id`: the worker's messages travel under it.
    pub id: u32,
    /// The script's address (`location`; the base of relative addresses).
    pub url: String,
    /// The script's text (the embedder fetched it, or the page had it: `blob:`/`data:`).
    pub source: String,
    /// `{ type: "module" }`.
    pub module: bool,
    /// `{ name }`: the worker's `self.name`.
    pub name: String,
    /// The owner document's origin ("null" if opaque): `location.origin` of a `blob:` or
    /// `data:` worker.
    pub origin: String,
    /// The owner tab's `ImageBitmap` budget (the worker's bitmaps count against it).
    pub bitmaps: BitmapShare,
}

/// An error nobody in the worker handled, for the owner's `error` event (an `ErrorEvent`).
#[derive(Clone, Debug, PartialEq)]
pub struct WorkerError {
    pub message: String,
    pub filename: String,
    pub lineno: u32,
    pub colno: u32,
}

/// What must be answered synchronously, on the worker's own thread.
pub trait WorkerEnv {
    /// `importScripts` (and the modules of a module worker): the text of the address, or an
    /// error (network, wrong MIME type, cross-origin without permission). The embedder
    /// blocks here.
    fn import_script(&mut self, url: &str) -> Result<String, String>;
}

/// What a worker did since the last `pump`.
#[derive(Debug, Default)]
pub struct WorkerOutput {
    /// `postMessage` to the owner, in order (for `Page::worker_message`).
    pub posts: Vec<CloneData>,
    /// Uncaught errors and unhandled rejections (for `Page::worker_error`).
    pub errors: Vec<WorkerError>,
    pub console: Vec<ConsoleMessage>,
    /// Requests of `fetch` / `XMLHttpRequest`, as `Page::take_fetches` gives them; answer
    /// each with `fetch_done`.
    pub requests: Vec<ScriptFetch>,
    /// Requests the worker gave up on (as `Page::take_fetch_aborts`).
    pub aborts: Vec<u32>,
    /// WebSockets to open (as `Page::take_socket_requests`); answer with `socket_opened`
    /// and `socket_event`.
    pub sockets: Vec<SocketRequest>,
    /// The worker is over (`close()`, its stop handle, or its script could not start) and
    /// everything it sent is out: deliver `posts` and `errors`, then drop the scope and tell
    /// the page (`Page::worker_closed`).
    pub closed: bool,
    /// When the next `pump` is due, on the clock passed to `pump`.
    pub next_timer_ms: Option<f64>,
}

pub struct WorkerScope {
    eng: ScriptEngine,
    start: Option<WorkerStart>,
    inbox: VecDeque<CloneData>,
    /// Requests that have not been answered.
    live: HashSet<u32>,
    /// `blob:` requests the scope answers itself on the next `pump`.
    local: VecDeque<(u32, Option<FetchResult>)>,
    out: WorkerOutput,
    /// Bytes of `out.posts`.
    out_bytes: usize,
    closed: bool,
    clock: f64,
}

impl WorkerScope {
    /// Builds the worker's global. Nothing of its script runs before the first `pump`.
    /// `stop` ends it from any thread (the page that owns it holds a clone: `terminate()`,
    /// or the page going away); `join` resolves addresses as the page's resolver does.
    pub fn new(start: WorkerStart, stop: StopHandle, env: Box<dyn WorkerEnv>, join: UrlJoin) -> WorkerScope {
        let mut eng = ScriptEngine::new_worker(join, 0);
        eng.attach_stop(&stop);
        {
            let mut st = eng.state().borrow_mut();
            st.page.url.clone_from(&start.url);
            st.page.base_url.clone_from(&start.url);
            st.page.img.join_bitmaps(&start.bitmaps);
            st.worker = Some(Box::new(WorkerSide::new(env, start.id, start.name.clone(), start.origin.clone(), start.module)));
            // a worker hears only from its owner: only modules posted to it are its own
            st.clone.receiving = Some(Channel { worker: start.id, to_worker: true });
            st.set_now(0.0);
        }
        eng.boot();
        let mut w = WorkerScope {
            eng,
            start: Some(start),
            inbox: VecDeque::new(),
            live: HashSet::new(),
            local: VecDeque::new(),
            out: WorkerOutput::default(),
            out_bytes: 0,
            closed: false,
            clock: 0.0,
        };
        if !w.eng.usable() {
            w.close_now();
        }
        w.collect();
        w
    }

    /// Runs the script (on the first call), then whatever is due: answers of `blob:`
    /// requests, queued messages, timers. `now_ms` is a monotonic clock in milliseconds.
    /// At most `PUMP_MAX_POSTS` posts (`PUMP_MAX_BYTES` bytes) come out of one call; while
    /// the worker has more waiting, no more of its inbox or timers runs, and `next_timer_ms`
    /// says to pump again at once.
    pub fn pump(&mut self, now_ms: f64) -> WorkerOutput {
        self.clock = now_ms;
        self.out_bytes = 0;
        if let Some(s) = self.start.take() {
            if !self.done() {
                self.run_start(s);
            }
        }
        // many entangled ports held: the ones script let go of are released first
        if !self.done() && self.eng.port_count() >= MAX_PORTS / 2 {
            self.enter();
            self.eng.port_pressure();
            self.collect();
        }
        while let Some((id, r)) = self.local.pop_front() {
            if self.done() {
                break;
            }
            self.fetch_done(id, r);
        }
        let (mut n, mut bytes) = (0usize, 0usize);
        while !self.done() && !self.backlog() && n < PUMP_MAX_POSTS && bytes < PUMP_MAX_BYTES {
            let Some(d) = self.inbox.pop_front() else { break };
            n += 1;
            bytes += d.byte_size();
            self.enter();
            self.eng.worker_inbox(d);
            self.collect();
        }
        if !self.done() && !self.backlog() && self.eng.next_timer().is_some_and(|t| t <= now_ms) {
            self.enter();
            self.eng.run_timers(now_ms);
            self.collect();
        }
        self.serve_imports();
        self.collect();
        self.done();
        let backlog = self.backlog();
        let mut out = std::mem::take(&mut self.out);
        out.closed = self.closed && !backlog;
        out.next_timer_ms = if out.closed {
            None
        } else if backlog || (!self.closed && (!self.inbox.is_empty() || !self.local.is_empty())) {
            Some(now_ms)
        } else if self.closed {
            None
        } else {
            self.eng.next_timer()
        };
        out
    }

    /// Posts wait that did not fit in this pump's output.
    fn backlog(&self) -> bool {
        self.eng.state().borrow().worker.as_ref().is_some_and(|w| !w.posts.is_empty())
    }

    /// A message from the owner (the page's `worker.postMessage`), delivered by the next
    /// `pump` in the order given.
    pub fn message(&mut self, data: CloneData) {
        if !self.closed {
            self.inbox.push_back(data);
        }
    }

    /// Whether the owning page is shown (its tab in front and its window visible). While it
    /// is not, the worker's `requestAnimationFrame` callbacks wait, as the page's own do. The
    /// embedder passes it before each `pump` (default: shown).
    pub fn set_page_shown(&mut self, shown: bool) {
        let resume = {
            let mut st = self.eng.state().borrow_mut();
            match st.worker.as_mut() {
                Some(w) if w.shown != shown => {
                    w.shown = shown;
                    shown.then_some(w.resume)
                }
                _ => None,
            }
        };
        if let Some(f) = resume {
            if !self.done() {
                self.enter();
                self.eng.call_hook(f, "requestAnimationFrame");
                self.collect();
            }
        }
    }

    /// The outcome of a request from `WorkerOutput::requests` (as `Page::fetch_done`).
    /// What it makes the worker do comes out of the next `pump`.
    pub fn fetch_done(&mut self, id: u32, result: Option<FetchResult>) {
        if !self.live.remove(&id) || self.done() {
            return;
        }
        self.enter();
        self.eng.fetch_done(id, result.as_ref());
        self.collect();
    }

    /// The embedder started connecting socket `id` (as `Page::socket_opened`).
    pub fn socket_opened(&mut self, id: u32, handle: Box<dyn PageSocket>) {
        self.eng.state().borrow_mut().page.socket_opened(id, handle);
    }

    /// Something happened on socket `id` (as `Page::socket_event`).
    pub fn socket_event(&mut self, id: u32, event: SocketEvent) {
        {
            let mut st = self.eng.state().borrow_mut();
            if !st.page.sockets.contains_key(&id) {
                return;
            }
            if matches!(event, SocketEvent::Closed { .. }) {
                st.page.sockets.remove(&id);
            }
        }
        if self.done() {
            return;
        }
        self.enter();
        self.eng.socket_event(id, &event);
        self.collect();
    }

    /// What the engine is inside right now, readable from any thread (only when
    /// `track_activity(true)` came before this scope was built).
    pub fn activity(&self) -> Option<std::sync::Arc<Activity>> {
        self.eng.activity()
    }

    /// True once the worker is over.
    pub fn closed(&self) -> bool {
        self.closed
    }

    fn done(&mut self) -> bool {
        if !self.closed && self.eng.check_stop() {
            self.close_now();
        }
        self.closed
    }

    /// Script is about to be entered.
    fn enter(&mut self) {
        let mut st = self.eng.state().borrow_mut();
        st.set_now(self.clock);
        st.live_fetches = self.live.len();
    }

    fn run_start(&mut self, s: WorkerStart) {
        self.enter();
        if !s.module {
            self.eng.run_script(&s.source, &s.url, NO_NODE);
        } else if self.load_graph(&s.url, Some(s.source)) {
            self.eng.run_worker_module(&s.url);
        }
        self.collect();
    }

    /// Registers the module at `url` and every module it imports, fetched through the
    /// embedder. False (and an error for the owner) if one could not be loaded.
    fn load_graph(&mut self, url: &str, source: Option<String>) -> bool {
        let mut todo: Vec<(String, Option<String>)> = vec![(url.to_string(), source)];
        let mut count = 0;
        while let Some((u, src)) = todo.pop() {
            if self.eng.has_module(&u) {
                continue;
            }
            count += 1;
            let text = match src {
                Some(t) if count <= MAX_MODULES => Ok(t),
                _ if count > MAX_MODULES => Err("too many modules".to_string()),
                _ => self.import(&u),
            };
            match text {
                Ok(t) => {
                    for d in self.eng.add_module(&u, &t) {
                        if !self.eng.has_module(&d) {
                            todo.push((d, None));
                        }
                    }
                }
                Err(e) => {
                    let mut st = self.eng.state().borrow_mut();
                    if let Some(w) = st.worker.as_mut() {
                        w.errors.push(WorkerError { message: format!("Failed to load module script '{u}': {e}"), filename: u.clone(), lineno: 0, colno: 0 });
                    }
                    return false;
                }
            }
        }
        true
    }

    /// The embedder's answer for `url` (the shared state is not borrowed while it works).
    fn import(&mut self, url: &str) -> Result<String, String> {
        let env = self.eng.state().borrow_mut().worker.as_mut().and_then(|w| w.env.take());
        let Some(mut env) = env else { return Err("no loader".to_string()) };
        let r = env.import_script(url);
        if let Some(w) = self.eng.state().borrow_mut().worker.as_mut() {
            w.env = Some(env);
        }
        r
    }

    /// Dynamic `import()` calls of the worker's script.
    fn serve_imports(&mut self) {
        for _ in 0..64 {
            if self.done() {
                return;
            }
            let reqs = self.eng.take_import_requests();
            if reqs.is_empty() {
                return;
            }
            for (id, url) in reqs {
                let ok = self.load_graph(&url, None);
                self.enter();
                self.eng.finish_import(id, if ok { Ok(()) } else { Err(format!("Failed to fetch dynamically imported module: {url}")) });
                self.collect();
            }
        }
    }

    /// Moves what the last script entry left behind into the output.
    fn collect(&mut self) {
        let stopped = self.eng.check_stop();
        let mut closing = false;
        {
            let mut st = self.eng.state().borrow_mut();
            let st = &mut *st;
            self.out.console.append(&mut st.console);
            if let Some(w) = st.worker.as_mut() {
                // a worker that was stopped (terminated) delivers nothing more
                if stopped {
                    w.drop_posts();
                    w.errors.clear();
                } else {
                    self.out.errors.append(&mut w.errors);
                    // what fits in this pump's output, in order (the first always goes)
                    while let Some(p) = w.posts.front() {
                        let size = p.byte_size();
                        if !self.out.posts.is_empty() && (self.out.posts.len() >= PUMP_MAX_POSTS || self.out_bytes + size > PUMP_MAX_BYTES) {
                            break;
                        }
                        let Some(p) = w.posts.pop_front() else { break };
                        w.post_bytes = w.post_bytes.saturating_sub(size);
                        self.out_bytes += size;
                        self.out.posts.push(p);
                    }
                }
                closing = w.closing;
            }
            let fx = std::mem::take(&mut st.fx);
            for f in fx.fetches {
                self.live.insert(f.id);
                if crate::page::blobs::is_blob(&f.url) {
                    let found = st.page.blob.resolved.remove(&f.id).flatten();
                    let result = found.map(|e| {
                        let body = e.bytes().to_vec();
                        let mut headers = Vec::new();
                        if !e.mime.is_empty() {
                            headers.push(("content-type".to_string(), e.mime.clone()));
                        }
                        headers.push(("content-length".to_string(), body.len().to_string()));
                        FetchResult { status: 200, url: f.url.clone(), headers, body }
                    });
                    self.local.push_back((f.id, result));
                } else {
                    self.out.requests.push(f);
                }
            }
            st.page.blob.resolved.clear();
            st.page.blob.pins.clear();
            for id in fx.fetch_aborts {
                if self.live.remove(&id) {
                    self.out.requests.retain(|f| f.id != id);
                    self.local.retain(|f| f.0 != id);
                    self.out.aborts.push(id);
                }
            }
            self.out.sockets.extend(st.page.take_socket_requests());
        }
        if (closing || stopped) && !self.closed {
            self.close_now();
        }
    }

    /// The worker is over: nothing of it runs again.
    fn close_now(&mut self) {
        self.closed = true;
        self.inbox.clear();
        self.local.clear();
        self.live.clear();
        let mut st = self.eng.state().borrow_mut();
        st.timers.clear();
        st.page.close_sockets();
        self.out.requests.clear();
        self.out.sockets.clear();
    }
}
