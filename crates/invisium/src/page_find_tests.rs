//! Find in page: what is searched, folding, counting, stepping, rectangles, scrolling into
//! view, searching again after changes, the cap, and what a search costs.

use super::super::{Page, PageConfig, UrlJoin};
use super::{fold, FindReport, MAX_MATCHES};
use crate::dom::live::Point;
use crate::draw::Item;
use crate::text::FontSystem;
use std::cell::RefCell;
use std::rc::Rc;

const STYLE: &str = "<style>body{margin:0;font-size:16px;line-height:20px} p,div{margin:0}</style>";

struct P {
    p: Page,
    fonts: Rc<RefCell<FontSystem>>,
}

impl P {
    fn new(body: &str) -> P {
        let join: UrlJoin = Rc::new(|_: &str, r: &str| Some(format!("https://example.test/{r}")));
        let cfg = PageConfig { scripting: true, ..PageConfig::default() };
        let p = Page::new("https://example.test/", &format!("{STYLE}{body}"), join, (800.0, 600.0), cfg);
        let mut t = P { p, fonts: Rc::new(RefCell::new(FontSystem::new())) };
        t.p.set_fonts(t.fonts.clone());
        t.step();
        t
    }

    fn step(&mut self) {
        for _ in 0..8 {
            if !self.p.pump(0.0) {
                break;
            }
        }
        self.p.update(&mut self.fonts.borrow_mut());
    }

    fn count(&mut self, q: &str, case: bool) -> u32 {
        self.p.find_query(q, case).count
    }

    /// The union of the selection path's rectangles for bytes `[a, b)` of the text in element
    /// `id` (the reference the match rectangles must agree with).
    fn range_rect(&mut self, id: &str, a: u32, b: u32) -> [f32; 4] {
        let e = self.p.doc.element_by_id(id);
        let n = self.p.doc.descendants(e).find(|&n| self.p.doc.text(n).is_some() && !self.p.doc.is_element(n)).expect("text");
        let rs = self.p.range_rects(Point::new(n, a), Point::new(n, b));
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for [x, y, w, h] in rs {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x + w);
            y1 = y1.max(y + h);
        }
        [x0, y0, x1 - x0, y1 - y0]
    }

    /// Highlight rectangles of the given colour in the display list.
    fn painted(&self, rgba: (u8, u8, u8, u8)) -> usize {
        self.p.display_list().items.iter().filter(|i| matches!(i, Item::Rect { color, .. } if (color.r, color.g, color.b, color.a) == rgba)).count()
    }
}

const SOFT: (u8, u8, u8, u8) = (0xff, 0xe2, 0x3a, 0xb0);
const STRONG: (u8, u8, u8, u8) = (0xff, 0x8c, 0x00, 0xe0);

fn near(a: [f32; 4], b: [f32; 4]) -> bool {
    (0..4).all(|k| (a[k] - b[k]).abs() < 0.05)
}

#[test]
fn matches_cross_inline_boundaries_but_not_blocks_or_breaks() {
    let mut t = P::new("<p>foo<b>bar</b> <i>baz</i></p><p>foo</p><p>bar</p><p>ab<br>cd</p><p>x <span> y</span>  z</p><table><tr><td>cell1</td><td>cell2</td></tr></table>");
    assert_eq!(t.count("foobar", false), 1);
    assert_eq!(t.count("foobar baz", false), 1);
    assert_eq!(t.count("foo", false), 2);
    assert_eq!(t.count("foo bar", false), 0, "a block boundary is a break");
    assert_eq!(t.count("abcd", false), 0, "<br> is a break");
    assert_eq!(t.count("ab cd", false), 0);
    assert_eq!(t.count("x y z", false), 1, "white space collapsed as rendered");
    assert_eq!(t.count("x   y\n z", false), 1, "the query's white space too");
    assert_eq!(t.count("cell1cell2", false), 0, "table cells are apart");
    assert_eq!(t.count("cell2", false), 1);
}

#[test]
fn hidden_and_unrendered_text_is_not_found_unselectable_text_is() {
    let mut t = P::new(
        "<p style='display:none'>secret1</p><p style='visibility:hidden'>secret2 <span style='visibility:visible'>shown1</span></p>
         <template>secret3</template><script>var s = 'secret4';</script><canvas>secret5</canvas>
         <input value='secret6'><textarea>secret7</textarea><img alt='secret8'>
         <p style='user-select:none'>shown2</p><select><option>secret9</option></select>",
    );
    for i in 1..=9 {
        assert_eq!(t.count(&format!("secret{i}"), false), 0, "secret{i}");
    }
    assert_eq!(t.count("shown1", false), 1);
    assert_eq!(t.count("shown2", false), 1, "user-select: none text is found");
}

