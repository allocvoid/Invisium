//! `loading=lazy`: what is asked for, when, and what script sees meanwhile. Requests are
//! counted the way the image tests count them: through `take_requests`.

use super::{DOC_BUDGET, OTHER_BUDGET};
use crate::page::{Page, PageConfig, ResKind, UrlJoin};
use crate::paint::PaintImage;
use crate::text::FontSystem;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

fn join() -> UrlJoin {
    Rc::new(|base: &str, r: &str| {
        if r.contains("://") || r.starts_with("data:") {
            Some(r.to_string())
        } else {
            let origin: String = base.splitn(4, '/').take(3).collect::<Vec<_>>().join("/");
            Some(format!("{}/{}", origin, r.trim_start_matches('/')))
        }
    })
}

/// A page, its fonts, every image address it asked for (how often) and its console.
struct L {
    p: Page,
    fonts: Rc<RefCell<FontSystem>>,
    asked: HashMap<String, usize>,
    log: Vec<String>,
}

impl L {
    fn new(html: &str, scripting: bool) -> L {
        let cfg = PageConfig { scripting, ..PageConfig::default() };
        let mut p = Page::new("https://example.test/", html, join(), (800.0, 600.0), cfg);
        let fonts = Rc::new(RefCell::new(FontSystem::new()));
        p.set_fonts(fonts.clone());
        let mut l = L { p, fonts, asked: HashMap::new(), log: Vec::new() };
        l.step(0.0);
        l
    }

    /// Script work due, then style and layout (and the lazy check), then what was asked for.
    fn step(&mut self, now: f64) {
        for _ in 0..8 {
            if !self.p.pump(now) {
                break;
            }
        }
        self.p.update(&mut self.fonts.borrow_mut());
        self.take();
        self.log.extend(self.p.take_console().into_iter().map(|m| m.text));
    }

    fn take(&mut self) {
        for r in self.p.take_requests() {
            if r.kind == ResKind::Image {
                *self.asked.entry(r.url).or_default() += 1;
            }
        }
    }

    /// Addresses asked for whose path starts with `/prefix`, as their numbers, sorted.
    fn nums(&self, prefix: &str) -> Vec<usize> {
        let lead = format!("https://example.test/{prefix}");
        let mut v: Vec<usize> = self.asked.keys().filter_map(|u| u.strip_prefix(&lead)?.strip_suffix(".png")?.parse().ok()).collect();
        v.sort_unstable();
        v
    }

    fn once(&self) {
        let twice: Vec<_> = self.asked.iter().filter(|(_, &c)| c > 1).collect();
        assert!(twice.is_empty(), "asked for more than once: {twice:?}");
    }

    fn eval(&mut self, js: &str) {
        self.p.eval(js);
        self.step(1.0);
    }
}

/// `count` lazy images of 100 x 100 px, one under the other from the top of the page.
fn column(prefix: &str, count: usize, attr: &str) -> String {
    (0..count).map(|k| format!("<img {attr} src='/{prefix}{k}.png' style='display:block;width:100px;height:100px'>")).collect()
}

#[test]
fn a_tall_page_asks_only_for_what_is_near_and_scrolling_asks_for_more_once() {
    let html = format!(
        "<body style='margin:0'>{}<img id=e src='/eager.png'><img src='/bogus.png' loading=bogus><img src='/plain.png'></body>",
        column("i", 100, "loading=lazy")
    );
    let mut l = L::new(&html, true);
    // the viewport is 600 px high, the margin 1.5 of that (900 px): tops up to 1500 px
    assert_eq!(l.nums("i"), (0..=15).collect::<Vec<_>>());
    // eager, invalid and missing values load at once, wherever they are
    for u in ["eager", "bogus", "plain"] {
        assert!(l.asked.contains_key(&format!("https://example.test/{u}.png")), "{u} not asked: {:?}", l.asked.keys());
    }
    // scrolling to 3000: from 2100 to 4500
    l.p.scroll_to(0.0, 3000.0);
    l.step(2.0);
    let want: Vec<usize> = (0..=15).chain(20..=45).collect();
    assert_eq!(l.nums("i"), want);
    // back up: nothing new, nothing twice
    l.p.scroll_to(0.0, 0.0);
    l.step(3.0);
    l.p.scroll_to(0.0, 3000.0);
    l.step(4.0);
    assert_eq!(l.nums("i"), want);
    l.once();
    // to the end: the last ones too, each once
    l.p.scroll_to(0.0, 1.0e6);
    l.step(5.0);
    let (_, deferred) = l.p.image_counts();
    assert_eq!(l.nums("i").len() + deferred, 100);
    assert!(l.nums("i").contains(&99));
    l.once();
}

