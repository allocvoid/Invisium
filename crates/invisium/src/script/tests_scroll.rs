//! scrollHeight / scrollWidth and scrolling follow the scrollable overflow that layout computes
//! (layout/overflow.rs): absolutely positioned content counts, the root's `overflow: hidden`
//! stops the user but not scripts.

use super::tests::T;

#[test]
fn scroll_sizes_count_absolutely_positioned_content() {
    let mut t = T::new(
        "<body style='margin:0;overflow-y:scroll'><div id=app style='position:absolute;top:0;left:0;width:100px;height:3000px'></div>\
         <div id=s style='position:relative;overflow:auto;width:300px;height:200px'><div style='position:absolute;top:0;left:0;width:900px;height:1500px'></div></div>\
         <script>var d=document.documentElement,s=document.getElementById('s');\
         console.log(d.scrollHeight, d.clientHeight, d.scrollWidth, s.scrollHeight, s.clientHeight, s.scrollWidth, s.clientWidth);</script>",
    );
    assert_eq!(t.errors(), Vec::<&String>::new(), "console: {:?}", t.log);
    assert_eq!(t.logs(), vec!["3000 600 800 1500 200 900 300"]);
    assert!(t.p.scroll_to(0.0, 1000.0));
    assert_eq!(t.p.scroll(), (0.0, 1000.0));
    t.step(0.0);
}

#[test]
fn the_roots_overflow_hidden_stops_the_user_but_not_scripts() {
    let mut t = T::new(
        "<html style='overflow:hidden'><body style='margin:0'><div style='height:3000px'></div>\
         <script>console.log(document.documentElement.scrollHeight);</script>",
    );
    assert_eq!(t.logs(), vec!["3000"]);
    assert!(!t.p.scroll_to(0.0, 1000.0));
    assert_eq!(t.p.scroll(), (0.0, 0.0));
    // a script may still scroll it
    t.p.eval("window.scrollTo(0, 700); console.log(scrollY);");
    t.step(0.0);
    assert_eq!(t.logs(), vec!["3000", "700"]);
}

#[test]
fn a_huge_transform_leaves_scroll_sizes_and_limits_finite() {
    let mut t = T::new(
        "<body style='margin:0'><div style='height:100px;transform:translateY(1e30px)'></div>\
         <div id=s style='overflow:auto;height:50px'><div style='height:10px;transform:scale(1e30)'></div></div>\
         <script>var h=document.documentElement.scrollHeight,s=document.getElementById('s').scrollHeight;\
         console.log(isFinite(h) && h <= 16777216 && h >= 100, isFinite(s) && s <= 16777216);</script>",
    );
    assert_eq!(t.logs(), vec!["true true"]);
    t.p.scroll_to(0.0, f32::MAX);
    let (x, y) = t.p.scroll();
    assert!(x.is_finite() && y.is_finite() && y <= 16_777_216.0, "{x} {y}");
    let (w, h) = t.p.content_size();
    assert!(w.is_finite() && h.is_finite(), "the --full screenshot height comes from here: {w} {h}");
}
