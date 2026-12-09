//! Frames, third part: sandbox flags reach every frame below, who started a frame's
//! navigation, the budgets of waiting messages (per sender and per tab), nothing sticks in a
//! document without scripts, blank frames have places of their own, and `data:` frames.

use super::tests::T;
use super::tests_frames::{child, has, inline, run};
use crate::dom::NodeId;
use crate::page::frame_msgs::{FLOOD_WARNING, MAX_OUT, MAX_TAB_MSGS, SB_SCRIPTS};
use crate::page::Page;

fn node(p: &Page, id: &str) -> NodeId {
    p.document().element_by_id(id)
}

fn frame_mut<'a>(p: &'a mut Page, id: &str) -> &'a mut Page {
    let n = node(p, id);
    &mut p.frames.get_mut(&n).unwrap_or_else(|| panic!("no document in frame {id}")).page
}

#[test]
fn sandbox_flags_reach_every_frame_below() {
    // a sandboxed document (scripts allowed, nothing else) frames a same-origin address, a
    // frame that asks for more than its parent has, a blank one and an inline one
    let inner = "<iframe id=g src='https://example.test/same'></iframe>
        <iframe id=more sandbox='allow-scripts allow-same-origin allow-forms' src='https://example.test/more'></iframe>
        <iframe id=b></iframe>
        <iframe id=s srcdoc='<p>x'></iframe>";
    // and a document without scripts frames an inline document that has some
    let quiet = "<iframe id=q srcdoc='<script>console.log(1)</script>'></iframe>";
    // control: forms allowed above
    let forms = "<iframe id=h src='https://example.test/h'></iframe>";
    let html = format!(
        "<body>{}{}{}",
        inline("a", "sandbox='allow-scripts'", inner),
        inline("n", "sandbox=''", quiet),
        inline("c", "sandbox='allow-scripts allow-forms allow-same-origin'", forms)
    );
    let mut t = T::new(&html);
    run(&mut t, 1, 3);
    let form = "<form action='https://example.test/sent' method=post><input name=k value=v></form>";
    for id in ["a", "c"] {
        let a = frame_mut(&mut t.p, id);
        for r in a.take_frame_requests() {
            a.frame_loaded(r.node, &r.url, form, false);
        }
    }
    run(&mut t, 4, 3);
    let a = child(&t, "a");
    for id in ["g", "more", "b", "s"] {
        let g = &a.frames[&node(a, id)].page;
        assert_eq!((g.origin().as_str(), g.xdoc.sandbox), ("null", Some(SB_SCRIPTS)), "{id}");
    }
    let n = child(&t, "n");
    assert!(!n.frames[&node(n, "q")].page.cfg.scripting);
    // a form in a frame whose effective flags lack allow-forms sends nothing
    for (outer, inner) in [("a", "g"), ("a", "more"), ("c", "h")] {
        frame_mut(frame_mut(&mut t.p, outer), inner).eval("document.forms[0].submit();");
    }
    run(&mut t, 7, 2);
    let sent = |t: &mut T, id: &str| frame_mut(&mut t.p, id).take_frame_requests().iter().map(|r| r.url.clone()).collect::<Vec<_>>();
    assert!(sent(&mut t, "a").is_empty());
    assert_eq!(sent(&mut t, "c"), vec!["https://example.test/sent".to_string()]);
}

#[test]
fn a_frames_navigation_is_told_who_started_it() {
    let mut t = T::new("<body><iframe id=w src='https://widget.test/w.html'></iframe><iframe id=o sandbox='allow-scripts' src='https://widget.test/o.html'></iframe>");
    let reqs = t.p.take_frame_requests();
    // the embedding document starts the first load
    assert!(reqs.iter().all(|r| r.by == "https://example.test"), "{reqs:?}");
    for r in reqs {
        t.p.frame_loaded(r.node, &r.url, "<a id=l href='https://example.test/next'>x</a>", false);
    }
    run(&mut t, 1, 2);
    // the frame's own content navigates it: its own origin, opaque if it is sandboxed
    frame_mut(&mut t.p, "w").eval("location.href = 'https://example.test/next';");
    frame_mut(&mut t.p, "o").eval("document.getElementById('l').click();");
    run(&mut t, 3, 2);
    let mut by: Vec<(String, String)> = t.p.take_frame_requests().into_iter().map(|r| (r.url, r.by)).collect();
    by.sort();
    assert_eq!(by, vec![("https://example.test/next".into(), "https://widget.test".into()), ("https://example.test/next".into(), "null".into())]);
}