#[test]
fn with_scripts_off_every_image_loads_at_once() {
    let html = format!("<body style='margin:0'>{}</body>", column("i", 100, "loading=lazy"));
    let l = L::new(&html, false);
    assert_eq!(l.nums("i"), (0..100).collect::<Vec<_>>());
    assert_eq!(l.p.image_counts().1, 0);
    l.once();
}

#[test]
fn inside_a_scroll_container_the_container_decides_too() {
    let html = format!(
        "<body style='margin:0'><div id=c style='height:300px;overflow:auto'>{}</div>\
         <div style='height:4000px'></div><div id=far style='height:300px;overflow:auto'>{}</div></body>",
        column("c", 50, "loading=lazy"),
        column("f", 20, "loading=lazy")
    );
    let mut l = L::new(&html, true);
    // the container shows 0..300; with the margin (900) tops up to 1200
    assert_eq!(l.nums("c"), (0..=12).collect::<Vec<_>>());
    // the second container is at 4300: far from the viewport, whatever is inside it
    assert_eq!(l.nums("f"), Vec::<usize>::new());
    // the container scrolls (the document does not): 2000..2300, so 1100..3200
    l.eval("document.getElementById('c').scrollTop = 2000;");
    assert_eq!(l.nums("c"), (0..=32).collect::<Vec<_>>());
    // the document scrolls the far container near (to its end, 4000: the viewport and its
    // margin reach 5500); the container's own visible part (4300..4600) decides
    l.p.scroll_to(0.0, 4000.0);
    l.step(2.0);
    assert_eq!(l.nums("f"), (0..=12).collect::<Vec<_>>());
    l.once();
}

#[test]
fn an_image_without_a_box_waits_until_it_has_one() {
    let mut l = L::new(
        "<body><img id=a loading=lazy src='/h0.png' style='display:none'>\
         <div id=d style='display:none'><img loading=lazy src='/h1.png'></div><p>text</p></body>",
        true,
    );
    l.step(1.0);
    assert_eq!(l.nums("h"), Vec::<usize>::new());
    l.eval("document.getElementById('a').style.display = 'inline';");
    assert_eq!(l.nums("h"), vec![0]);
    l.eval("document.getElementById('d').style.display = 'block';");
    assert_eq!(l.nums("h"), vec![0, 1]);
    l.once();
}

#[test]
fn the_loading_property_reflects_and_eager_starts_the_load() {
    let mut l = L::new(
        "<body style='margin:0'><div style='height:10000px'></div>\
         <img id=a loading=lazy src='/p0.png'><img id=b loading=LAZY src='/p1.png'><img id=c src='/p2.png'>\
         <img id=d loading=bogus src='/p3.png'><iframe id=f loading=lazy></iframe></body>",
        true,
    );
    l.eval(
        "var $ = function (i) { return document.getElementById(i); };\
         console.log([$('a').loading, $('b').loading, $('c').loading, $('d').loading, $('f').loading].join(' '));\
         $('c').loading = 'Lazy'; console.log($('c').loading + ' ' + $('c').getAttribute('loading'));",
    );
    assert_eq!(l.log, vec!["lazy lazy eager eager lazy", "lazy Lazy"]);
    // c and d loaded at once; a and b wait (far down)
    assert_eq!(l.nums("p"), vec![2, 3]);
    // lazy -> eager: the load starts now, without scrolling
    l.eval("$('a').loading = 'eager';");
    assert_eq!(l.nums("p"), vec![0, 2, 3]);
    // removing the attribute does the same
    l.eval("$('b').removeAttribute('loading');");
    assert_eq!(l.nums("p"), vec![0, 1, 2, 3]);
    l.once();
}

