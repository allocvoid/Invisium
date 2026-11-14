//! Bounds a hostile page must not get past: frames, the budgets one tab shares, and what one
//! `pump` may do with `blob:` loads.

use super::blobs::{BlobEntry, MAX_BLOB_URLS, MAX_HELD_BYTES, MAX_PARSED_BLOB};
use super::frames::{MAX_FRAMES, MAX_TAB_FRAMES};
use super::{Page, PageConfig, PickedFile, UrlJoin};
use crate::text::FontSystem;
use std::cell::RefCell;
use std::rc::Rc;

fn join() -> UrlJoin {
    Rc::new(|base: &str, r: &str| {
        if r.contains("://") || r.starts_with("blob:") || r.starts_with("data:") {
            Some(r.to_string())
        } else if r.is_empty() {
            Some(base.to_string())
        } else {
            let origin: String = base.splitn(4, '/').take(3).collect::<Vec<_>>().join("/");
            Some(format!("{}/{}", origin, r.trim_start_matches('/')))
        }
    })
}

struct P {
    p: Page,
    fonts: Rc<RefCell<FontSystem>>,
    log: Vec<String>,
}

impl P {
    fn new(url: &str, html: &str) -> P {
        let cfg = PageConfig { scripting: true, ..PageConfig::default() };
        let mut p = Page::new(url, html, join(), (800.0, 600.0), cfg);
        let fonts = Rc::new(RefCell::new(FontSystem::new()));
        p.set_fonts(fonts.clone());
        let mut t = P { p, fonts, log: Vec::new() };
        t.p.update(&mut t.fonts.borrow_mut());
        t.pump(0.0);
        t
    }

    /// One `pump` and an update; returns whether anything ran.
    fn pump(&mut self, now: f64) -> bool {
        let ran = self.p.pump(now);
        self.p.update(&mut self.fonts.borrow_mut());
        self.log.extend(self.p.take_console().into_iter().map(|m| m.text));
        ran
    }

    fn run(&mut self, from: u32, n: u32) {
        for t in from..from + n {
            self.pump(t as f64);
        }
    }

    fn has(&self, line: &str) -> bool {
        self.log.iter().any(|l| l == line)
    }

    fn count(&self, line: &str) -> usize {
        self.log.iter().filter(|l| *l == line).count()
    }

    /// Register `bytes` under `url` in the top document, as script would (no copy in script).
    fn register(&mut self, url: &str, bytes: Vec<u8>, mime: &str) {
        let n = bytes.len();
        let f = Rc::new(PickedFile { name: "f".into(), mime: mime.into(), last_modified_ms: 0.0, bytes });
        self.p.blob.registry.borrow_mut().insert(url.into(), BlobEntry::picked(f, 0, n, mime.into()));
    }
}

fn pages_in(p: &mut Page) -> usize {
    let mut n = 0;
    p.for_each_page(&mut |_| n += 1);
    n
}

#[test]
fn five_thousand_blob_frames_install_no_more_than_the_cap() {
    let mut t = P::new(
        "https://example.test/page",
        r#"<body><script>
        var u = URL.createObjectURL(new Blob(['<p>framed</p>'], { type: 'text/html' }));
        for (var i = 0; i < 5000; i++) { var f = document.createElement('iframe'); f.src = u; document.body.appendChild(f); }
        console.log('made');
        </script>"#,
    );
    assert!(t.has("made"), "{:?}", t.log);
    // queued blob frames count against the room as soon as they are queued
    assert!(t.p.blob.frames.len() <= MAX_FRAMES, "{} queued", t.p.blob.frames.len());
    t.run(1, 40);
    assert_eq!(t.p.frames.len(), MAX_FRAMES);
    assert_eq!(t.p.frames_loading(), 0);
    assert!(t.p.take_frame_requests().is_empty());
    // the embedder cannot push another frame past the cap either
    let extra = t.p.document().descendants(crate::dom::DOCUMENT_NODE).filter(|&n| t.p.document().tag(n) == crate::atom::a::IFRAME).find(|n| !t.p.frames.contains_key(n)).expect("an iframe without a frame");
    t.p.frame_loaded(extra, "https://example.test/x", "<p>x</p>", false);
    assert_eq!(t.p.frames.len(), MAX_FRAMES);
}

