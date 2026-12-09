//! A worker's thread: its script fetched (unless the page had it), a `WorkerScope` pumped
//! until it is over, its network requests made with the worker's origin, its results put in
//! the page's `Outbox`. The thread never blocks for longer than `POLL` without looking at the
//! worker's stop handle, and a panic in it ends only this worker.

use crate::loader::{self, Asker};
use crate::worker_debug::{wdbg, Probe};
use crate::workers::{warning, Flight, FromWorker, Outbox, ToWorker, FLOOD_MESSAGE, LIVE_THREADS, MAX_PROCESS_THREADS};
use invisium::worker::{WorkerEnv, WorkerError, WorkerId, WorkerOutput, WorkerRequest, WorkerScope};
use invisium::StopHandle;
use invisium_net::{Credentials, FetchMode, NetError, NetService, Request, RequestHandle, ResourceKind, Response, Url, WsEvent, WsHandle};
use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Stack of a worker thread: the same as a page thread's.
pub const WORKER_STACK: usize = crate::pagethread::PAGE_STACK;
/// Longest a worker thread waits without looking at its stop handle.
const POLL: Duration = Duration::from_millis(50);
/// Longest a worker's script or an `importScripts` may take to arrive.
const SCRIPT_TIMEOUT: Duration = Duration::from_secs(30);
/// Longest a worker waits for its page to answer for a `blob:` address.
const BLOB_TIMEOUT: Duration = Duration::from_secs(2);
/// Messages from the page (and network results) taken in before the scope runs again.
const BATCH: usize = 1024;
/// Said in the page's console when a worker's network results were dropped.
pub const NET_OVERFLOW: &str = "A worker did not keep up with what it downloads: its requests and connections were stopped";
/// Tests only: a worker of this name panics on its thread.
#[cfg(test)]
pub const TEST_PANIC_NAME: &str = "invis-test-panic";

/// Everything a worker's thread starts from.
pub(crate) struct Ctx {
    pub req: WorkerRequest,
    pub net: Arc<NetService>,
    pub out: Arc<Outbox>,
    pub rx: Receiver<ToWorker>,
    /// For network results (they come in on the worker's own channel).
    pub tx: Sender<ToWorker>,
    pub flight: Arc<Flight>,
    /// The tab's document (`None` if it has no network address: no requests then).
    pub top: Option<Url>,
    pub top_local: bool,
    /// The owner document was served from a local address.
    pub owner_local: bool,
    /// The page is shown (`WorkerPool::set_shown`).
    pub shown: Arc<std::sync::atomic::AtomicBool>,
    /// The owner document's referrer policy (`None`: the default).
    pub referrer_policy: Option<invisium_net::RefPolicy>,
    /// A document above the owner document is of another site, or of no origin.
    pub foreign_ancestor: bool,
}

/// Counts one more thread on `live` if fewer than `max` are there.
pub(crate) fn claim(live: &std::sync::atomic::AtomicUsize, max: usize) -> bool {
    live.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| (n < max).then_some(n + 1)).is_ok()
}

/// Starts the worker's thread; Err says why not (for `worker_failed`).
pub(crate) fn spawn(ctx: Ctx) -> Result<(), String> {
    if !claim(&LIVE_THREADS, MAX_PROCESS_THREADS) {
        return Err("too many workers".into());
    }
    let name = format!("invis-worker-{}", ctx.req.id);
    match std::thread::Builder::new().name(name).stack_size(WORKER_STACK).spawn(move || main(ctx)) {
        Ok(_) => Ok(()),
        Err(e) => {
            LIVE_THREADS.fetch_sub(1, Ordering::SeqCst);
            Err(format!("could not start a thread ({e})"))
        }
    }
}

enum End {
    Closed,
    Failed(String),
}

/// The worker's requests and sockets in flight.
#[derive(Default)]
struct Net {
    /// With the host asked (for the console warning when it fails).
    fetches: HashMap<u32, (RequestHandle, String)>,
    sockets: HashMap<u32, WsHandle>,
}

