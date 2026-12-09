//! A tab's host on its own thread, without a window, on local data only.

use crate::loader::NetEvent;
use crate::msg::{FromPage, LoadDoc, Pointer, ToPage};
use crate::pagethread::{tidy, PageThread, MAX_QUEUED_INPUT, NOT_RESPONDING};
use crate::settings::Settings;
use invisium::page::PointerButton;
use invisium_net::{NetError, NetService};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn thread() -> PageThread {
    let net = Arc::new(NetService::new(Settings::default().net_config()));
    PageThread::spawn(7, net, Instant::now(), Arc::new(|| {}), None).expect("a page thread")
}

/// A GPU device that records what it is told and reads back fixed pixels.
#[derive(Default)]
struct FakeGl {
    log: Vec<String>,
}

impl invisium::draw::gl::GlDevice for FakeGl {
    fn create(&mut self) -> Option<u32> {
        self.log.push("create".into());
        Some(5)
    }
    fn destroy(&mut self, _ctx: u32) {
        self.log.push("destroy".into());
    }
    fn image(&self, _ctx: u32) -> invisium::draw::ImageId {
        77
    }
    fn run(&mut self, ctx: u32, cmds: &mut Vec<invisium::draw::gl::Cmd>) {
        use invisium::draw::gl::Cmd;
        for c in cmds.drain(..) {
            let name = match c {
                Cmd::Configure { .. } => "configure",
                Cmd::Present => "present",
                Cmd::Draw(_) => "draw",
                Cmd::Clear { .. } => "clear",
                Cmd::ProgramCreate { .. } => "program",
                Cmd::BufferCreate { .. } => "buffer",
                _ => "other",
            };
            self.log.push(format!("{name}@{ctx}"));
        }
    }
    fn read_pixels(&mut self, _ctx: u32, _t: &invisium::draw::gl::Target, _c: u32, rect: invisium::draw::gl::Rect4) -> Option<(invisium::draw::gl::TexFormat, Vec<u8>)> {
        self.log.push("read".into());
        let n = (rect[2] * rect[3]).max(0) as usize;
        Some((invisium::draw::gl::TexFormat::Rgba8, [7u8, 8, 9, 10].repeat(n)))
    }
    fn read_buffer(&mut self, _ctx: u32, _b: u32, _o: u32, len: u32) -> Option<Vec<u8>> {
        Some(vec![0; len as usize])
    }
    fn stats(&self) -> invisium::draw::gl::GlStats {
        Default::default()
    }
}