#[test]
fn a_tab_holds_a_bounded_number_of_frames_at_every_depth_together() {
    // 32 inline frames, each with 32 inline frames of its own: far more than one tab may hold
    let inner = "<iframe srcdoc='<p>leaf</p>'></iframe>".repeat(40);
    let outer = format!("<iframe srcdoc=\"{inner}\"></iframe>").repeat(40);
    let mut t = P::new("https://example.test/page", &format!("<body>{outer}"));
    t.run(1, 4);
    let pages = pages_in(&mut t.p);
    assert!(pages - 1 <= MAX_TAB_FRAMES, "{pages} pages in one tab");
    assert!(pages - 1 >= MAX_FRAMES, "the cap still lets ordinary pages frame");
    assert_eq!(t.p.blob.share.frames.get(), pages - 1);
    // the count follows frames that go away
    t.p.frames.clear();
    assert_eq!(t.p.blob.share.frames.get(), 0);
}

#[test]
fn the_documents_of_a_tab_share_one_set_of_budgets() {
    let mut t = P::new("https://example.test/page", "<body><iframe id=f srcdoc='<p>child</p>'></iframe>");
    t.run(1, 2);
    assert_eq!(t.p.frames.len(), 1);
    // the parent holds nearly all the tab's bytes and addresses
    let (_, held) = t.p.blob.hold(vec![0; MAX_HELD_BYTES - 10], String::new());
    for i in 0..MAX_BLOB_URLS - 1 {
        t.p.blob.registry.borrow_mut().insert(format!("blob:https://example.test/{i}"), held.clone());
    }
    let child = |t: &mut P, js: &str| {
        let js = js.to_string();
        t.p.for_each_page(&mut |f| {
            if f.is_frame() {
                f.eval(&js);
            }
        });
    };
    child(
        &mut t,
        "try { URL.createObjectURL(new Blob([new Uint8Array(100)])); console.log('bytes allowed'); } catch (e) { console.log('bytes ' + e.name); }
        var one = URL.createObjectURL(new Blob(['1']));
        try { URL.createObjectURL(new Blob(['2'])); console.log('address allowed'); } catch (e) { console.log('address ' + e.name); }",
    );
    t.run(3, 2);
    assert!(t.has("bytes QuotaExceededError") && t.has("address QuotaExceededError"), "{:?}", t.log);
    // what the child frees is free for the parent
    child(&mut t, "URL.revokeObjectURL(one);");
    assert_eq!(t.p.blob.registry.borrow().len(), MAX_BLOB_URLS - 1);
    drop(held);
    t.p.blob.registry.borrow_mut().remove("blob:https://example.test/0");
    assert_eq!(t.p.blob.registry.borrow().len(), MAX_BLOB_URLS - 2);
    // decode slots are the tab's: four images out in the parent leave none for the child
    t.register("blob:https://example.test/png", vec![1, 2, 3], "image/png");
    t.p.eval("for (var i = 0; i < 6; i++) { var im = new Image(); im.src = 'blob:https://example.test/png#' + i; }");
    child(&mut t, "var c = URL.createObjectURL(new Blob([new Uint8Array([4])], { type: 'image/png' })); var ci = new Image(); ci.src = c;");
    t.run(5, 3);
    let mut out: Vec<(u32, String)> = Vec::new();
    t.p.for_each_page(&mut |f| {
        let id = f.id();
        out.extend(f.take_requests().into_iter().map(|r| (id, r.url)));
    });
    // (one address with different fragments is one image per document)
    assert!(out.len() <= 4, "{out:?}");
    // pixels kept for drawImage: one budget for the tab
    let big = 60 << 20;
    t.p.image_pixels("blob:https://example.test/png", (big / 4) as u32, 1, vec![0; big]);
    let mut child_kept = 0;
    t.p.for_each_page(&mut |f| {
        if f.is_frame() {
            f.image_pixels("blob:https://example.test/c", 1024, 2048, vec![0; 8 << 20]);
            child_kept = f.img.pixels_len();
        }
    });
    assert_eq!(child_kept, 0, "the parent holds the tab's pixel budget");
}