#[test]
fn a_deferred_image_is_not_complete_hears_nothing_and_has_no_size_until_it_loads() {
    let mut l = L::new(
        "<body style='margin:0'><div style='height:10000px'></div>\
         <img id=a loading=lazy src='/q0.png' width=40 height=30><script>\
         var a = document.getElementById('a');\
         a.onload = function () { console.log('load ' + a.complete + ' ' + a.naturalWidth); };\
         a.onerror = function () { console.log('error'); };\
         a.decode().then(function () { console.log('decoded'); });\
         var n = new Image(); n.loading = 'lazy'; n.src = '/q1.png';\
         n.onload = function () { console.log('detached load'); };\
         </script></body>",
        true,
    );
    for t in 1..5 {
        l.step(t as f64);
    }
    // (the space is reserved from width / height as for any image)
    l.eval("console.log('waiting ' + a.complete + ' ' + a.naturalWidth + ' ' + n.complete + ' ' + a.width);");
    assert_eq!(l.log, vec!["waiting false 0 false 40"]);
    assert_eq!(l.nums("q"), Vec::<usize>::new());
    l.p.scroll_to(0.0, 9500.0);
    l.step(6.0);
    assert_eq!(l.nums("q"), vec![0]);
    l.p.image_ready("https://example.test/q0.png", PaintImage { id: 1, width: 40.0, height: 30.0 });
    l.step(7.0);
    l.step(8.0);
    assert_eq!(l.log, vec!["waiting false 0 false 40", "load true 40", "decoded"]);
    // an image made by script and never inserted can never come near: it waits
    assert_eq!(l.nums("q"), vec![0]);
    // inserted where it shows, it loads
    l.eval("document.body.appendChild(n);");
    assert_eq!(l.nums("q"), vec![0, 1]);
    l.once();
}

#[test]
fn a_lazy_frame_is_asked_for_when_it_comes_near() {
    let mut l = L::new(
        "<body style='margin:0'><div style='height:5000px'></div><iframe loading=lazy src='https://example.test/f.html'></iframe>\
         <iframe src='https://example.test/g.html'></iframe></body>",
        true,
    );
    let first: Vec<String> = l.p.take_frame_requests().into_iter().map(|r| r.url).collect();
    assert_eq!(first, vec!["https://example.test/g.html".to_string()]);
    l.p.scroll_to(0.0, 4000.0);
    l.step(2.0);
    let then: Vec<String> = l.p.take_frame_requests().into_iter().map(|r| r.url).collect();
    assert_eq!(then, vec!["https://example.test/f.html".to_string()]);
}

/// 100,000 lazy images: a scroll step looks at the few entries near the viewport, never at all
/// of them, and the index is built only after a layout.
#[test]
fn a_hundred_thousand_lazy_images_cost_a_bounded_amount_per_scroll() {
    let mut html = String::from("<body style='margin:0'>");
    for k in 0..100_000 {
        html.push_str(&format!("<img loading=lazy src='/x{k}.png' width=10 height=10 style='display:block'>"));
    }
    let mut l = L::new(&html, true);
    let (_, waiting) = l.p.image_counts();
    let asked = l.nums("x").len();
    // tops up to 1500 at 10 px each
    assert_eq!(asked, 151);
    assert_eq!(waiting + asked, 100_000);
    let rebuilds = l.p.lazy.rebuilds;
    let mut worst = 0u64;
    for i in 1..=40 {
        let before = l.p.lazy.checks;
        l.p.scroll_to(0.0, i as f32 * 250.0);
        l.step(i as f64);
        worst = worst.max(l.p.lazy.checks - before);
    }
    // each step: the 2400 px window holds about 240 entries; never the 100,000
    assert!(worst <= 260, "{worst} entries looked at in one step");
    assert!(worst as usize <= DOC_BUDGET + OTHER_BUDGET);
    assert_eq!(l.p.lazy.rebuilds, rebuilds, "scrolling rebuilt the index");
    // what came near was asked for, each once
    assert_eq!(l.nums("x"), (0..=(40 * 25 + 150)).collect::<Vec<_>>());
    l.once();
}

