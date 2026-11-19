//! Layout reuse benchmark on generated pages (ignored; run with
//! `cargo test -p invisium --release --lib layout_reuse_bench -- --ignored --nocapture`).
//! Every scenario runs with reuse off (every style pass lays out, as before) and on.

use crate::layout::reuse::{layout_reasons, layout_stats, set_reuse};
use crate::page::{Page, PageConfig, UrlJoin};
use crate::text::FontSystem;
use std::cell::RefCell;
use std::fmt::Write as _;
use std::rc::Rc;
use std::time::Instant;

const CSS: &str = "html,body{margin:0} .card{margin:4px;padding:6px;border:1px solid #ccc;width:300px;display:inline-block}\
    .card h3{font-size:16px;margin:0} .card p{margin:2px 0} .tag{background:#eee} .card:hover{background:#eef;color:#003}\
    .hot{color:#c00;background:#fee;box-shadow:0 0 4px #c00}\
    @keyframes spin{from{transform:rotate(0deg)}to{transform:rotate(360deg)}} @keyframes fade{from{opacity:1}to{opacity:0.2}}\
    .spin{animation:spin 2s linear infinite} .fade{animation:fade 2s linear infinite}\
    .glide{transform:translateX(0);transition:transform 2s linear, opacity 2s linear} .glide.go{transform:translateX(200px);opacity:0.3}";

/// About `cards * 9` elements.
fn page_html(cards: usize) -> String {
    let mut s = String::with_capacity(cards * 200);
    for k in 0..cards {
        let _ = write!(
            s,
            "<div class=card id=c{k}><h3>Card {k}</h3><p>Some text <a href='#x'>link {k}</a> and more words <span class=tag>tag</span></p><ul><li>one</li><li>two</li></ul></div>"
        );
    }
    format!("<!doctype html><html><head><style>{CSS}</style></head><body>{s}<script>function g(i){{return document.getElementById(i)}}</script></body></html>")
}

struct B {
    p: Page,
    fonts: Rc<RefCell<FontSystem>>,
    clock: f64,
}

impl B {
    fn new(cards: usize) -> B {
        let join: UrlJoin = Rc::new(|b: &str, r: &str| Some(format!("{b}{r}")));
        let cfg = PageConfig { scripting: true, ..PageConfig::default() };
        let mut p = Page::new("https://example.test/", &page_html(cards), join, (1280.0, 800.0), cfg);
        let fonts = Rc::new(RefCell::new(FontSystem::new()));
        p.set_fonts(fonts.clone());
        let mut b = B { p, fonts, clock: 0.0 };
        for _ in 0..3 {
            b.frame();
        }
        b
    }

    /// One displayed frame; returns the ms `update` took.
    fn frame(&mut self) -> f64 {
        self.clock += 16.0;
        self.p.pump(self.clock);
        self.p.frame(self.clock);
        let t = Instant::now();
        self.p.update(&mut self.fonts.borrow_mut());
        t.elapsed().as_secs_f64() * 1000.0
    }
}

/// Run `frames` frames with `step` before each; (median ms per frame, layouts, skips, reasons).
fn run(b: &mut B, frames: usize, step: &dyn Fn(&mut B, usize)) -> (f64, u64, u64, [u64; 7]) {
    let (r0, s0, _) = layout_stats();
    let w0 = layout_reasons();
    let mut ms = Vec::with_capacity(frames);
    for i in 0..frames {
        step(b, i);
        ms.push(b.frame());
    }
    let (r1, s1, _) = layout_stats();
    let w1 = layout_reasons();
    ms.sort_by(|a, b| a.total_cmp(b));
    let mut w = [0u64; 7];
    for i in 0..7 {
        w[i] = w1[i] - w0[i];
    }
    (ms[ms.len() / 2], r1 - r0, s1 - s0, w)
}

#[test]
#[ignore]
fn layout_reuse_bench() {
    type Step = fn(&mut B, usize);
    let scenarios: [(&str, Step); 6] = [
        ("script toggles a colour-only class", |b, i| b.p.eval(&format!("g('c{}').classList.toggle('hot')", (i * 37) % 100))),
        ("hover colour change (pointer over cards)", |b, i| {
            let y = 10.0 + (i % 6) as f32 * 30.0;
            b.p.mouse_move(20.0 + (i % 3) as f32 * 320.0, y);
        }),
        ("CSS transform animation", |b, i| {
            if i == 0 {
                b.p.eval("g('c3').classList.add('spin')");
            }
        }),
        ("CSS opacity animation", |b, i| {
            if i == 0 {
                b.p.eval("g('c4').classList.add('fade')");
            }
        }),
        ("transform + opacity transition", |b, i| {
            if i == 0 {
                b.p.eval("g('c5').classList.add('glide'); g('c5').offsetWidth; g('c5').classList.add('go')");
            }
        }),
        ("control: width change (must lay out)", |b, i| b.p.eval(&format!("g('c7').style.width='{}px'", 280 + (i % 2) * 20))),
    ];
    for cards in [5_600usize, 220] {
        println!("== page with {} cards (~{} elements)", cards, cards * 9);
        for (name, step) in scenarios.iter() {
            let mut out = String::new();
            for on in [false, true] {
                set_reuse(on);
                let mut b = B::new(cards);
                let (ms, runs, skips, why) = run(&mut b, 30, step);
                let _ = write!(out, " | {}: {ms:.2} ms/frame, {runs} layouts, {skips} skipped {why:?}", if on { "after" } else { "before" });
            }
            println!("{name}{out}");
        }
    }
    set_reuse(true);
}