#[test]
fn every_kind_of_blob_load_shares_one_budget_per_pump() {
    let mut t = P::new("https://example.test/page", "<head></head><body>");
    t.register("blob:https://example.test/small.css", b"p { color: red }".to_vec(), "text/css");
    t.p.eval(
        "for (var i = 0; i < 2000; i++) { var l = document.createElement('link'); l.rel = 'stylesheet'; l.href = 'blob:https://example.test/small.css#' + i;
         l.onload = function () { console.log('sheet'); }; document.head.appendChild(l); }",
    );
    let before = t.p.pending_stylesheets();
    assert_eq!(before, 2000);
    t.pump(1.0);
    let after = t.p.pending_stylesheets();
    assert!(before - after <= 32, "{} sheets in one pump", before - after);
    for i in 2..80 {
        t.pump(i as f64);
    }
    assert_eq!(t.p.pending_stylesheets(), 0);
    assert_eq!(t.count("sheet"), 2000);
    // by size: 30 MiB each, two fit in one pump's 64 MiB
    let mut css = b"/*".to_vec();
    css.resize(30 << 20, b'a');
    css.extend_from_slice(b"*/");
    t.register("blob:https://example.test/big.css", css, "text/css");
    t.p.eval("for (var i = 0; i < 4; i++) { var l = document.createElement('link'); l.rel = 'stylesheet'; l.href = 'blob:https://example.test/big.css#' + i; document.head.appendChild(l); }");
    assert_eq!(t.p.pending_stylesheets(), 4);
    t.pump(100.0);
    assert_eq!(t.p.pending_stylesheets(), 2);
    t.pump(101.0);
    assert_eq!(t.p.pending_stylesheets(), 0);
}

#[test]
fn a_blob_over_32_mib_is_no_script_stylesheet_font_or_frame_document() {
    let mut t = P::new("https://example.test/page", "<head></head><body><p id=f>font</p>");
    let mut big = b"console.log('ran');//".to_vec();
    big.resize(MAX_PARSED_BLOB + 1, b' ');
    t.register("blob:https://example.test/big", big, "text/html");
    t.p.eval(
        "var u = 'blob:https://example.test/big';
        function track(el, label) { el.onload = function () { console.log(label + ' load'); }; el.onerror = function () { console.log(label + ' error'); }; return el; }
        var s = track(document.createElement('script'), 'script'); s.src = u; document.head.appendChild(s);
        var l = track(document.createElement('link'), 'link'); l.rel = 'stylesheet'; l.href = u; document.head.appendChild(l);
        var fr = track(document.createElement('iframe'), 'frame'); fr.src = u; document.body.appendChild(fr);
        var st = document.createElement('style'); st.textContent = '@font-face { font-family: Big; src: url(' + u + ') } #f { font-family: Big }'; document.head.appendChild(st);
        fetch(u).then(function (r) { return r.arrayBuffer(); }).then(function (b) { console.log('fetch ' + b.byteLength); });",
    );
    t.run(1, 6);
    for want in ["script error", "link error", "frame load"] {
        assert!(t.has(want), "missing {want:?} in {:?}", t.log);
    }
    assert!(!t.has("ran") && !t.has("script load") && !t.has("link load"), "{:?}", t.log);
    assert!(t.p.frames.is_empty(), "no frame document was made of it");
    // a script request is not parsed by the page: it may have it
    assert!(t.has(&format!("fetch {}", MAX_PARSED_BLOB + 1)), "{:?}", t.log);
    assert_eq!(t.p.frames_loading(), 0);
    assert!(t.p.take_requests().is_empty());
}

#[test]
fn one_physical_click_starts_at_most_one_download() {
    let mut t = P::new(
        "https://example.test/page",
        r#"<style>body { margin: 0 } button { display: block; height: 40px }</style><body><button id=go>go</button><script>
        var u = URL.createObjectURL(new Blob(['x']));
        function save(n) { var a = document.createElement('a'); a.href = u; a.download = n; a.click(); }
        var b = document.getElementById('go');
        b.addEventListener('mousedown', function () { save('down'); });
        b.addEventListener('mouseup', function () { save('up'); });
        b.addEventListener('click', function () { save('click'); });
        </script>"#,
    );
    let downloads = |t: &mut P| {
        let mut names = Vec::new();
        let mut next = Some(t.p.click(10.0, 10.0, false));
        while let Some(a) = next {
            if let super::PageAction::Download { name, .. } = a {
                names.push(name);
            }
            next = t.p.take_action();
        }
        t.pump(1.0);
        names
    };
    // mousedown, mouseup and click are one input: the first download uses it up
    assert_eq!(downloads(&mut t), vec!["down".to_string()]);
    // (mouseup's was refused; a download waiting from mousedown ends the press before click)
    assert!(t.log.iter().any(|l| l.contains("in answer to the user")), "{:?}", t.log);
    // the next press is a new input
    assert_eq!(downloads(&mut t), vec!["down".to_string()]);
}