/// Inside a scroll container every waiting image needs the full geometry: at most
/// `OTHER_BUDGET` per frame, the rest on the next frames (`wants_frame` asks for them).
#[test]
fn many_lazy_images_in_a_container_are_checked_a_budget_per_frame() {
    let mut html = String::from("<body style='margin:0'><div id=c style='height:400px;overflow:auto'>");
    for k in 0..5_000 {
        html.push_str(&format!("<img loading=lazy src='/y{k}.png' width=10 height=10 style='display:block'>"));
    }
    html.push_str("</div></body>");
    let mut l = L::new(&html, true);
    let mut frames = 0;
    while l.p.lazy.busy() {
        assert!(l.p.wants_frame());
        let before = l.p.lazy.checks;
        l.step(1.0 + frames as f64);
        assert!(l.p.lazy.checks - before <= OTHER_BUDGET as u64);
        frames += 1;
        assert!(frames < 100);
    }
    assert!(frames >= 5, "{frames} frames");
    // the port shows 0..400; with the margin, tops up to 1300
    assert_eq!(l.nums("y"), (0..=130).collect::<Vec<_>>());
    assert!(!l.p.wants_frame());
    l.once();
}

#[test]
fn measuring_text_with_a_font_nobody_resolved_is_zero_and_never_panics() {
    let mut fs = FontSystem::new();
    assert_eq!(fs.measure(57, 16.0, "hello"), 0.0);
    assert_eq!(fs.glyph(3, 'a').adv, 0.0);
    assert_eq!(fs.glyph(3, 'a').id, 0);
    assert_eq!(fs.metrics(9, 16.0).ascent, 0.0);
    let mut out = Vec::new();
    assert_eq!(fs.shape(1000, 16.0, "abc", 2.0, &mut out), 0.0);
    // a canvas whose font was never set, on a page that laid nothing out
    let mut l = L::new(
        "<script>var g = document.createElement('canvas').getContext('2d');\
         var m = g.measureText('hello'); g.fillText('hello', 0, 10);\
         console.log('w ' + (m.width >= 0));</script>",
        true,
    );
    l.step(1.0);
    assert_eq!(l.log, vec!["w true"]);
}

impl L {
    /// Frames every 16 ms from `from` to `to` (page time) as the window would run them; the
    /// first page time at which an address starting with `/prefix` was asked for.
    fn frames(&mut self, from: f64, to: f64, prefix: &str) -> Option<f64> {
        let mut first = None;
        let mut t = from;
        while t <= to {
            for _ in 0..8 {
                if !self.p.pump(t) {
                    break;
                }
            }
            self.p.frame(t);
            self.p.update(&mut self.fonts.borrow_mut());
            self.take();
            if first.is_none() && !self.nums(prefix).is_empty() {
                first = Some(t);
            }
            t += 16.0;
        }
        first
    }
}

/// A marquee without script: a track moved by a keyframe animation on `transform` slides a
/// far-away lazy image into the viewport. It is asked for before it shows (the track is at
/// 3000 px at the start and 0 at 1000 ms: the image shows from about 733 ms on).
const MARQUEE: &str = "<style>@keyframes slide { from { transform: translateX(3000px) } to { transform: translateX(0px) } }\
    #t { position: absolute; left: 0; top: 0; width: 100px; animation: slide 1000ms linear forwards }</style>\
    <body style='margin:0'><div id=t><img loading=lazy src='/m0.png' width=100 height=100 style='display:block'></div>\
    <p>text</p></body>";

#[test]
fn an_animated_transform_brings_a_lazy_image_near_without_scrolling() {
    let mut l = L::new(MARQUEE, true);
    assert_eq!(l.nums("m"), Vec::<usize>::new(), "asked for while 3000 px away");
    let at = l.frames(16.0, 1200.0, "m").expect("never asked for");
    // near (within 900 px of the 800 px viewport) from about 433 ms; shown from about 733 ms;
    // checked at most every 200 ms
    assert!(at < 733.0, "asked for at {at} ms, after it showed");
    l.once();
}

#[test]
fn a_transition_on_transform_brings_a_lazy_image_near() {
    let mut l = L::new(
        "<style>#t { position: absolute; left: 0; top: 0; width: 100px; transform: translateX(3000px); transition: transform 1000ms linear }\
         #t.in { transform: translateX(0px) }</style>\
         <body style='margin:0'><div id=t><img loading=lazy src='/n0.png' width=100 height=100 style='display:block'></div></body>",
        true,
    );
    l.frames(0.0, 100.0, "n");
    assert_eq!(l.nums("n"), Vec::<usize>::new());
    l.p.eval("document.getElementById('t').className = 'in';");
    let at = l.frames(116.0, 1400.0, "n").expect("never asked for");
    assert!(at < 116.0 + 733.0, "asked for at {at} ms, after it showed");
}

