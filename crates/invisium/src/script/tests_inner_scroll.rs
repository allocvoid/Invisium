//! Scroll containers inside the page (page_scroll.rs): positions, painting and hit testing
//! after an inner scroll, wheel routing through nested containers, script API and events.

use super::tests::T;
use crate::dom::NodeId;

/// Three containers one inside the other, in a document that scrolls too.
const NESTED: &str = "<body style='margin:0'>\
    <div id=a style='overflow:auto;width:300px;height:300px'>\
      <div id=head style='height:100px'></div>\
      <div id=b style='overflow:auto;height:200px'>\
        <div style='height:50px'></div>\
        <div id=c style='overflow:auto;height:100px'><div id=ci style='height:400px'></div></div>\
        <div style='height:300px'></div>\
      </div>\
      <div id=tail style='height:500px'></div>\
    </div>\
    <div style='height:2000px'></div>";

fn id(t: &T, s: &str) -> NodeId {
    t.p.document().element_by_id(s)
}

/// Run frames until nothing glides any more.
fn settle(t: &mut T, from: f64) -> f64 {
    let mut now = from;
    for _ in 0..200 {
        now += 16.0;
        t.p.frame(now);
        t.step(now);
        if !t.p.wants_frame() {
            break;
        }
    }
    now
}

#[test]
fn the_wheel_scrolls_the_innermost_container_and_passes_the_rest_outwards() {
    let mut t = T::new(NESTED);
    let (a, b, c) = (id(&t, "a"), id(&t, "b"), id(&t, "c"));
    // the point is inside c (100 + 50 + 10)
    let left = t.p.wheel_at(10.0, 160.0, 0.0, 1200.0);
    // c can go 300, b 250, a 500: 150 is left for the viewport
    assert_eq!(left, (0.0, 150.0));
    settle(&mut t, 0.0);
    assert_eq!(t.p.inner_pos(c), (0.0, 300.0));
    assert_eq!(t.p.inner_pos(b), (0.0, 250.0));
    assert_eq!(t.p.inner_pos(a), (0.0, 500.0));
    // all the way down: nothing more is taken
    assert_eq!(t.p.wheel_at(10.0, 160.0, 0.0, 40.0), (0.0, 40.0));
    // and back up: the innermost under the pointer moves first
    let left = t.p.wheel_at(10.0, 10.0, 0.0, -100.0);
    assert_eq!(left, (0.0, 0.0));
    settle(&mut t, 4000.0);
    assert_eq!(t.p.inner_pos(a), (0.0, 400.0));
    assert_eq!(t.p.inner_pos(b), (0.0, 250.0));
}

#[test]
fn overscroll_behavior_contain_keeps_the_rest_inside() {
    let mut t = T::new(&NESTED.replace("id=c style='", "id=c style='overscroll-behavior:contain;"));
    let left = t.p.wheel_at(10.0, 160.0, 0.0, 1200.0);
    assert_eq!(left, (0.0, 0.0));
    settle(&mut t, 0.0);
    assert_eq!(t.p.inner_pos(id(&t, "c")), (0.0, 300.0));
    assert_eq!(t.p.inner_pos(id(&t, "b")), (0.0, 0.0));
}

#[test]
fn script_reads_and_sets_scroll_positions_and_hears_one_event_per_frame() {
    let mut t = T::new(&format!(
        "{NESTED}<script>var a=document.getElementById('a'),n=0,ends=0,up=0;\
         a.addEventListener('scroll',function(e){{n++;console.log('scroll',a.scrollTop,e.bubbles,e.cancelable);}});\
         a.addEventListener('scrollend',function(){{ends++;}});\
         document.body.addEventListener('scroll',function(){{up++;}});\
         for(var i=0;i<1000;i++)a.scrollTop=i;\
         a.scrollTop=1e9;console.log(a.scrollTop,a.scrollLeft);\
         a.scrollBy(0,-100);console.log(a.scrollTop);\
         a.scrollTo({{top:7}});console.log(a.scrollTop);\
         a.scroll(0,NaN);console.log(a.scrollTop);\
         document.getElementById('head').scrollTop=50;console.log(document.getElementById('head').scrollTop);</script>"
    ));
    assert_eq!(t.errors(), Vec::<&String>::new(), "console: {:?}", t.log);
    // clamped to what it can scroll (800 - 300); NaN counts as 0; a box that is no scroll
    // container stays at 0
    assert_eq!(t.logs(), vec!["500 0", "400", "7", "0", "0"]);
    t.p.frame(16.0);
    t.p.frame(32.0);
    t.step(40.0);
    t.p.eval("console.log(n, ends, up);");
    t.step(50.0);
    // a thousand moves in one task: one event in the next frame, not bubbling, then one end
    assert_eq!(t.logs()[5..], ["scroll 0 false false", "1 1 0"]);
}

