//! Scrolling sideways, and the loose ends of the first round (page_scroll_ends.rs): wheel
//! attributes, keys going back to the window, a frame's leftover, smooth document scrolling,
//! removed containers.

use super::tests::T;
use crate::dom::NodeId;
use crate::page::{Page, PageConfig, PointerButton as B, ScrollKey};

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

fn said(t: &mut T, expr: &str) -> String {
    t.p.eval(&format!("console.log(String({expr}));"));
    t.step(0.0);
    t.logs().last().map(|l| l.to_string()).unwrap_or_default()
}

/// Two boxes that scroll sideways, one inside the other: the inner one can go 400, the outer
/// one 600.
const SIDEWAYS: &str = "<body style='margin:0'>\
    <div id=o style='overflow:auto;width:300px;height:300px'>\
      <div id=i style='overflow:auto;width:200px;height:100px'><div style='width:600px;height:50px'></div></div>\
      <div style='width:900px;height:50px'></div>\
    </div><div style='height:2000px'></div>";

#[test]
fn the_sideways_wheel_goes_inner_box_first_and_passes_the_rest_out() {
    let mut t = T::new(SIDEWAYS);
    let (o, i) = (id(&t, "o"), id(&t, "i"));
    assert_eq!(t.p.wheel_at(10.0, 10.0, 1500.0, 0.0), (500.0, 0.0));
    settle(&mut t, 0.0);
    assert_eq!((t.p.inner_pos(i), t.p.inner_pos(o)), ((400.0, 0.0), (600.0, 0.0)));
    // back the other way: the inner box has moved out from under the pointer with the outer
    // one's content, so the outer one takes it
    assert_eq!(t.p.wheel_at(10.0, 10.0, -100.0, 0.0), (0.0, 0.0));
    settle(&mut t, 4000.0);
    assert_eq!((t.p.inner_pos(i), t.p.inner_pos(o)), ((400.0, 0.0), (500.0, 0.0)));
    // both axes at once: the vertical part finds nothing inside that goes that way
    assert_eq!(t.p.wheel_at(10.0, 10.0, 0.0, 70.0), (0.0, 70.0));
}

#[test]
fn left_and_right_keys_scroll_the_box_clicked_in_then_the_ones_around_it() {
    let mut t = T::new(SIDEWAYS);
    let (o, i) = (id(&t, "o"), id(&t, "i"));
    t.p.click(10.0, 10.0, false);
    assert!(t.p.keys_go_inside());
    assert_eq!(t.p.key_scroll(ScrollKey::Right), Ok((0.0, 0.0)));
    settle(&mut t, 0.0);
    assert_eq!(t.p.inner_pos(i), (48.0, 0.0));
    for k in 0..20 {
        t.p.key_scroll(ScrollKey::Right).unwrap();
        settle(&mut t, 1000.0 * (k + 1) as f64);
    }
    // 21 steps of 48: 400 for the inner box, the rest to the outer one, up to its 600
    assert_eq!((t.p.inner_pos(i), t.p.inner_pos(o)), ((400.0, 0.0), (600.0, 0.0)));
    assert_eq!(t.p.key_scroll(ScrollKey::Right), Ok((48.0, 0.0)), "the rest is the document's");
    assert_eq!(t.p.key_scroll(ScrollKey::Left), Ok((0.0, 0.0)));
}