#[test]
fn a_transition_from_no_transform_moves_an_indexed_image_near() {
    // at first no transform around the image: it is in the document index, at 3000 px
    let mut l = L::new(
        "<style>#t { position: absolute; left: 0; top: 0; width: 100px; transition: transform 1000ms linear }\
         #t.in { transform: translateX(-3000px) }</style>\
         <body style='margin:0'><div id=t><img loading=lazy src='/v0.png' width=100 height=100 style='display:block;margin-left:3000px'></div></body>",
        true,
    );
    l.frames(0.0, 100.0, "v");
    assert_eq!(l.nums("v"), Vec::<usize>::new());
    l.p.eval("document.getElementById('t').className = 'in';");
    let at = l.frames(116.0, 1400.0, "v").expect("never asked for");
    assert!(at < 116.0 + 733.0, "asked for at {at} ms, after it showed");
}

#[test]
fn a_short_animation_is_looked_at_again_when_it_ends() {
    // over in 100 ms, before the first look at the low rate (200 ms): the look after its end
    // finds the image
    let mut l = L::new(&MARQUEE.replace("1000ms", "100ms"), true);
    assert_eq!(l.nums("m"), Vec::<usize>::new());
    // frames only while the page wants them, as the window runs them
    let mut t = 16.0;
    while t < 2000.0 && l.p.wants_frame() {
        l.frames(t, t, "m");
        t += 16.0;
    }
    assert_eq!(l.nums("m"), vec![0], "not asked for after the animation ended (stopped at {t} ms)");
    assert!(!l.p.wants_frame());
}

#[test]
fn once_the_animation_ends_and_all_in_reach_is_loaded_nothing_runs() {
    // the image ends 2000 px to the right: out of reach once the animation has ended
    let mut l = L::new(
        "<style>@keyframes go { from { transform: translateX(0px) } to { transform: translateX(10px) } }\
         #t { position: absolute; left: 0; top: 0; width: 100px; animation: go 300ms linear forwards }</style>\
         <body style='margin:0'><div id=t><img loading=lazy src='/z0.png' width=10 height=10 style='display:block;margin-left:5000px'></div>\
         <img loading=lazy src='/z1.png' width=10 height=10></body>",
        true,
    );
    l.frames(16.0, 600.0, "z");
    assert_eq!(l.nums("z"), vec![1]);
    assert!(!l.p.wants_frame(), "frames still wanted after the animation ended");
    let before = l.p.lazy.checks;
    l.frames(616.0, 2000.0, "z");
    assert_eq!(l.p.lazy.checks, before, "checks ran on an idle page");
    assert_eq!(l.nums("z"), vec![1]);
}

/// 100,000 waiting images and a running transform animation: never more than the budget
/// per frame.
#[test]
fn a_hundred_thousand_waiting_images_and_an_animation_stay_within_the_budget() {
    let mut html = String::from(
        "<style>@keyframes spin { from { transform: translateX(0px) } to { transform: translateX(50px) } }\
         #t { animation: spin 5000ms linear infinite }</style><body style='margin:0'><div id=t>",
    );
    for k in 0..100_000 {
        html.push_str(&format!("<img loading=lazy src='/w{k}.png' width=10 height=10 style='display:block'>"));
    }
    html.push_str("</div></body>");
    let mut l = L::new(&html, true);
    let mut t = 16.0;
    let mut worst = 0u64;
    while t < 1500.0 {
        let before = l.p.lazy.checks;
        l.frames(t, t, "w");
        worst = worst.max(l.p.lazy.checks - before);
        t += 16.0;
    }
    assert!(worst as usize <= DOC_BUDGET + OTHER_BUDGET, "{worst} entries in one frame");
    assert!(l.nums("w").len() >= 151);
    l.once();
}

#[test]
fn loading_lazy_set_after_src_in_the_same_task_still_waits() {
    let mut l = L::new("<body style='margin:0'><div style='height:5000px'></div><div id=h></div></body>", true);
    // `src` first, `loading` right after (the standard looks at `loading` when the task ends)
    l.eval(
        "var i = document.createElement('img'); i.width = 10; i.height = 10; i.style.display = 'block';\
         document.getElementById('h').appendChild(i); i.src = '/late0.png'; i.loading = 'lazy';\
         var j = new Image(); j.src = '/late1.png'; j.loading = 'lazy'; document.getElementById('h').appendChild(j);",
    );
    assert_eq!(l.nums("late"), Vec::<usize>::new(), "{:?}", l.asked);
    l.p.scroll_to(0.0, 4000.0);
    l.step(2.0);
    assert_eq!(l.nums("late"), vec![0, 1]);
    l.once();
    // an eager image whose `src` was set a task earlier is not taken back
    l.eval("var k = new Image(); k.src = '/early.png';");
    l.eval("k.loading = 'lazy';");
    // (its request was sent a task earlier: it stays, once)
    assert_eq!(l.asked.get("https://example.test/early.png"), Some(&1), "{:?}", l.asked);
}