impl Net {
    fn cancel_all(&mut self) {
        for (_, (h, _)) in self.fetches.drain() {
            h.cancel();
        }
        for (_, s) in self.sockets.drain() {
            s.close(None, "");
        }
    }
}

struct Counted;

impl Drop for Counted {
    fn drop(&mut self) {
        LIVE_THREADS.fetch_sub(1, Ordering::SeqCst);
    }
}

fn main(ctx: Ctx) {
    let _counted = Counted;
    let id = ctx.req.id;
    let mut keep: Option<WorkerScope> = None;
    let mut net = Net::default();
    let r = catch_unwind(AssertUnwindSafe(|| body(&ctx, &mut keep, &mut net)));
    net.cancel_all();
    let end = match r {
        Ok(end) => {
            // (a scope that cannot even be dropped is left alone)
            if catch_unwind(AssertUnwindSafe(|| drop(keep.take()))).is_err() {
                eprintln!("worker {id}: its scope could not be dropped");
            }
            end
        }
        Err(_) => {
            wdbg!(id, "the worker's thread panicked");
            // a scope that panicked may not drop cleanly either: it is left to leak
            std::mem::forget(keep.take());
            ctx.req.stop.stop();
            let message = "The worker crashed (an error in the browser) and was stopped".to_string();
            ctx.out.push(id, FromWorker::Error(WorkerError { message, filename: ctx.req.url.clone(), lineno: 0, colno: 0 }));
            End::Closed
        }
    };
    match &end {
        End::Closed => wdbg!(id, "thread end (closed; stopped: {})", ctx.req.stop.is_stopped()),
        End::Failed(why) => wdbg!(id, "thread end (failed: {})", crate::worker_debug::redact(&why)),
    }
    ctx.out.push(id, match end {
        End::Closed => FromWorker::Closed,
        End::Failed(why) => FromWorker::Failed(why),
    });
    ctx.out.wake();
    #[cfg(test)]
    ENDED.lock().unwrap_or_else(|e| e.into_inner()).push(id);
}

/// Tests only: workers whose thread has ended.
#[cfg(test)]
pub static ENDED: std::sync::Mutex<Vec<WorkerId>> = std::sync::Mutex::new(Vec::new());

fn now_ms(t0: Instant) -> f64 {
    t0.elapsed().as_secs_f64() * 1000.0
}

