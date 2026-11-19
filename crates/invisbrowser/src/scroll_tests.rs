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
