//! Frames, second part: messages between documents are cloned, delivered as tasks of the
//! receiver, routed through nested frames with a `source` that leads back, bounded, dropped
//! when their frame is gone, and never cross between the browser's own pages and the web.

use super::tests::T;
use super::tests_frames::{has, inline, run};
use crate::page::frame_msgs::{FLOOD_WARNING, MAX_OUT, MAX_OUT_BYTES};

#[test]
fn messages_find_their_way_through_nested_frames_and_back() {
    let b = "<script>
        addEventListener('message', function (e) { console.log('B got ' + e.data + ', source is top ' + (e.source === top) + ', from ' + e.origin); });
        top.postMessage('from B', '*');
        parent.postMessage('B to A', '*');
        </script>";
    let a = format!(
        "{}<script>
        addEventListener('message', function (e) {{ console.log('A got ' + e.data + ', source is B ' + (e.source === document.getElementById('b').contentWindow)); }});
        console.log('A: top is parent ' + (top === parent));
        </script>",
        inline("b", "", b)
    );
    let html = format!(
        "<body>{}<script>
        var a = document.getElementById('a');
        addEventListener('message', function (e) {{
          var s = e.source;
          console.log('top got ' + e.data + ', source is A ' + (s === a.contentWindow) + ', its parent is A ' + (s.parent === a.contentWindow) + ', its top is me ' + (s.top === window) + ', same next time ' + (s === e.source));
          s.postMessage('reply', '*');
        }});
        </script>",
        inline("a", "", &a)
    );
    let mut t = T::new(&html);
    run(&mut t, 1, 8);
    assert!(has(&t, "log: A: top is parent true"), "{:#?}", t.log);
    assert!(has(&t, "log: top got from B, source is A false, its parent is A true, its top is me true, same next time true"), "{:#?}", t.log);
    assert!(has(&t, "log: A got B to A, source is B true"), "{:#?}", t.log);
    assert!(has(&t, "log: B got reply, source is top true, from https://example.test"), "{:#?}", t.log);
}

#[test]
fn a_message_is_a_clone_delivered_later_as_a_task_of_the_receiver() {
    let frame = "<script>
        addEventListener('message', function (e) {
          var d = e.data;
          if (d === undefined) { console.log('frame got undefined'); return; }
          if (d instanceof ArrayBuffer) { console.log('frame got buffer of ' + d.byteLength); return; }
          console.log('frame got ' + [d.n, d.list.length, d.map.get('k'), d.date.getTime(), new Uint8Array(d.buf)[1], d.self === d, typeof d.u, 'u' in d].join(','));
        });
        parent.postMessage('ready', '*');
        </script>";
    let html = format!(
        "<body>{}<script>
        var f = document.getElementById('f');
        addEventListener('message', function (e) {{
          var o = {{ n: 1, list: [1, 2], map: new Map([['k', 'v']]), date: new Date(5), buf: new Uint8Array([7, 8]).buffer, u: undefined }};
          o.self = o;
          f.contentWindow.postMessage(o, '*');
          o.n = 2; o.list.push(3);
          f.contentWindow.postMessage(undefined, '*');
          var big = new ArrayBuffer(16);
          f.contentWindow.postMessage(big, {{ targetOrigin: '*', transfer: [big] }});
          console.log('top after posting, buffer now ' + big.byteLength);
          try {{ f.contentWindow.postMessage(document.body, '*'); }} catch (x) {{ console.log('a node: ' + x.name); }}
        }});
        </script>",
        inline("f", "", frame)
    );
    let mut t = T::new(&html);
    run(&mut t, 1, 6);
    let logs = t.logs();
    let after = logs.iter().position(|l| l.starts_with("top after posting")).expect("posted");
    let got = logs.iter().position(|l| l.starts_with("frame got 1")).unwrap_or_else(|| panic!("{logs:#?}"));
    // (the sender finished its task before the receiver heard of anything)
    assert!(after < got, "{logs:#?}");
    assert_eq!(logs[after], "top after posting, buffer now 0");
    assert_eq!(logs[got], "frame got 1,2,v,5,8,true,undefined,true");
    assert!(logs.contains(&"frame got undefined") && logs.contains(&"frame got buffer of 16"), "{logs:#?}");
    assert!(logs.contains(&"a node: DataCloneError"), "{logs:#?}");
}

