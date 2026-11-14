//! Dedicated workers with their page: the test plays the application, running every worker
//! on a thread of its own and carrying `CloneData` both ways through channels.

use super::tests::{join, T};
use super::tests_workers::Env;
use crate::page::workers::{WorkerId, WorkerRequest};
use crate::page::FetchResult;
use crate::script::StopHandle;
use crate::worker::{WorkerError, WorkerScope};
use crate::worker::CloneData;
use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

pub(super) enum FromW {
    Post(WorkerId, CloneData),
    Error(WorkerId, WorkerError),
    Closed(WorkerId, Instant),
    Failed(WorkerId, String),
    Log(String),
}

/// The application: a page, its workers' threads, and the files the network would serve.
pub(super) struct App {
    pub t: T,
    files: HashMap<String, String>,
    workers: HashMap<WorkerId, Sender<CloneData>>,
    pub stops: Vec<StopHandle>,
    tx: Sender<FromW>,
    rx: Receiver<FromW>,
    pub closed: Vec<(WorkerId, Instant)>,
    t0: Instant,
}

/// A worker's thread: the scope, pumped until it is over; its fetches answered from `files`.
fn worker_thread(req: WorkerRequest, files: HashMap<String, String>, rx: Receiver<CloneData>, tx: Sender<FromW>) {
    let id = req.id;
    let Some(source) = req.source.clone().or_else(|| files.get(&req.url).cloned()) else {
        let _ = tx.send(FromW::Failed(id, "404".to_string()));
        return;
    };
    let start = req.start(req.url.clone(), source);
    let env = Env(files.iter().map(|(k, v)| (k.clone(), Ok(v.clone()))).collect());
    let mut w = WorkerScope::new(start, req.stop.clone(), Box::new(env), join());
    let t0 = Instant::now();
    loop {
        let now = t0.elapsed().as_secs_f64() * 1000.0;
        let out = w.pump(now);
        for m in out.console {
            let _ = tx.send(FromW::Log(m.text));
        }
        for p in out.posts {
            let _ = tx.send(FromW::Post(id, p));
        }
        for e in out.errors {
            let _ = tx.send(FromW::Error(id, e));
        }
        let answered = !out.requests.is_empty();
        for f in out.requests {
            let r = files.get(&f.url).map(|b| FetchResult { status: 200, url: f.url.clone(), headers: vec![("content-type".into(), "application/json".into())], body: b.as_bytes().to_vec() });
            w.fetch_done(f.id, r);
        }
        if out.closed {
            let _ = tx.send(FromW::Closed(id, Instant::now()));
            return;
        }
        let wait = if answered { 0.0 } else { out.next_timer_ms.map_or(20.0, |t| (t - now).clamp(0.0, 20.0)) };
        match rx.recv_timeout(Duration::from_micros((wait * 1000.0) as u64)) {
            Ok(d) => w.message(d),
            Err(RecvTimeoutError::Timeout) => {}
            // the application dropped the worker (terminated): the thread ends
            Err(RecvTimeoutError::Disconnected) => {
                let _ = tx.send(FromW::Closed(id, Instant::now()));
                return;
            }
        }
        while let Ok(d) = rx.try_recv() {
            w.message(d);
        }
    }
}

impl App {
    pub fn new(html: &str, files: &[(&str, &str)]) -> App {
        let (tx, rx) = channel();
        let files = files.iter().map(|(k, v)| (format!("https://example.test/{k}"), v.to_string())).collect();
        let mut app = App { t: T::new(html), files, workers: HashMap::new(), stops: Vec::new(), tx, rx, closed: Vec::new(), t0: Instant::now() };
        app.turn();
        app
    }

    /// One round of the application's loop.
    pub fn turn(&mut self) {
        for r in self.t.p.take_worker_requests() {
            let (wtx, wrx) = channel();
            self.workers.insert(r.id, wtx);
            self.stops.push(r.stop.clone());
            let (files, tx) = (self.files.clone(), self.tx.clone());
            std::thread::spawn(move || worker_thread(r, files, wrx, tx));
        }
        for (id, d) in self.t.p.take_worker_posts() {
            if let Some(w) = self.workers.get(&id) {
                let _ = w.send(d);
            }
        }
        for id in self.t.p.take_worker_stops() {
            self.workers.remove(&id);
        }
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                FromW::Post(id, d) => self.t.p.worker_message(id, d),
                FromW::Error(id, e) => self.t.p.worker_error(id, e),
                FromW::Failed(id, why) => self.t.p.worker_failed(id, &why),
                FromW::Closed(id, at) => {
                    self.closed.push((id, at));
                    self.t.p.worker_closed(id);
                }
                FromW::Log(s) => self.t.log.push(format!("worker: {s}")),
            }
        }
        let now = self.t0.elapsed().as_secs_f64() * 1000.0;
        self.t.step(now);
    }

    /// Runs the loop until `done` holds (true) or `ms` passed (false).
    pub fn until(&mut self, ms: u64, done: impl Fn(&App) -> bool) -> bool {
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            self.turn();
            if done(self) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        false
    }

    pub fn has(&self, line: &str) -> bool {
        self.t.log.iter().any(|l| l == line)
    }

    /// Runs until the page logged `line` (panics with the log if it does not).
    pub fn expect(&mut self, line: &str) {
        let l = line.to_string();
        if !self.until(5000, move |a| a.has(&l)) {
            panic!("no {line:?} in {:#?}", self.t.log);
        }
    }
}

fn page(script: &str) -> String {
    format!("<!doctype html><body><script>{script}</script></body>")
}