#[test]
fn a_wheel_attribute_counts_as_a_listener_that_may_cancel() {
    // in the markup, on the body, and set later (attribute handlers run once the page's
    // script engine has started, as for every event here: hence the script elements)
    for html in [
        "<body style='margin:0'><div onwheel='event.preventDefault()' style='height:5000px;background:#eee'></div><script>var z;</script>",
        "<body style='margin:0' onwheel='event.preventDefault()'><div style='height:5000px'></div><script>var z;</script>",
    ] {
        let mut t = T::new(html);
        assert!(t.p.wheel_needs_page(), "{html}");
        assert_eq!(t.p.wheel_at(10.0, 10.0, 0.0, 100.0), (0.0, 0.0), "cancelled: {html}");
        t.step(1.0);
    }
    let mut t = T::new("<body style='margin:0'><div id=d style='height:5000px;background:#eee'></div><script>var z;</script>");
    assert!(!t.p.wheel_needs_page());
    t.p.eval("document.getElementById('d').setAttribute('onwheel', 'event.preventDefault()');");
    t.step(1.0);
    assert!(t.p.wheel_needs_page(), "set through setAttribute");
    assert_eq!(t.p.wheel_at(10.0, 10.0, 0.0, 100.0), (0.0, 0.0));
    // a page that never writes one still lets the window scroll by itself
    let t = T::new("<body style='margin:0' data-onwheel=x><div style='height:5000px'></div>");
    assert!(!t.p.wheel_needs_page());
}

#[test]
fn keys_go_back_to_the_window_when_no_container_would_take_them() {
    let html = "<body style='margin:0'>\
        <div id=s style='overflow:auto;width:300px;height:100px'><div style='height:400px'></div></div>\
        <div id=n style='overflow:auto;width:300px;height:100px'><div style='height:50px'></div></div>\
        <input id=f><div style='height:3000px'></div>";
    let mut t = T::new(html);
    // a box that has nowhere to go
    t.p.click(10.0, 150.0, false);
    assert!(!t.p.keys_go_inside());
    // one that can
    t.p.click(10.0, 10.0, false);
    assert!(t.p.keys_go_inside());
    // outside every box
    t.p.click(10.0, 500.0, false);
    assert!(!t.p.keys_go_inside());
    // in it again, then it leaves the document
    t.p.click(10.0, 10.0, false);
    assert!(t.p.keys_go_inside());
    t.p.eval("document.getElementById('s').remove();");
    assert!(!t.p.keys_go_inside(), "gone, even before the next layout");
    t.step(1.0);
    assert!(!t.p.keys_go_inside());
    // in the other box... then the focus moves to a field outside
    let mut t = T::new(html);
    t.p.click(10.0, 10.0, false);
    assert!(t.p.keys_go_inside());
    t.p.press(10.0, 205.0, B::Primary);
    t.p.release(10.0, 205.0, B::Primary, false);
    assert!(t.p.has_text_focus());
    t.p.blur();
    assert!(!t.p.keys_go_inside(), "the focus moved: the box clicked in before does not come back");
}

#[test]
fn a_frames_leftover_passes_to_the_page_around_it() {
    let cfg = PageConfig { scripting: true, ..PageConfig::default() };
    let html = "<body style='margin:0'><iframe id=f src='/inner.html' style='border:0;width:300px;height:100px;display:block'></iframe><div style='height:3000px'></div>";
    let mut p = Page::new("https://example.test/", html, super::tests::join(), (800.0, 600.0), cfg);
    let fonts = std::rc::Rc::new(std::cell::RefCell::new(crate::text::FontSystem::new()));
    p.set_fonts(fonts.clone());
    p.update(&mut fonts.borrow_mut());
    let reqs = p.take_frame_requests();
    p.frame_loaded(reqs[0].node, "https://example.test/inner.html", "<body style='margin:0'><div style='height:300px'></div>", false);
    for t in 0..4 {
        p.pump(t as f64);
        p.update(&mut fonts.borrow_mut());
    }
    // the frame's document takes 200, the page around it gets the other 300
    assert_eq!(p.wheel_at(10.0, 10.0, 0.0, 500.0), (0.0, 300.0));
    // at its end now: all of it passes on
    assert_eq!(p.wheel_at(10.0, 10.0, 0.0, 40.0), (0.0, 40.0));
    assert!(p.scroll_frame_at(10.0, 10.0, 0.0, -10.0));
    // sideways: the frame's document cannot go that way, so all of it passes out
    assert_eq!(p.wheel_at(10.0, 10.0, 40.0, 0.0), (40.0, 0.0));
}