#[test]
fn smooth_scrolling_glides_over_frames() {
    let mut t = T::new(&format!("{NESTED}<script>var a=document.getElementById('a');a.scrollTo({{top:400,behavior:'smooth'}});console.log(a.scrollTop);</script>"));
    assert_eq!(t.logs(), vec!["0"]);
    t.p.frame(16.0);
    let a = id(&t, "a");
    let mid = t.p.inner_pos(a).1;
    assert!(mid > 0.0 && mid < 400.0, "{mid}");
    settle(&mut t, 16.0);
    assert_eq!(t.p.inner_pos(a), (0.0, 400.0));
    // `scroll-behavior: smooth` on the element does the same for plain calls
    let mut t = T::new(&format!("{}<script>var a=document.getElementById('a');a.scrollTop=300;console.log(a.scrollTop);</script>", NESTED.replace("id=a style='", "id=a style='scroll-behavior:smooth;")));
    assert_eq!(t.logs(), vec!["0"]);
    settle(&mut t, 0.0);
    assert_eq!(t.p.inner_pos(id(&t, "a")), (0.0, 300.0));
}

#[test]
fn scroll_into_view_and_focus_reach_through_nested_containers() {
    // the deepest element: 350 into c, which sits 50 into b, 100 into a; the document is
    // pushed down 1000 px first so the viewport has to move too
    let page = NESTED
        .replace("<body style='margin:0'>", "<body style='margin:0'><div style='height:1000px'></div>")
        .replace("<div id=ci style='height:400px'></div>", "<div style='height:350px'></div><button id=deep style='display:block;height:20px'>x</button><div style='height:30px'></div>");
    let mut t = T::new(&format!("{page}<script>document.getElementById('deep').scrollIntoView();</script>"));
    assert_eq!(t.errors(), Vec::<&String>::new(), "console: {:?}", t.log);
    let (a, b, c) = (id(&t, "a"), id(&t, "b"), id(&t, "c"));
    // c: the element's top at its top (350; c can go 300) ; b: c's top (50) minus the 50 c
    // could not take... each level aligns what is left
    assert_eq!(t.p.inner_pos(c), (0.0, 300.0));
    t.p.eval("var r=document.getElementById('deep').getBoundingClientRect();console.log(r.top, scrollY);");
    t.step(10.0);
    let line = t.logs().last().unwrap().to_string();
    let top: f32 = line.split(' ').next().unwrap().parse().unwrap();
    assert!((0.0..1.0).contains(&top), "the element is at the top of the viewport: {line} b={:?} a={:?}", t.p.inner_pos(b), t.p.inner_pos(a));
    // focus() with preventScroll leaves everything where it is; plain focus() brings it back
    t.p.eval("scrollTo(0,0);document.getElementById('a').scrollTop=0;document.getElementById('b').scrollTop=0;document.getElementById('c').scrollTop=0;\
              document.getElementById('deep').focus({preventScroll:true});console.log(scrollY);");
    t.step(20.0);
    assert_eq!(t.logs().last().copied(), Some("0"));
    t.p.eval("document.getElementById('deep').blur();document.getElementById('deep').focus();var r=document.getElementById('deep').getBoundingClientRect();console.log(r.top >= 0 && r.bottom <= innerHeight);");
    t.step(30.0);
    assert_eq!(t.logs().last().copied(), Some("true"));
}