#[test]
fn a_blob_image_over_64_mib_fails_before_anything_is_copied() {
    let mut t = P::new("https://example.test/page", "<body>");
    t.register("blob:https://example.test/huge", vec![0; super::blobs::MAX_BLOB_IMAGE + 1], "image/png");
    t.register("blob:https://example.test/fine", vec![1, 2, 3], "image/png");
    t.p.eval(
        "var h = new Image(); h.onerror = function () { console.log('huge error'); }; h.src = 'blob:https://example.test/huge';
        var f = new Image(); f.onerror = function () { console.log('fine error'); }; f.src = 'blob:https://example.test/fine';",
    );
    t.run(1, 3);
    assert!(t.has("huge error") && !t.has("fine error"), "{:?}", t.log);
    let reqs = t.p.take_requests();
    assert!(reqs.len() == 1 && reqs[0].url.ends_with("/fine"), "{reqs:?}");
}

#[test]
fn local_files_and_other_hostless_documents_share_no_address() {
    for url in ["file:///C:/pages/a.html", "data:text/html,x", "about:blank"] {
        let mut t = P::new(url, "<body><script>console.log(URL.createObjectURL(new Blob(['x'])).slice(0, 10));</script>");
        assert!(t.has("blob:null/"), "{url}: {:?}", t.log);
        assert_eq!(t.p.blob_origin(), None, "{url}");
        t.run(1, 1);
    }
    // a file document's inline frame: same address, still no shared origin
    let mut t = P::new(
        "file:///C:/pages/a.html",
        r#"<body><iframe id=f></iframe><script>
        var mine = URL.createObjectURL(new Blob(['x']));
        document.getElementById('f').srcdoc = '<script>fetch("' + mine + '").then(function () { console.log("read"); }, function () { console.log("refused"); });<\/script>';
        </script>"#,
    );
    t.run(1, 6);
    assert!(t.has("refused") && !t.has("read"), "{:?}", t.log);
}

#[test]
fn same_origin_inline_and_sandboxed_frames_read_the_parents_address() {
    let mut t = P::new(
        "https://example.test/page",
        r#"<body><iframe id=plain></iframe><iframe id=boxed sandbox='allow-scripts allow-same-origin'></iframe><iframe id=shut sandbox='allow-scripts'></iframe><script>
        var mine = URL.createObjectURL(new Blob(['from parent']));
        function doc(label) {
            return '<script>fetch("' + mine + '").then(function (r) { return r.text(); }).then(function (t) { console.log("' + label + ' read " + t); }, function () { console.log("' + label + ' refused"); });<\/script>';
        }
        ['plain', 'boxed', 'shut'].forEach(function (id) { document.getElementById(id).srcdoc = doc(id); });
        </script>"#,
    );
    t.run(1, 8);
    for want in ["plain read from parent", "boxed read from parent", "shut refused"] {
        assert!(t.has(want), "missing {want:?} in {:?}", t.log);
    }
}

#[test]
fn an_image_hears_about_its_latest_load_only() {
    let mut t = P::new("https://example.test/page", "<body><script>var a = new Image(); a.src = 'https://example.test/a.png';</script>");
    let a = t.p.take_requests().into_iter().find(|r| r.url.ends_with("a.png")).expect("a requested");
    t.p.image_ready(&a.url, crate::paint::PaintImage { id: 1, width: 2.0, height: 2.0 });
    t.run(1, 1);
    // A (decoded before), then B, then A again, in one task: one load, for A
    t.p.eval(
        "var c = new Image(); c.onload = function () { console.log('c load ' + c.src.slice(-5)); }; c.onerror = function () { console.log('c error'); };
        c.src = 'https://example.test/a.png'; c.src = 'https://example.test/b.png'; c.src = 'https://example.test/a.png';",
    );
    t.run(2, 3);
    let b = t.p.take_requests().into_iter().find(|r| r.url.ends_with("b.png")).expect("b requested");
    t.p.image_failed(&b.url);
    t.run(5, 3);
    assert_eq!(t.count("c load a.png"), 1, "{:?}", t.log);
    assert!(!t.has("c error"), "{:?}", t.log);
}

#[test]
fn an_image_that_keeps_failing_is_told_at_most_ten_times_a_second() {
    let mut t = P::new(
        "https://example.test/page",
        "<body><script>
        var n = 0, img = new Image();
        img.onerror = function () { n++; console.log('error'); img.src = 'blob:https://example.test/missing-' + n; };
        img.src = 'blob:https://example.test/missing-0';
        </script>",
    );
    let mut now = 0.0;
    while now < 3000.0 {
        now += 5.0;
        t.pump(now);
    }
    let errors = t.count("error");
    // three seconds: at most ten a second (four windows touched), and it does go on
    assert!((20..=40).contains(&errors), "{errors} error events");
    // held back, it asks for a pump when the next one is due, not at once
    let next = t.p.next_timer_ms().expect("the held-back error is due later");
    assert!(next > now || t.p.img.events.is_empty(), "next {next} at {now}");
}

