//! Frames, fourth part: a document of an opaque origin has no cookies and no storage; script
//! navigation of frames stays within the frame caps; `data:` frame addresses are held within a
//! tab budget.

use super::tests::T;
use super::tests_frames::{child, has, inline, run};
use crate::page::frames::{MAX_DATA_FRAME, MAX_FRAMES, MAX_TAB_DATA_BYTES};

const PROBE: &str = "<script>
    var out = [];
    document.cookie = 'a=1';
    out.push('cookie [' + document.cookie + ']');
    try { localStorage.setItem('k', 'v'); out.push('local ' + localStorage.getItem('k')); } catch (e) { out.push('local ' + e.name); }
    try { sessionStorage.setItem('k', 'v'); out.push('session ok'); } catch (e) { out.push('session ' + e.name); }
    console.log(out.join(' | '));
    </script>";

#[test]
fn a_document_of_an_opaque_origin_has_no_cookies_and_no_storage() {
    let html = format!("<body>{}{}<iframe id=d src='data:text/html,x'></iframe>", inline("o", "sandbox='allow-scripts'", PROBE), inline("s", "sandbox='allow-scripts allow-same-origin'", PROBE));
    let mut t = T::new(&html);
    for r in t.p.take_frame_requests() {
        t.p.frame_loaded(r.node, &r.url, PROBE, false);
    }
    run(&mut t, 1, 3);
    assert_eq!(t.log.iter().filter(|l| *l == "log: cookie [] | local SecurityError | session SecurityError").count(), 2, "{:#?}", t.log);
    assert!(has(&t, "log: cookie [a=1] | local v | session ok"), "{:#?}", t.log);
    assert_eq!(child(&t, "o").origin(), "null");
}

#[test]
fn script_navigation_of_frames_stays_within_the_frame_caps() {
    let mut t = T::new("<body><script>
        for (var i = 0; i < 10000; i++) document.body.appendChild(document.createElement('iframe'));
        </script>");
    run(&mut t, 1, 1);
    t.p.eval("var fs = document.getElementsByTagName('iframe'), n = 0;
        for (var i = 0; i < fs.length; i++) { var w = fs[i].contentWindow; if (w) { w.location = 'https://example.test/a' + i; w.location = 'https://example.test/b' + i; n++; } }
        console.log('windows ' + n);");
    run(&mut t, 2, 1);
    assert!(has(&t, "log: windows 10000"), "{:#?}", t.log.iter().rev().take(3).collect::<Vec<_>>());
    let reqs = t.p.take_frame_requests();
    assert!(!reqs.is_empty() && reqs.len() <= MAX_FRAMES, "{} requests", reqs.len());
    // one navigation per frame: the newer replaced the older
    assert!(reqs.iter().all(|r| r.url.contains("/b")), "{:?}", reqs.iter().map(|r| &r.url).collect::<Vec<_>>());
    let mut nodes: Vec<_> = reqs.iter().map(|r| r.node).collect();
    nodes.dedup();
    assert_eq!(nodes.len(), reqs.len());
}

#[test]
fn data_frame_addresses_are_held_within_a_tab_budget() {
    // ten frames of a megabyte each, and inside each shown one a frame of its own
    let body = "x".repeat(MAX_DATA_FRAME / 2);
    let frames: String = (0..10).map(|i| format!("<iframe id=d{i} src='data:text/html,{i}{body}'></iframe>")).collect();
    let mut t = T::new(&format!("<body>{frames}"));
    let reqs = t.p.take_frame_requests();
    let asked: usize = reqs.iter().map(|r| r.url.len()).sum();
    assert!(asked <= MAX_TAB_DATA_BYTES && reqs.len() < 10, "{} requests, {asked} bytes", reqs.len());
    let inner = format!("<iframe src='data:text/html,in{body}'></iframe>");
    for r in &reqs {
        t.p.frame_loaded(r.node, &r.url, &inner, false);
    }
    run(&mut t, 1, 2);
    assert!(t.p.blob.share.data_frames.get() <= MAX_TAB_DATA_BYTES);
    let mut inner_asked = 0;
    t.p.for_each_page(&mut |p| inner_asked += p.take_frame_requests().len());
    // the frames shown hold the whole budget: nothing more is asked for
    assert_eq!(inner_asked, 0);
    // what a frame remembers of the documents above it is small
    let shown = t.p.frames.values().next().expect("a frame");
    assert_eq!(std::mem::size_of_val(&shown.page.ancestors[0]), 8);
    // removed, they give the budget back
    t.p.eval("Array.from(document.getElementsByTagName('iframe')).forEach(function (f) { f.remove(); });");
    run(&mut t, 3, 2);
    assert_eq!(t.p.blob.share.data_frames.get(), 0);
}
