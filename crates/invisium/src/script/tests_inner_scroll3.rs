//! Scroll containers inside the page, fix round: hibernation, linear cost of many scrolled
//! containers, rounding crumbs, fixed and absolute children, wheel events.

use super::tests::T;
use crate::dom::NodeId;
use crate::page::ScrollKey;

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
fn hibernation_keeps_positions_and_glides_and_nothing_panics() {
    let mut t = T::new(NESTED);
    let a = id(&t, "a");
    t.p.eval("document.getElementById('a').scrollTop=120;");
    t.step(1.0);
    // a glide under way, then the layout is thrown away (a background tab)
    t.p.eval("document.getElementById('a').scrollTo({top:320,behavior:'smooth'});");
    t.p.frame(17.0);
    t.p.hibernate();
    // the host runs the frame before `update`, and a key may come meanwhile
    t.p.frame(33.0);
    t.p.frame(49.0);
    assert_eq!(t.p.key_scroll(ScrollKey::Down), Ok((0.0, 48.0)), "no layout: the viewport takes it");
    assert_eq!(t.p.key_scroll(ScrollKey::End), Err(false));
    assert_eq!(t.p.wheel_at(10.0, 10.0, 0.0, 5.0), (0.0, 5.0));
    let kept = t.p.inner_pos(a).1;
    assert!(kept > 120.0 && kept < 320.0, "{kept}");
    // the tab comes back: the position is drawn again and the glide ends where it was going
    t.step(60.0);
    assert!(t.p.layout().inner_scroll.contains_key(&t.p.layout().box_for_node(a)));
    settle(&mut t, 60.0);
    assert_eq!(t.p.inner_pos(a), (0.0, 320.0));
}

/// Time `count` containers all scrolled by one script, and the frame after.
fn scroll_many(count: usize) -> std::time::Duration {
    let mut t = T::new(&format!(
        "<body style='margin:0'><div id=box></div><script>\
         document.getElementById('box').innerHTML='<div style=\"overflow:auto;height:10px\"><div style=\"height:20px\"></div></div>'.repeat({count});</script>"
    ));
    let start = std::time::Instant::now();
    t.p.eval("var all=document.getElementById('box').children;for(var i=0;i<all.length;i++)all[i].scrollTop=5;");
    t.p.frame(16.0);
    let took = start.elapsed();
    assert_eq!(t.p.inner.pos.len(), count, "every one of them scrolled");
    took
}

#[test]
fn many_containers_scrolled_at_once_cost_linear_time() {
    let small = scroll_many(25_000);
    let big = scroll_many(100_000);
    // four times the work: well under the sixteen times a quadratic step would take
    assert!(big < small * 8, "25,000: {small:?}, 100,000: {big:?}");
}

#[test]
fn a_rounding_crumb_does_not_move_the_container_outside() {
    let mut t = T::new(NESTED);
    let (b, c) = (id(&t, "b"), id(&t, "c"));
    t.p.eval("document.getElementById('c').scrollTop=33.3;");
    t.step(1.0);
    settle(&mut t, 1.0);
    // c can take all of it (33.3 + 100.1 < 300); b must not get a goal or the keys
    assert_eq!(t.p.wheel_at(10.0, 160.0, 0.0, 100.1), (0.0, 0.0));
    assert_eq!(t.p.inner.last, c);
    settle(&mut t, 100.0);
    assert_eq!(t.p.inner_pos(b), (0.0, 0.0));
    assert_eq!(t.p.inner.last, c);
}

#[test]
fn fixed_and_outside_absolute_children_stay_where_they_were_hit() {
    let mut t = T::new(
        "<body style='margin:0'><div style='position:relative'>\
         <div id=s style='overflow:auto;width:300px;height:200px'>\
           <div style='height:1000px'></div>\
           <div id=fx style='position:fixed;left:400px;top:10px;width:50px;height:50px'></div>\
           <div id=ab style='position:absolute;left:500px;top:10px;width:50px;height:50px'></div>\
         </div></div><div style='height:3000px'></div>",
    );
    let (fx, ab) = (id(&t, "fx"), id(&t, "ab"));
    assert_eq!(t.p.element_at(420.0, 30.0), fx);
    assert_eq!(t.p.element_at(520.0, 30.0), ab);
    t.p.eval("document.getElementById('s').scrollTop=300;");
    t.step(1.0);
    assert_eq!(t.p.inner_pos(id(&t, "s")), (0.0, 300.0));
    // neither scrolls with the container: still hit at the same place
    assert_eq!(t.p.element_at(420.0, 30.0), fx);
    assert_eq!(t.p.element_at(520.0, 30.0), ab);
    t.p.eval("console.log(document.getElementById('fx').getBoundingClientRect().top, document.getElementById('ab').getBoundingClientRect().top);");
    t.step(2.0);
    assert_eq!(t.logs(), vec!["10 10"]);
}

#[test]
fn several_containers_scrolled_at_once_each_keep_their_own_position_and_hits() {
    let mut t = T::new(
        "<body style='margin:0'>\
         <div id=l style='overflow:auto;width:200px;height:200px;float:left'><div style='height:300px'></div><div id=lt style='height:500px'></div></div>\
         <div id=r style='overflow:auto;width:200px;height:200px;float:left'><div style='height:100px'></div><div id=rt style='height:500px'></div></div>",
    );
    t.p.eval("document.getElementById('l').scrollTop=300;document.getElementById('r').scrollTop=100;");
    t.step(1.0);
    assert_eq!(t.p.inner_pos(id(&t, "l")), (0.0, 300.0));
    assert_eq!(t.p.inner_pos(id(&t, "r")), (0.0, 100.0));
    assert_eq!(t.p.element_at(10.0, 5.0), id(&t, "lt"));
    assert_eq!(t.p.element_at(210.0, 5.0), id(&t, "rt"));
}

#[test]
fn a_cancelled_wheel_event_scrolls_nothing() {
    let mut t = T::new(&format!("{NESTED}<script>var n=0;document.getElementById('c').addEventListener('wheel',function(e){{n++;if(e.deltaY>0)e.preventDefault();}});</script>"));
    assert_eq!(t.p.wheel_at(10.0, 160.0, 0.0, 100.0), (0.0, 0.0));
    settle(&mut t, 0.0);
    assert_eq!(t.p.inner_pos(id(&t, "c")), (0.0, 0.0));
    assert!(t.p.wheel_needs_page());
    t.p.eval("console.log(n);");
    t.step(5000.0);
    assert_eq!(t.logs(), vec!["1"]);
}