fn body(ctx: &Ctx, keep: &mut Option<WorkerScope>, net: &mut Net) -> End {
    let id = ctx.req.id;
    let stop = &ctx.req.stop;
    let (url, source) = match ctx.req.source.clone() {
        Some(s) => (ctx.req.url.clone(), s),
        None => match fetch_script(ctx) {
            Ok(x) => x,
            Err(_) if stop.is_stopped() => return End::Closed,
            Err(why) => return End::Failed(why),
        },
    };
    let asker = worker_asker(ctx, &url);
    let probe = crate::worker_debug::Probe::new(id, ctx.flight.clone(), ctx.out.clone());
    let env = Env { id, net: ctx.net.clone(), out: ctx.out.clone(), stop: stop.clone(), asker: asker.clone(), module: ctx.req.module };
    let start = ctx.req.start(url, source);
    let scope = keep.insert(WorkerScope::new(start, stop.clone(), Box::new(env), loader::url_join()));
    if let (Some(p), Some(a)) = (&probe, scope.activity()) {
        let _ = p.activity.set(a);
    }
    let t0 = Instant::now();
    let mut flooded = false;
    loop {
        #[cfg(test)]
        if ctx.req.name == TEST_PANIC_NAME {
            panic!("a test asked the worker thread to panic");
        }
        let now = now_ms(t0);
        if let Some(p) = &probe {
            p.enter(0);
        }
        scope.set_page_shown(ctx.shown.load(Ordering::Relaxed));
        let o = scope.pump(now);
        if let Some(p) = &probe {
            p.leave();
            p.next_timer.store(o.next_timer_ms.map_or(-1, |t| (t - now_ms(t0)).max(0.0) as i64), Ordering::Relaxed);
            debug_output(id, p, &o);
        }
        let mut said = false;
        let mut flood = |out: &Outbox, item: FromWorker, bytes: usize| {
            if flooded {
                return;
            }
            if out.push_counted(id, item, bytes) {
                said = true;
            } else {
                // the page does not take in what this worker says: it is stopped
                flooded = true;
                stop.stop();
                let e = WorkerError { message: FLOOD_MESSAGE.to_string(), filename: ctx.req.url.clone(), lineno: 0, colno: 0 };
                out.push(id, FromWorker::Error(e));
                said = true;
            }
        };
        if !o.console.is_empty() {
            let bytes = o.console.iter().map(|m| m.text.len() + 32).sum();
            flood(&ctx.out, FromWorker::Console(o.console), bytes);
        }
        for p in o.posts {
            let bytes = p.byte_size();
            flood(&ctx.out, FromWorker::Post(p), bytes);
        }
        for e in o.errors {
            let bytes = e.message.len() + e.filename.len() + 32;
            flood(&ctx.out, FromWorker::Error(e), bytes);
        }
        if said {
            ctx.out.wake();
        }
        if o.closed {
            return End::Closed;
        }
        let mut again = false;
        for a in o.aborts {
            if let Some((h, _)) = net.fetches.remove(&a) {
                h.cancel();
            }
        }
        for f in o.requests {
            let fid = f.id;
            let (method, host) = (f.method.clone(), crate::worker_debug::host(&f.url));
            let Some(req) = asker.as_ref().and_then(|a| loader::script_request(f, a)) else {
                wdbg!(id, "fetch refused id={fid} {method} {host} (no network address or a bad request)");
                tell(&ctx.out, id, &format!("A worker's fetch from {host} was refused: the page has no network address or the address is not valid"));
                scope.fetch_done(fid, None);
                again = true;
                continue;
            };
            wdbg!(id, "fetch start id={fid} {method} {host}");
            let (tx, flight) = (ctx.tx.clone(), ctx.flight.clone());
            let h = ctx.net.fetch(req, move |r| deliver_net(&flight, &tx, ToWorker::Fetch(fid, r)));
            net.fetches.insert(fid, (h, host));
        }
        for s in o.sockets {
            let sid = s.id;
            let host = crate::worker_debug::host(&s.url);
            let Some(req) = asker.as_ref().and_then(|a| loader::socket_request(&s, a)) else {
                wdbg!(id, "socket refused id={sid} {host}");
                tell(&ctx.out, id, &format!("A worker's WebSocket to {host} was refused: the page has no network address or the address is not valid"));
                scope.socket_event(sid, invisium::page::SocketEvent::Closed { code: 1006, reason: String::new(), clean: false });
                again = true;
                continue;
            };
            wdbg!(id, "socket open id={sid} {host}");
            let (tx, flight) = (ctx.tx.clone(), ctx.flight.clone());
            let h = ctx.net.websocket(req, move |ev| deliver_net(&flight, &tx, ToWorker::Socket(sid, ev)));
            net.sockets.insert(sid, h.clone());
            scope.socket_opened(sid, loader::page_socket(h));
        }
        if let Some(p) = &probe {
            p.fetches.store(net.fetches.len(), Ordering::Relaxed);
            p.sockets.store(net.sockets.len(), Ordering::Relaxed);
        }
        if ctx.flight.net_over.swap(false, Ordering::SeqCst) {
            wdbg!(id, "network results overflowed: {} fetches and {} sockets cancelled", net.fetches.len(), net.sockets.len());
            // network results were dropped: everything in flight for this worker ends
            for (fid, (h, _)) in net.fetches.drain() {
                h.cancel();
                scope.fetch_done(fid, None);
            }
            for (sid, h) in net.sockets.drain() {
                h.close(None, "");
                scope.socket_event(sid, invisium::page::SocketEvent::Closed { code: 1006, reason: String::new(), clean: false });
            }
            tell(&ctx.out, id, NET_OVERFLOW);
            again = true;
        }
        let wait = if again {
            Duration::ZERO
        } else {
            o.next_timer_ms.map_or(POLL, |t| Duration::from_secs_f64(((t - now_ms(t0)).max(0.0) / 1000.0).min(POLL.as_secs_f64())))
        };
        match ctx.rx.recv_timeout(wait) {
            Ok(m) => apply(scope, net, &ctx.flight, &ctx.out, id, m, probe.as_deref()),
            Err(RecvTimeoutError::Timeout) => {}
            // (cannot happen while this thread holds a sender; stop to be safe)
            Err(RecvTimeoutError::Disconnected) => stop.stop(),
        }
        for _ in 0..BATCH {
            match ctx.rx.try_recv() {
                Ok(m) => apply(scope, net, &ctx.flight, &ctx.out, id, m, probe.as_deref()),
                Err(_) => break,
            }
        }
    }
}

