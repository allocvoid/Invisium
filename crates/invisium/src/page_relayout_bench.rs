//! Partial layout benchmark (ignored; run with
//! `cargo test -p invisium --release --lib relayout_bench -- --ignored --nocapture`).
//! Each scenario runs with partial layout off (every layout is a full one, as before) and on.

use crate::layout::relayout::{partial_phases, partial_stats, set_partial};
use crate::layout::reuse::layout_stats;
use crate::page::{Page, PageConfig, UrlJoin};
use crate::paint::PaintImage;
use crate::text::FontSystem;
use std::cell::RefCell;
use std::fmt::Write as _;
use std::rc::Rc;
use std::time::Instant;

/// The step-1 benchmark page (`page_reuse_bench.rs`): about `cards * 9` elements; card `k < imgs`
/// also holds an image `i{k}.png` whose size is not known yet.
fn cards_html(cards: usize, imgs: usize) -> String {
    let mut s = String::with_capacity(cards * 200);
    for k in 0..cards {
        let img = if k < imgs { format!("<img src=i{k}.png>") } else { String::new() };
        let _ = write!(
            s,
            "<div class=card id=c{k}><h3>Card {k}</h3><p>Some text <a href='#x'>link {k}</a> and more words <span class=tag>tag</span>{img}</p><ul><li>one</li><li>two</li></ul></div>"
        );
    }
    let css = "html,body{margin:0} .card{margin:4px;padding:6px;border:1px solid #ccc;width:300px;display:inline-block}\
        .card h3{font-size:16px;margin:0} .card p{margin:2px 0} .tag{background:#eee}";
    format!("<!doctype html><html><head><style>{css}</style></head><body>{s}<script>function g(i){{return document.getElementById(i)}}</script></body></html>")
}

/// A long article: 60 sections of heading, paragraphs and an image of unknown size; with
/// `float`, a floated box at the top of the article (the text beside it wraps around it).
fn article_html(float: bool) -> String {
    let mut s = String::new();
    if float {
        s.push_str("<aside style='float:right;width:220px;height:260px;margin:0 0 1em 1em'>A floated box with <b>notes</b> beside the start of the article.</aside>");
    }
    for k in 0..60 {
        let _ = write!(
            s,
            "<h2>Section {k}</h2><p>Paragraph {k} of a long article, with <a href='#'>a link</a>, <em>some emphasis</em> and enough words to wrap over several lines in the column.</p>\
             <figure><img src=a{k}.png><figcaption>Picture {k}</figcaption></figure><p>Another paragraph after the picture, also long enough to need a few lines of its own here.</p>"
        );
    }
    let css = "html,body{margin:0} body{max-width:720px;margin:0 auto;font-size:17px;line-height:1.5} img{max-width:100%} figure{margin:1em 0}";
    format!("<!doctype html><html><head><style>{css}</style></head><body><article>{s}</article></body></html>")
}

struct B {
    p: Page,
    fonts: Rc<RefCell<FontSystem>>,
    clock: f64,
}

impl B {
    fn new(html: &str) -> B {
        let join: UrlJoin = Rc::new(|b: &str, r: &str| Some(format!("{b}{r}")));
        let cfg = PageConfig { scripting: true, ..PageConfig::default() };
        let mut p = Page::new("https://example.test/", html, join, (1280.0, 800.0), cfg);
        let fonts = Rc::new(RefCell::new(FontSystem::new()));
        p.set_fonts(fonts.clone());
        let mut b = B { p, fonts, clock: 0.0 };
        for _ in 0..3 {
            b.frame();
        }
        b
    }

    /// One frame (pump, frame, update); (ms it took, ms of its layout pass or 0).
    fn frame(&mut self) -> (f64, f64) {
        self.clock += 16.0;
        let runs = layout_stats().0;
        let t = Instant::now();
        self.p.pump(self.clock);
        self.p.frame(self.clock);
        self.p.update(&mut self.fonts.borrow_mut());
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        (ms, if layout_stats().0 > runs { self.p.pass_times()[1] as f64 } else { 0.0 })
    }
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.total_cmp(b));
    v.get(v.len() / 2).copied().unwrap_or(0.0)
}

/// `frames` frames with `step` before each: (median frame ms, median layout ms, full layouts,
/// partial layouts, share of boxes reused).
fn run(b: &mut B, frames: usize, step: &dyn Fn(&mut B, usize)) -> (f64, f64, u64, u64, f64) {
    let ((r0, _, _), (p0, _, n0, u0)) = (layout_stats(), partial_stats());
    let (mut fr, mut lay) = (Vec::new(), Vec::new());
    for i in 0..frames {
        step(b, i);
        let (f, l) = b.frame();
        fr.push(f);
        lay.push(l);
    }
    let ((r1, _, _), (p1, _, n1, u1)) = (layout_stats(), partial_stats());
    let share = if n1 > n0 { (u1 - u0) as f64 / (n1 - n0) as f64 } else { 0.0 };
    (median(fr), median(lay), (r1 - r0) - (p1 - p0), p1 - p0, share)
}

#[test]
#[ignore]
fn relayout_bench() {
    type Step = fn(&mut B, usize);
    let scenarios: [(&str, Step); 2] = [
        ("text change in one leaf", |b, i| b.p.eval(&format!("g('c{}').firstChild.firstChild.data='Card changed {i}'", (i * 37) % 5600))),
        ("late image size", |b, i| b.p.image_ready(&format!("https://example.test/i{i}.png"), PaintImage { id: i as u32 + 1, width: 40.0 + i as f32, height: 30.0 })),
    ];
    println!("== page with 5,600 cards (~50,400 elements), 30 frames each");
    for (name, step) in scenarios.iter() {
        let mut out = String::new();
        for on in [false, true] {
            set_partial(on);
            let mut b = B::new(&cards_html(5_600, 30));
            let ph0 = partial_phases();
            let (fms, lms, full, part, share) = run(&mut b, 30, step);
            let ph1 = partial_phases();
            let per = |i: usize| (ph1[i] - ph0[i]) / part.max(1) as f64;
            let _ = write!(
                out,
                " | {}: frame {fms:.1} ms, layout {lms:.1} ms, {full} full + {part} partial ({:.2}% boxes reused; build {:.1} match {:.1} reuse {:.1} lay out {:.1} ms)",
                if on { "partial" } else { "full" },
                share * 100.0,
                per(0),
                per(1),
                per(2),
                per(3)
            );
        }
        println!("{name}{out}");
    }
    for float in [false, true] {
        println!("== long article, 60 images arriving one by one{}", if float { ", one floated box at the top" } else { "" });
        for on in [false, true] {
            set_partial(on);
            let mut b = B::new(&article_html(float));
            let t = Instant::now();
            let ph0 = partial_phases();
            let (fms, lms, full, part, share) = run(&mut b, 60, &|b, i| b.p.image_ready(&format!("https://example.test/a{i}.png"), PaintImage { id: i as u32 + 1, width: 640.0, height: 360.0 + i as f32 }));
            let lay_out = (partial_phases()[3] - ph0[3]) / part.max(1) as f64;
            println!(
                "{}: {full} full + {part} partial layouts, frame {fms:.2} ms, layout {lms:.2} ms (medians), {:.0} ms for all 60 frames, {:.1}% boxes reused, {lay_out:.3} ms laying out per partial",
                if on { "partial" } else { "full" },
                t.elapsed().as_secs_f64() * 1000.0,
                share * 100.0
            );
        }
    }
    set_partial(true);
}