#[test]
fn case_folding_ascii_sharp_s_and_greek_sigma() {
    let mut t = P::new("<p>Hello HELLO hello hElLo</p><p>Straße STRASSE strasse STRAẞE</p><p>ΟΔΟΣ οδος οδοσ</p>");
    assert_eq!(t.count("hello", false), 4);
    assert_eq!(t.count("HELLO", false), 4);
    assert_eq!(t.count("hello", true), 1, "match case");
    // simple folding is one character to one: ß is not SS (stated in page_find.rs)
    assert_eq!(t.count("straße", false), 2, "Straße and STRAẞE");
    assert_eq!(t.count("strasse", false), 2, "STRASSE and strasse only");
    // final sigma folds to sigma: all three spellings are one word
    assert_eq!(t.count("οδος", false), 3);
    assert_eq!(t.count("ΟΔΟΣ", false), 3);
    assert_eq!(t.count("οδος", true), 1);
    assert_eq!(fold('Σ'), 'σ');
    assert_eq!(fold('ς'), 'σ');
    assert_eq!(fold('ẞ'), 'ß');
}

#[test]
fn counts_steps_and_wraps_around_without_touching_the_selection() {
    let mut t = P::new("<p id=a>one cat</p><p>two cat</p><p>three cat</p><input id=i>");
    t.p.eval("document.getElementById('i').focus();");
    t.step();
    // the page hears nothing: no selection events, no focus or blur, no mutation
    t.p.eval(
        "window.sc = 0; document.addEventListener('selectionchange', function () { window.sc++; });
         window.ev = 0; ['focus', 'blur', 'focusin', 'focusout'].forEach(function (k) {
             window.addEventListener(k, function () { window.ev++; }, true);
             document.addEventListener(k, function () { window.ev++; }, true);
         });
         window.mo = 0; new MutationObserver(function (rs) { window.mo += rs.length; })
             .observe(document, { subtree: true, childList: true, attributes: true, characterData: true });",
    );
    let r = t.p.find_query("cat", false);
    assert_eq!((r.count, r.current, r.capped), (3, Some(0), false));
    let order: Vec<Option<u32>> = (0..4).map(|_| t.p.find_step(false).current).collect();
    assert_eq!(order, vec![Some(1), Some(2), Some(0), Some(1)]);
    assert_eq!(t.p.find_step(true).current, Some(0));
    assert_eq!(t.p.find_step(true).current, Some(2), "back from the first wraps to the last");
    // typing more of the word stays at the current match
    assert_eq!(t.p.find_query("cat", false).current, Some(2));
    assert_eq!(t.p.find_query("nothing", false).count, 0);
    assert_eq!(t.p.find_query("   ", false), FindReport::default());
    t.p.find_close();
    t.step();
    assert!(!t.p.has_selection());
    t.p.eval("document.title = 'sc' + window.sc + ' ev' + window.ev + ' mo' + window.mo + ' ' + document.activeElement.id;");
    t.step();
    assert_eq!(t.p.title, "sc0 ev0 mo0 i", "no selection, focus or mutation seen; the field keeps the focus");
}

#[test]
fn white_space_of_any_kind_matches_a_typed_space_and_rectangles_stay_right() {
    let mut t = P::new(
        "<p id=n>xx a&nbsp;&nbsp;b yy</p><p>c&nbsp;d</p><p>e&#x2009;f</p><p>g &nbsp; h</p><pre>i   j</pre>
         <p id=w>one   \n   two</p><p id=m>xx ÅÄÖ straße yy</p>",
    );
    for q in ["a b", "c d", "e f", "g h", "i j", "one two"] {
        assert_eq!(t.count(q, false), 1, "{q:?}");
    }
    assert_eq!(t.count("a  b", false), 1, "the query's run is one space too");
    // the rectangles: through no-break spaces, through collapsed white space, multi-byte text
    // (the reference takes DOM offsets: UTF-16 units)
    let u = |s: &str| s.encode_utf16().count() as u32;
    let cases: [(&str, &str, u32, u32); 4] = [
        ("a b", "n", 3, u("xx a\u{a0}\u{a0}b")),
        ("one two", "w", 0, 13),
        ("äö straße", "m", u("xx Å"), u("xx ÅÄÖ straße")),
        ("ße", "m", u("xx ÅÄÖ stra"), u("xx ÅÄÖ straße")),
    ];
    for (q, id, a, b) in cases {
        let r = t.p.find_query(q, false);
        t.step();
        assert_eq!(r.count, 1, "{q:?}");
        let got = r.rect.expect("a rectangle");
        let want = t.range_rect(id, a, b);
        assert!(near(got, want), "{q:?}: {got:?} vs {want:?}");
        t.p.find_close();
    }
}