/// What a network result counts for in `MAX_WORKER_NET`.
fn net_size(m: &ToWorker) -> usize {
    256 + match m {
        ToWorker::Fetch(_, r) => r.as_ref().map_or(0, |r| r.body.len()),
        ToWorker::Socket(_, ev) => match ev {
            WsEvent::Text(t) => t.len(),
            WsEvent::Binary(b) => b.len(),
            WsEvent::Open { protocol } => protocol.len(),
            WsEvent::Closed { reason, .. } => reason.len(),
        },
        ToWorker::Message(_) => 0,
    }
}

/// A network result for the worker (on a network thread): dropped, and the worker told to
/// cancel what it has in flight, once too many bytes wait for it.
pub(crate) fn deliver_net(flight: &Flight, tx: &Sender<ToWorker>, m: ToWorker) {
    let n = net_size(&m);
    if flight.net_over.load(Ordering::SeqCst) {
        return;
    }
    // the bound is for a backlog: one result alone always goes, however large (the network
    // stack's own body limit bounds it)
    let fits = flight.net.try_update(Ordering::SeqCst, Ordering::SeqCst, |cur| (cur == 0 || cur.saturating_add(n) <= crate::workers::MAX_WORKER_NET).then(|| cur.saturating_add(n)));
    if fits.is_err() {
        flight.net_over.store(true, Ordering::SeqCst);
        return;
    }
    if tx.send(m).is_err() {
        flight.net.fetch_sub(n, Ordering::SeqCst);
    }
}

fn sub(a: &std::sync::atomic::AtomicUsize, n: usize) {
    let _ = a.try_update(Ordering::SeqCst, Ordering::SeqCst, |v| Some(v.saturating_sub(n)));
}

fn apply(scope: &mut WorkerScope, net: &mut Net, flight: &Flight, out: &Outbox, id: WorkerId, m: ToWorker, probe: Option<&Probe>) {
    if !matches!(m, ToWorker::Message(_)) {
        sub(&flight.net, net_size(&m));
    }
    if let Some(p) = probe {
        debug_input(p, &m);
        // (script runs here too: promise reactions of a fetch, a WebAssembly compile)
        p.enter(match m {
            ToWorker::Message(_) => 1,
            ToWorker::Fetch(..) => 2,
            ToWorker::Socket(..) => 3,
        });
    }
    take_in(scope, net, flight, out, id, m);
    if let Some(p) = probe {
        p.leave();
        p.fetches.store(net.fetches.len(), Ordering::Relaxed);
        p.sockets.store(net.sockets.len(), Ordering::Relaxed);
    }
}

