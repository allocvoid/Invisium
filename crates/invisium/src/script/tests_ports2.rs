//! MessagePorts, the second pass: ports script let go of are collected and released, the
//! router forgets closed ports, a port cannot travel through its own partner, local queues
//! are bounded outside the script heap, worker animation frames follow the page, a message
//! chasing a port that moved twice still arrives, and a removed frame releases its ports.

use super::tests::T;
use super::tests_workers::scope;
use super::tests_workers2::App;
use std::time::{Duration, Instant};

fn page(script: &str) -> String {
    format!("<!doctype html><body><script>{script}</script></body>")
}

fn no_errors(app: &App) {
    assert!(!app.t.log.iter().any(|l| l.starts_with("error:") || l.contains("QuotaExceeded")), "{:#?}", app.t.log);
}

#[test]
fn ports_dropped_without_close_are_collected_and_released() {
    let html = page(
        "var w = new Worker('w.js');
         w.onmessage = function (e) { console.log(e.data); };
         function burst(k) { for (var i = 0; i < k; i++) { const c = new MessageChannel(); w.postMessage(0, [c.port1]); } }",
    );
    let wsrc = "var n = 0; onmessage = function () { n++; if (n % 500 === 0) postMessage('got ' + n); };";
    let mut app = App::new(&html, &[("w.js", wsrc)]);
    for _ in 0..10 {
        app.t.p.eval("burst(200);");
        app.t.p.script.as_mut().expect("engine").collect_now();
        app.turn();
    }
    app.expect("log: got 2000");
    no_errors(&app);
    let held = app.t.p.script.as_ref().expect("engine").port_count();
    assert!(held < 400, "the page still holds {held} entangled ports");
}