#[test]
fn a_frames_leftover_reaches_the_scroll_box_around_the_frame_on_both_axes() {
    let cfg = PageConfig { scripting: true, ..PageConfig::default() };
    let html = "<body style='margin:0'><div id=o style='overflow:auto;width:300px;height:150px'>\
        <iframe id=f src='/inner.html' style='border:0;width:600px;height:100px;display:block'></iframe>\
        <div style='height:300px'></div></div><div style='height:3000px'></div>";
    let mut p = Page::new("https://example.test/", html, super::tests::join(), (800.0, 600.0), cfg);
    let fonts = std::rc::Rc::new(std::cell::RefCell::new(crate::text::FontSystem::new()));
    p.set_fonts(fonts.clone());
    p.update(&mut fonts.borrow_mut());
    let reqs = p.take_frame_requests();
    p.frame_loaded(reqs[0].node, "https://example.test/inner.html", "<body style='margin:0'><div style='width:700px;height:150px'></div>", false);
    for t in 0..4 {
        p.pump(t as f64);
        p.update(&mut fonts.borrow_mut());
    }
    let o = p.document().element_by_id("o");
    // the frame's document takes 100 sideways and 50 down; the box around it takes the rest
    // up to its 300 sideways and 250 down; the page gets what is left after that
    assert_eq!(p.wheel_at(10.0, 10.0, 500.0, 400.0), (100.0, 100.0));
    let mut now = 0.0;
    for _ in 0..100 {
        now += 16.0;
        p.frame(now);
    }
    assert_eq!(p.inner_pos(o), (300.0, 250.0));
}

#[test]
fn smooth_document_scrolling_glides() {
    let mut t = T::new("<body style='margin:0'><div id=d style='height:5000px'></div><div id=e style='height:10px'></div>\
        <script>var n=0;addEventListener('scroll',function(){n++;});</script>");
    t.p.eval("scrollTo({top:1000,behavior:'smooth'});");
    t.step(1.0);
    assert_eq!(t.p.scroll(), (0.0, 0.0), "not at once");
    assert!(t.p.wants_frame());
    t.p.frame(17.0);
    let y = t.p.scroll().1;
    assert!(y > 0.0 && y < 1000.0, "{y}");
    let now = settle(&mut t, 17.0);
    assert_eq!(t.p.scroll(), (0.0, 1000.0));
    assert!(said(&mut t, "n").parse::<u32>().unwrap() > 2, "scroll events along the way");
    // scrollBy and scrollIntoView glide too
    t.p.eval("scrollBy({top:-500,behavior:'smooth'});");
    let now = settle(&mut t, now);
    assert_eq!(t.p.scroll(), (0.0, 500.0));
    t.p.eval("document.getElementById('e').scrollIntoView({behavior:'smooth'});");
    t.p.frame(now + 16.0);
    assert!(t.p.scroll().1 > 500.0 && t.p.scroll().1 < 4400.0);
    // the user's scrolling ends the glide where it is
    assert!(t.p.scroll_to(0.0, 100.0));
    let now = settle(&mut t, now + 16.0);
    assert_eq!(t.p.scroll(), (0.0, 100.0));
    // without `smooth`: at once, as before; with the root's `scroll-behavior: smooth`, gliding
    t.p.eval("scrollTo(0, 2000);");
    assert_eq!(t.p.scroll(), (0.0, 2000.0));
    let mut t = T::new("<html style='scroll-behavior:smooth'><body style='margin:0'><div style='height:5000px'></div>");
    t.p.eval("scrollTo(0, 2000);");
    assert_eq!(t.p.scroll(), (0.0, 0.0));
    t.p.eval("scrollTo({top:300,behavior:'instant'});");
    assert_eq!(t.p.scroll(), (0.0, 300.0));
    let _ = now;
}