/// A page whose frames `f0`..`f{n-1}` each have `flood(k)`, posting k messages to the top.
fn flooders(n: usize) -> T {
    let frame = "<script>function flood(k) { for (var i = 0; i < k; i++) parent.postMessage(i, '*'); }</script>";
    let frames: String = (0..n).map(|i| inline(&format!("f{i}"), "", frame)).collect();
    let mut t = T::new(&format!("<body>{frames}<script>var got = 0; addEventListener('message', function () {{ got++; }});</script>"));
    run(&mut t, 1, 2);
    t
}

#[test]
fn the_tab_bounds_what_waits_for_all_its_documents() {
    let mut t = flooders(6);
    for i in 0..6 {
        frame_mut(&mut t.p, &format!("f{i}")).eval("flood(3500);");
    }
    let (n, _) = t.p.blob.share.msgs.held();
    assert_eq!(n, MAX_TAB_MSGS);
    let waiting: usize = (0..6).map(|i| child(&t, &format!("f{i}")).outbox.len()).sum();
    assert_eq!(waiting, MAX_TAB_MSGS);
    // the documents that found no room were told, once each
    run(&mut t, 3, 1);
    assert_eq!(t.log.iter().filter(|l| *l == &format!("warn: {FLOOD_WARNING}")).count(), 2, "{:#?}", t.log);
    // and delivered or dropped, a message gives its place back
    run(&mut t, 4, 3);
    assert_eq!(t.p.blob.share.msgs.held(), (0, 0));
    t.p.eval("console.log('got ' + got);");
    run(&mut t, 7, 1);
    assert!(has(&t, &format!("log: got {MAX_TAB_MSGS}")), "{:#?}", t.log.iter().rev().take(3).collect::<Vec<_>>());
}

#[test]
fn a_message_passed_on_is_charged_to_its_sender() {
    let b = "<script>function flood(k) { for (var i = 0; i < k; i++) top.postMessage(i, '*'); }</script>";
    let a = format!("{}<script>function mine() {{ parent.postMessage('mine', '*'); }}</script>", inline("b", "", b));
    let html = format!(
        "<body>{}<script>addEventListener('message', function (e) {{ if (e.data === 'mine') console.log('top got mine'); }});</script>",
        inline("a", "", &a)
    );
    let mut t = T::new(&html);
    run(&mut t, 1, 3);
    frame_mut(frame_mut(&mut t.p, "a"), "b").eval(&format!("flood({MAX_OUT});"));
    // one turn: the middle document passes them on, they wait in its outbox
    t.p.pump(40.0);
    let a = child(&t, "a");
    assert_eq!(a.outbox.len(), MAX_OUT);
    assert_eq!(a.xdoc.sent.held().0, 0);
    assert_eq!(a.frames[&node(a, "b")].page.xdoc.sent.held().0, MAX_OUT);
    // the middle document still has all its own room
    frame_mut(&mut t.p, "a").eval("mine();");
    run(&mut t, 5, 3);
    assert!(has(&t, "log: top got mine"), "{:#?}", t.log.iter().rev().take(3).collect::<Vec<_>>());
    assert!(!t.log.iter().any(|l| l.starts_with("warn")), "{:#?}", t.log.iter().filter(|l| l.starts_with("warn")).collect::<Vec<_>>());
    // B, over its own budget, is the one warned
    frame_mut(frame_mut(&mut t.p, "a"), "b").eval(&format!("flood({MAX_OUT}); flood(1);"));
    run(&mut t, 8, 1);
    assert_eq!(t.log.iter().filter(|l| *l == &format!("warn: {FLOOD_WARNING}")).count(), 1);
    assert_eq!(child(&t, "a").xdoc.sent.held().0, 0);
}

#[test]
fn nothing_sticks_in_a_document_without_scripts() {
    let a = format!("{}", inline("b", "", "<script>addEventListener('message', function (e) { console.log('B got ' + e.data); });</script>"));
    let html = format!("<body>{}<script>var f = document.getElementById('a');</script>", inline("a", "sandbox=''", &a));
    let mut t = T::new(&html);
    run(&mut t, 1, 3);
    assert!(!child(&t, "a").cfg.scripting);
    t.p.eval("f.contentWindow[0].postMessage('through', '*'); console.log('posted');");
    run(&mut t, 4, 2);
    assert!(has(&t, "log: posted"), "{:#?}", t.log);
    assert!(child(&t, "a").outbox.is_empty() && t.p.outbox.is_empty());
    assert_eq!(t.p.blob.share.msgs.held(), (0, 0));
    // an idle page does not ask to be woken
    let mut wakes = 0;
    for i in 0..20 {
        let now = 100.0 + i as f64 * 10.0;
        if t.p.next_timer_ms().is_some_and(|w| w <= now) {
            wakes += 1;
        }
        t.step(now);
    }
    assert_eq!(wakes, 0);
}