fn take_in(scope: &mut WorkerScope, net: &mut Net, flight: &Flight, out: &Outbox, wid: WorkerId, m: ToWorker) {
    match m {
        ToWorker::Message(d) => {
            sub(&flight.messages, 1);
            sub(&flight.bytes, d.byte_size());
            out.release(d.byte_size());
            scope.message(d);
        }
        ToWorker::Fetch(id, r) => {
            let host = net.fetches.remove(&id).map(|(_, host)| host);
            if let (Err(e), Some(host)) = (&r, host) {
                // (an abort the worker asked for is not news)
                if !matches!(e, NetError::Cancelled) {
                    tell(out, wid, &format!("A worker's fetch from {host} failed: {}", crate::worker_debug::net_error(e)));
                }
            }
            scope.fetch_done(id, loader::fetch_result(r));
        }
        ToWorker::Socket(id, ev) => {
            if matches!(ev, WsEvent::Closed { .. }) {
                net.sockets.remove(&id);
            }
            scope.socket_event(id, loader::socket_event(ev));
        }
    }
}

/// A warning in the page's console, about worker `id`, sent at once.
fn tell(out: &Outbox, id: WorkerId, text: &str) {
    if out.push_counted(id, FromWorker::Console(vec![warning(text)]), text.len() + 32) {
        out.wake();
    }
}

/// The debug lines of what reaches the worker.
fn debug_input(p: &Probe, m: &ToWorker) {
    let w = p.id;
    match m {
        ToWorker::Message(d) => {
            let n = p.got.fetch_add(1, Ordering::Relaxed) + 1;
            if crate::worker_debug::sample(n) {
                wdbg!(w, "worker took in message #{n} {}B", d.byte_size());
            }
        }
        ToWorker::Fetch(fid, Ok(r)) => wdbg!(w, "fetch done id={fid} {} {} type {:?} {}B", r.url.host(), r.status, r.mime, r.body.len()),
        ToWorker::Fetch(fid, Err(e)) => wdbg!(w, "fetch failed id={fid}: {}", crate::worker_debug::net_error(e)),
        ToWorker::Socket(sid, WsEvent::Open { .. }) => wdbg!(w, "socket opened id={sid}"),
        ToWorker::Socket(sid, WsEvent::Closed { code, .. }) => wdbg!(w, "socket closed id={sid} code={code}"),
        ToWorker::Socket(..) => {}
    }
}

/// The debug lines of what one pump of the worker gave out.
fn debug_output(id: WorkerId, p: &Probe, o: &WorkerOutput) {
    for d in &o.posts {
        let n = p.posted.fetch_add(1, Ordering::Relaxed) + 1;
        if crate::worker_debug::sample(n) {
            wdbg!(id, "worker posted message #{n} {}B", d.byte_size());
        }
    }
    for e in &o.errors {
        wdbg!(id, "worker error: {} ({}:{}:{})", crate::worker_debug::redact(&e.message), crate::worker_debug::host(&e.filename), e.lineno, e.colno);
    }
    if !o.aborts.is_empty() {
        wdbg!(id, "fetches aborted: {:?}", o.aborts);
    }
    if o.closed {
        wdbg!(id, "worker is over (close(), its stop handle, or its script could not start)");
    }
}

/// Who the worker's own requests come from: the worker's origin (from its start; `"null"`
/// is opaque: no cookies, `Origin: null`), the tab's document for partitioning.
pub(crate) fn worker_asker(ctx: &Ctx, script_url: &str) -> Option<Asker> {
    let top = ctx.top.clone()?;
    let origin = Url::parse(&ctx.req.origin).ok().filter(|u| u.is_http() && ctx.req.origin != "null");
    let opaque = origin.is_none();
    let referrer = if opaque {
        None
    } else {
        Url::parse(script_url).ok().filter(|u| u.is_http()).or_else(|| Url::parse(&ctx.req.document_url).ok().filter(|u| u.is_http()))
    };
    // an opaque origin is named by an address without one
    let initiator = if opaque { Url::parse("data:,").ok() } else { origin };
    Some(Asker { referrer, top_level: top, initiator, top_local: ctx.top_local, initiator_local: !opaque && ctx.owner_local, opaque, referrer_policy: ctx.referrer_policy, foreign_ancestor: ctx.foreign_ancestor })
}

