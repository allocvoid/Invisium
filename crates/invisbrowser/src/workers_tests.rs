//! Dedicated workers in the application: pages that start workers, through the real
//! `PageHost` (on the test's thread, as the window's same-thread mode drives it, and on a page
//! thread) and real worker threads. Local data only: every worker comes from a `blob:` address.

use crate::host::{HostEnv, PageHost};
use crate::loader::{NetEvent, Sink};
use crate::msg::{FromPage, LoadDoc, ToPage};
use crate::pagethread::PageThread;
use crate::settings::Settings;
use crate::workers::WorkerStops;
use invisium::text::FontSystem;
use invisium::worker::WorkerId;
use invisium_net::NetService;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A tab: its host on this thread (results come back through a channel, as the window's event
/// queue brings them), or on a page thread of its own.
pub(crate) enum Rig {
    Here { host: PageHost, rx: Receiver<NetEvent>, epoch: Instant },
    Thread(PageThread),
}

fn net() -> Arc<NetService> {
    Arc::new(NetService::new(Settings::default().net_config()))
}

impl Rig {
    pub fn here() -> Rig {
        let (tx, rx) = channel::<NetEvent>();
        let tx = Mutex::new(tx);
        let sink: Sink = Arc::new(move |e| {
            let _ = tx.lock().unwrap_or_else(|e| e.into_inner()).send(e);
        });
        let epoch = Instant::now();
        let fonts = std::rc::Rc::new(std::cell::RefCell::new(FontSystem::new()));
        let env = HostEnv { tab: 7, net: net(), sink, fonts, gl: None, epoch, print_console: false, workers: WorkerStops::default() };
        Rig::Here { host: PageHost::new(env), rx, epoch }
    }

    pub fn thread() -> Rig {
        let mut t = PageThread::spawn(7, net(), Instant::now(), Arc::new(|| {}), None).expect("a page thread");
        t.send(ToPage::Tick { now_ms: 0.0, frame: false, active: true, force: true });
        Rig::Thread(t)
    }

    pub fn send(&mut self, m: ToPage) {
        match self {
            Rig::Here { host, .. } => host.send(m),
            Rig::Thread(t) => t.send(m),
        }
    }

    pub fn load(&mut self, nav: u64, script: &str) {
        let html = format!("<!doctype html><title>start</title><body><script>{script}</script></body>");
        self.send(ToPage::Load(Box::new(LoadDoc {
            nav,
            url: format!("https://example.test/{nav}"),
            html,
            internal: false,
            served_local: false,
            scripting: true,
            dark: false,
            load_images: false,
            show_now: true,
            referrer_policy: None,
        })));
    }

    /// One turn of the owner's loop.
    pub fn poll(&mut self) -> Vec<FromPage> {
        match self {
            Rig::Here { host, rx, epoch } => {
                while let Ok(ev) = rx.try_recv() {
                    host.send(ToPage::Net(ev));
                }
                let now_ms = epoch.elapsed().as_secs_f64() * 1000.0;
                host.send(ToPage::Tick { now_ms, frame: false, active: true, force: false });
                host.take_output()
            }
            Rig::Thread(t) => t.poll(),
        }
    }

    pub fn stops(&self) -> WorkerStops {
        match self {
            Rig::Here { host, .. } => host.worker_stops(),
            Rig::Thread(t) => t.worker_stops(),
        }
    }

    /// Runs the loop until the page's title starts with `want`; returns the title and the
    /// console lines seen (panics after `within`).
    pub fn title(&mut self, want: &str, within: Duration) -> (String, Vec<String>) {
        let until = Instant::now() + within;
        let mut console = Vec::new();
        let mut last = String::new();
        loop {
            for m in self.poll() {
                match m {
                    FromPage::State(s) => last = s.title,
                    FromPage::Console(lines) => console.extend(lines),
                    _ => {}
                }
            }
            if last.starts_with(want) {
                return (last, console);
            }
            assert!(Instant::now() < until, "no title {want:?}: last {last:?}, console {console:?}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Runs the loop until `done` holds (true) or `within` passes (false).
    pub fn until(&mut self, within: Duration, mut done: impl FnMut() -> bool) -> bool {
        let until = Instant::now() + within;
        while Instant::now() < until {
            self.poll();
            if done() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        false
    }
}

/// Page script that makes a worker from `src` (JavaScript text, as a JavaScript string
/// literal) as `w`.
pub(crate) fn worker(src: &str, name: &str) -> String {
    format!("var w = new Worker(URL.createObjectURL(new Blob([{src}], {{ type: 'text/javascript' }})), {{ name: '{name}' }});")
}

pub(crate) fn ended(ids: &[WorkerId]) -> bool {
    let e = crate::worker_thread::ENDED.lock().unwrap_or_else(|e| e.into_inner());
    ids.iter().all(|id| e.contains(id))
}

const ECHO: &str = r#"
    var w0 = new Worker(URL.createObjectURL(new Blob(["onmessage = function (e) { console.log('got ' + e.data); postMessage('pong:' + e.data); };"])), { name: 'echo' });
    w0.onmessage = function (e) { document.title = e.data; };
    w0.postMessage('ping');
"#;

#[test]
fn a_blob_worker_answers_on_the_windows_thread() {
    let mut rig = Rig::here();
    rig.load(1, ECHO);
    let (title, console) = rig.title("pong", Duration::from_secs(10));
    assert_eq!(title, "pong:ping");
    assert!(console.iter().any(|l| l == "[worker echo] got ping"), "{console:?}");
}

#[test]
fn a_blob_worker_answers_on_a_page_thread() {
    let mut rig = Rig::thread();
    rig.load(1, ECHO);
    let (title, console) = rig.title("pong", Duration::from_secs(10));
    assert_eq!(title, "pong:ping");
    assert!(console.iter().any(|l| l == "[worker echo] got ping"), "{console:?}");
    if let Rig::Thread(t) = rig {
        assert!(t.shutdown(Duration::from_secs(1)));
    }
}

#[test]
fn terminate_frees_a_looping_workers_thread_at_once() {
    let mut rig = Rig::here();
    let script = worker("\"postMessage('up'); setTimeout(function () { for (;;) {} }, 10);\"", "spin")
        + "w.onmessage = function () { document.title = 'up'; setTimeout(function () { w.terminate(); document.title = 'terminated'; }, 50); };";
    rig.load(1, &script);
    rig.title("up", Duration::from_secs(10));
    let ids = rig.stops().ids();
    assert_eq!(ids.len(), 1);
    rig.title("terminated", Duration::from_secs(10));
    let t0 = Instant::now();
    assert!(rig.until(Duration::from_secs(5), || ended(&ids)), "the thread did not end");
    let took = t0.elapsed();
    assert!(took < Duration::from_millis(200), "took {took:?}");
    // and the pool forgot it (the page confirmed its end)
    let stops = rig.stops();
    assert!(rig.until(Duration::from_secs(2), || stops.ids().is_empty()));
}

#[test]
fn closing_the_tab_ends_its_workers_threads() {
    let mut rig = Rig::thread();
    let script = worker("\"postMessage('up'); setTimeout(function () { for (;;) {} }, 10);\"", "a") + "w.onmessage = function () { document.title = 'up'; };";
    rig.load(1, &script);
    rig.title("up", Duration::from_secs(10));
    let ids = rig.stops().ids();
    assert_eq!(ids.len(), 1);
    let Rig::Thread(t) = rig else { unreachable!() };
    let t0 = Instant::now();
    assert!(t.shutdown(Duration::from_secs(1)));
    while !ended(&ids) {
        assert!(t0.elapsed() < Duration::from_secs(2), "the worker thread did not end");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(t0.elapsed() < Duration::from_millis(500), "took {:?}", t0.elapsed());
}

#[test]
fn an_error_in_a_worker_reaches_the_page() {
    let mut rig = Rig::here();
    let script = worker("\"function f() { throw new Error('boom'); } f();\"", "thrower") + "w.onerror = function (e) { document.title = 'error ' + e.message; };";
    rig.load(1, &script);
    let (title, _) = rig.title("error", Duration::from_secs(10));
    assert!(title.contains("boom"), "{title}");
}

#[test]
fn a_tab_gets_sixteen_workers_and_no_more() {
    let mut rig = Rig::thread();
    let script = r#"
        var up = 0, made = 0, err = '';
        for (var i = 0; i < 17; i++) {
            try {
                var x = new Worker(URL.createObjectURL(new Blob(["postMessage('up'); setTimeout(function () { for (;;) {} }, 10);"])));
                x.onmessage = function () { up++; if (up == 16) document.title = 'made ' + made + ' ' + err; };
                made++;
            } catch (e) { err = e.name; }
        }
    "#;
    rig.load(1, script);
    let (title, _) = rig.title("made", Duration::from_secs(20));
    assert_eq!(title, "made 16 QuotaExceededError");
    let ids = rig.stops().ids();
    assert_eq!(ids.len(), 16);
    let Rig::Thread(t) = rig else { unreachable!() };
    assert!(t.shutdown(Duration::from_secs(1)));
    let t0 = Instant::now();
    while !ended(&ids) {
        assert!(t0.elapsed() < Duration::from_secs(2), "the workers' threads did not end");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn import_scripts_reads_an_address_the_owner_minted() {
    let mut rig = Rig::here();
    let script = r#"
        var lib = URL.createObjectURL(new Blob(['self.twice = function (x) { return x * 2; };'], { type: 'text/javascript' }));
        var page = URL.createObjectURL(new Blob(['<p>'], { type: 'text/html' }));
        var src = "onmessage = function (e) { importScripts(e.data[0]); var r = 'got ' + twice(21);"
            + " try { importScripts(e.data[1]); r += ' html ran'; } catch (x) { r += ' html refused'; }"
            + " try { importScripts('blob:https://example.test/nothing'); } catch (x) { r += ', unknown refused'; }"
            + " postMessage(r); };";
        var w = new Worker(URL.createObjectURL(new Blob([src])));
        w.onmessage = function (e) { document.title = e.data; };
        w.postMessage([lib, page]);
    "#;
    rig.load(1, script);
    let (title, _) = rig.title("got", Duration::from_secs(10));
    assert_eq!(title, "got 42 html refused, unknown refused");
}

#[test]
fn a_flood_of_messages_stops_the_worker_and_tells_the_page() {
    let mut rig = Rig::here();
    // the worker never takes its messages in; the page posts 20,000 a turn
    let script = worker("\"setTimeout(function () { for (;;) {} }, 0);\"", "deaf")
        + "w.onerror = function (e) { document.title = 'flood ' + e.message; };
           var timer = setInterval(function () { try { for (var i = 0; i < 20000; i++) w.postMessage(i); } catch (e) { document.title = 'page refused ' + e.name; clearInterval(timer); } }, 1);";
    rig.load(1, &script);
    let (title, _) = rig.title("flood", Duration::from_secs(30));
    assert_eq!(title, format!("flood {}", crate::workers::FLOOD_MESSAGE));
    let ids = rig.stops().ids();
    let stops = rig.stops();
    assert!(rig.until(Duration::from_secs(5), || stops.ids().is_empty()), "the worker was not stopped");
    assert!(ended(&ids));
}

#[test]
fn a_worker_thread_that_panics_does_not_take_the_tab_down() {
    let mut rig = Rig::thread();
    let script = worker("\"postMessage('never')\"", crate::worker_thread::TEST_PANIC_NAME) + "w.onerror = function (e) { document.title = 'error ' + e.message; };";
    rig.load(1, &script);
    let (title, _) = rig.title("error", Duration::from_secs(10));
    assert!(title.contains("crashed"), "{title}");
    let stops = rig.stops();
    assert!(rig.until(Duration::from_secs(5), || stops.ids().is_empty()), "the worker was not confirmed over");
    // the tab lives on: another document, another worker
    rig.load(2, ECHO);
    let (title, _) = rig.title("pong", Duration::from_secs(10));
    assert_eq!(title, "pong:ping");
    let Rig::Thread(t) = rig else { unreachable!() };
    assert!(t.shutdown(Duration::from_secs(1)));
}

#[test]
fn one_turn_takes_at_most_a_batch_and_wakes_again_for_the_rest() {
    use crate::workers::{warning, FromWorker, Outbox, DELIVER_MAX_BYTES, DELIVER_MAX_MESSAGES};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let wakes = Arc::new(AtomicUsize::new(0));
    let w = wakes.clone();
    let out = Outbox::new(Arc::new(move || {
        w.fetch_add(1, Ordering::SeqCst);
    }));
    for _ in 0..2500 {
        assert!(out.push_counted(1, FromWorker::Console(vec![warning("x")]), 10));
    }
    out.push(1, FromWorker::Closed);
    out.wake();
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    assert_eq!(out.take_for_test().len(), DELIVER_MAX_MESSAGES);
    assert_eq!(out.held(1), (2500 - DELIVER_MAX_MESSAGES, (2500 - DELIVER_MAX_MESSAGES) * 10));
    assert_eq!(wakes.load(Ordering::SeqCst), 2, "the rest wakes the loop again");
    assert_eq!(out.take_for_test().len(), DELIVER_MAX_MESSAGES);
    // the last share carries the end along, in order
    let last = out.take_for_test();
    assert_eq!(last.len(), 2500 - 2 * DELIVER_MAX_MESSAGES + 1);
    assert!(matches!(last.last(), Some((1, FromWorker::Closed))));
    assert_eq!(out.held(1), (0, 0));
    assert_eq!(wakes.load(Ordering::SeqCst), 3);
    // bytes: a big first item always goes, then the byte bound holds
    out.push_counted(2, FromWorker::Console(vec![warning("big")]), DELIVER_MAX_BYTES);
    out.push_counted(2, FromWorker::Console(vec![warning("small")]), 1);
    assert_eq!(out.take_for_test().len(), 1);
    assert_eq!(out.take_for_test().len(), 1);
}

#[test]
fn a_worker_posting_without_end_leaves_the_page_its_turns() {
    // 5,000 posts in one go arrive in order, over several turns of the page's loop
    let mut rig = Rig::here();
    let script = worker("\"for (var i = 0; i < 5000; i++) postMessage(i);\"", "chatty")
        + "var n = 0, bad = 0; w.onmessage = function (e) { if (e.data !== n) bad++; n++; if (n == 5000) document.title = 'all ' + bad; };";
    rig.load(1, &script);
    let (title, _) = rig.title("all", Duration::from_secs(20));
    assert_eq!(title, "all 0");
}

#[test]
fn a_worker_flooding_the_console_is_cut_short() {
    use crate::workers::{MAX_CONSOLE_LINE, MAX_CONSOLE_LINES};
    let mut rig = Rig::here();
    let script = worker("\"var s = 'é'.repeat(3000); for (var i = 0; i < 1000; i++) console.log(s); postMessage('done');\"", "noisy")
        + "w.onmessage = function () { document.title = 'done'; };";
    rig.load(1, &script);
    let (_, console) = rig.title("done", Duration::from_secs(20));
    let lines: Vec<&String> = console.iter().filter(|l| l.starts_with("[worker noisy]")).collect();
    assert!(lines.iter().all(|l| l.len() <= MAX_CONSOLE_LINE + 40), "lines are cut");
    let warned: Vec<&String> = console.iter().filter(|l| l.contains("console lines of workers were dropped")).collect();
    assert!(!warned.is_empty(), "no warning");
    let dropped: usize = warned.iter().filter_map(|l| l.split_whitespace().find_map(|w| w.parse::<usize>().ok())).sum();
    assert_eq!(lines.len() + dropped, 1000);
    assert!(lines.len() <= MAX_CONSOLE_LINES * warned.len(), "{} lines", lines.len());
}

#[test]
fn a_pools_workers_share_one_byte_total() {
    use crate::workers::{warning, FromWorker, Outbox, MAX_POOL_BYTES};
    let out = Outbox::new(Arc::new(|| {}));
    let chunk = 200 << 20;
    assert!(out.push_counted(1, FromWorker::Console(vec![warning("a")]), chunk));
    assert!(out.push_counted(2, FromWorker::Console(vec![warning("b")]), chunk));
    // each worker is under its own bound, but the pool is full
    assert!(!out.push_counted(3, FromWorker::Console(vec![warning("c")]), chunk));
    // the page side counts against the same total
    assert!(!out.reserve(MAX_POOL_BYTES - 2 * chunk + 1));
    assert!(out.reserve(MAX_POOL_BYTES - 2 * chunk));
    out.release(MAX_POOL_BYTES - 2 * chunk);
    // taken in: room again
    out.take_for_test();
    out.take_for_test();
    assert!(out.push_counted(3, FromWorker::Console(vec![warning("c")]), chunk));
}

#[test]
fn the_process_wide_thread_cap_counts_every_pools_threads() {
    use crate::worker_thread::claim;
    use std::sync::atomic::{AtomicUsize, Ordering};
    // (a counter of its own: the real one is shared with the tests running alongside)
    let live = AtomicUsize::new(0);
    // four tabs of sixteen fill it; a fifth tab's first worker is refused
    for _ in 0..4 {
        for _ in 0..16 {
            assert!(claim(&live, crate::workers::MAX_PROCESS_THREADS));
        }
    }
    assert!(!claim(&live, crate::workers::MAX_PROCESS_THREADS));
    // a thread that ended frees its place
    live.fetch_sub(1, Ordering::SeqCst);
    assert!(claim(&live, crate::workers::MAX_PROCESS_THREADS));
    assert_eq!(live.load(Ordering::SeqCst), 64);
}

#[test]
fn classic_import_scripts_asks_as_a_pages_classic_script() {
    use crate::loader::Asker;
    use crate::worker_thread::import_classic;
    use invisium_net::{Credentials, FetchMode, Request, ResourceKind, Url};
    let page = Url::parse("https://example.test/page").expect("url");
    let cdn = Url::parse("https://cdn.example.org/lib.js").expect("url");
    let asker = Asker { referrer: Some(page.clone()), top_level: page.clone(), initiator: Some(page.clone()), top_local: false, initiator_local: false, opaque: false, referrer_policy: None, foreign_ancestor: false };
    // what the page does for a classic cross-origin `<script src>`
    let mut by_page = Request::get(cdn.clone(), ResourceKind::Script);
    asker.stamp(&mut by_page);
    let mut by_worker = Request::get(cdn.clone(), ResourceKind::Script);
    asker.stamp(&mut by_worker);
    import_classic(&mut by_worker, &asker);
    assert_eq!(by_worker.mode, FetchMode::Subresource);
    assert_eq!(by_worker.mode, by_page.mode);
    assert_eq!(by_worker.credentials, by_page.credentials);
    // an opaque worker sends no cookies
    let opaque = Asker { opaque: true, referrer: None, initiator: Url::parse("data:,").ok(), ..asker };
    let mut req = Request::get(cdn, ResourceKind::Script);
    opaque.stamp(&mut req);
    import_classic(&mut req, &opaque);
    assert_eq!(req.credentials, Credentials::Omit);
}

/// A `WorkerEnv` with nothing to import.
struct NoImports;

impl invisium::worker::WorkerEnv for NoImports {
    fn import_script(&mut self, _: &str) -> Result<String, String> {
        Err("none".into())
    }
}

fn scope(src: &str) -> invisium::worker::WorkerScope {
    let start = invisium::worker::WorkerStart {
        id: 900_000,
        url: "https://example.test/w.js".into(),
        source: src.into(),
        module: false,
        name: String::new(),
        origin: "https://example.test".into(),
        bitmaps: Default::default(),
    };
    invisium::worker::WorkerScope::new(start, invisium::StopHandle::new(), Box::new(NoImports), crate::loader::url_join())
}

#[test]
fn late_results_after_the_network_was_cut_off_are_ignored() {
    // what the worker's thread does when its network overflowed: every request in flight is
    // answered with a failure at once; the real results that come later must change nothing
    let mut s = scope("fetch('https://example.test/a').then(function () { postMessage('ok'); }, function () { postMessage('failed'); });");
    let o = s.pump(0.0);
    assert_eq!(o.requests.len(), 1);
    let id = o.requests[0].id;
    s.fetch_done(id, None);
    let o = s.pump(1.0);
    assert_eq!(o.posts.len(), 1, "the failure reached the script");
    let late = invisium::page::FetchResult { status: 200, url: "https://example.test/a".into(), headers: Vec::new(), body: b"late".to_vec() };
    s.fetch_done(id, Some(late.clone()));
    s.fetch_done(id, Some(late));
    let o = s.pump(2.0);
    assert!(o.posts.is_empty() && o.errors.is_empty(), "a late result ran script: {:?}", o.posts.len());
}

#[test]
fn worker_scripts_are_utf8_and_must_be_javascript() {
    use crate::worker_thread::{check_script, is_script_type, script_text};
    use invisium_net::{Headers, Response, Route, Url};
    assert_eq!(script_text(b"\xEF\xBB\xBFvar \xC3\xA9 = 1;"), "var é = 1;");
    // no charset sniffing: a meta-like comment changes nothing, Latin-1 bytes are not guessed
    assert_eq!(script_text(b"/* charset=iso-8859-1 */ '\xC3\xA9'"), "/* charset=iso-8859-1 */ 'é'");
    for t in ["text/javascript", "application/javascript; charset=utf-8", "TEXT/ECMASCRIPT", "application/x-javascript", "text/javascript1.5", "text/jscript", "text/livescript", "text/x-ecmascript"] {
        assert!(is_script_type(t), "{t}");
    }
    for t in ["", "text/plain", "application/json", "text/html", "application/wasm", "text/javascript2.0", "javascript"] {
        assert!(!is_script_type(t), "{t:?}");
    }
    let resp = |status: u16, mime: &str| Response {
        url: Url::parse("https://example.test/w.js").expect("url"),
        status,
        headers: Headers::new(),
        body: b"postMessage(1)".to_vec(),
        mime: mime.into(),
        charset: None,
        from_cache: false,
        redirects: 0,
        via: Route::Direct,
        served_local: false,
    };
    assert!(check_script(&resp(200, "text/javascript")).is_ok());
    assert!(check_script(&resp(404, "text/javascript")).is_err());
    let refused = check_script(&resp(200, "application/json")).expect_err("a JSON type is refused");
    assert!(refused.contains("not a JavaScript type"), "{refused}");
    assert!(check_script(&resp(200, "")).is_err(), "no type is no JavaScript type");
}

/// The context a worker's thread starts from, for `worker_asker`.
fn ctx(origin: &str, document_url: &str, top: &str) -> crate::worker_thread::Ctx {
    let (tx, rx) = channel();
    let req = invisium::worker::WorkerRequest {
        id: 900_001,
        url: format!("{document_url}/w.js"),
        source: Some(String::new()),
        module: false,
        name: String::new(),
        origin: origin.into(),
        document_url: document_url.into(),
        stop: invisium::StopHandle::new(),
        bitmaps: Default::default(),
    };
    crate::worker_thread::Ctx {
        req,
        net: net(),
        out: crate::workers::Outbox::new(Arc::new(|| {})),
        rx,
        tx,
        flight: Arc::default(),
        // (as `WorkerPool::start` gives it: only a network address)
        top: invisium_net::Url::parse(top).ok().filter(|u| u.is_http()),
        top_local: false,
        owner_local: true,
        shown: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        referrer_policy: None,
        foreign_ancestor: false,
    }
}

#[test]
fn a_workers_requests_carry_its_own_origin() {
    use crate::worker_thread::worker_asker;
    // an ordinary worker: its origin asks, the tab's document partitions
    let c = ctx("https://example.test", "https://example.test/doc", "https://example.test/doc");
    let a = worker_asker(&c, "https://example.test/w.js").expect("an asker");
    assert!(!a.opaque);
    assert_eq!(a.initiator.as_ref().map(|u| u.origin()), Some("https://example.test".to_string()));
    assert_eq!(a.referrer.as_ref().map(|u| u.as_str().to_string()), Some("https://example.test/w.js".to_string()));
    assert!(a.initiator_local, "the owner document was local");
    // an opaque worker: `data:,` as initiator, no referrer, no cookies, never local
    let c = ctx("null", "https://example.test/doc", "https://example.test/doc");
    let a = worker_asker(&c, "blob:null/1").expect("an asker");
    assert!(a.opaque);
    assert_eq!(a.initiator.as_ref().map(|u| u.scheme().to_string()), Some("data".to_string()));
    assert!(a.referrer.is_none());
    assert!(!a.initiator_local);
    let f = invisium::page::ScriptFetch { id: 1, url: "https://example.test/x".into(), method: "GET".into(), headers: Vec::new(), body: None, same_origin: false, credentials: 2, referrer_policy: None };
    let req = crate::loader::script_request(f, &a).expect("a request");
    assert_eq!(req.credentials, invisium_net::Credentials::Omit, "an opaque worker sends no cookies");
    // a framed document's worker: the frame's origin asks, the tab's document partitions
    let c = ctx("https://frame.example.org", "https://frame.example.org/inner", "https://example.test/doc");
    let a = worker_asker(&c, "https://frame.example.org/w.js").expect("an asker");
    assert_eq!(a.initiator.as_ref().map(|u| u.origin()), Some("https://frame.example.org".to_string()));
    assert_eq!(a.top_level.origin(), "https://example.test");
    // a tab without a network address makes no requests
    let c = ctx("https://example.test", "https://example.test/doc", "about:blank");
    assert!(worker_asker(&c, "https://example.test/w.js").is_none());
}

fn response_of(len: usize) -> invisium_net::Response {
    invisium_net::Response {
        url: invisium_net::Url::parse("https://example.test/big.wasm").expect("url"),
        status: 200,
        headers: invisium_net::Headers::new(),
        body: vec![0; len],
        mime: "application/wasm".into(),
        charset: None,
        from_cache: false,
        redirects: 0,
        via: invisium_net::Route::Direct,
        served_local: false,
    }
}

#[test]
fn one_network_result_larger_than_the_backlog_bound_still_reaches_the_worker() {
    use crate::worker_thread::deliver_net;
    use crate::workers::{Flight, ToWorker, MAX_WORKER_NET};
    use std::sync::atomic::Ordering;
    let flight = Flight::default();
    let (tx, rx) = channel();
    // a body at the network stack's own limit (64 MiB) is more than the bound with its overhead
    deliver_net(&flight, &tx, ToWorker::Fetch(1, Ok(response_of(MAX_WORKER_NET))));
    assert!(!flight.net_over.load(Ordering::SeqCst), "one result alone is not a backlog");
    assert!(matches!(rx.try_recv(), Ok(ToWorker::Fetch(1, Ok(r))) if r.body.len() == MAX_WORKER_NET));
    // while it has not been taken in, a second one is a backlog: dropped, and the worker told
    deliver_net(&flight, &tx, ToWorker::Fetch(2, Ok(response_of(1 << 20))));
    assert!(flight.net_over.load(Ordering::SeqCst));
    assert!(rx.try_recv().is_err());
}

#[test]
fn one_message_larger_than_the_queue_bound_is_admitted_alone() {
    use crate::workers::{warning, FromWorker, Outbox, MAX_POOL_BYTES, MAX_QUEUED_BYTES};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let wakes = Arc::new(AtomicUsize::new(0));
    let w = wakes.clone();
    let out = Outbox::new(Arc::new(move || {
        w.fetch_add(1, Ordering::SeqCst);
    }));
    let big = MAX_QUEUED_BYTES + 1;
    assert!(out.push_counted(1, FromWorker::Console(vec![warning("big")]), big), "alone: admitted");
    assert!(!out.push_counted(1, FromWorker::Console(vec![warning("more")]), 1), "behind it: a backlog");
    out.wake();
    assert_eq!(wakes.load(Ordering::SeqCst), 1, "a single large item wakes the page");
    assert_eq!(out.take_for_test().len(), 1);
    assert_eq!(out.held(1), (0, 0));
    // the pool's bound: one item alone in the pool passes it, not one next to others
    assert!(out.push_counted(2, FromWorker::Console(vec![warning("x")]), MAX_POOL_BYTES + 1));
    assert!(!out.push_counted(3, FromWorker::Console(vec![warning("y")]), MAX_POOL_BYTES / 2));
}

#[test]
fn a_failed_fetch_of_a_worker_rejects_and_says_so_in_the_pages_console() {
    let mut rig = Rig::here();
    // a closed port on this machine: refused at once, never the outside network
    let script = worker("\"fetch('http://127.0.0.1:9/x').then(function () { postMessage('ok'); }, function (e) { postMessage('rejected ' + e.name); });\"", "f")
        + "w.onmessage = function (e) { document.title = e.data; };";
    rig.load(1, &script);
    let (title, mut console) = rig.title("rejected", Duration::from_secs(20));
    assert_eq!(title, "rejected TypeError");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !console.iter().any(|l| l.starts_with("[worker f] A worker's fetch from 127.0.0.1 failed")) {
        assert!(Instant::now() < deadline, "no warning: {console:?}");
        for m in rig.poll() {
            if let FromPage::Console(lines) = m {
                console.extend(lines);
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_workers_requests_follow_its_documents_place_and_referrer_policy() {
    use crate::worker_thread::{fetch_script, worker_asker};
    use invisium_net::{RefPolicy, Url};
    use std::io::{Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = l.local_addr().unwrap().port();
    let heads = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = heads.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
            let (mut buf, mut b) = (Vec::new(), [0u8; 1024]);
            while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                match s.read(&mut b) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buf.extend_from_slice(&b[..n]),
                }
            }
            seen.lock().unwrap().push(String::from_utf8_lossy(&buf).to_string());
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\nContent-Length: 1\r\nConnection: close\r\n\r\n1");
        }
    });
    let base = format!("http://127.0.0.1:{port}");
    let doc = format!("{base}/doc");
    // (plain HTTP allowed: the server speaks no TLS)
    let net = Arc::new(NetService::new(invisium_net::NetConfig { https_only: false, ..Settings::default().net_config() }));
    let cases = [(false, None), (true, Some(RefPolicy::NoReferrer))];
    for (i, (foreign, policy)) in cases.into_iter().enumerate() {
        let mut c = ctx(&base, &doc, &doc);
        c.req.url = format!("{base}/w{i}.js");
        c.net = net.clone();
        c.foreign_ancestor = foreign;
        c.referrer_policy = policy;
        let at = Url::parse(&doc).unwrap();
        c.net.set_script_cookie(&at, &at, "k=v");
        let got = fetch_script(&c);
        assert!(got.is_ok(), "{got:?}");
        // and what the worker itself asks for
        let a = worker_asker(&c, &c.req.url).expect("an asker");
        assert_eq!((a.foreign_ancestor, a.referrer_policy), (foreign, policy));
    }
    let heads = heads.lock().unwrap().clone();
    let get = |path: &str, name: &str| {
        let h = heads.iter().find(|h| h.starts_with(&format!("GET {path} "))).expect("asked for");
        h.lines().find_map(|l| l.split_once(':').filter(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim().to_string()))
    };
    // a document of the tab's own: its cookie, its address as the referrer
    assert_eq!((get("/w0.js", "Cookie"), get("/w0.js", "Referer")), (Some("k=v".to_string()), Some(doc.clone())));
    // one below a frame of another site, with `no-referrer`: neither
    assert_eq!((get("/w1.js", "Cookie"), get("/w1.js", "Referer")), (None, None));
}