#[test]
fn a_fresh_query_starts_at_the_first_match_in_view() {
    let mut t = P::new("<p>cat one</p><div style='height:1500px'></div><p>cat two</p><div style='height:300px'></div><p>cat three</p><div style='height:2000px'></div>");
    t.p.eval("window.scrollTo(0, 1000);");
    t.step();
    let r = t.p.find_query("cat", false);
    assert_eq!(r.current, Some(1), "the first at or below the top of the viewport");
    // typing more stays there; a search again after a change keeps it
    assert_eq!(t.p.find_query("cat ", false).current, Some(1));
    t.p.eval("document.body.insertBefore(document.createElement('p'), document.body.firstChild).textContent = 'zz';");
    t.step();
    assert_eq!(t.p.find_query("cat", false).current, Some(1));
    // none at or below the top: the first in the document
    t.p.find_close();
    t.p.eval("window.scrollTo(0, 100000);");
    t.step();
    assert!(t.p.scroll().1 > 2000.0);
    assert_eq!(t.p.find_query("cat", false).current, Some(0));
}

#[test]
fn painting_the_highlights_costs_glyphs_plus_matches_not_their_product() {
    // one text node of 30,000 glyphs on one line with 10,000 (capped) matches: testing every
    // range against every glyph would be 300,000,000 tests per paint
    let text = "e.".repeat(15_000);
    let mut t = P::new(&format!("<pre>{text}</pre>"));
    let r = t.p.find_query("e", false);
    assert_eq!((r.count, r.capped), (MAX_MATCHES as u32, true));
    let before = crate::paint::find_work_done();
    t.step();
    let work = crate::paint::find_work_done() - before;
    let (glyphs, matches) = (text.len() as u64, MAX_MATCHES as u64);
    assert!(work >= matches, "the highlights were painted: {work}");
    assert!(work <= 4 * (glyphs + matches), "{work} tests for {glyphs} glyphs and {matches} matches");
    assert!(t.painted(SOFT) + t.painted(STRONG) >= 30, "{}", t.painted(SOFT));
    // right-to-left text paints its match too
    let mut t = P::new("<p dir=rtl>שלום עולם שלום</p>");
    assert_eq!(t.p.find_query("עולם", false).count, 1);
    t.step();
    assert_eq!(t.painted(STRONG), 1);
}

#[test]
fn every_match_is_painted_soft_and_the_current_one_strong() {
    let mut t = P::new("<p>cat <b>cat</b> cat</p><p>c<i>a</i>t</p>");
    t.p.find_query("cat", false);
    t.step();
    assert_eq!(t.painted(STRONG), 1);
    assert_eq!(t.painted(SOFT), 5, "one rectangle per piece: the last match is c, a, t");
    t.p.find_close();
    t.step();
    assert_eq!(t.painted(STRONG) + t.painted(SOFT), 0, "closing removes the highlights");
}

#[test]
fn the_current_rectangle_inside_a_scrolled_container_and_under_transforms() {
    let mut t = P::new(
        "<div id=s style='height:60px;overflow:auto;margin-top:30px'><div style='height:100px'></div><p id=a>xx needle xx</p><div style='height:300px'></div></div>
         <div style='transform:rotate(15deg) scale(1.5);margin:40px'><p id=b>yy pin yy</p></div>
         <div style='position:fixed;top:300px;left:200px;transform:translate(3px,4px)'><p id=c>zz thimble</p></div>",
    );
    t.p.eval("document.getElementById('s').scrollTop = 70;");
    t.step();
    for (q, id, a, b) in [("needle", "a", 3u32, 9u32), ("pin", "b", 3, 6), ("thimble", "c", 3, 10)] {
        let r = t.p.find_query(q, false);
        t.step();
        let got = r.rect.expect("a rectangle");
        let want = t.range_rect(id, a, b);
        assert!(near(got, want), "{q}: {got:?} vs {want:?}");
        assert_eq!(t.p.find_current_rects().len(), 1);
    }
    // the needle showed already: the container stayed where it was
    let s = t.p.doc.element_by_id("s");
    assert_eq!(t.p.inner_pos(s).1, 70.0);
}