#[test]
fn the_router_forgets_closed_ports() {
    let html = page(
        "var w = new Worker('w.js');
         function burst(k) { for (var i = 0; i < k; i++) { var c = new MessageChannel(); w.postMessage(0, [c.port1]); c.port2.close(); } }
         function last() {
           var f = new MessageChannel();
           f.port1.onmessage = function (e) { console.log(e.data); };
           w.postMessage('last', [f.port2]);
           f.port1.postMessage('ping');
         }",
    );
    let wsrc = "var n = 0;
                onmessage = function (e) {
                  var p = e.ports[0];
                  if (e.data === 'last') { p.onmessage = function (m) { p.postMessage('pong ' + m.data + ' after ' + n); }; return; }
                  n++; p.close();
                };";
    let mut app = App::new(&html, &[("w.js", wsrc)]);
    let end = Instant::now() + Duration::from_secs(120);
    for _ in 0..70 {
        app.t.p.eval("burst(1000);");
        // the worker keeps up before the next thousand
        for _ in 0..200 {
            app.turn();
            if app.t.p.routed_ports().0 < 2000 {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(Instant::now() < end, "too slow");
    }
    app.t.p.eval("last();");
    app.expect("log: pong ping after 70000");
    let (known, refused) = app.t.p.routed_ports();
    assert!(known < 2000, "the router still knows {known} ports");
    assert_eq!(refused, 0);
    no_errors(&app);
}

#[test]
fn a_port_cannot_travel_through_its_own_partner() {
    let html = page(
        "var out = [];
         function t(f) { try { f(); out.push('ok'); } catch (e) { out.push(e.name); } }
         var c = new MessageChannel();
         t(function () { c.port1.postMessage(1, [c.port2]); });
         var d = new MessageChannel(), d2 = structuredClone(d.port2, { transfer: [d.port2] });
         t(function () { d.port1.postMessage(1, [d2]); });
         t(function () { d2.postMessage(1, [d.port1]); });
         t(function () { c.port1.postMessage(1); });
         t(function () { d.port1.postMessage(1); });
         console.log(out.join(' '));",
    );
    let t = T::new(&html);
    assert_eq!(t.log, vec!["log: DataCloneError DataCloneError DataCloneError ok ok"]);
}

#[test]
fn a_never_started_local_port_is_bounded_outside_the_heap() {
    let html = page(
        "var c = new MessageChannel(), sent = 0, err = '';
         try { for (;;) { c.port1.postMessage(new ArrayBuffer(1 << 20)); sent++; } } catch (e) { err = e.name; }
         console.log(err, sent > 200 && sent < 257);
         var got = 0;
         c.port2.onmessage = function (e) { got += e.data.byteLength === 1 << 20 ? 1 : 0; if (got === sent) console.log('all delivered'); };",
    );
    let mut t = T::new(&html);
    assert_eq!(t.log[0], "log: QuotaExceededError true");
    for i in 1..400 {
        t.step(i as f64);
        if t.log.len() > 1 {
            break;
        }
    }
    assert_eq!(t.log[1], "log: all delivered");
    let held = t.p.script.as_ref().expect("engine").state().borrow().clone.ports.held();
    assert_eq!(held, (0, 0));
}

#[test]
fn worker_animation_frames_wait_while_the_page_is_hidden() {
    let mut w = scope("var n = 0; function f() { postMessage(++n); requestAnimationFrame(f); } requestAnimationFrame(f);");
    let frames = |w: &mut crate::worker::WorkerScope, from: u32, to: u32| (from..to).map(|i| w.pump(i as f64 * 4.0).posts.len()).sum::<usize>();
    let shown = frames(&mut w, 0, 50);
    assert!(shown >= 8, "{shown}");
    w.set_page_shown(false);
    assert_eq!(frames(&mut w, 50, 150), 0);
    w.set_page_shown(true);
    let again = frames(&mut w, 150, 200);
    assert!(again >= 8, "{again}");
}

#[test]
fn a_message_chasing_a_port_that_moved_twice_arrives() {
    let html = page(
        "var c = new MessageChannel(), one = new Worker('one.js'), two = new Worker('two.js');
         one.onmessage = function (e) { two.postMessage(0, [e.ports[0]]); c.port1.postMessage('m2'); };
         two.onmessage = function (e) { console.log(e.data); };
         one.postMessage(0, [c.port2]);
         c.port1.postMessage('m1');",
    );
    let one = "onmessage = function (e) { postMessage('back', [e.ports[0]]); };";
    let two = "var got = [];
               onmessage = function (e) { e.ports[0].onmessage = function (m) { got.push(m.data); if (got.length === 2) postMessage('two got ' + got.join(',')); }; };";
    let mut app = App::new(&html, &[("one.js", one), ("two.js", two)]);
    app.expect("log: two got m1,m2");
}

#[test]
fn a_removed_frame_releases_its_ports_and_the_parent_hears_close() {
    let html = "<body><iframe id=f src='https://example.test/f.html'></iframe>
        <script>
          var c = new MessageChannel();
          c.port1.onmessage = function (e) { console.log('top got ' + e.data); document.getElementById('f').remove(); };
          c.port1.onclose = function () { console.log('closed: frame gone'); };
          addEventListener('message', function (e) { if (e.data === 'ready') document.getElementById('f').contentWindow.postMessage(0, '*', [c.port2]); });
        </script></body>";
    let frame = "<script>
          var kept;
          addEventListener('message', function (e) { kept = e.ports[0]; kept.onmessage = function () {}; kept.postMessage('hello'); });
          parent.postMessage('ready', '*');
        </script>";
    let mut t = T::new(html);
    for r in t.p.take_frame_requests() {
        t.p.frame_loaded(r.node, &r.url, frame, false);
    }
    for i in 1..40 {
        t.step(i as f64 * 5.0);
    }
    assert!(t.log.iter().any(|l| l == "log: top got hello"), "{:#?}", t.log);
    assert!(t.log.iter().any(|l| l == "log: closed: frame gone"), "{:#?}", t.log);
}
