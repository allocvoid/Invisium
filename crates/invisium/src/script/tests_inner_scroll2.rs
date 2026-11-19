//! Scroll containers inside the page, continued: keys, scrollbars, sticky boxes inside a
//! container, and pages that try to make scrolling expensive.

use super::tests::T;
use crate::dom::NodeId;
use crate::draw::{Item, Rgba};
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
fn keys_scroll_the_container_clicked_in_and_then_the_viewport() {
    let mut t = T::new(NESTED);
    let (b, c) = (id(&t, "b"), id(&t, "c"));
    // nothing clicked or focused: the viewport takes the key
    assert_eq!(t.p.key_scroll(ScrollKey::Down), Ok((0.0, 48.0)));
    assert_eq!(t.p.key_scroll(ScrollKey::End), Err(false));
    // a click inside c: c takes the keys
    t.p.click(10.0, 160.0, false);
    assert_eq!(t.p.key_scroll(ScrollKey::Down), Ok((0.0, 0.0)));
    let now = settle(&mut t, 0.0);
    assert_eq!(t.p.inner_pos(c), (0.0, 48.0));
    // End: c all the way; again: c cannot, so b goes all the way
    assert_eq!(t.p.key_scroll(ScrollKey::End), Ok((0.0, 0.0)));
    let now = settle(&mut t, now);
    assert_eq!(t.p.inner_pos(c), (0.0, 300.0));
    assert_eq!(t.p.key_scroll(ScrollKey::End), Ok((0.0, 0.0)));
    let now = settle(&mut t, now);
    assert_eq!(t.p.inner_pos(b), (0.0, 250.0));
    // Page Up: b was scrolled last; 90 % of b's height
    assert_eq!(t.p.key_scroll(ScrollKey::PageUp), Ok((0.0, 0.0)));
    settle(&mut t, now);
    assert_eq!(t.p.inner_pos(b), (0.0, 70.0));
    assert_eq!(t.p.inner_pos(c), (0.0, 300.0));
}

#[test]
fn a_focused_element_takes_keys_to_its_container() {
    let page = NESTED.replace("<div id=ci style='height:400px'></div>", "<button id=f>x</button><div style='height:400px'></div>");
    let mut t = T::new(&format!("{page}<script>document.getElementById('f').focus();</script>"));
    assert_eq!(t.p.key_scroll(ScrollKey::Down), Ok((0.0, 0.0)));
    settle(&mut t, 0.0);
    assert_eq!(t.p.inner_pos(id(&t, "c")), (0.0, 48.0));
}

fn bar_items(t: &T) -> usize {
    let bar = Rgba { r: 128, g: 136, b: 150, a: 150 };
    t.p.display_list().items.iter().filter(|it| matches!(it, Item::Rect { color, .. } if *color == bar)).count()
}

#[test]
fn scrollbars_show_while_scrolling_or_hovered_and_not_with_scrollbar_width_none() {
    let mut t = T::new(NESTED);
    assert_eq!(bar_items(&t), 0, "no bars at rest");
    t.p.wheel_at(10.0, 10.0, 0.0, 100.0);
    let now = settle(&mut t, 0.0);
    // the bars of a are up while it moves...
    t.p.wheel_at(10.0, 10.0, 0.0, 10.0);
    t.p.frame(now + 16.0);
    t.step(now + 16.0);
    assert_eq!(bar_items(&t), 1, "a's vertical bar");
    // ...and gone a second after it stopped
    let now = settle(&mut t, now + 16.0);
    t.p.frame(now + 1200.0);
    t.step(now + 1200.0);
    assert_eq!(bar_items(&t), 0);
    // hovering shows them
    t.p.mouse_move(10.0, 10.0);
    t.step(now + 1300.0);
    assert_eq!(bar_items(&t), 1);
    t.p.mouse_leave();
    let mut t = T::new(&NESTED.replace("id=a style='", "id=a style='scrollbar-width:none;"));
    t.p.mouse_move(10.0, 10.0);
    t.p.wheel_at(10.0, 10.0, 0.0, 100.0);
    t.p.frame(16.0);
    t.step(16.0);
    assert!(t.p.inner_pos(id(&t, "a")).1 > 0.0);
    assert_eq!(bar_items(&t), 0);
}

