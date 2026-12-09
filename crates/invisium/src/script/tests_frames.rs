//! Frames, first part: blank frames are documents, and the rules for messages between a
//! document and its frames (`page_frame_msgs.rs`): the target origin, the sender's origin,
//! and what a window of another document lets through.

use super::tests::T;
use crate::page::Page;
use invisium_draw::Item;

/// An `<iframe>` showing `body` inline.
pub(super) fn inline(id: &str, attrs: &str, body: &str) -> String {
    format!("<iframe id={id} {attrs} srcdoc=\"{}\"></iframe>", body.replace('&', "&amp;").replace('"', "&quot;"))
}

/// Let pages and frames run for `n` turns, 10 ms apart, after `from` turns.
pub(super) fn run(t: &mut T, from: usize, n: usize) {
    for i in from..from + n {
        t.step(i as f64 * 10.0);
    }
}

/// The document shown in the frame element with this id.
pub(super) fn child<'a>(t: &'a T, id: &str) -> &'a Page {
    let n = t.p.document().element_by_id(id);
    &t.p.frames.get(&n).unwrap_or_else(|| panic!("no document in frame {id}")).page
}

pub(super) fn has(t: &T, line: &str) -> bool {
    t.log.iter().any(|l| l == line)
}

#[test]
fn blank_frames_are_empty_documents_of_their_creator() {
    let html = "<body style='margin:0;background:#f00'>
        <iframe id=a style='display:block;border:0;width:200px;height:100px'></iframe>
        <iframe id=b src=''></iframe>
        <iframe id=c src='about:blank'></iframe>
        <iframe id=d src='ABOUT:blank#top'></iframe>
        <iframe id=e src='about:blank' sandbox='allow-scripts'></iframe>
        <script>
          ['a', 'b', 'c', 'd', 'e'].forEach(function (id) {
            document.getElementById(id).addEventListener('load', function () { console.log('load ' + id); });
          });
        </script>";
    let mut t = T::new(html);
    run(&mut t, 1, 6);
    // nothing to fetch: every one of them is there already
    let reqs = t.p.take_frame_requests();
    assert!(reqs.is_empty(), "{reqs:?}");
    for id in ["a", "b", "c", "d"] {
        let c = child(&t, id);
        assert_eq!((c.url.as_str(), c.origin()), ("about:blank", "https://example.test".to_string()), "{id}");
        assert!(has(&t, &format!("log: load {id}")), "{id}: {:#?}", t.log);
    }
    // sandboxed without allow-same-origin: opaque
    assert_eq!(child(&t, "e").origin(), "null");
    assert!(has(&t, "log: load e"), "{:#?}", t.log);
    // transparent, and not the placeholder: the page shows through the frame
    let a = t.p.document().element_by_id("a");
    let r = t.p.frame_rect(a).expect("laid out");
    assert_eq!(child(&t, "a").canvas_color(), crate::draw::Rgba::TRANSPARENT);
    let items = &t.p.display_list().items;
    let at = items.iter().position(|i| matches!(i, Item::PushClip { rect, .. } if *rect == r)).expect("frame clip");
    assert!(!matches!(&items[at + 1], Item::Rect { .. }), "{:?}", items[at + 1]);
    assert!(!items.iter().any(|i| matches!(i, Item::Image { image, .. } if *image >= 0xF000_0000)));
    // removing `src` keeps what is shown; removing `srcdoc` shows a blank document
    let before = child(&t, "c").id();
    t.p.eval("document.getElementById('c').removeAttribute('src');");
    run(&mut t, 7, 2);
    assert_eq!(child(&t, "c").id(), before);
}