/// Is this (a response's) type a JavaScript MIME type?
pub fn is_script_type(mime: &str) -> bool {
    let m = mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    matches!(
        m.as_str(),
        "text/javascript"
            | "application/javascript"
            | "application/ecmascript"
            | "application/x-ecmascript"
            | "application/x-javascript"
            | "text/ecmascript"
            | "text/javascript1.0"
            | "text/javascript1.1"
            | "text/javascript1.2"
            | "text/javascript1.3"
            | "text/javascript1.4"
            | "text/javascript1.5"
            | "text/jscript"
            | "text/livescript"
            | "text/x-ecmascript"
            | "text/x-javascript"
    )
}

/// A worker's script or import as text: always UTF-8 (a byte-order mark is dropped; no
/// charset from the response and no sniffing).
pub(crate) fn script_text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes)).into_owned()
}

/// A script response: 2xx and a JavaScript type (`mime` is the response's own header; the
/// network stack does not sniff).
pub(crate) fn check_script(resp: &Response) -> Result<(), String> {
    if !(200..300).contains(&resp.status) {
        return Err(format!("the server answered {}", resp.status));
    }
    if !is_script_type(&resp.mime) {
        return Err(format!("'{}' is not a JavaScript type", resp.mime.chars().take(80).collect::<String>()));
    }
    Ok(())
}