#[test]
fn a_tab_hibernated_in_the_middle_of_a_smooth_scroll_keeps_its_place() {
    let mut t = T::new("<body style='margin:0'><div style='height:5000px'></div>");
    t.p.eval("scrollTo({top:1000,behavior:'smooth'});");
    t.p.frame(17.0);
    t.p.frame(34.0);
    let y = t.p.scroll().1;
    assert!(y > 0.0 && y < 1000.0, "{y}");
    // the tab goes to the background and gives its layout back, then frames come (or not)
    t.p.hibernate();
    for k in 0..10 {
        t.p.frame(50.0 + 16.0 * k as f64);
    }
    assert_eq!(t.p.scroll().1, y, "no layout: the glide waits instead of going to the top");
    // it wakes (layout again): the glide goes on to where it was heading
    let now = settle(&mut t, 400.0);
    assert_eq!(t.p.scroll(), (0.0, 1000.0));
    let _ = now;
}

/// Handler attributes on a document that may not run script: the wheel and scrolling over
/// it start no script engine.
const HANDLERS: &str = "<body style='margin:0' onscroll='document.title=1' onwheel='event.preventDefault()'>\
    <div id=s onscroll='this.title=1' onwheel='event.preventDefault()' style='overflow:auto;width:300px;height:100px'><div style='height:400px'></div></div>\
    <div style='height:3000px'></div>";

#[test]
fn handler_attributes_start_no_script_engine_when_scripting_is_off() {
    let cfg = PageConfig { scripting: false, ..PageConfig::default() };
    let mut p = Page::new("https://example.test/", HANDLERS, super::tests::join(), (800.0, 600.0), cfg);
    let fonts = std::rc::Rc::new(std::cell::RefCell::new(crate::text::FontSystem::new()));
    p.set_fonts(fonts.clone());
    p.update(&mut fonts.borrow_mut());
    assert!(!p.has_script());
    // the wheel over the box and over the document, scrolling by script position and keys
    assert_eq!(p.wheel_at(10.0, 10.0, 0.0, 50.0), (0.0, 0.0), "the box scrolls (nothing cancels)");
    assert!(p.wheel_event(10.0, 300.0, 100.0, true), "nothing cancels");
    assert!(p.scroll_to(0.0, 200.0));
    let _ = p.key_scroll(ScrollKey::Down);
    let mut now = 0.0;
    for _ in 0..40 {
        now += 16.0;
        p.frame(now);
        p.update(&mut fonts.borrow_mut());
    }
    assert!(!p.has_script(), "no script engine started");
    let s = p.document().element_by_id("s");
    assert_eq!(p.document().attr(s, crate::atom::Atom::new("title")), None);
}

#[test]
fn handler_attributes_start_no_script_engine_in_a_frame_sandboxed_without_scripts() {
    let cfg = PageConfig { scripting: true, ..PageConfig::default() };
    let html = "<body style='margin:0'><iframe sandbox='allow-same-origin' src='/inner.html' style='border:0;width:400px;height:300px;display:block'></iframe><div style='height:3000px'></div>";
    let mut p = Page::new("https://example.test/", html, super::tests::join(), (800.0, 600.0), cfg);
    let fonts = std::rc::Rc::new(std::cell::RefCell::new(crate::text::FontSystem::new()));
    p.set_fonts(fonts.clone());
    p.update(&mut fonts.borrow_mut());
    let reqs = p.take_frame_requests();
    p.frame_loaded(reqs[0].node, "https://example.test/inner.html", HANDLERS, false);
    for t in 0..4 {
        p.pump(t as f64);
        p.update(&mut fonts.borrow_mut());
    }
    // over the box in the frame, then over the frame's document (the box is at its end)
    let _ = p.wheel_at(10.0, 10.0, 0.0, 50.0);
    let _ = p.wheel_at(10.0, 200.0, 0.0, 100.0);
    assert!(p.scroll_frame_at(10.0, 200.0, 0.0, 60.0));
    let mut now = 0.0;
    for _ in 0..40 {
        now += 16.0;
        p.frame(now);
        p.pump(now);
        p.update(&mut fonts.borrow_mut());
    }
    let frame = &p.frames.values().next().expect("the frame").page;
    assert!(frame.scroll().1 > 0.0, "the frame's document scrolled");
    assert!(!frame.has_script(), "the sandboxed frame started no script engine");
    let s = frame.document().element_by_id("s");
    assert!(frame.inner_pos(s).1 > 0.0, "its box scrolled");
    assert_eq!(frame.document().attr(s, crate::atom::Atom::new("title")), None);
}