#[test]
fn nothing_is_cloned_for_a_message_that_is_not_sent() {
    let frame = "<script>
        function tries() {
          var out = [], getter = 0, o = { get x() { getter++; return 1; } };
          var b1 = new ArrayBuffer(8); parent.postMessage(o, '/', [b1]); out.push(b1.byteLength);
          var b2 = new ArrayBuffer(8); parent.postMessage(o, 'data:text/plain,x', [b2]); out.push(b2.byteLength);
          for (var i = 0; i < 5000; i++) parent.postMessage(i, '*');
          var b3 = new ArrayBuffer(8); parent.postMessage(o, '*', [b3]); out.push(b3.byteLength);
          console.log('kept ' + out.join(',') + ', getter ' + getter);
        }
        </script>";
    let html = format!(
        "<body>{}{}<script>
        function gone() {{
          var f = document.getElementById('g'), w = f.contentWindow, b = new ArrayBuffer(8), n = 0;
          f.remove();
          w.postMessage({{ get x() {{ n++; return 1; }} }}, '*', [b]);
          console.log('to a gone frame: kept ' + b.byteLength + ', getter ' + n);
        }}
        </script>",
        inline("o", "sandbox='allow-scripts'", frame),
        inline("g", "", "")
    );
    let mut t = T::new(&html);
    run(&mut t, 1, 3);
    frame_mut(&mut t.p, "o").eval("tries();");
    t.p.eval("gone();");
    run(&mut t, 4, 1);
    assert!(has(&t, "log: kept 8,8,8, getter 0"), "{:#?}", t.log.iter().rev().take(4).collect::<Vec<_>>());
    assert!(has(&t, "log: to a gone frame: kept 8, getter 0"), "{:#?}", t.log);
}

#[test]
fn blank_frames_do_not_take_the_places_of_frames_that_show_something() {
    let blanks: String = (0..100).map(|i| format!("<iframe id=p{i}></iframe>")).collect();
    let real: String = (0..5).map(|i| format!("<iframe src='https://widget.test/{i}'></iframe>")).collect();
    let mut t = T::new(&format!("<body>{blanks}{real}"));
    let reqs = t.p.take_frame_requests();
    assert_eq!(reqs.len(), 5, "{reqs:?}");
    // blank ones are bounded on their own
    let blank = t.p.frames.values().filter(|f| f.blank).count();
    assert_eq!(blank, crate::page::frames::MAX_BLANK_FRAMES);
    assert_eq!(t.p.blob.share.blank_frames.get(), blank);
    // one that comes to show something takes a real place
    t.p.eval("document.getElementById('p0').src = 'https://widget.test/x';");
    run(&mut t, 1, 1);
    assert_eq!(t.p.take_frame_requests().len(), 1);
    eprintln!("a blank frame: Page is {} bytes", std::mem::size_of::<Page>());
}