#[test]
fn a_removed_srcdoc_and_an_emptied_src_go_blank() {
    let html = format!("<body>{}<iframe id=h src='https://widget.test/w.html'></iframe></body>", inline("s", "", "<p>inline</p>"));
    let mut t = T::new(&html);
    for r in t.p.take_frame_requests() {
        t.p.frame_loaded(r.node, &r.url, "<p>widget</p>", false);
    }
    run(&mut t, 1, 2);
    assert_eq!(child(&t, "s").url, "https://example.test/dir/page?q=1");
    assert_eq!(child(&t, "h").url, "https://widget.test/w.html");
    t.p.eval("document.getElementById('s').removeAttribute('srcdoc'); document.getElementById('h').src = '';");
    run(&mut t, 3, 2);
    for id in ["s", "h"] {
        assert_eq!((child(&t, id).url.as_str(), child(&t, id).origin()), ("about:blank", "https://example.test".to_string()), "{id}");
    }
}

/// A page with a frame of origin `https://widget.test` that logs what it gets, and a function
/// `send(target)` that posts the target text itself to it.
fn widget_page() -> T {
    let html = "<body><iframe id=f src='https://widget.test/w.html'></iframe><script>
        var f = document.getElementById('f');
        function send(target) {
          try { f.contentWindow.postMessage(String(target), target); console.log('sent ' + target); }
          catch (e) { console.log('refused ' + target + ': ' + e.name); }
        }
        addEventListener('message', function (e) { if (e.data === 'ready') console.log('frame ready'); });
        </script>";
    let mut t = T::new(html);
    let frame = "<script>
        addEventListener('message', function (e) { console.log('frame got ' + e.data + ' from ' + e.origin); });
        parent.postMessage('ready', '*');
        </script>";
    for r in t.p.take_frame_requests() {
        t.p.frame_loaded(r.node, &r.url, frame, false);
    }
    run(&mut t, 1, 3);
    assert!(has(&t, "log: frame ready"), "{:#?}", t.log);
    t
}

#[test]
fn the_target_origin_decides_who_gets_a_message() {
    let mut t = widget_page();
    let delivered = ["*", "https://widget.test", "https://widget.test/any/path?q#f", "HTTPS://Widget.Test/"];
    let dropped = ["https://other.test", "https://widget.test:8443", "http://widget.test", "/", "data:text/plain,x"];
    for target in delivered.iter().chain(dropped.iter()) {
        t.p.eval(&format!("send({target:?});"));
    }
    // the one-argument form means the sender's own origin
    t.p.eval("f.contentWindow.postMessage('no target');");
    run(&mut t, 4, 3);
    for target in delivered {
        assert!(has(&t, &format!("log: frame got {target} from https://example.test")), "{target}: {:#?}", t.log);
    }
    for target in dropped {
        assert!(has(&t, &format!("log: sent {target}")), "{target}: {:#?}", t.log);
        assert!(!t.log.iter().any(|l| l.starts_with(&format!("log: frame got {target} "))), "{target}: {:#?}", t.log);
    }
    assert!(!t.log.iter().any(|l| l.contains("frame got no target")), "{:#?}", t.log);
    // what is not an origin at all throws before anything is sent
    for bad in ["widget.test", "null", "", " https://widget.test", "*/"] {
        t.p.eval(&format!("send({bad:?});"));
        run(&mut t, 7, 1);
        assert!(has(&t, &format!("log: refused {bad}: SyntaxError")), "{bad:?}: {:#?}", t.log);
    }
}

#[test]
fn the_sender_origin_is_the_real_one() {
    let sandboxed = inline("o", "sandbox='allow-scripts'", "<script>parent.postMessage({ origin: 'https://bank.test', who: 'opaque' }, '*'); parent.postMessage('own', '/');</script>");
    let same = inline("s", "", "<script>parent.postMessage({ who: 'same' }, '/'); parent.postMessage({ who: 'same-default' });</script>");
    let html = format!(
        "<body>{sandboxed}{same}<script>
        addEventListener('message', function (e) {{ console.log('top got ' + (e.data.who || e.data) + ' from ' + e.origin + ' (' + typeof e.origin + ')'); }});
        </script>"
    );
    let mut t = T::new(&html);
    run(&mut t, 1, 4);
    // what the data claims does not matter; an opaque origin is "null", and "/" from it reaches nobody
    assert!(has(&t, "log: top got opaque from null (string)"), "{:#?}", t.log);
    assert!(!t.log.iter().any(|l| l.contains("top got own")), "{:#?}", t.log);
    assert!(has(&t, "log: top got same from https://example.test (string)"), "{:#?}", t.log);
    assert!(has(&t, "log: top got same-default from https://example.test (string)"), "{:#?}", t.log);
}