#[test]
fn a_failed_address_is_tried_again_when_it_is_set_again_later() {
    let mut t = P::new(
        "https://example.test/page",
        "<body><script>
        var img = new Image();
        img.onerror = function () { console.log('error'); };
        img.onload = function () { console.log('load'); };
        img.src = 'https://example.test/flaky.png';
        </script>",
    );
    let r = t.p.take_requests().into_iter().find(|r| r.url.ends_with("flaky.png")).expect("requested");
    t.p.image_failed(&r.url);
    t.run(1, 2);
    assert_eq!(t.count("error"), 1);
    // at once again (another element): fails at once, nothing is asked of the embedder
    t.p.eval("var second = new Image(); second.onerror = img.onerror; second.src = img.src;");
    t.run(3, 2);
    assert_eq!(t.count("error"), 2);
    assert!(t.p.take_requests().is_empty());
    // later: asked for again (the same element, given the address again), and this time it loads
    t.pump(2000.0);
    t.p.eval("img.removeAttribute('src'); img.src = 'https://example.test/flaky.png';");
    let again = t.p.take_requests();
    assert_eq!(again.iter().filter(|r| r.url.ends_with("flaky.png")).count(), 1, "{again:?}");
    t.p.image_ready(&again[0].url, crate::paint::PaintImage { id: 2, width: 1.0, height: 1.0 });
    t.run(2001, 2);
    assert_eq!(t.count("load"), 1, "{:?}", t.log);
}

/// `blob:` loads queued in every document of the tab, not yet answered.
fn tab_blob_queue(p: &mut Page) -> (usize, usize) {
    let (mut top, mut framed) = (0, 0);
    p.for_each_page(&mut |f| {
        let n = f.blob.loads.len() + f.blob.fetches.len() + f.blob.frames.len();
        if f.is_frame() {
            framed += n;
        } else {
            top += n;
        }
    });
    (top, framed)
}

#[test]
fn the_blob_load_budget_is_the_tabs_and_starves_no_frame() {
    const MIB8: usize = 8 << 20;
    let frames = "<iframe srcdoc='<p>a</p>'></iframe><iframe srcdoc='<p>b</p>'></iframe><iframe srcdoc='<p>c</p>'></iframe>";
    let mut t = P::new("https://example.test/page", &format!("<body>{frames}"));
    t.run(1, 2);
    assert_eq!(t.p.frames.len(), 3);
    // one 8 MiB blob under one address in every document: eight of its loads fill a pump
    let file = Rc::new(PickedFile { name: "f".into(), mime: "application/octet-stream".into(), last_modified_ms: 0.0, bytes: vec![7; MIB8] });
    let url = "blob:https://example.test/big";
    t.p.for_each_page(&mut |f| {
        f.blob.registry.borrow_mut().insert(url.into(), BlobEntry::picked(file.clone(), 0, MIB8, String::new()));
    });
    let fetch = format!("fetch('{url}').then(function (r) {{ return r.arrayBuffer(); }}).then(function (b) {{ console.log('got ' + b.byteLength); }});");
    t.p.for_each_page(&mut |f| {
        if f.is_frame() {
            f.eval(&fetch.repeat(3));
        }
    });
    assert_eq!(tab_blob_queue(&mut t.p), (0, 9));
    // the top document asks for a full pump's worth more before every pump: the frames'
    // older loads still go first
    let mut frames_done = None;
    for i in 0..4 {
        t.p.eval(&fetch.repeat(8));
        let (top, framed) = tab_blob_queue(&mut t.p);
        t.pump(10.0 + i as f64);
        let (top2, framed2) = tab_blob_queue(&mut t.p);
        let served = top + framed - top2 - framed2;
        assert!(served * MIB8 <= 64 << 20, "pump {i}: {served} loads of 8 MiB answered in the tab");
        if framed2 == 0 && frames_done.is_none() {
            frames_done = Some(i);
        }
    }
    assert!(frames_done.is_some_and(|i| i <= 2), "the frames waited: {:?}", tab_blob_queue(&mut t.p));
    // what did not fit is answered on later pumps
    for i in 0..10 {
        let before = tab_blob_queue(&mut t.p);
        t.pump(20.0 + i as f64);
        let after = tab_blob_queue(&mut t.p);
        assert!((before.0 + before.1 - after.0 - after.1) * MIB8 <= 64 << 20);
    }
    assert_eq!(tab_blob_queue(&mut t.p), (0, 0));
    assert_eq!(t.count(&format!("got {MIB8}")), 9 + 32, "{:?}", t.log.len());
}