#[test]
fn a_window_of_the_same_origin_reads_as_empty_and_its_location_is_settable() {
    let a = "<iframe></iframe><iframe></iframe><script>
        var out = [];
        try { out.push(String(parent) + ' ' + Object.prototype.toString.call(parent)); } catch (e) { out.push('string ' + e.name); }
        try { out.push('doc ' + parent.document + ', x ' + parent.x); parent.y = 1; out.push('write ok'); } catch (e) { out.push('read ' + e.name); }
        try { top.location = 'https://example.test/a'; parent.location = 'https://example.test/b'; parent.location.href = 'https://example.test/c'; parent.location.replace('invis://settings/'); out.push('nav ok'); } catch (e) { out.push('nav ' + e.name); }
        console.log(out.join(' | '));
        </script>";
    let html = format!(
        "<body>{}<iframe id=x src='https://widget.test/x'></iframe><script>
        var f = document.getElementById('f');
        function look() {{
          var w = f.contentWindow, out = [];
          out.push(String(w) + ', [0] ' + (w[0] === w[0]) + ' ' + (w[0] !== w[1]) + ' ' + (w[0].parent === w) + ', [2] ' + w[2]);
          out.push('0 in ' + (0 in w) + ', 2 in ' + (2 in w));
          var x = document.getElementById('x').contentWindow;
          try {{ x.document; out.push('cross read'); }} catch (e) {{ out.push('cross ' + e.name); }}
          try {{ out.push('cross [0] ' + x[0]); }} catch (e) {{ out.push('cross [0] ' + e.name); }}
          w.location = 'https://example.test/one';
          x.location.replace('https://widget.test/two');
          x.location.href = 'invis://settings/';
          console.log('top: ' + out.join(' | '));
        }}
        </script>",
        inline("f", "", a)
    );
    let mut t = T::new(&html);
    for r in t.p.take_frame_requests() {
        t.p.frame_loaded(r.node, &r.url, "", false);
    }
    run(&mut t, 1, 3);
    assert!(has(&t, "log: [object Window] [object Window] | doc undefined, x undefined | write ok | nav ok"), "{:#?}", t.log);
    // one line for the navigations the frame may not make; nothing navigates the top
    assert_eq!(t.log.iter().filter(|l| l.contains("tried to navigate")).count(), 1, "{:#?}", t.log);
    assert!(t.p.take_frame_requests().is_empty());
    t.p.eval("look();");
    run(&mut t, 4, 1);
    assert!(has(&t, "log: top: [object Window], [0] true true true, [2] undefined | 0 in true, 2 in false | cross SecurityError | cross [0] undefined"), "{:#?}", t.log);
    let mut reqs: Vec<String> = t.p.take_frame_requests().into_iter().map(|r| r.url).collect();
    reqs.sort();
    // the page's own frames go where it says (web addresses only)
    assert_eq!(reqs, vec!["https://example.test/one".to_string(), "https://widget.test/two".to_string()]);
    assert!(t.errors().is_empty(), "{:#?}", t.errors());
}

#[test]
fn windows_of_deep_frames_that_are_used_keep_their_identity() {
    // a frame that keeps one child and replaces another again and again; the top sees both
    let a = "<iframe id=keep></iframe><script>
        function churn() { var old = document.getElementById('c'); if (old) old.remove(); var f = document.createElement('iframe'); f.id = 'c'; document.body.appendChild(f); }
        churn();
        </script>";
    let html = format!(
        "<body>{}<script>
        var w, kept, same = 0, seen = new Set();
        function look() {{ w = document.getElementById('f').contentWindow; if (!kept) kept = w[0]; if (w[0] === kept) same++; seen.add(w[1]); }}
        </script>",
        inline("f", "", a)
    );
    let mut t = T::new(&html);
    run(&mut t, 1, 3);
    for i in 0..300 {
        frame_mut(&mut t.p, "f").eval("churn();");
        t.step(40.0 + i as f64);
        t.p.eval("look();");
    }
    t.p.eval("console.log('same ' + same + ', seen ' + seen.size);");
    run(&mut t, 400, 1);
    assert!(has(&t, "log: same 300, seen 300"), "{:#?}", t.log.iter().rev().take(3).collect::<Vec<_>>());
}

#[test]
fn a_frame_document_without_a_background_shows_what_is_behind_it() {
    let html = "<body style='margin:0;background:#f00'>
        <iframe id=a style='display:block;border:0;width:200px;height:100px'></iframe>
        <iframe id=l style='display:block;border:0;width:200px;height:100px' src='https://widget.test/l'></iframe>
        <iframe id=g style='display:block;border:0;width:200px;height:100px' src='https://widget.test/g'></iframe>";
    let mut t = T::new(html);
    for r in t.p.take_frame_requests() {
        let body = if r.url.ends_with("/g") { "<body style='background:#0f0'>green" } else { "<p>text" };
        t.p.frame_loaded(r.node, &r.url, body, false);
    }
    run(&mut t, 1, 3);
    assert_eq!(child(&t, "a").canvas_color().a, 0);
    assert_eq!(child(&t, "l").canvas_color().a, 0);
    let g = child(&t, "g").canvas_color();
    assert_eq!((g.r, g.g, g.b, g.a), (0, 255, 0, 255));
    // nothing opaque is laid over the page where a transparent frame is
    let items = &t.p.display_list().items;
    for (id, painted) in [("a", false), ("l", false), ("g", true)] {
        let r = t.p.frame_rect(node(&t.p, id)).expect("laid out");
        let at = items.iter().position(|i| matches!(i, invisium_draw::Item::PushClip { rect, .. } if *rect == r)).expect("frame clip");
        let opaque = matches!(&items[at + 1], invisium_draw::Item::Rect { color, rect, .. } if color.a == 255 && *rect == r);
        assert_eq!(opaque, painted, "{id}: {:?}", items[at + 1]);
    }
}

