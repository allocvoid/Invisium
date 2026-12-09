//! A picture that failed to load: its `alt` text in its place, an empty box of its size, or
//! nothing; and a later success putting the picture back.

use crate::page::{Page, PageAction, PageConfig, UrlJoin};
use crate::paint::PaintImage;
use crate::text::FontSystem;
use std::cell::RefCell;
use std::rc::Rc;

fn join() -> UrlJoin {
    Rc::new(|base: &str, r: &str| {
        if r.contains("://") {
            Some(r.to_string())
        } else {
            let origin: String = base.splitn(4, '/').take(3).collect::<Vec<_>>().join("/");
            Some(format!("{}/{}", origin, r.trim_start_matches('/')))
        }
    })
}

struct T {
    p: Page,
    fonts: Rc<RefCell<FontSystem>>,
    log: Vec<String>,
    now: f64,
}

impl T {
    fn new(html: &str) -> T {
        let mut p = Page::new("https://example.test/", html, join(), (800.0, 600.0), PageConfig { scripting: true, ..PageConfig::default() });
        let fonts = Rc::new(RefCell::new(FontSystem::new()));
        p.set_fonts(fonts.clone());
        let mut t = T { p, fonts, log: Vec::new(), now: 0.0 };
        t.step();
        t
    }

    fn step(&mut self) {
        self.now += 1.0;
        for _ in 0..8 {
            if !self.p.pump(self.now) {
                break;
            }
        }
        self.p.update(&mut self.fonts.borrow_mut());
        self.log.extend(self.p.take_console().into_iter().map(|m| m.text));
    }

    fn eval(&mut self, js: &str) {
        self.p.eval(js);
        self.step();
    }

    fn fail(&mut self, path: &str) {
        self.p.image_failed(&format!("https://example.test/{path}"));
        self.step();
        self.step();
    }

    /// The border box of element `id`: x, y, width, height.
    fn rect(&mut self, id: &str) -> [f32; 4] {
        self.log.clear();
        self.eval(&format!("var r = document.getElementById('{id}').getBoundingClientRect(); console.log([r.left, r.top, r.width, r.height].join(' '));"));
        let v: Vec<f32> = self.log.last().expect("rect").split(' ').map(|s| s.parse().unwrap()).collect();
        [v[0], v[1], v[2], v[3]]
    }
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.6
}

#[test]
fn a_failed_picture_shows_its_alt_text_in_its_place() {
    let mut t = T::new("<body style='margin:0'><p style='margin:0'>x<img id=a src='/a.png' alt='Hello there'>y<span id=s>Hello there</span></p>");
    // loading: as before, no size
    assert_eq!(t.rect("a")[2], 0.0);
    t.fail("a.png");
    let (a, s) = (t.rect("a"), t.rect("s"));
    assert!(a[2] > 20.0 && close(a[2], s[2]), "the box is as wide as its text: {a:?} {s:?}");
    assert!(a[3] > 5.0, "{a:?}");
    // the text follows the "x", and the "y" follows the text
    assert!(a[0] > 0.0 && s[0] > a[0] + a[2] - 0.6, "{a:?} {s:?}");
}

#[test]
fn a_picture_with_no_address_shows_its_alt_text_and_the_events_still_work() {
    let mut t = T::new(
        "<body style='margin:0'><img id=n alt='No address'><img id=e src='/e.png' alt='Gone'>\
         <script>var e = document.getElementById('e'); e.onerror = function () { console.log('error ' + e.complete + ' ' + e.naturalWidth); };</script>",
    );
    assert!(t.rect("n")[2] > 20.0);
    t.fail("e.png");
    assert!(t.rect("e")[2] > 10.0);
    assert!(t.log.iter().any(|l| l == "error true 0") || {
        t.eval("console.log('c ' + e.complete + ' ' + e.naturalWidth);");
        t.log.iter().any(|l| l == "c true 0")
    }, "{:?}", t.log);
}

#[test]
fn a_picture_with_a_size_keeps_it_with_or_without_alt_and_clips_long_text() {
    let mut t = T::new(
        "<body style='margin:0'><img id=a src='/a.png' width=50 height=30 alt=''>\
         <img id=b src='/b.png' width=50 height=30>\
         <img id=c src='/c.png' width=50 height=30 alt='A rather long text that cannot fit in fifty pixels'>\
         <img id=d src='/d.png' style='width:60px;height:20px' alt='css sized'>",
    );
    for p in ["a", "b", "c", "d"] {
        t.fail(&format!("{p}.png"));
    }
    assert_eq!(&t.rect("a")[2..], &[50.0, 30.0]);
    assert_eq!(&t.rect("b")[2..], &[50.0, 30.0]);
    assert_eq!(&t.rect("c")[2..], &[50.0, 30.0]);
    assert_eq!(&t.rect("d")[2..], &[60.0, 20.0]);
}

#[test]
fn a_picture_with_no_size_and_no_alt_takes_no_room() {
    let mut t = T::new("<body style='margin:0'><span id=a>A</span><img src='/x.png'><img src='/y.png' alt=''><img><span id=b>B</span>");
    t.fail("x.png");
    t.fail("y.png");
    let (a, b) = (t.rect("a"), t.rect("b"));
    assert!(close(b[0], a[0] + a[2]), "{a:?} {b:?}");
}

#[test]
fn a_later_success_puts_the_picture_back_in_place_of_the_text() {
    let mut t = T::new("<body style='margin:0'><img id=a src='/a.png' alt='Hello there'>");
    t.fail("a.png");
    assert!(t.rect("a")[2] > 20.0);
    t.eval("document.getElementById('a').src = '/b.png';");
    t.p.image_ready("https://example.test/b.png", PaintImage { id: 1, width: 40.0, height: 30.0 });
    t.step();
    t.step();
    assert_eq!(&t.rect("a")[2..], &[40.0, 30.0]);
    // and fails again: the text is back
    t.eval("document.getElementById('a').src = '/c.png';");
    t.fail("c.png");
    let r = t.rect("a");
    assert!(r[2] > 20.0 && r[2] != 40.0, "{r:?}");
    // the alt text changed by script follows
    t.eval("document.getElementById('a').alt = 'Hi';");
    assert!(t.rect("a")[2] < r[2]);
}

#[test]
fn a_picture_in_a_link_is_clickable_over_its_alt_text() {
    let mut t = T::new("<body style='margin:0'><a href='/go' style='display:block'><img id=a src='/a.png' alt='Click this link now'></a>");
    t.fail("a.png");
    let r = t.rect("a");
    assert!(r[2] > 20.0);
    let act = t.p.click(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0, false);
    assert!(matches!(&act, PageAction::Navigate { url, .. } if url == "https://example.test/go"), "{act:?}");
}