/// Requests the frames' pages (not the parent's) asked for, by path.
fn frame_asks(l: &mut L) -> Vec<String> {
    let mut v = Vec::new();
    l.p.for_each_page(&mut |pg| {
        if pg.is_frame() {
            v.extend(pg.take_requests().into_iter().filter(|r| r.kind == ResKind::Image).map(|r| r.url));
        }
    });
    v.sort();
    v
}

#[test]
fn a_lazy_picture_in_a_frame_waits_for_the_frame_to_come_near() {
    let mut l = L::new(
        "<body style='margin:0'><div style='height:5000px'></div><iframe id=f width=300 height=200></iframe></body>",
        true,
    );
    let f = l.p.document().element_by_id("f");
    // the frame's own picture is at the top of its document: inside its own viewport, but the
    // frame is far below the parent's viewport
    l.p.frame_loaded(f, "https://example.test/f.html", "<body style='margin:0'><img loading=lazy src='/in.png' width=10 height=10></body>", false);
    l.step(1.0);
    l.step(2.0);
    assert_eq!(frame_asks(&mut l), Vec::<String>::new());
    // the parent scrolls the frame near: the picture is asked for
    l.p.scroll_to(0.0, 4000.0);
    l.step(3.0);
    l.step(4.0);
    assert_eq!(frame_asks(&mut l), vec!["https://example.test/in.png".to_string()]);
}

#[test]
fn a_lazy_picture_in_a_frame_is_judged_through_the_parents_view() {
    // the frame starts 100 px inside the parent's near zone (600 + 1.5 * 600 = 1500): of its
    // own 200 px viewport only the top 100 are near, and its own margin (300) adds to that
    let mut l = L::new("<body style='margin:0'><div style='height:1400px'></div><iframe id=f style='display:block' width=300 height=200></iframe></body>", true);
    let f = l.p.document().element_by_id("f");
    l.p.frame_loaded(
        f,
        "https://example.test/f.html",
        "<body style='margin:0'><img loading=lazy src='/a.png' width=10 height=10 style='display:block'><div style='height:440px'></div>         <img loading=lazy src='/b.png' width=10 height=10 style='display:block'></body>",
        false,
    );
    for t in 1..4 {
        l.step(t as f64);
    }
    // (b is at 450: inside the frame's own viewport plus margin, outside what the parent shows)
    assert_eq!(frame_asks(&mut l), vec!["https://example.test/a.png".to_string()]);
}

#[test]
fn a_fixed_frame_on_a_scrolled_page_loads_its_near_picture() {
    let mut l = L::new("<body style='margin:0'><div style='height:5000px'></div><iframe id=f style='position:fixed;top:0;left:0' width=300 height=200></iframe></body>", true);
    let f = l.p.document().element_by_id("f");
    l.p.frame_loaded(f, "https://example.test/f.html", "<body style='margin:0'><img loading=lazy src='/fx.png' width=10 height=10></body>", false);
    l.p.scroll_to(0.0, 4000.0);
    for t in 1..4 {
        l.step(t as f64);
    }
    assert_eq!(frame_asks(&mut l), vec!["https://example.test/fx.png".to_string()]);
}

#[test]
fn taking_a_lazy_load_back_leaves_a_request_nobody_asked_it_for() {
    let mut l = L::new("<body style='margin:0'><div style='height:5000px'></div><div id=h></div></body>", true);
    // a request for the address that no element made (a background, a preload) is queued
    l.p.request_image("https://example.test/shared0.png".to_string(), crate::dom::NO_NODE);
    l.eval("var i = new Image(); i.src = '/shared0.png'; i.loading = 'lazy'; document.getElementById('h').appendChild(i);");
    assert_eq!(l.asked.get("https://example.test/shared0.png"), Some(&1), "{:?}", l.asked);
}