#[test]
fn posting_to_ones_own_window_clones_and_checks_the_target() {
    let html = "<body><script>
        var sent = { n: 1 }, buf = new ArrayBuffer(4), out = [];
        addEventListener('message', function (e) {
          console.log('got ' + (e.data && e.data.n) + ' same ' + (e.data === sent) + ' from ' + e.origin + ' source ' + (e.source === window));
        });
        postMessage(sent, '*');
        postMessage({ n: 2 }, 'https://other.test');
        postMessage({ n: 3 }, '/');
        postMessage({ n: 4 });
        postMessage({ n: 5 }, 'https://example.test/x');
        postMessage({ n: 6, b: buf }, { targetOrigin: '*', transfer: [buf] });
        out.push('buf ' + buf.byteLength);
        try { postMessage(function () {}, '*'); } catch (e) { out.push(e.name); }
        try { postMessage(1, 'nope'); } catch (e) { out.push(e.name); }
        console.log(out.join(' | '));
        </script>";
    let mut t = T::new(html);
    run(&mut t, 1, 3);
    assert!(has(&t, "log: buf 0 | DataCloneError | SyntaxError"), "{:#?}", t.log);
    for n in [1, 3, 4, 5, 6] {
        assert!(has(&t, &format!("log: got {n} same false from https://example.test source true")), "{n}: {:#?}", t.log);
    }
    assert!(!t.log.iter().any(|l| l.starts_with("log: got 2")), "{:#?}", t.log);
}

#[test]
fn a_data_frame_loads_with_an_opaque_origin() {
    let big = format!("data:text/html,{}", "x".repeat(crate::page::frames::MAX_DATA_FRAME));
    let mut t = T::new(&format!("<body><iframe id=d src='data:text/html,<p>hi'></iframe><iframe id=big src='{big}'></iframe>"));
    let reqs = t.p.take_frame_requests();
    assert_eq!(reqs.len(), 1, "too long a data: address is not loaded");
    assert_eq!(reqs[0].url, "data:text/html,<p>hi");
    let r = &reqs[0];
    t.p.frame_loaded(r.node, &r.url, "<p>hi", false);
    let d = child(&t, "d");
    assert_eq!(d.origin(), "null");
    assert!(d.blob.opaque);
}

#[test]
fn removing_a_frame_closes_the_ports_its_waiting_messages_carry() {
    let frame = "<script>
        var held = null;
        addEventListener('message', function (e) { held = e.ports[0]; console.log('frame holds a port'); });
        </script>";
    let html = format!(
        "<body>{}<script>
        var c = new MessageChannel();
        c.port1.onmessage = function () {{}};
        c.port1.onclose = function () {{ console.log('port closed'); }};
        addEventListener('message', function (e) {{ console.log('top got ' + e.data); }});
        function send() {{ document.getElementById('g').contentWindow.postMessage('take', '*', [c.port2]); }}
        </script>",
        inline("g", "", frame)
    );
    let mut t = T::new(&html);
    run(&mut t, 1, 3);
    t.p.eval("send();");
    run(&mut t, 4, 2);
    assert!(has(&t, "log: frame holds a port"), "{:#?}", t.log);
    // the frame sends the port back; before that message is taken, the frame goes
    frame_mut(&mut t.p, "g").eval("parent.postMessage('back', '*', [held]);");
    assert_eq!(child(&t, "g").outbox.len(), 1);
    t.p.eval("document.getElementById('g').remove();");
    run(&mut t, 6, 4);
    assert!(has(&t, "log: port closed"), "{:#?}", t.log);
    assert!(!has(&t, "log: top got back"), "{:#?}", t.log);
}

#[test]
fn removing_a_frame_closes_the_ports_of_messages_passing_through_it() {
    let b = "<script>addEventListener('message', function (e) { console.log('B got ' + e.data); });</script>";
    let html = format!(
        "<body>{}<script>
        var c = new MessageChannel();
        c.port1.onmessage = function () {{}};
        c.port1.onclose = function () {{ console.log('port closed'); }};
        function send() {{ document.getElementById('a').contentWindow[0].postMessage('take', '*', [c.port2]); }}
        </script>",
        inline("a", "", &inline("b", "", b))
    );
    let mut t = T::new(&html);
    run(&mut t, 1, 3);
    t.p.eval("send();");
    // one hop down: the message waits in the middle document, which then goes
    t.p.route_down();
    assert_eq!(child(&t, "a").outbox.len(), 1);
    t.p.eval("document.getElementById('a').remove();");
    run(&mut t, 4, 4);
    assert!(has(&t, "log: port closed"), "{:#?}", t.log);
    assert!(!has(&t, "log: B got take"), "{:#?}", t.log);
}