#[test]
fn the_current_match_is_scrolled_into_view_also_inside_inner_containers() {
    let mut t = P::new(
        "<div style='height:2000px'>top</div><p id=far>far away</p>
         <div id=s style='height:50px;overflow:auto'><div style='height:400px'></div><p>deep inside</p></div><div style='height:2000px'></div>",
    );
    assert_eq!(t.p.scroll.1, 0.0);
    let r = t.p.find_query("far away", false);
    let [_, y, _, h] = r.rect.expect("rect");
    assert!(t.p.scroll.1 > 1000.0, "the viewport went to it: {}", t.p.scroll.1);
    assert!(y >= 0.0 && y + h <= 600.0, "in view: {y}");
    let r = t.p.find_query("deep", false);
    let s = t.p.doc.element_by_id("s");
    assert!(t.p.inner_pos(s).1 > 300.0, "the container scrolled: {:?}", t.p.inner_pos(s));
    let [_, y, _, h] = r.rect.expect("rect");
    assert!(y >= 0.0 && y + h <= 600.0, "in view: {y}");
    // a match already in view does not move anything
    let before = (t.p.scroll, t.p.inner_pos(s));
    t.p.find_query("deep inside", false);
    assert_eq!(before, (t.p.scroll, t.p.inner_pos(s)));
}

#[test]
fn a_change_of_the_page_searches_again_once_per_frame() {
    let mut t = P::new("<p id=a>zap</p><p id=b style='display:none'>zap</p>");
    assert_eq!(t.count("zap", false), 1);
    assert_eq!(t.p.find_take_report(), None);
    t.p.eval("document.body.appendChild(document.createElement('p')).textContent = 'zap zap';");
    t.step();
    assert_eq!(t.p.find_take_report().map(|r| r.count), Some(3));
    t.p.eval("document.getElementById('b').style.display = 'block';");
    t.step();
    assert_eq!(t.p.find_take_report().map(|r| (r.count, r.current)), Some((4, Some(0))));
    // several layouts between two frames: searched again once, with the frame
    let runs = super::work().1;
    for _ in 0..3 {
        t.p.eval("document.body.appendChild(document.createElement('p')).textContent = 'zap';");
        t.p.update_style_layout(&mut t.fonts.borrow_mut());
    }
    assert_eq!(super::work().1, runs, "layout alone searches nothing");
    t.step();
    assert_eq!(super::work().1, runs + 1, "once per frame");
    assert_eq!(t.p.find_take_report().map(|r| r.count), Some(7));
    // a change that leaves the matches as they are says nothing new
    t.p.eval("document.getElementById('a').style.color = 'red';");
    t.step();
    assert_eq!(t.p.find_take_report(), None);
    // a query typed right after a change (before the next frame) sees the change
    t.p.eval("document.getElementById('a').textContent = 'zip zap';");
    assert_eq!(t.count("zip", false), 1);
    t.p.eval("document.getElementById('a').firstChild.data = 'zip zip';");
    assert_eq!(t.p.find_step(false).count, 2);
    t.p.find_close();
    t.p.eval("document.body.appendChild(document.createElement('p')).textContent = 'zap';");
    t.step();
    assert_eq!(t.p.find_take_report(), None, "closed: nothing searched");
}

#[test]
fn at_most_ten_thousand_matches_are_counted_and_highlighted() {
    let words = "ab ".repeat(MAX_MATCHES + 50);
    let mut t = P::new(&format!("<p>{words}</p>"));
    let r = t.p.find_query("ab", false);
    assert_eq!((r.count, r.capped), (MAX_MATCHES as u32, true));
    let r = t.p.find_query("ab ab ab", false);
    assert!(!r.capped && r.count as usize == (MAX_MATCHES + 50) / 3, "{r:?}");
    // a hostile query on hostile text stays linear: counted, a naive matcher would compare
    // about 200,000 x 1,000 characters
    let n = 200_000u64;
    let mut t = P::new(&format!("<p>{}</p>", "a".repeat(n as usize)));
    let q = "a".repeat(999) + "b";
    let before = super::work().0;
    assert_eq!(t.count(&q, false), 0);
    let cmp = super::work().0 - before;
    assert!(cmp >= n && cmp <= 2 * n + 1000, "{cmp} comparisons");
}

/// What a search costs on a page of 50,000 elements (`--ignored --nocapture`).
#[test]
#[ignore]
fn search_cost_on_fifty_thousand_elements() {
    let items: String = (0..50_000).map(|i| format!("<span>item {i} </span>")).collect();
    let mut t = P::new(&format!("<div>{items}</div>"));
    for q in ["item 4999", "item", "zzz"] {
        let r = t.p.find_query(q, false);
        eprintln!("{q:?}: {} matches (capped {}), search {:.2} ms", r.count, r.capped, t.p.find_ms());
        let t0 = std::time::Instant::now();
        t.p.find_step(false);
        eprintln!("  step {:.2} ms", t0.elapsed().as_secs_f64() * 1000.0);
    }
    t.p.eval("document.body.appendChild(document.createElement('p')).textContent = 'item';");
    let t0 = std::time::Instant::now();
    t.step();
    eprintln!("frame after a change (layout + search + paint) {:.2} ms, search {:.2} ms, passes {:?}", t0.elapsed().as_secs_f64() * 1000.0, t.p.find_ms(), t.p.pass_times());
}