#[test]
fn messages_go_there_and_back_in_order() {
    let html = page(
        "var w = new Worker('w.js', { name: 'echo' }), got = [];
         w.onmessage = function (e) {
           got.push(e.data);
           if (got.length === 100) console.log('order', got.every(function (v, i) { return v.i === i; }), got[99].echo, got[0].name);
         };
         for (var i = 0; i < 100; i++) w.postMessage({ i: i, echo: 'x' + i });",
    );
    let mut app = App::new(&html, &[("w.js", "onmessage = function (e) { postMessage({ i: e.data.i, echo: e.data.echo, name: self.name }); };")]);
    app.expect("log: order true x99 echo");
}

#[test]
fn a_transferred_buffer_is_detached_at_the_sender_each_way() {
    let html = page(
        "var w = new Worker('w.js');
         w.onmessage = function (e) { console.log('page got', new Uint8Array(e.data)[0], e.data.byteLength); };
         var b = new ArrayBuffer(8); new Uint8Array(b)[0] = 7;
         w.postMessage(b, [b]);
         console.log('page sent', b.byteLength);",
    );
    let w = "onmessage = function (e) {
               var u = new Uint8Array(e.data), out = new ArrayBuffer(4);
               new Uint8Array(out)[0] = u[0] + 1;
               postMessage(out, { transfer: [out] });
               console.log('worker', u.length, out.byteLength);
             };";
    let mut app = App::new(&html, &[("w.js", w)]);
    app.expect("log: page sent 0");
    app.expect("log: page got 8 4");
    app.expect("worker: worker 8 0");
}

#[test]
fn a_blob_and_a_file_cross_both_ways() {
    let html = page(
        "var w = new Worker('w.js');
         w.onmessage = function (e) {
           var d = e.data;
           d.back.text().then(function (t) { console.log('back', d.t, d.type, d.isBlob, d.name, d.back instanceof File, d.back.name, t); });
         };
         w.postMessage({ blob: new Blob(['hello'], { type: 'text/plain' }), file: new File(['x'], 'a.txt') });",
    );
    let w = "onmessage = function (e) {
               var b = e.data.blob;
               b.text().then(function (t) {
                 postMessage({ t: t, type: b.type, isBlob: b instanceof Blob, name: e.data.file.name, back: new File(['xyz'], 'f.txt') });
               });
             };";
    let mut app = App::new(&html, &[("w.js", w)]);
    app.expect("log: back hello text/plain true a.txt true f.txt xyz");
}

#[test]
fn a_function_cannot_be_posted_either_way() {
    let html = page(
        "var w = new Worker('w.js');
         w.onmessage = function (e) { console.log('worker says', e.data); };
         try { w.postMessage({ f: function () {} }); } catch (e) { console.log(e.name, e instanceof DOMException); }",
    );
    let w = "try { postMessage(function () {}); } catch (e) { postMessage(e.name); }";
    let mut app = App::new(&html, &[("w.js", w)]);
    app.expect("log: DataCloneError true");
    app.expect("log: worker says DataCloneError");
}

#[test]
fn errors_and_rejections_in_the_worker_reach_onerror() {
    let html = page(
        "var w = new Worker('w.js');
         w.onerror = function (e) { console.log('error', e instanceof ErrorEvent, e.message, e.filename); };
         w.postMessage('go');",
    );
    let w = "onmessage = function () { Promise.reject(new Error('nope')); throw new TypeError('in handler'); };
             throw new Error('boom');";
    let mut app = App::new(&html, &[("w.js", w)]);
    app.expect("log: error true Error: boom https://example.test/w.js");
    app.expect("log: error true Uncaught (in promise) Error: nope ");
    assert!(app.until(5000, |a| a.t.log.iter().any(|l| l.starts_with("log: error true TypeError: in handler"))), "{:#?}", app.t.log);
}

#[test]
fn terminate_stops_a_busy_worker_at_once_and_nothing_more_arrives() {
    let html = page(
        "var w = new Worker('busy.js');
         w.onmessage = function (e) { console.log('message', e.data); };
         setTimeout(function () { w.terminate(); console.log('terminated'); w.postMessage('late'); }, 50);",
    );
    let mut app = App::new(&html, &[("busy.js", "postMessage('before'); for (;;) {}")]);
    app.expect("log: terminated");
    let at = Instant::now();
    assert!(app.until(2000, |a| !a.closed.is_empty()), "the worker did not end");
    let (_, ended) = app.closed[0];
    assert!(ended.saturating_duration_since(at) < Duration::from_millis(200), "took {:?}", ended.saturating_duration_since(at));
    app.until(100, |_| false);
    assert!(!app.t.log.iter().any(|l| l.starts_with("log: message")), "{:#?}", app.t.log);
}

#[test]
fn a_worker_that_closes_itself_ends() {
    let html = page(
        "var w = new Worker('w.js');
         w.onmessage = function (e) { console.log('message', e.data); };",
    );
    let w = "postMessage('a'); close(); postMessage('b'); setTimeout(function () { postMessage('c'); }, 0);";
    let mut app = App::new(&html, &[("w.js", w)]);
    app.expect("log: message a");
    app.expect("log: message b");
    assert!(app.until(2000, |a| !a.closed.is_empty()));
    app.until(100, |_| false);
    assert!(!app.has("log: message c"));
    assert_eq!(app.t.p.live_workers(), 0);
}

#[test]
fn timers_and_fetch_in_a_worker() {
    let html = page(
        "var w = new Worker('w.js');
         w.onmessage = function (e) { console.log('value', e.data); };",
    );
    let w = "setTimeout(function () {
               fetch('data.json').then(function (r) { return r.json(); }).then(function (j) { postMessage(j.v * 2); });
             }, 10);";
    let mut app = App::new(&html, &[("w.js", w), ("data.json", "{\"v\": 21}")]);
    app.expect("log: value 42");
}
