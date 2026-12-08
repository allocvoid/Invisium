//! `text-overflow: ellipsis` is drawn by the painter: the text is cut to whole glyphs and "…"
//! follows; layout (the box sizes) does not change.

use super::tests::P;
use crate::draw::Item;

/// (x, width, glyph count) of every text item.
fn runs(t: &P) -> Vec<(f32, f32, u32)> {
    t.list()
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Glyphs { x, w, glyphs, .. } => Some((*x, *w, glyphs.1 - glyphs.0)),
            _ => None,
        })
        .collect()
}

/// Something wide enough to make the box scrollable (text alone does not count in the scroll width).
const WIDE: &str = "<i style='display:inline-block;width:400px'></i>";
const LONG: &str = "A rather long line of text that cannot fit in a hundred pixels";

#[test]
fn cut_text_ends_in_dots_inside_the_box() {
    let t = P::new(&format!("<div id=a style='width:100px;overflow:hidden;white-space:nowrap;text-overflow:ellipsis'>{LONG}</div>"));
    let r = runs(&t);
    assert_eq!(r.len(), 2, "text and dots: {r:?}");
    let (x, w, n) = r[0];
    assert!(n < LONG.len() as u32 && n > 0, "{r:?}");
    assert!(x + w <= 100.5, "kept text stays inside: {r:?}");
    let (dx, dw, dn) = r[1];
    assert_eq!(dn, 1);
    assert!((dx - (x + w)).abs() < 0.5, "dots follow the text: {r:?}");
    assert!(dx + dw <= 100.5, "dots end inside the box: {r:?}");
}

#[test]
fn no_dots_without_the_property_or_when_it_fits() {
    let t = P::new(&format!("<div style='width:100px;overflow:hidden;white-space:nowrap;text-overflow:clip'>{LONG}</div>"));
    assert_eq!(runs(&t).len(), 1);
    let t = P::new(&format!("<div style='width:100px;white-space:nowrap;text-overflow:ellipsis'>{LONG}</div>"));
    assert_eq!(runs(&t).len(), 1, "overflow visible: no dots");
    let t = P::new(&format!("<div style='width:100px;overflow:hidden;text-overflow:ellipsis'>{LONG}</div>"));
    assert!(runs(&t).iter().all(|r| r.2 > 1), "wrapping text has no dots: {:?}", runs(&t));
    let t = P::new("<div style='width:300px;overflow:hidden;white-space:nowrap;text-overflow:ellipsis'>short</div>");
    assert_eq!(runs(&t).len(), 1);
}

#[test]
fn dots_go_after_the_cut_of_a_later_inline_run() {
    let t = P::new(&format!("<div style='width:100px;overflow:hidden;white-space:nowrap;text-overflow:ellipsis'>ab <b>{LONG}</b> tail</div>"));
    let r = runs(&t);
    // "ab ", the cut bold part, its dots, and nothing after them
    assert_eq!(r.len(), 3, "{r:?}");
    assert!(r[2].0 + r[2].1 <= 100.5, "{r:?}");
}

#[test]
fn a_box_scrolled_sideways_shows_its_text_in_full() {
    let mut t = P::new(&format!("<div id=a style='width:100px;overflow:auto;white-space:nowrap;text-overflow:ellipsis'>{LONG}{WIDE}</div>"));
    assert_eq!(runs(&t).len(), 2, "unscrolled: text and dots");
    t.eval("var e = document.getElementById('a'); e.scrollLeft = 150;");
    t.update();
    let r = runs(&t);
    assert_eq!(r.len(), 1, "scrolled: all of the text, no dots: {r:?}");
    assert_eq!(r[0].2, LONG.len() as u32);
    // a hidden box a script scrolls (a ticker) too
    let mut t = P::new(&format!("<div id=a style='width:100px;overflow:hidden;white-space:nowrap;text-overflow:ellipsis'>{LONG}{WIDE}</div>"));
    t.eval("document.getElementById('a').scrollLeft = 150;");
    t.update();
    assert_eq!(runs(&t).len(), 1, "hidden but scrolled by script");
}

#[test]
fn a_run_that_starts_at_the_edge_shortens_the_run_before_it() {
    // "mmmmmmm" measured alone, then a box 2 px wider than it: the bold run starts at the edge
    let probe = P::new("<div style='width:1000px;white-space:nowrap'>mmmmmmm</div>");
    let wm = runs(&probe)[0].1;
    let t = P::new(&format!("<div style='width:{}px;overflow:hidden;white-space:nowrap;text-overflow:ellipsis'>mmmmmmm<b>BBBBBBBB</b></div>", wm + 2.0));
    let r = runs(&t);
    assert_eq!(r.len(), 2, "shortened text and dots only: {r:?}");
    assert!(r[0].2 < 7, "{r:?}");
    assert!(r[1].0 + r[1].1 <= wm + 2.5, "dots inside the box: {r:?}");
    assert!((r[1].0 - (r[0].0 + r[0].1)).abs() < 0.5, "{r:?}");
}