#[test]
fn a_fragment_link_reaches_inside_nested_containers() {
    let page = NESTED
        .replace("<body style='margin:0'>", "<body style='margin:0'><a href='#deep' style='display:block;height:20px'>go</a>")
        .replace("<div id=ci style='height:400px'></div>", "<div style='height:350px'></div><p id=deep style='margin:0;height:20px'>x</p><div style='height:30px'></div>");
    let mut t = T::new(&page);
    assert_eq!(t.p.click(5.0, 5.0, false), crate::page::PageAction::Redraw);
    t.step(10.0);
    assert_eq!(t.p.inner_pos(id(&t, "c")), (0.0, 300.0));
    t.p.eval("console.log(document.getElementById('deep').getBoundingClientRect().top);");
    t.step(20.0);
    assert_eq!(t.logs(), vec!["0"]);
}

#[test]
fn positions_survive_relayout_clamped_and_go_with_the_element() {
    let mut t = T::new(NESTED);
    let a = id(&t, "a");
    t.p.eval("document.getElementById('a').scrollTop=450;");
    t.step(10.0);
    assert_eq!(t.p.inner_pos(a), (0.0, 450.0));
    // the content shrinks: re-clamped (100 + 200 + 200 - 300 = 200)
    t.p.eval("document.getElementById('tail').style.height='200px';");
    t.step(20.0);
    assert_eq!(t.p.inner_pos(a), (0.0, 200.0));
    // no longer a scroll container: forgotten
    t.p.eval("document.getElementById('a').style.overflow='visible';");
    t.step(30.0);
    assert_eq!(t.p.inner_pos(a), (0.0, 0.0));
    assert!(t.p.layout().inner_scroll.is_empty());
    // removed from the document: forgotten too
    t.p.eval("var a=document.getElementById('a');a.style.overflow='auto';a.scrollTop=100;console.log(a.scrollTop);a.remove();document.body.appendChild(a);");
    t.step(40.0);
    assert_eq!(t.logs(), vec!["100"]);
    // (SCROLL-2) moved: taken out and put back, it has a new box, back at the top (CSSOM View
    // keeps the position with the box; page_scroll_ends.rs)
    assert_eq!(t.p.inner_pos(a), (0.0, 0.0), "moved: starts again at the top");
    t.p.eval("document.getElementById('a').remove();");
    t.step(50.0);
    assert_eq!(t.p.inner_pos(a), (0.0, 0.0));
    assert!(t.p.inner.pos.is_empty());
}

#[test]
fn an_inner_scroll_repaints_without_a_layout_and_the_hit_record_follows() {
    let mut t = T::new(NESTED);
    let (a, head, tail) = (id(&t, "a"), id(&t, "head"), id(&t, "tail"));
    assert_eq!(t.p.element_at(10.0, 10.0), head);
    let boxes = t.p.layout().boxes.as_ptr();
    t.p.wheel_at(10.0, 10.0, 0.0, 500.0);
    settle(&mut t, 0.0);
    assert_eq!(t.p.inner_pos(a), (0.0, 500.0));
    assert!(!t.p.dirty_layout && !t.p.dirty_style, "scrolling asks for no layout");
    assert_eq!(t.p.layout().boxes.as_ptr(), boxes, "the layout tree is the same one");
    // a's content moved up by 500: `tail` (300..800 in it) is under the top now
    assert_eq!(t.p.element_at(10.0, 10.0), tail);
    // and the painter drew it shifted inside the clip
    let shifted = t.p.display_list().items.iter().any(|it| matches!(it, crate::draw::Item::PushTransform { m } if m[5] == -500.0));
    assert!(shifted, "content is drawn under a translate of the scroll position");
    t.p.eval("var r = document.getElementById('tail').getBoundingClientRect(); console.log(r.top, r.height);");
    t.step(5000.0);
    assert_eq!(t.logs(), vec!["-200 500"]);
}