/// A request, waited for on this thread: at most `timeout`, and never past a raised stop.
fn wait_fetch(net: &NetService, req: Request, stop: &StopHandle, timeout: Duration) -> Result<Response, String> {
    let (tx, rx) = channel();
    let h = net.fetch(req, move |r| {
        let _ = tx.send(r);
    });
    let until = Instant::now() + timeout;
    loop {
        if stop.is_stopped() {
            h.cancel();
            return Err("the worker was stopped".into());
        }
        match rx.recv_timeout(POLL) {
            Ok(r) => return r.map_err(|e| crate::worker_debug::net_error(&e)),
            Err(RecvTimeoutError::Timeout) if Instant::now() >= until => {
                h.cancel();
                return Err("timed out".into());
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err("the request was lost".into()),
        }
    }
}

/// The worker's script, fetched as a request of its owner document: same-origin on every hop
/// (the network stack refuses a redirect elsewhere), cookies as for the owner, and the final
/// address checked again here. Returns (final address, text).
pub(crate) fn fetch_script(ctx: &Ctx) -> Result<(String, String), String> {
    let doc = Url::parse(&ctx.req.document_url).ok().filter(|u| u.is_http()).ok_or("the page has no network address")?;
    let top = ctx.top.clone().ok_or("the page has no network address")?;
    let url = Url::parse(&ctx.req.url).map_err(|e| format!("{e:?}"))?;
    let mut req = Request::get(url, ResourceKind::Script);
    let asker = Asker { referrer: Some(doc.clone()), top_level: top, initiator: Some(doc.clone()), top_local: ctx.top_local, initiator_local: ctx.owner_local, opaque: false, referrer_policy: ctx.referrer_policy, foreign_ancestor: ctx.foreign_ancestor };
    asker.stamp(&mut req);
    req.mode = FetchMode::SameOrigin;
    req.credentials = Credentials::SameOrigin;
    let resp = wait_fetch(&ctx.net, req, &ctx.req.stop, SCRIPT_TIMEOUT).inspect_err(|e| wdbg!(ctx.req.id, "script fetch failed: {}", crate::worker_debug::redact(e)))?;
    wdbg!(ctx.req.id, "script fetch {} {} type {:?} {}B", resp.url.host(), resp.status, resp.mime, resp.body.len());
    if !resp.url.is_http() || resp.url.origin() != doc.origin() {
        return Err("the script was redirected to another origin".into());
    }
    check_script(&resp)?;
    Ok((resp.url.as_str().to_string(), script_text(&resp.body)))
}

/// A classic worker's `importScripts` request: the page's classic-script request (kind
/// `Script`, `FetchMode::Subresource`, credentials as `Request::get` gives them, stamped by
/// the asker), with no cookies for an opaque worker.
pub(crate) fn import_classic(req: &mut Request, asker: &Asker) {
    req.mode = FetchMode::Subresource;
    if asker.opaque {
        req.credentials = Credentials::Omit;
    }
}

/// `importScripts` and module imports, answered on the worker's thread.
struct Env {
    id: WorkerId,
    net: Arc<NetService>,
    out: Arc<Outbox>,
    stop: StopHandle,
    asker: Option<Asker>,
    /// A module worker: its imports are CORS requests.
    module: bool,
}

impl Env {
    /// A `blob:` address the owner page minted: asked of the page (it may be busy or gone).
    fn owner_blob(&self, url: &str) -> Result<String, String> {
        let (tx, rx) = channel();
        self.out.push(self.id, FromWorker::Blob { url: url.to_string(), reply: tx });
        self.out.wake();
        let until = Instant::now() + BLOB_TIMEOUT;
        loop {
            if self.stop.is_stopped() {
                return Err("the worker was stopped".into());
            }
            match rx.recv_timeout(POLL) {
                Ok(Some((bytes, mime))) if mime.is_empty() || is_script_type(&mime) => return Ok(script_text(&bytes)),
                Ok(Some((_, mime))) => return Err(format!("'{}' is not a JavaScript type", mime.chars().take(80).collect::<String>())),
                Ok(None) => return Err("no such blob".into()),
                Err(RecvTimeoutError::Timeout) if Instant::now() >= until => return Err("the page did not answer".into()),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err("the page is gone".into()),
            }
        }
    }
}

impl WorkerEnv for Env {
    fn import_script(&mut self, url: &str) -> Result<String, String> {
        // (the thread blocks until the answer: say so before, not only after)
        wdbg!(self.id, "import start {} (the worker's thread waits for it)", crate::worker_debug::host(url));
        let r = self.import(url);
        match &r {
            Ok(text) => wdbg!(self.id, "import {} ok {}B", crate::worker_debug::host(url), text.len()),
            Err(e) => wdbg!(self.id, "import {} failed: {}", crate::worker_debug::host(url), crate::worker_debug::redact(&e)),
        }
        r
    }
}

impl Env {
    fn import(&mut self, url: &str) -> Result<String, String> {
        if self.stop.is_stopped() {
            return Err("the worker was stopped".into());
        }
        if loader::is_object_address(url) {
            return self.owner_blob(url);
        }
        let asker = self.asker.as_ref().ok_or("the page has no network address")?;
        let u = Url::parse(url).map_err(|e| format!("{e:?}"))?;
        let mut req = Request::get(u, ResourceKind::Script);
        asker.stamp(&mut req);
        if self.module {
            // module imports: same origin, or another one that allows it (CORS)
            req.mode = FetchMode::Cors;
            req.credentials = if asker.opaque { Credentials::Omit } else { Credentials::SameOrigin };
        } else {
            // classic `importScripts`: as the page loads a classic `<script src>` (the same
            // request kind and policy, no CORS); an opaque worker sends no cookies
            import_classic(&mut req, asker);
        }
        let resp = wait_fetch(&self.net, req, &self.stop, SCRIPT_TIMEOUT)?;
        wdbg!(self.id, "import fetch {} {} type {:?} {}B", resp.url.host(), resp.status, resp.mime, resp.body.len());
        check_script(&resp)?;
        Ok(script_text(&resp.body))
    }
}