#[test]
fn webgl_on_a_page_thread_runs_on_the_owners_device_in_order() {
    use std::cell::RefCell;
    use std::rc::Rc;
    let net = Arc::new(NetService::new(Settings::default().net_config()));
    let in_flight = crate::glproxy::InFlight::default();
    let mut t = PageThread::spawn(8, net, Instant::now(), Arc::new(|| {}), Some(in_flight.clone())).expect("a page thread");
    let fake = Rc::new(RefCell::new(FakeGl::default()));
    let dev: crate::host::GlDev = fake.clone();
    let mut server = crate::glproxy::GlServer::new(in_flight.clone());
    t.send(load(
        1,
        "<canvas id=c width=8 height=8></canvas><script>
        var gl = document.getElementById('c').getContext('webgl');
        gl.clearColor(1, 0, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT);
        var px = new Uint8Array(4);
        gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, px);
        document.title = 'px ' + px.join(',');</script>",
    ));
    t.send(ToPage::Viewport { w: 200.0, h: 100.0, raster_scale: 1.0 });
    t.send(ToPage::Tick { now_ms: 0.0, frame: true, active: true, force: false });
    // the owner's loop: serve WebGL calls as they come, answer questions
    let until = Instant::now() + Duration::from_secs(10);
    let (mut title, mut frame_at) = (String::new(), None);
    while frame_at.is_none() || title.is_empty() {
        assert!(Instant::now() < until, "no frame or title (title {title:?})");
        for m in t.poll() {
            match m {
                FromPage::Gl(calls) => {
                    let mut answers = Vec::new();
                    server.queue(calls);
                    while server.backlog() {
                        server.serve(Some(&dev), &mut crate::glproxy::Budget::new(), &mut |a| answers.push(a));
                    }
                    for a in answers {
                        t.gl_answer(a);
                    }
                }
                FromPage::State(s) if s.title.starts_with("px") => title = s.title,
                FromPage::Frame(_) => frame_at = Some(fake.borrow().log.len()),
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(title, "px 7,8,9,10");
    let log = fake.borrow().log.clone();
    assert_eq!(log.first().map(String::as_str), Some("create"), "{log:?}");
    let read = log.iter().position(|l| l == "read").expect("a read");
    assert!(log[..read].iter().any(|l| l == "clear@5"), "the clear ran before the read: {log:?}");
    assert!(t.shutdown(Duration::from_secs(1)));
    server.release(Some(&dev));
    assert_eq!(fake.borrow().log.last().map(String::as_str), Some("destroy"));
    // everything sent was served but the one `Destroy` of the shutdown, never polled here
    assert!(in_flight.load(std::sync::atomic::Ordering::SeqCst) <= 64);
}

fn load(nav: u64, html: &str) -> ToPage {
    ToPage::Load(Box::new(LoadDoc {
        nav,
        url: format!("https://example.test/{nav}"),
        html: html.into(),
        internal: false,
        served_local: false,
        scripting: true,
        dark: false,
        load_images: false,
        show_now: true,
        referrer_policy: None,
    }))
}

/// Poll until `want` says yes (returns what came meanwhile) or `within` passes (panics).
fn wait_for(t: &mut PageThread, within: Duration, mut want: impl FnMut(&FromPage) -> bool) -> Vec<FromPage> {
    let until = Instant::now() + within;
    let mut seen = Vec::new();
    loop {
        for m in t.poll() {
            let hit = want(&m);
            seen.push(m);
            if hit {
                return seen;
            }
        }
        assert!(Instant::now() < until, "waited {within:?} in vain");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn shown(m: &FromPage) -> bool {
    matches!(m, FromPage::Shown { .. })
}

#[test]
fn an_endless_loop_is_stopped_and_the_tab_goes_on() {
    let mut t = thread();
    let sent = Instant::now();
    // (a loop of native work: the engine's own step budget does not end it)
    t.send(load(1, BUSY));
    // the owner never waits for the page
    for i in 0..200 {
        t.send(ToPage::Pointer(Pointer::Move { x: i as f32, y: 1.0 }));
        let _ = t.poll();
    }
    assert!(sent.elapsed() < Duration::from_millis(200), "sending waited for the page: {:?}", sent.elapsed());
    while !t.not_responding(Duration::from_millis(30)) {
        assert!(sent.elapsed() < Duration::from_secs(5), "the page never looked busy");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(t.queued() <= MAX_QUEUED_INPUT);
    let stopped = Instant::now();
    t.stop();
    wait_for(&mut t, Duration::from_secs(5), |m| matches!(m, FromPage::Stopped));
    assert!(stopped.elapsed() < Duration::from_millis(200), "stopping took {:?}", stopped.elapsed());
    assert!(!t.not_responding(NOT_RESPONDING));
    // the same tab then shows another document, and its script runs
    t.send(load(2, "<title>second</title><script>document.title = 'ran';</script>"));
    let seen = wait_for(&mut t, Duration::from_secs(5), |m| matches!(m, FromPage::State(s) if s.nav == 2));
    let FromPage::State(s) = seen.last().unwrap() else { unreachable!() };
    assert_eq!(s.title, "ran");
    assert!(t.shutdown(Duration::from_secs(1)));
}

#[test]
fn a_page_thread_that_panics_reports_a_crash_and_a_new_page_works() {
    let mut t = thread();
    t.send(load(1, "<p>one"));
    wait_for(&mut t, Duration::from_secs(5), shown);
    t.send(ToPage::Panic);
    wait_for(&mut t, Duration::from_secs(5), |m| matches!(m, FromPage::Crashed { nav: 1 }));
    t.send(load(2, "<title>two</title>"));
    wait_for(&mut t, Duration::from_secs(5), |m| matches!(m, FromPage::Shown { title, .. } if title == "two"));
    assert!(t.shutdown(Duration::from_secs(1)));
}

#[test]
fn input_keeps_its_order_and_moves_coalesce() {
    let mut t = thread();
    t.send(load(
        1,
        "<style>body{margin:0}div{height:100px}</style><div id=d></div><script>
        var d = document.getElementById('d');
        d.onmousedown = function (e) { console.log('down ' + e.clientX); };
        d.onmouseup = function (e) { console.log('up ' + e.clientX); };</script>",
    ));
    t.send(ToPage::Viewport { w: 400.0, h: 300.0, raster_scale: 1.0 });
    t.send(ToPage::Tick { now_ms: 0.0, frame: true, active: true, force: false });
    wait_for(&mut t, Duration::from_secs(5), |m| matches!(m, FromPage::FrameDone));
    let b = PointerButton::Primary;
    for x in [10.0, 20.0, 30.0] {
        t.send(ToPage::Pointer(Pointer::Down { x, y: 10.0, button: b }));
        t.send(ToPage::Pointer(Pointer::Up { x, y: 10.0, button: b, new_tab: false }));
    }
    let mut log = Vec::new();
    wait_for(&mut t, Duration::from_secs(5), |m| {
        if let FromPage::Console(lines) = m {
            log.extend(lines.iter().cloned());
        }
        log.len() >= 6
    });
    assert_eq!(log, ["down 10", "up 10", "down 20", "up 20", "down 30", "up 30"]);
    assert!(t.shutdown(Duration::from_secs(1)));

    // moves in a row become the last one; input meant for a document a navigation replaces goes
    let mut batch = vec![
        ToPage::Pointer(Pointer::Move { x: 1.0, y: 1.0 }),
        ToPage::Pointer(Pointer::Move { x: 2.0, y: 2.0 }),
        ToPage::Text("old".into()),
        load(9, ""),
        ToPage::Pointer(Pointer::Move { x: 3.0, y: 3.0 }),
        ToPage::Pointer(Pointer::Move { x: 4.0, y: 4.0 }),
    ];
    tidy(&mut batch);
    assert_eq!(batch.len(), 2);
    assert!(matches!(batch[0], ToPage::Load(_)));
    assert!(matches!(batch[1], ToPage::Pointer(Pointer::Move { x, .. }) if x == 4.0));
}

#[test]
fn shutdown_with_an_endless_loop_running_is_quick_and_ends_the_thread() {
    let t = busy_thread();
    let start = Instant::now();
    assert!(t.shutdown(Duration::from_secs(1)), "the page thread did not end");
    assert!(start.elapsed() < Duration::from_secs(1));
}

#[test]
fn network_results_for_a_document_that_is_gone_are_ignored() {
    let mut t = thread();
    t.send(load(1, "<p>one"));
    t.send(load(2, "<title>two</title>"));
    wait_for(&mut t, Duration::from_secs(5), |m| matches!(m, FromPage::Shown { title, .. } if title == "two"));
    // answers to requests of navigation 1 (any page id): nothing happens, nothing breaks
    for page in 0..4 {
        t.send(ToPage::Net(NetEvent::Fetch { tab: 7, nav: 1, page, id: 1, result: Err(NetError::Cancelled) }));
        t.send(ToPage::Net(NetEvent::Sheet { tab: 7, nav: 1, page, req: 1, result: Err(NetError::Cancelled) }));
    }
    t.send(ToPage::Tick { now_ms: 0.0, frame: true, active: true, force: false });
    let seen = wait_for(&mut t, Duration::from_secs(5), |m| matches!(m, FromPage::FrameDone));
    assert!(!seen.iter().any(|m| matches!(m, FromPage::Crashed { .. } | FromPage::Blocked(_))));
    assert!(t.shutdown(Duration::from_secs(1)));
}

// ---- hostile WebGL: floods, a slow window, read-backs, foreign contexts, stale answers ----

use crate::glproxy::{Budget, GlServer, InFlight, ProxyGl, MAX_BATCH_BYTES, MAX_BATCH_CMDS, MAX_IN_FLIGHT, MAX_READBACK};
use crate::msg::{GlAnswer, GlCall};
use invisium::draw::gl::{Cmd, GlDevice};
use std::sync::atomic::Ordering;

fn proxy(stop: invisium::StopHandle) -> (ProxyGl, std::sync::mpsc::Receiver<FromPage>, std::sync::mpsc::Sender<GlAnswer>, InFlight) {
    let (out, from) = std::sync::mpsc::channel();
    let (answer, answers) = std::sync::mpsc::channel();
    let in_flight = InFlight::default();
    (ProxyGl::new(out, answers, Arc::new(|| {}), in_flight.clone(), stop), from, answer, in_flight)
}

fn megabyte_write() -> Cmd {
    Cmd::BufferWrite { id: 1, offset: 0, bytes: vec![0; 1 << 20] }
}

fn fake_dev() -> (std::rc::Rc<std::cell::RefCell<FakeGl>>, crate::host::GlDev) {
    let fake = std::rc::Rc::new(std::cell::RefCell::new(FakeGl::default()));
    let dev: crate::host::GlDev = fake.clone();
    (fake, dev)
}

#[test]
fn a_flood_of_commands_goes_out_in_bounded_batches() {
    let (mut p, from, _answer, _in_flight) = proxy(invisium::StopHandle::new());
    let mut presents: Vec<Cmd> = (0..10_000).map(|_| Cmd::Present).collect();
    p.run(5, &mut presents);
    assert!(p.pending().1 < MAX_BATCH_CMDS);
    let mut writes: Vec<Cmd> = (0..20).map(|_| megabyte_write()).collect();
    p.run(5, &mut writes);
    assert!(p.pending().2 < MAX_BATCH_BYTES);
    p.flush();
    let mut cmds = 0;
    for m in from.try_iter() {
        let FromPage::Gl(calls) = m else { continue };
        let n: usize = calls.iter().map(|c| if let GlCall::Run { cmds, .. } = c { cmds.len() } else { 0 }).sum();
        let bytes: usize = calls.iter().map(crate::glproxy::call_bytes).sum();
        assert!(n <= MAX_BATCH_CMDS, "a batch of {n} commands");
        assert!(bytes <= MAX_BATCH_BYTES + (1 << 20) + 64, "a batch of {bytes} bytes");
        cmds += n;
    }
    assert_eq!(cmds, 10_020);
}

#[test]
fn a_slow_window_never_has_more_than_the_limit_in_flight() {
    let stop = invisium::StopHandle::new();
    let (tx, rx) = std::sync::mpsc::channel();
    let page_stop = stop.clone();
    let page = std::thread::spawn(move || {
        let (mut p, from, _answer, in_flight) = proxy(page_stop);
        tx.send((from, in_flight)).unwrap();
        // 100 MiB of buffer writes, in one go, as a script in a loop would
        let mut writes: Vec<Cmd> = (0..100).map(|_| megabyte_write()).collect();
        p.run(5, &mut writes);
        p.flush();
    });
    let (from, in_flight) = rx.recv().unwrap();
    let most = MAX_IN_FLIGHT + MAX_BATCH_BYTES + (1 << 20) + 64;
    // the window does nothing for a while: the page waits instead of sending more
    let quiet = Instant::now();
    while quiet.elapsed() < Duration::from_millis(300) {
        assert!(in_flight.load(Ordering::SeqCst) <= most, "{} bytes in flight", in_flight.load(Ordering::SeqCst));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!page.is_finished(), "the page waits for the window");
    // the window serves, a budget at a time: the page goes on and ends
    let (fake, dev) = fake_dev();
    let mut server = GlServer::new(in_flight.clone());
    server.queue(vec![GlCall::Create { seq: 1 }]);
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        // Read "finished" BEFORE draining: everything the page sent happened before it
        // finished, so the drain below sees all of it (a peek on the channel would take
        // a message off and lose it).
        let finished = page.is_finished();
        for m in from.try_iter() {
            if let FromPage::Gl(calls) = m {
                server.queue(calls);
            }
        }
        let mut b = Budget::new();
        server.serve(Some(&dev), &mut b, &mut |_| {});
        assert!(in_flight.load(Ordering::SeqCst) <= most);
        if finished && !server.backlog() {
            break;
        }
        assert!(Instant::now() < until, "the page never finished");
    }
    page.join().unwrap();
    for m in from.try_iter() {
        if let FromPage::Gl(calls) = m {
            server.queue(calls);
        }
    }
    while server.backlog() {
        server.serve(Some(&dev), &mut Budget::new(), &mut |_| {});
    }
    assert_eq!(in_flight.load(Ordering::SeqCst), 0);
    assert_eq!(fake.borrow().log.iter().filter(|l| *l == "other@5").count(), 100);

    // a stopped script does not wait for the window
    let stop = invisium::StopHandle::new();
    let s2 = stop.clone();
    let page = std::thread::spawn(move || {
        let (mut p, _from, _answer, _in_flight) = proxy(s2);
        let mut writes: Vec<Cmd> = (0..100).map(|_| megabyte_write()).collect();
        p.run(5, &mut writes);
    });
    std::thread::sleep(Duration::from_millis(100));
    assert!(!page.is_finished());
    let stopped = Instant::now();
    stop.stop();
    page.join().unwrap();
    assert!(stopped.elapsed() < Duration::from_millis(500), "stopping took {:?}", stopped.elapsed());
}

#[test]
fn oversized_readbacks_answer_none() {
    let (mut p, from, _answer, _in_flight) = proxy(invisium::StopHandle::new());
    let target = invisium::draw::gl::Target::Surface;
    // asked of the proxy: refused without a question to the window
    assert!(p.read_pixels(5, &target, 0, [0, 0, 1 << 14, 1 << 14]).is_none());
    assert!(p.read_buffer(5, 1, 0, (MAX_READBACK + 1) as u32).is_none());
    p.flush();
    assert!(from.try_iter().next().is_none());
    // asked of the window directly (a hostile page thread): refused there too
    let (fake, dev) = fake_dev();
    let mut server = GlServer::new(InFlight::default());
    server.queue(vec![
        GlCall::Create { seq: 1 },
        GlCall::ReadPixels { seq: 2, ctx: 5, target: target.clone(), color: 0, rect: [0, 0, 1 << 14, 1 << 14] },
        GlCall::ReadBuffer { seq: 3, ctx: 5, buffer: 1, offset: 0, len: (MAX_READBACK + 1) as u32 },
        GlCall::ReadPixels { seq: 4, ctx: 5, target, color: 0, rect: [0, 0, 2, 2] },
    ]);
    let mut answers = Vec::new();
    server.serve(Some(&dev), &mut Budget::new(), &mut |a| answers.push(a));
    assert!(matches!(answers[1], GlAnswer::Pixels { seq: 2, data: None }));
    assert!(matches!(answers[2], GlAnswer::Buffer { seq: 3, data: None }));
    assert!(matches!(&answers[3], GlAnswer::Pixels { seq: 4, data: Some(d) } if d.1.len() == 16));
    assert_eq!(fake.borrow().log, ["create", "read"]);
}

#[test]
fn foreign_contexts_and_stale_answers_get_nothing() {
    let (fake, dev) = fake_dev();
    let mut server = GlServer::new(InFlight::default());
    let mut answers = Vec::new();
    // another tab's context (or a made-up one) is never touched
    server.queue(vec![
        GlCall::Run { ctx: 99, cmds: vec![crate::glwire::WireCmd::Present] },
        GlCall::ReadBuffer { seq: 1, ctx: 99, buffer: 1, offset: 0, len: 4 },
        GlCall::Destroy { ctx: 99 },
    ]);
    server.serve(Some(&dev), &mut Budget::new(), &mut |a| answers.push(a));
    assert!(fake.borrow().log.is_empty(), "{:?}", fake.borrow().log);
    assert!(matches!(answers[0], GlAnswer::Buffer { seq: 1, data: None }));
    // at most 16 contexts per tab
    let creates: Vec<GlCall> = (0..20).map(|seq| GlCall::Create { seq }).collect();
    server.queue(creates);
    server.serve(Some(&dev), &mut Budget::new(), &mut |_| {});
    assert_eq!(server.contexts(), crate::glproxy::MAX_CONTEXTS);

    // the page: an answer to an earlier question is skipped, and a context the window made
    // for a question that timed out is given back
    let (mut p, from, answer, _in_flight) = proxy(invisium::StopHandle::new());
    answer.send(GlAnswer::Created { seq: 999, ctx: Some((9, 1)) }).unwrap();
    answer.send(GlAnswer::Pixels { seq: 998, data: None }).unwrap();
    let window = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        answer.send(GlAnswer::Created { seq: 1, ctx: Some((5, 77)) }).unwrap();
    });
    assert_eq!(p.create(), Some(5));
    window.join().unwrap();
    assert_eq!(p.image(5), 77);
    p.flush();
    let calls: Vec<GlCall> = from.try_iter().flat_map(|m| if let FromPage::Gl(c) = m { c } else { Vec::new() }).collect();
    assert!(calls.iter().any(|c| matches!(c, GlCall::Destroy { ctx: 9 })));
}

#[test]
fn the_window_serves_a_tabs_queue_a_budget_at_a_time_in_order() {
    use crate::glwire::WireCmd;
    let (fake, dev) = fake_dev();
    let in_flight = InFlight::default();
    let mut server = GlServer::new(in_flight.clone());
    let calls = vec![GlCall::Create { seq: 1 }, GlCall::Run { ctx: 5, cmds: (0..3000).map(|_| WireCmd::Present).collect() }, GlCall::Destroy { ctx: 5 }];
    in_flight.fetch_add(calls.iter().map(crate::glproxy::call_bytes).sum(), Ordering::SeqCst);
    server.queue(calls);
    // a budget for the creation and about one chunk of commands
    let mut b = Budget { until: Instant::now() + Duration::from_secs(5), bytes: 64 + 1024 * 64 };
    server.serve(Some(&dev), &mut b, &mut |_| {});
    assert!(server.backlog());
    assert_eq!(fake.borrow().log.len(), 1 + 1024);
    while server.backlog() {
        server.serve(Some(&dev), &mut Budget::new(), &mut |_| {});
    }
    let log = fake.borrow().log.clone();
    assert_eq!(log.len(), 1 + 3000 + 1);
    assert_eq!((log[0].as_str(), log[3001].as_str()), ("create", "destroy"));
    assert_eq!(in_flight.load(Ordering::SeqCst), 0);
}

#[test]
fn all_tabs_share_one_gl_budget_a_turn_and_none_starves() {
    use crate::glproxy::{serve_turn, FLOOR_BYTES, SERVE_BYTES};
    use crate::glwire::WireCmd;
    // five tabs, each with 10 MiB of buffer writes waiting (40 x 256 KiB)
    const CMD: usize = 256 << 10;
    let tabs = 5;
    let mut servers: Vec<(GlServer, InFlight)> = (0..tabs)
        .map(|_| {
            let f = InFlight::default();
            let mut s = GlServer::new(f.clone());
            let calls = vec![GlCall::Run { ctx: 5, cmds: (0..40).map(|_| WireCmd::BufferWrite { id: 1, offset: 0, bytes: vec![0; CMD] }).collect() }];
            f.fetch_add(calls.iter().map(crate::glproxy::call_bytes).sum(), Ordering::SeqCst);
            s.queue(calls);
            (s, f)
        })
        .collect();
    let most = SERVE_BYTES + (CMD + 64) + tabs * (FLOOR_BYTES + CMD + 64);
    let mut turns = 0;
    while servers.iter().any(|s| s.0.backlog()) {
        let before: Vec<usize> = servers.iter().map(|s| s.1.load(Ordering::SeqCst)).collect();
        serve_turn(tabs, turns % tabs, &mut |idx, budget| {
            if servers[idx].0.backlog() {
                servers[idx].0.serve(None, budget, &mut |_| {});
            }
        });
        let served: Vec<usize> = servers.iter().zip(&before).map(|(s, b)| b - s.1.load(Ordering::SeqCst)).collect();
        // the whole window spends one budget a turn (plus a floor a tab) ...
        assert!(served.iter().sum::<usize>() <= most, "turn {turns}: {served:?}");
        // ... and every tab with work got some of it
        for (i, b) in before.iter().enumerate() {
            assert!(*b == 0 || served[i] > 0, "turn {turns}: tab {i} starved ({served:?})");
        }
        turns += 1;
        assert!(turns < 1000, "the work never drained");
    }
    // 50 MiB at about 8 MiB a turn: several turns, not one
    assert!(turns >= 5, "{turns} turns");
    assert!(servers.iter().all(|s| s.1.load(Ordering::SeqCst) == 0));
    // a floor is about a millisecond, and even a spent budget runs one call
    assert!(Budget::floor().until <= Instant::now() + crate::glproxy::FLOOR_TIME);
    let (s, f) = &mut servers[0];
    let calls = vec![GlCall::Run { ctx: 5, cmds: (0..3).map(|_| WireCmd::Present).collect() }];
    f.fetch_add(calls.iter().map(crate::glproxy::call_bytes).sum(), Ordering::SeqCst);
    s.queue(calls);
    s.serve(None, &mut Budget { until: Instant::now(), bytes: 0 }, &mut |_| {});
    assert_eq!(f.load(Ordering::SeqCst), 2 * 64, "one command of three was served");
}

#[test]
fn a_crashed_page_threads_gl_contexts_are_released_by_the_browser() {
    let sink: crate::loader::Sink = Arc::new(|_| {});
    let mut b = crate::app::Browser::with_settings(sink, Settings::default());
    b.page_wake = Some(Arc::new(|| {}));
    let (fake, dev) = fake_dev();
    b.gl_device = Some(dev);
    let idx = b.new_tab("invis://newtab");
    assert!(b.tabs[idx].pages.is_thread());
    // the page made two contexts on the window's device
    b.from_page(idx, FromPage::Gl(vec![GlCall::Create { seq: 1 }, GlCall::Create { seq: 2 }]));
    b.serve_gl();
    assert_eq!(fake.borrow().log, ["create", "create"]);
    // more work is queued, then the engine panics on the page thread
    b.from_page(idx, FromPage::Gl(vec![GlCall::Run { ctx: 5, cmds: vec![crate::glwire::WireCmd::Present] }]));
    b.to_page(idx, ToPage::Panic);
    let since = Instant::now();
    while !b.tabs[idx].title.contains("crashed") {
        assert!(since.elapsed() < Duration::from_secs(10), "the crash never arrived");
        b.poll_pages();
        std::thread::sleep(Duration::from_millis(2));
    }
    // both contexts went back to the device, and nothing of the tab waits for it
    assert_eq!(fake.borrow().log.iter().filter(|l| *l == "destroy").count(), 2, "{:?}", fake.borrow().log);
    assert!(!b.gl_backlog());
    b.tabs[idx].pages.stop_script();
}

#[test]
fn a_stopped_page_waiting_for_a_gl_answer_leaves_at_once() {
    let stop = invisium::StopHandle::new();
    let s2 = stop.clone();
    let page = std::thread::spawn(move || {
        let (mut p, _from, _answer, _in_flight) = proxy(s2);
        // the window never answers
        p.create()
    });
    std::thread::sleep(Duration::from_millis(100));
    assert!(!page.is_finished());
    let stopped = Instant::now();
    stop.stop();
    assert_eq!(page.join().unwrap(), None);
    assert!(stopped.elapsed() < Duration::from_millis(500), "leaving took {:?}", stopped.elapsed());
}

// ---- a really busy page: a loop of native work the engine's own step budget does not end ----

const BUSY: &str = "<title>busy</title><script>var s = 'x'.repeat(1 << 20); for (;;) { s.indexOf('y'); }</script>";

/// A page thread whose document (navigation 1) loops; returns once it is busy.
fn busy_thread() -> PageThread {
    let mut t = thread();
    t.send(load(1, BUSY));
    let since = Instant::now();
    while !t.not_responding(Duration::from_millis(50)) {
        assert!(since.elapsed() < Duration::from_secs(5), "the page never looked busy");
        std::thread::sleep(Duration::from_millis(2));
    }
    t
}

#[test]
fn a_native_heavy_loop_is_stopped_from_the_window_side() {
    let mut t = busy_thread();
    // longer than the engine's step budget lasts for a bare loop: this one is still running
    std::thread::sleep(Duration::from_millis(1500));
    assert!(t.not_responding(Duration::from_millis(1400)), "the loop ended by itself");
    let stopped = Instant::now();
    t.stop();
    wait_for(&mut t, Duration::from_secs(5), |m| matches!(m, FromPage::Stopped));
    assert!(stopped.elapsed() < Duration::from_millis(200), "stopping took {:?}", stopped.elapsed());
    assert!(t.shutdown(Duration::from_secs(1)));
}

#[test]
fn a_really_busy_page_gets_bounded_coalesced_input_and_one_frame_tick() {
    let mut t = busy_thread();
    let before = t.sent;
    t.send(ToPage::Tick { now_ms: 0.0, frame: true, active: true, force: false });
    for i in 0..2000 {
        t.send(ToPage::Viewport { w: 300.0 + i as f32, h: 200.0, raster_scale: 1.0 });
        t.send(ToPage::Tick { now_ms: i as f64, frame: true, active: true, force: false });
        t.send(ToPage::Pointer(Pointer::Move { x: i as f32, y: 5.0 }));
        t.send(ToPage::Wheel { x: 1.0, y: 1.0, dy: 1.0 });
        let _ = t.poll();
    }
    // one frame tick and at most a full input queue went to the page: moves, wheel turns and
    // the page area wait, coalesced, until it has caught up
    assert!(t.sent - before <= 1 + MAX_QUEUED_INPUT, "{} messages for a busy page", t.sent - before);
    assert!(t.queued() <= MAX_QUEUED_INPUT);
    t.stop();
    wait_for(&mut t, Duration::from_secs(5), |m| matches!(m, FromPage::FrameDone));
    // the page area it then gets is the latest
    let _ = t.poll();
    t.send(ToPage::Tick { now_ms: 5000.0, frame: true, active: true, force: false });
    wait_for(&mut t, Duration::from_secs(5), |m| matches!(m, FromPage::State(s) if s.viewport == (2299.0, 200.0)));
    assert!(t.shutdown(Duration::from_secs(1)));
}

#[test]
fn network_results_a_busy_page_does_not_take_are_bounded() {
    use crate::loader::DecodedImage;
    use crate::pagethread::MAX_QUEUED_NET;
    let mut t = busy_thread();
    let sink = t.sink();
    for i in 0..40 {
        let img = DecodedImage { width: 1024, height: 1024, rgba: vec![0; 4 << 20], orig_w: 1024, orig_h: 1024, final_url: None, cors: false };
        sink(NetEvent::Image { tab: 7, nav: 1, page: 0, url: format!("https://example.test/{i}.png"), result: Ok(img) });
        assert!(t.net_queued() <= MAX_QUEUED_NET, "{} bytes waiting", t.net_queued());
    }
    t.stop();
    wait_for(&mut t, Duration::from_secs(5), |m| matches!(m, FromPage::NetOverflow));
    let since = Instant::now();
    while t.net_queued() > 0 {
        assert!(since.elapsed() < Duration::from_secs(5), "results were never taken");
        let _ = t.poll();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(t.shutdown(Duration::from_secs(1)));
}

#[test]
fn a_result_with_a_body_for_navigation_1_is_not_applied_to_navigation_2() {
    use crate::loader::DecodedImage;
    let pixels = || Ok(DecodedImage { width: 1, height: 1, rgba: vec![255, 0, 0, 255], orig_w: 1, orig_h: 1, final_url: None, cors: false });
    let mut t = thread();
    t.send(load(1, "<p>one"));
    t.send(load(2, "<title>two</title><p>two"));
    wait_for(&mut t, Duration::from_secs(5), |m| matches!(m, FromPage::Shown { title, .. } if title == "two"));
    // decoded pixels for navigation 1, under every page id the second document could have
    let sink = t.sink();
    for page in 0..4096 {
        sink(NetEvent::Image { tab: 7, nav: 1, page, url: "https://example.test/i.png".into(), result: pixels() });
    }
    t.send(ToPage::Tick { now_ms: 0.0, frame: true, active: true, force: false });
    let seen = wait_for(&mut t, Duration::from_secs(10), |m| matches!(m, FromPage::FrameDone));
    assert!(!seen.iter().any(|m| matches!(m, FromPage::Upload { .. })), "a result of navigation 1 reached navigation 2");
    // the same for navigation 2 is taken (the test would see it)
    for page in 0..4096 {
        sink(NetEvent::Image { tab: 7, nav: 2, page, url: "https://example.test/i.png".into(), result: pixels() });
    }
    wait_for(&mut t, Duration::from_secs(10), |m| matches!(m, FromPage::Upload { .. }));
    assert!(t.shutdown(Duration::from_secs(1)));
}

#[test]
fn a_font_round_is_answered_after_everything_said_before() {
    let mut t = thread();
    t.send(load(1, "<p>text"));
    t.send(ToPage::Viewport { w: 300.0, h: 200.0, raster_scale: 1.0 });
    t.send(ToPage::Tick { now_ms: 0.0, frame: true, active: true, force: false });
    t.send(ToPage::FontSync(42));
    let seen = wait_for(&mut t, Duration::from_secs(5), |m| matches!(m, FromPage::FontSync(42)));
    let frame = seen.iter().position(|m| matches!(m, FromPage::Frame(_))).expect("a frame");
    assert!(frame < seen.len() - 1);
    assert!(t.shutdown(Duration::from_secs(1)));
}

#[test]
fn input_overflow_never_drops_a_release() {
    let mut t = busy_thread();
    let b = PointerButton::Primary;
    let before = t.sent;
    for i in 0..MAX_QUEUED_INPUT {
        t.send(ToPage::Pointer(Pointer::Down { x: i as f32, y: 1.0, button: b }));
    }
    assert_eq!(t.sent - before, MAX_QUEUED_INPUT);
    // the queue is full: a release still gets through, as one "release all"; the rest waits
    for _ in 0..10 {
        t.send(ToPage::Pointer(Pointer::Up { x: 1.0, y: 1.0, button: b, new_tab: false }));
        t.send(ToPage::Text("dropped".into()));
    }
    assert_eq!(t.sent - before, MAX_QUEUED_INPUT + 1);
    t.stop();
    wait_for(&mut t, Duration::from_secs(5), |m| matches!(m, FromPage::Stopped));
    assert!(t.shutdown(Duration::from_secs(1)));
}
