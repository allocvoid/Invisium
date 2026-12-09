//! The wheel and the scrolling keys reach a page's scroll containers on its own thread, and
//! what they cannot take comes back for the window to glide the document.

use crate::msg::{FromPage, LoadDoc, PageState, ToPage};
use crate::pagethread::PageThread;
use crate::scroll_plan::{key_plan, wheel_free, KeyPlan};
use crate::settings::Settings;
use invisium::page::ScrollKey;
use invisium_net::NetService;
use std::sync::Arc;
use std::time::{Duration, Instant};

const NESTED: &str = "<body style='margin:0'>\
    <div id=a style='overflow:auto;width:300px;height:300px'>\
      <div style='height:100px'></div>\
      <div id=b style='overflow:auto;height:200px'>\
        <div style='height:50px'></div>\
        <div id=c style='overflow:auto;height:100px'><div style='height:400px'></div></div>\
        <div style='height:300px'></div>\
      </div>\
      <div style='height:500px'></div>\
    </div>\
    <div style='height:2000px'></div>";

/// Poll until `want` picks something out (or five seconds pass: a failure).
fn wait_for<T>(t: &mut PageThread, mut want: impl FnMut(&FromPage) -> Option<T>) -> T {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        for m in t.poll() {
            if let Some(v) = want(&m) {
                return v;
            }
        }
        assert!(Instant::now() < until, "waited in vain");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn left(m: &FromPage) -> Option<f32> {
    match m {
        FromPage::WheelLeft { dy } => Some(*dy),
        _ => None,
    }
}

/// A page thread showing `html`, laid out once; returns the host's latest state too.
fn shown(html: &str) -> (PageThread, PageState) {
    let net = Arc::new(NetService::new(Settings::default().net_config()));
    let mut t = PageThread::spawn(9, net, Instant::now(), Arc::new(|| {}), None).expect("a page thread");
    t.send(ToPage::Viewport { w: 800.0, h: 600.0, raster_scale: 1.0 });
    t.send(ToPage::Load(Box::new(LoadDoc {
        nav: 1,
        url: "https://example.test/1".into(),
        html: html.into(),
        internal: false,
        served_local: false,
        scripting: true,
        dark: false,
        load_images: false,
        show_now: true,
        referrer_policy: None,
    })));
    // (the host says its state only when it changes: keep the latest one seen, reading
    // every batch to its end)
    let mut state = PageState::default();
    let pump =|t: &mut PageThread, state: &mut PageState, until: &dyn Fn(&FromPage) -> bool| {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            let mut done = false;
            for m in t.poll() {
                done |= until(&m);
                if let FromPage::State(s) = m {
                    *state = s;
                }
            }
            if done {
                return;
            }
            assert!(Instant::now() < end, "waited in vain");
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    pump(&mut t, &mut state, &|m| matches!(m, FromPage::Shown { .. }));
    t.send(ToPage::Tick { now_ms: 0.0, frame: true, active: true, force: true });
    pump(&mut t, &mut state, &|m| matches!(m, FromPage::FrameDone));
    // the state after the frame (laid out) comes with the next message handled
    t.send(ToPage::Tick { now_ms: 1.0, frame: true, active: true, force: true });
    pump(&mut t, &mut state, &|m| matches!(m, FromPage::FrameDone));
    (t, state)
}

/// A long document whose script spins for 5 s, half a second after it starts.
const BUSY: &str = "<body style='margin:0'><div style='height:5000px'></div>\
    <script>setTimeout(function(){var t=Date.now();while(Date.now()-t<5000){}},500);</script>";

#[test]
fn keys_and_the_wheel_scroll_a_busy_page_at_once() {
    let (mut t, state) = shown(BUSY);
    assert!(state.content.1 >= 5000.0, "{state:?}");
    // nothing inside takes keys or the wheel: the window may move the document itself
    assert!(!state.key_inner && state.wheel_free, "{state:?}");
    t.send(ToPage::Tick { now_ms: 1000.0, frame: false, active: true, force: true });
    let start = Instant::now();
    while !t.not_responding(Duration::from_millis(30)) {
        assert!(start.elapsed() < Duration::from_secs(3), "the page never got busy");
        std::thread::sleep(Duration::from_millis(1));
    }
    // during the spin the window's own plan moves the document: nothing waits for the page
    assert_eq!(key_plan(&state, ScrollKey::PageDown, 600.0), KeyPlan::Glide(540.0));
    assert_eq!(key_plan(&state, ScrollKey::End, 600.0), KeyPlan::Jump(4400.0));
    assert!(wheel_free(&state));
    assert!(start.elapsed() < Duration::from_secs(2), "decided while the page spins");
    assert!(t.not_responding(Duration::from_millis(30)), "the page was still busy");
    t.stop();
    assert!(t.shutdown(Duration::from_secs(2)));
}

#[test]
fn a_wheel_listener_that_is_not_passive_still_gets_to_cancel() {
    let (mut t, state) = shown(
        "<body style='margin:0'><div style='height:5000px'></div>\
         <script>document.addEventListener('wheel',function(e){e.preventDefault();});</script>",
    );
    assert!(!state.wheel_free, "the wheel must reach the page first: {state:?}");
    t.send(ToPage::Wheel { x: 10.0, y: 10.0, dy: 100.0 });
    t.send(ToPage::Tick { now_ms: 2.0, frame: true, active: true, force: true });
    wait_for(&mut t, |m| match m {
        FromPage::WheelLeft { .. } => panic!("the listener cancelled the scroll"),
        FromPage::FrameDone => Some(()),
        _ => None,
    });
    assert!(t.shutdown(Duration::from_secs(1)));
    // a passive one does not hold the window back, and hears the wheel afterwards
    let (mut t, state) = shown(
        "<body style='margin:0'><div style='height:5000px'></div>\
         <script>addEventListener('wheel',function(e){console.log('wheel', e.cancelable, e.deltaY);},{passive:true});</script>",
    );
    assert!(state.wheel_free, "{state:?}");
    t.send(ToPage::WheelSeen { x: 10.0, y: 10.0, dy: 100.0 });
    let lines = wait_for(&mut t, |m| match m {
        FromPage::Console(l) => Some(l.clone()),
        _ => None,
    });
    assert!(lines.iter().any(|l| l.contains("wheel false 100")), "{lines:?}");
    assert!(t.shutdown(Duration::from_secs(1)));
}

#[test]
fn a_container_that_can_scroll_or_a_click_in_one_routes_input_through_the_page() {
    let (mut t, state) = shown(NESTED);
    assert!(!state.wheel_free, "a container can scroll: {state:?}");
    assert!(!state.key_inner, "nothing clicked or focused yet");
    t.send(ToPage::Pointer(crate::msg::Pointer::Down { x: 10.0, y: 160.0, button: invisium::page::PointerButton::Primary }));
    t.send(ToPage::Pointer(crate::msg::Pointer::Up { x: 10.0, y: 160.0, button: invisium::page::PointerButton::Primary, new_tab: false }));
    wait_for(&mut t, |m| matches!(m, FromPage::State(s) if s.key_inner).then_some(()));
    assert!(t.shutdown(Duration::from_secs(1)));
}

#[test]
fn the_wheel_and_keys_scroll_inner_boxes_first_and_hand_back_the_rest() {
    let (mut t, _) = shown(NESTED);
    // c, b and a take 300 + 250 + 500 of it; the rest is the document's
    t.send(ToPage::Wheel { x: 10.0, y: 160.0, dy: 1200.0 });
    assert_eq!(wait_for(&mut t, left), 150.0);
    // a is on its way to its end: more goes to the document at once
    t.send(ToPage::Wheel { x: 10.0, y: 10.0, dy: 10.0 });
    assert_eq!(wait_for(&mut t, left), 10.0);
    // keys go to the container last scrolled (a), which cannot go further down
    t.send(ToPage::KeyScroll(ScrollKey::Down));
    assert_eq!(wait_for(&mut t, left), 48.0);
    // up it can: nothing comes back, the page redraws
    t.send(ToPage::KeyScroll(ScrollKey::Up));
    wait_for(&mut t, |m| match m {
        FromPage::WheelLeft { .. } => panic!("a took the key"),
        FromPage::Redraw => Some(()),
        _ => None,
    });
    assert!(t.shutdown(Duration::from_secs(1)));
}

// ───────────── the document's scrollbars, worked by the window (scroll_drag.rs) ─────────────

use crate::window::scroll_drag::{bar_at, bars, Axis, DOC_BAR_NONE, HIT_W};
use invisium::draw::Rect;

fn doc_state(content: (f32, f32), scroll: (f32, f32)) -> PageState {
    PageState { nav: 1, content, viewport: (800.0, 600.0), scroll, doc_x: true, ..PageState::default() }
}

#[test]
fn the_document_thumb_follows_the_pointer_where_it_was_grabbed() {
    // the page drawn at 100,50 in the window, 800 x 600, a 6000 px document
    let page = Rect::new(100.0, 50.0, 800.0, 600.0);
    let st = doc_state((800.0, 6000.0), (0.0, 0.0));
    let [x, y] = bars(&st, page, st.scroll);
    assert!(x.is_none(), "not wider than the viewport");
    let y = y.expect("a vertical bar");
    assert_eq!((y.track0, y.track, y.thumb, y.thumb0, y.max), (50.0, 600.0, 60.0, 0.0, 5400.0));
    // the strip along the right edge takes the pointer, inside the page
    assert_eq!(bar_at(&bars(&st, page, st.scroll), 895.0, 300.0).map(|b| b.axis), Some(Axis::Y));
    assert!(bar_at(&bars(&st, page, st.scroll), 900.0 - HIT_W - 1.0, 300.0).is_none());
    // grabbed 10 px into the thumb, dragged down 270 px: the thumb's start is 270 px down
    // the 540 px it can travel, half of the document's 5400
    let grab = 10.0;
    assert_eq!(y.track_dir(50.0 + grab), None, "on the thumb");
    assert_eq!(y.scroll_for(50.0 + grab + 270.0, grab), 2700.0);
    // and the bar drawn at that position puts the grabbed point under the pointer again
    let moved = bars(&st, page, (0.0, 2700.0))[1].unwrap();
    assert_eq!(moved.track0 + moved.thumb0 + grab, 50.0 + grab + 270.0);
    // past either end: clamped
    assert_eq!(y.scroll_for(-500.0, grab), 0.0);
    assert_eq!(y.scroll_for(5000.0, grab), 5400.0);
}

#[test]
fn a_track_click_pages_towards_it_until_the_thumb_gets_there() {
    let page = Rect::new(0.0, 0.0, 800.0, 600.0);
    let st = doc_state((800.0, 6000.0), (0.0, 1200.0));
    let y = bars(&st, page, st.scroll)[1].unwrap();
    // the thumb is at 1200 / 5400 of 540 = 120 .. 180
    assert_eq!((y.thumb0, y.thumb), (120.0, 60.0));
    assert_eq!(y.track_dir(500.0), Some(1.0));
    assert_eq!(y.track_dir(20.0), Some(-1.0));
    // held at 500: each page (540 page px) moves the thumb 54 px; it stops paging once the
    // thumb holds the pointer
    let mut at = 1200.0;
    let mut pages = 0;
    while let Some(dir) = bars(&st, page, (0.0, at))[1].unwrap().track_dir(500.0) {
        at = (at + dir * 540.0).clamp(0.0, 5400.0);
        pages += 1;
        assert!(pages < 20);
    }
    assert_eq!(pages, 6, "{at}");
    let b = bars(&st, page, (0.0, at))[1].unwrap();
    assert!(b.thumb0 <= 500.0 && 500.0 <= b.thumb0 + b.thumb);
}

#[test]
fn sideways_bars_and_keys_only_where_the_document_can_go_sideways() {
    let page = Rect::new(0.0, 0.0, 800.0, 600.0);
    let mut st = doc_state((2400.0, 6000.0), (800.0, 0.0));
    let [x, y] = bars(&st, page, st.scroll);
    let (x, y) = (x.unwrap(), y.unwrap());
    // both bars: each leaves the corner to the other
    assert_eq!((x.track, y.track), (800.0 - HIT_W, 600.0 - HIT_W));
    assert_eq!(x.max, 1600.0);
    assert_eq!(bar_at(&bars(&st, page, st.scroll), 400.0, 595.0).map(|b| b.axis), Some(Axis::X));
    assert_eq!(key_plan(&st, ScrollKey::Right, 600.0), KeyPlan::GlideX(48.0));
    assert_eq!(key_plan(&st, ScrollKey::Left, 600.0), KeyPlan::GlideX(-48.0));
    // `overflow-x: hidden` on the viewport: no bar, no key
    st.doc_x = false;
    assert!(bars(&st, page, st.scroll)[0].is_none());
    assert_eq!(key_plan(&st, ScrollKey::Right, 600.0), KeyPlan::Nothing);
    // `scrollbar-width: none` on the root: nothing drawn, nothing to grab
    st.doc_bar = DOC_BAR_NONE;
    assert_eq!(bars(&st, page, st.scroll), [None, None]);
}

#[test]
fn a_hostile_page_cannot_move_the_bars_out_of_its_rectangle() {
    let page = Rect::new(100.0, 50.0, 800.0, 600.0);
    for (content, scroll, viewport) in [
        ((f32::NAN, f32::INFINITY), (f32::NAN, -1e30), (800.0, 600.0)),
        ((1e30, 1e30), (1e30, 1e30), (f32::NAN, 0.0)),
        ((-5.0, 9e9), (0.0, f32::NEG_INFINITY), (-100.0, -100.0)),
    ] {
        let st = PageState { nav: 1, content, viewport, scroll, doc_x: true, ..PageState::default() };
        for b in bars(&st, page, scroll).iter().flatten() {
            for (x, y) in [(b.hit.x, b.hit.y), (b.hit.right(), b.hit.bottom())] {
                assert!(x >= page.x && x <= page.right() && y >= page.y && y <= page.bottom(), "{b:?}");
            }
            assert!(b.thumb0.is_finite() && b.thumb0 >= 0.0 && b.thumb0 + b.thumb <= b.track + 0.01, "{b:?}");
            assert!(b.scroll_for(1e9, 0.0).is_finite());
        }
    }
}

#[test]
fn the_document_bars_are_worked_from_the_state_of_a_busy_page() {
    let (mut t, state) = shown(BUSY);
    t.send(ToPage::Tick { now_ms: 1000.0, frame: false, active: true, force: true });
    let start = Instant::now();
    while !t.not_responding(Duration::from_millis(30)) {
        assert!(start.elapsed() < Duration::from_secs(3), "the page never got busy");
        std::thread::sleep(Duration::from_millis(1));
    }
    // while it spins: the window finds the bar, and where a drag puts the document, from the
    // state it already has
    let page = Rect::new(0.0, 0.0, 800.0, 600.0);
    let y = bars(&state, page, state.scroll)[1].expect("a 5000 px document has a bar");
    let to = y.scroll_for(y.track0 + y.thumb0 + 5.0 + 100.0, 5.0);
    assert!(to > 0.0 && to <= 4400.0, "{to}");
    // the move goes out without waiting (the page reads it when it is free)
    t.send(ToPage::ScrollTo { x: 0.0, y: to });
    assert!(start.elapsed() < Duration::from_secs(2), "decided while the page spins");
    assert!(t.not_responding(Duration::from_millis(30)), "the page was still busy");
    t.stop();
    assert!(t.shutdown(Duration::from_secs(2)));
}

// ───────────── sideways, and an inner bar dragged through the page thread ─────────────

fn left_x(m: &FromPage) -> Option<f32> {
    match m {
        FromPage::WheelLeftX { dx } => Some(*dx),
        _ => None,
    }
}

/// Two boxes that scroll sideways, one inside the other (400 and 600 to go), in a document
/// 1600 px wide.
const SIDEWAYS: &str = "<body style='margin:0'>\
    <div id=o style='overflow:auto;width:300px;height:300px'>\
      <div id=i style='overflow:auto;width:200px;height:100px'><div style='width:600px;height:50px'></div></div>\
      <div style='width:900px;height:50px'></div>\
    </div><div style='width:1600px;height:2000px'></div>\
    <script>addEventListener('wheel',function(e){console.log('wheel '+e.deltaX+' '+e.deltaY);},{passive:true});</script>";

#[test]
fn the_sideways_wheel_and_keys_go_through_the_boxes_and_the_rest_comes_back() {
    let (mut t, state) = shown(SIDEWAYS);
    assert!(state.doc_x && state.content.0 >= 1600.0, "{state:?}");
    // 400 to the inner box, 600 to the outer one, 500 back for the window
    t.send(ToPage::WheelXY { x: 10.0, y: 10.0, dx: 1500.0, dy: 0.0, seen: false });
    t.send(ToPage::Tick { now_ms: 2.0, frame: true, active: true, force: true });
    // (and the page's listeners heard deltaX)
    let (mut back, mut heard) = (None, false);
    wait_for(&mut t, |m| {
        match m {
            FromPage::WheelLeftX { dx } => back = Some(*dx),
            FromPage::Console(l) => heard |= l.iter().any(|l| l.contains("wheel 1500 0")),
            _ => {}
        }
        (back.is_some() && heard).then_some(())
    });
    assert_eq!(back, Some(500.0));
    // keys: the outer box was scrolled last and is at its end: Right is the document's, Left
    // the box's
    t.send(ToPage::KeyScroll(ScrollKey::Right));
    assert_eq!(wait_for(&mut t, left_x), 48.0);
    t.send(ToPage::KeyScroll(ScrollKey::Left));
    wait_for(&mut t, |m| match m {
        FromPage::WheelLeftX { .. } => panic!("the box took the key"),
        FromPage::Redraw => Some(()),
        _ => None,
    });
    assert!(t.shutdown(Duration::from_secs(1)));
}

#[test]
fn an_inner_bar_dragged_through_the_page_thread() {
    use crate::msg::Pointer;
    use invisium::page::PointerButton as B;
    // a 300 x 300 box with 1200 px inside: its thumb is 2..76 and travels 222 for 900
    let (mut t, _) = shown(
        "<body style='margin:0'><div id=s style='overflow:auto;width:300px;height:300px'><div style='height:1200px'></div></div>\
         <div style='height:2000px'></div>\
         <script>document.getElementById('s').addEventListener('scroll',function(e){console.log('at '+e.target.scrollTop);});</script>",
    );
    t.send(ToPage::Pointer(Pointer::Move { x: 295.0, y: 12.0 }));
    t.send(ToPage::Pointer(Pointer::Down { x: 295.0, y: 12.0, button: B::Primary }));
    t.send(ToPage::Pointer(Pointer::Move { x: 295.0, y: 123.0 }));
    // the button comes up outside the page: the drag ends there
    t.send(ToPage::Pointer(Pointer::UpOutside { button: B::Primary }));
    t.send(ToPage::Pointer(Pointer::Move { x: 295.0, y: 200.0 }));
    t.send(ToPage::Tick { now_ms: 50.0, frame: true, active: true, force: true });
    let lines = wait_for(&mut t, |m| match m {
        FromPage::Console(l) => Some(l.clone()),
        _ => None,
    });
    assert_eq!(lines, vec!["at 450".to_string()]);
    assert!(t.shutdown(Duration::from_secs(1)));
}