#[test]
fn a_flood_of_messages_is_bounded_and_warned_about_once() {
    let frame = "<script>
        var got = 0;
        addEventListener('message', function (e) { got++; });
        function flood(k) { for (var i = 0; i < k; i++) parent.postMessage(i, '*'); }
        function heavy(k) { for (var i = 0; i < k; i++) parent.postMessage(new Uint8Array(1 << 20), '*'); }
        </script>";
    let html = format!(
        "<body>{}<script>
        var got = 0, f = document.getElementById('f');
        addEventListener('message', function () {{ got++; }});
        function flood(k) {{ for (var i = 0; i < k; i++) f.contentWindow.postMessage(i, '*'); }}
        </script>",
        inline("f", "", frame)
    );
    let mut t = T::new(&html);
    run(&mut t, 1, 3);
    let fnode = t.p.document().element_by_id("f");
    let eval_in_frame = |t: &mut T, code: &str| t.p.frames.get_mut(&fnode).expect("frame").page.eval(code);
    // up: everything one task sends beyond the bound is lost
    eval_in_frame(&mut t, "flood(10000);");
    assert!(t.p.frames[&fnode].page.outbox.len() <= MAX_OUT);
    run(&mut t, 4, 2);
    t.p.eval("console.log('top got ' + got); got = 0;");
    run(&mut t, 6, 1);
    assert!(has(&t, &format!("log: top got {MAX_OUT}")), "{:#?}", t.log.iter().rev().take(5).collect::<Vec<_>>());
    // again: the queue was emptied, so as many arrive, and there is no second warning
    eval_in_frame(&mut t, "flood(5000);");
    run(&mut t, 7, 2);
    t.p.eval("console.log('top got ' + got); got = 0;");
    run(&mut t, 9, 1);
    assert_eq!(t.log.iter().filter(|l| *l == &format!("log: top got {MAX_OUT}")).count(), 2);
    // big messages: bounded in bytes too
    eval_in_frame(&mut t, "heavy(100);");
    let held = t.p.frames[&fnode].page.xdoc.sent.held().1;
    assert!(held <= MAX_OUT_BYTES, "{held}");
    run(&mut t, 10, 2);
    t.p.eval("console.log('top got ' + got); got = 0;");
    run(&mut t, 12, 1);
    let n: usize = t.logs().last().and_then(|l| l.strip_prefix("top got ")).and_then(|s| s.parse().ok()).expect("count");
    assert!(n > 40 && n < 64, "{n}");
    // down, the same
    t.p.eval("flood(6000);");
    run(&mut t, 13, 2);
    eval_in_frame(&mut t, "console.log('frame got ' + got);");
    run(&mut t, 15, 1);
    assert!(has(&t, &format!("log: frame got {MAX_OUT}")), "{:#?}", t.log.iter().rev().take(5).collect::<Vec<_>>());
    // one warning per flooding document, and nothing else went wrong
    assert_eq!(t.log.iter().filter(|l| *l == &format!("warn: {FLOOD_WARNING}")).count(), 2, "{:#?}", t.log.iter().filter(|l| l.starts_with("warn")).collect::<Vec<_>>());
    assert!(t.errors().is_empty(), "{:#?}", t.errors());
}

#[test]
fn a_frame_that_is_gone_drops_its_messages() {
    let frame = "<script>
        addEventListener('message', function (e) { console.log('frame got ' + e.data); });
        parent.postMessage('ready', '*');
        </script>";
    let html = format!(
        "<body>{}{}<script>
        var c = new MessageChannel();
        c.port1.onmessage = function () {{}};
        c.port1.onclose = function () {{ console.log('port closed'); }};
        addEventListener('message', function (e) {{ console.log('top got ' + e.data); }});
        function drop() {{
          var f = document.getElementById('f'), w = f.contentWindow;
          w.postMessage('lost', '*', [c.port2]);
          f.remove();
          console.log('after remove: closed ' + w.closed + ', contentWindow ' + f.contentWindow);
          w.postMessage('to nobody', '*');
          console.log('no throw');
        }}
        </script>",
        inline("f", "", frame),
        inline("g", "", frame)
    );
    let mut t = T::new(&html);
    run(&mut t, 1, 4);
    assert_eq!(t.log.iter().filter(|l| *l == "log: top got ready").count(), 2, "{:#?}", t.log);
    // to a frame removed in the same task: nothing arrives, the port it carried closes
    t.p.eval("drop();");
    // from a frame removed before its message was taken
    let g = t.p.document().element_by_id("g");
    t.p.frames.get_mut(&g).expect("frame g").page.eval("parent.postMessage('late', '*');");
    assert_eq!(t.p.frames[&g].page.outbox.len(), 1);
    t.p.eval("document.getElementById('g').remove();");
    run(&mut t, 5, 4);
    assert!(has(&t, "log: after remove: closed true, contentWindow null"), "{:#?}", t.log);
    assert!(has(&t, "log: no throw") && has(&t, "log: port closed"), "{:#?}", t.log);
    assert!(!t.log.iter().any(|l| l.contains("frame got") || l.contains("top got late")), "{:#?}", t.log);
    assert!(t.p.frames.is_empty() && t.errors().is_empty(), "{:#?}", t.log);
}

#[test]
fn the_browsers_own_pages_and_the_web_never_exchange_messages() {
    let cfg = crate::page::PageConfig { scripting: true, ..Default::default() };
    let listen = |who: &str| format!("<script>addEventListener('message', function (e) {{ console.log('{who} got ' + e.data); }}); parent.postMessage('from {who}', '*');</script>");
    let html = format!(
        "<body><iframe id=w src='https://widget.test/w.html'></iframe>{}<script>
        addEventListener('message', function (e) {{ console.log('settings got ' + e.data); }});
        function go() {{
          document.getElementById('w').contentWindow.postMessage('to web', '*');
          document.getElementById('s').contentWindow.postMessage('to inline', '*');
        }}
        </script>",
        inline("s", "", &listen("inline"))
    );
    let mut t = T::new("");
    t.p = crate::page::Page::new("invis://settings/", &html, super::tests::join(), (800.0, 600.0), cfg);
    for r in t.p.take_frame_requests() {
        t.p.frame_loaded(r.node, &r.url, &listen("web"), false);
    }
    run(&mut t, 1, 4);
    t.p.eval("go();");
    run(&mut t, 5, 4);
    // the browser's own documents talk among themselves...
    assert!(has(&t, "log: settings got from inline") && has(&t, "log: inline got to inline"), "{:#?}", t.log);
    // ...but not with web content, either way
    assert!(!t.log.iter().any(|l| l.contains("from web") || l.contains("to web")), "{:#?}", t.log);
}