#[test]
fn two_opaque_documents_are_not_the_same_origin() {
    let cfg = crate::page::PageConfig { scripting: true, ..Default::default() };
    let frame = inline("o", "sandbox='allow-scripts'", "<script>parent.postMessage('slash', '/'); parent.postMessage('star', '*');</script>");
    let html = format!("<body>{frame}<script>addEventListener('message', function (e) {{ console.log('top got ' + e.data + ' from ' + e.origin); }});</script>");
    let mut t = T::new("");
    t.p = Page::new("data:text/html,top", &html, super::tests::join(), (800.0, 600.0), cfg);
    run(&mut t, 1, 4);
    assert_eq!(t.p.origin(), "null");
    assert!(has(&t, "log: top got star from null"), "{:#?}", t.log);
    assert!(!t.log.iter().any(|l| l.contains("slash")), "{:#?}", t.log);
}

#[test]
fn a_window_of_another_document_lets_through_only_what_crosses_origins() {
    let inner = "<iframe></iframe><iframe></iframe><script>
        var p = parent, out = [];
        out.push('parent is top ' + (p === top) + ', parent.parent ' + (p.parent === p) + ', self ' + (p.self === p && p.window === p && p.frames === p));
        out.push('closed ' + p.closed + ', length ' + p.length + ', then ' + typeof p.then + ', proto ' + Object.getPrototypeOf(p));
        ['document', 'location', 'localStorage', 'name', 'eval', 'f'].forEach(function (k) {
          try { var v = p[k]; out.push(k + ' read: ' + v); } catch (e) { out.push(k + ' ' + e.name); }
        });
        try { p.secret = 1; out.push('write ok'); } catch (e) { out.push('write ' + e.name); }
        try { Object.defineProperty(p, 'x', { value: 1 }); out.push('define ok'); } catch (e) { out.push('define ' + e.name); }
        out.push('in ' + ('document' in p) + ' ' + ('postMessage' in p) + ', keys ' + Object.keys(p).length);
        console.log(out.join(' | '));
        </script>";
    let html = format!(
        "<body><iframe id=f src='https://widget.test/w'></iframe><script>
        var f = document.getElementById('f');
        function look() {{
          var w = f.contentWindow, out = [];
          out.push('same ' + (w === f.contentWindow) + ', parent ' + (w.parent === window) + ', top ' + (w.top === window));
          out.push('closed ' + w.closed + ', length ' + w.length);
          try {{ w.document; out.push('document read'); }} catch (e) {{ out.push('document ' + e.name); }}
          try {{ w.foo = 1; out.push('write ok'); }} catch (e) {{ out.push('write ' + e.name); }}
          console.log('top: ' + out.join(' | '));
        }}
        </script>"
    );
    let mut t = T::new(&html);
    // (of another origin: of the same origin, what is not offered reads as undefined)
    for r in t.p.take_frame_requests() {
        t.p.frame_loaded(r.node, &r.url, inner, false);
    }
    run(&mut t, 1, 6);
    t.p.eval("look();");
    run(&mut t, 7, 1);
    assert!(
        has(&t, "log: parent is top true, parent.parent true, self true | closed false, length 0, then undefined, proto null | document SecurityError | location SecurityError | localStorage SecurityError | name SecurityError | eval SecurityError | f SecurityError | write SecurityError | define SecurityError | in false true, keys 0"),
        "{:#?}",
        t.log
    );
    assert!(has(&t, "log: top: same true, parent true, top true | closed false, length 2 | document SecurityError | write SecurityError"), "{:#?}", t.log);
}