#[test]
fn a_sticky_box_sticks_to_the_top_of_its_scroll_container() {
    let mut t = T::new(
        "<body style='margin:0'><div style='height:50px'></div>\
         <div id=s style='overflow:auto;height:200px'><div style='height:30px'></div>\
         <div id=st style='position:sticky;top:0;height:20px'>head</div><div style='height:1000px'></div></div>\
         <div style='height:3000px'></div>\
         <script>var s=document.getElementById('s'),st=document.getElementById('st');s.scrollTop=400;\
         console.log(st.getBoundingClientRect().top);</script>",
    );
    assert_eq!(t.errors(), Vec::<&String>::new(), "console: {:?}", t.log);
    // at the container's top (50 in the viewport), not scrolled away
    assert_eq!(t.logs(), vec!["50"]);
    // the viewport scrolling too: it stays at the container's top, wherever that is
    t.p.eval("scrollTo(0,30);console.log(st.getBoundingClientRect().top);s.scrollTop=10;console.log(st.getBoundingClientRect().top);s.scrollTop=400;");
    t.step(10.0);
    // (scrolled back to 10: not stuck yet, at 80 - 10 - 30)
    assert_eq!(t.logs(), vec!["50", "20", "40"]);
    // and the hit record agrees: the point at the container's top is the sticky box
    assert_eq!(t.p.element_at(10.0, 25.0), id(&t, "st"));
}

#[test]
fn a_hundred_thousand_containers_cost_nothing_until_scrolled_and_a_flood_queues_one_event() {
    let mut t = T::new(
        "<body style='margin:0'><div id=box></div><script>\
         document.getElementById('box').innerHTML='<div style=\"overflow:auto;height:10px\"><div style=\"height:20px\"></div></div>'.repeat(100000);\
         var first=document.getElementById('box').firstChild,n=0;first.addEventListener('scroll',function(){n++;});</script>",
    );
    assert_eq!(t.errors(), Vec::<&String>::new(), "console: {:?}", t.log);
    assert!(t.p.inner.pos.is_empty() && t.p.layout().inner_scroll.is_empty());
    // (each wheel turn hit-tests a 200,000-box page: a thousand of them)
    for _ in 0..500 {
        t.p.wheel_at(5.0, 5.0, 0.0, 1.0);
        t.p.wheel_at(5.0, 5.0, 0.0, -1.0);
    }
    t.p.eval("for(var i=0;i<10000;i++)first.scrollTop=i%10;");
    t.step(1.0);
    let now = settle(&mut t, 1.0);
    t.p.eval("console.log(n);");
    t.step(now + 16.0);
    let n: u32 = t.logs().last().unwrap().parse().unwrap();
    assert!(n >= 1 && n <= 40, "one event per frame at most: {n}");
    assert!(t.p.inner.pos.len() <= 1, "only the scrolled container holds a position");
    assert!(t.p.layout().inner_scroll.len() <= 1);
}

#[test]
fn positions_stay_finite_whatever_script_asks() {
    let t = T::new(&format!(
        "{NESTED}<script>var a=document.getElementById('a');\
         a.scrollTop=Infinity;console.log(a.scrollTop);a.scrollTop=-Infinity;console.log(a.scrollTop);\
         a.scrollTo(1e308,1e308);console.log(a.scrollTop,a.scrollLeft);a.scrollBy({{top:-1e308}});console.log(a.scrollTop);</script>"
    ));
    assert_eq!(t.errors(), Vec::<&String>::new(), "console: {:?}", t.log);
    assert_eq!(t.logs(), vec!["0", "0", "500 0", "0"]);
}