#[test]
fn a_container_taken_out_and_put_back_starts_again_at_the_top() {
    let html = "<body style='margin:0'><div id=w>\
        <div id=s style='overflow:auto;height:100px'><div style='height:400px'></div></div>\
        <div id=k style='overflow:auto;height:100px'><div style='height:400px'></div></div></div>";
    let mut t = T::new(html);
    let (s, k) = (id(&t, "s"), id(&t, "k"));
    t.p.eval("document.getElementById('s').scrollTop=150;document.getElementById('k').scrollTop=120;");
    t.step(1.0);
    assert_eq!((t.p.inner_pos(s).1, t.p.inner_pos(k).1), (150.0, 120.0));
    // out and back in within one task (also: moved by appendChild; also: its parent moved)
    assert_eq!(said(&mut t, "(function(){var s=document.getElementById('s'),w=s.parentNode;s.remove();w.insertBefore(s,w.firstChild);return s.scrollTop;})()"), "0");
    t.step(2.0);
    assert_eq!((t.p.inner_pos(s).1, t.p.inner_pos(k).1), (0.0, 120.0), "the one left alone keeps its place");
    t.p.eval("var w=document.getElementById('w');document.body.appendChild(w);");
    t.step(3.0);
    assert_eq!(t.p.inner_pos(k), (0.0, 0.0));
}

#[test]
fn an_onscroll_attribute_hears_the_engines_scroll_events() {
    let mut t = T::new("<body style='margin:0'>\
        <div id=s onscroll='window.a=(window.a||0)+1' style='overflow:auto;width:300px;height:100px'><div style='height:400px'></div></div>\
        <div id=k style='overflow:auto;width:300px;height:100px'><div style='height:400px'></div></div>\
        <div style='height:3000px'></div><script>var z;</script>");
    t.p.eval("document.getElementById('k').setAttribute('onscroll','window.b=(window.b||0)+1');");
    t.step(1.0);
    // the wheel over each box (engine scrolling, not script)
    assert_eq!(t.p.wheel_at(10.0, 10.0, 0.0, 50.0), (0.0, 0.0));
    assert_eq!(t.p.wheel_at(10.0, 150.0, 0.0, 50.0), (0.0, 0.0));
    settle(&mut t, 1.0);
    assert_eq!(said(&mut t, "(window.a>0)+','+(window.b>0)"), "true,true");
}

#[test]
fn handler_attributes_work_on_a_page_without_scripts_of_its_own() {
    // no script element: the attributes alone start the script engine
    let mut t = T::new("<body style='margin:0' onscroll='document.title=\"doc\"'>\
        <div id=s onscroll='this.title=\"box\"' style='overflow:auto;width:300px;height:100px'><div style='height:400px'></div></div>\
        <div id=c onwheel='event.preventDefault()' style='height:3000px'></div>");
    let (s, c) = (id(&t, "s"), id(&t, "c"));
    let _ = c;
    assert!(t.p.wheel_needs_page());
    // cancelled over the box that says so
    assert_eq!(t.p.wheel_at(10.0, 300.0, 0.0, 100.0), (0.0, 0.0));
    // the container's handler hears its scrolling
    assert_eq!(t.p.wheel_at(10.0, 10.0, 0.0, 50.0), (0.0, 0.0));
    settle(&mut t, 1.0);
    assert_eq!(t.p.document().attr(s, crate::atom::Atom::new("title")), Some("box"));
    // and `<body onscroll>` is the window's: it hears the document scroll
    assert!(t.p.scroll_to(0.0, 200.0));
    assert_eq!(said(&mut t, "document.title"), "doc");
}
