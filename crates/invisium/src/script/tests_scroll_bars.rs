//! Scrollbars of scroll containers worked with the mouse (page_scroll_bars.rs): thumb drag,
//! track presses that repeat, bars shown and widened under the pointer, presses that end
//! outside the page.

use super::tests::T;
use crate::dom::NodeId;
use crate::layout::{INNER_BAR_X, INNER_BAR_Y};
use crate::page::PointerButton as B;
use crate::paint::scroll_bars::{INNER_BAR_WIDE_X, INNER_BAR_WIDE_Y};

/// A 300 x 300 box at the page's top left with 1200 px of content (and 900 px sideways):
/// its bar's track is 296 long, the thumb 74, and the thumb travels 222 for 900 of scroll.
const BOX: &str = "<body style='margin:0'>\
    <div id=s style='overflow:auto;width:300px;height:300px'><div style='height:1200px;width:1200px'></div></div>\
    <div style='height:2000px'></div>";

fn id(t: &T, s: &str) -> NodeId {
    t.p.document().element_by_id(s)
}

/// What script says `expr` is now.
fn said(t: &mut T, expr: &str) -> String {
    t.p.eval(&format!("console.log(String({expr}));"));
    t.step(0.0);
    t.logs().last().map(|l| l.to_string()).unwrap_or_default()
}

fn bits(t: &T, n: NodeId) -> u8 {
    let tree = t.p.layout();
    tree.inner_scroll.get(&tree.box_for_node(n)).map_or(0, |s| s.2)
}

fn frames(t: &mut T, from: f64, ms: f64) -> f64 {
    let mut now = from;
    while now < from + ms {
        now += 16.0;
        t.p.frame(now);
        t.step(now);
    }
    now
}

#[test]
fn the_bars_come_up_under_the_pointer_and_the_one_it_is_on_widens() {
    let mut t = T::new(BOX);
    let s = id(&t, "s");
    assert_eq!(bits(&t, s), 0, "nothing shown before the pointer comes");
    t.p.mouse_move(100.0, 100.0);
    t.step(1.0);
    assert_eq!(bits(&t, s), INNER_BAR_X | INNER_BAR_Y, "shown while the pointer is over it");
    // on the vertical bar's strip: that one is drawn wide, and the cursor is the arrow
    let h = t.p.mouse_move(295.0, 100.0);
    assert!(h.changed);
    assert_eq!(h.pointer, Some(crate::page::PointerKind::Default));
    t.step(2.0);
    assert_eq!(bits(&t, s), INNER_BAR_X | INNER_BAR_Y | INNER_BAR_WIDE_Y);
    t.p.mouse_move(100.0, 295.0);
    t.step(3.0);
    assert_eq!(bits(&t, s), INNER_BAR_X | INNER_BAR_Y | INNER_BAR_WIDE_X);
    // the pointer leaves: they go after a while
    t.p.mouse_move(500.0, 500.0);
    frames(&mut t, 3.0, 1200.0);
    assert_eq!(bits(&t, s), 0);
}

#[test]
fn the_thumb_follows_the_pointer_where_it_was_grabbed() {
    let mut t = T::new(&format!("{BOX}<script>document.getElementById('s').addEventListener('scroll',function(){{window.n=(window.n||0)+1;}});</script>"));
    let s = id(&t, "s");
    t.p.mouse_move(295.0, 12.0);
    // the thumb is 2..76: grabbed 10 px into it
    t.p.press(295.0, 12.0, B::Primary);
    t.p.mouse_move(295.0, 123.0);
    // the thumb's start moved 111 of its 222: half of 900
    assert_eq!(t.p.inner_pos(s), (0.0, 450.0));
    t.p.mouse_move(250.0, 12.0 + 222.0 + 50.0);
    assert_eq!(t.p.inner_pos(s), (0.0, 900.0), "past the end: clamped (and off the bar sideways still drags)");
    t.p.mouse_move(295.0, -400.0);
    assert_eq!(t.p.inner_pos(s), (0.0, 0.0));
    t.p.mouse_move(295.0, 123.0);
    let a = t.p.release(295.0, 123.0, B::Primary, false);
    assert_eq!(a, crate::page::PageAction::Redraw);
    t.p.mouse_move(295.0, 200.0);
    assert_eq!(t.p.inner_pos(s), (0.0, 450.0), "released: moves no longer drag");
    frames(&mut t, 1.0, 40.0);
    assert_eq!(said(&mut t, "window.n||0"), "1", "one scroll event for the frame");
    // sideways, on the bottom strip
    t.p.mouse_move(12.0, 295.0);
    t.p.press(12.0, 295.0, B::Primary);
    t.p.mouse_move(123.0, 295.0);
    t.p.release(123.0, 295.0, B::Primary, false);
    assert_eq!(t.p.inner_pos(s), (450.0, 450.0));
}

#[test]
fn a_held_track_press_pages_until_the_thumb_reaches_it() {
    let mut t = T::new(BOX);
    let s = id(&t, "s");
    t.p.mouse_move(295.0, 250.0);
    t.p.press(295.0, 250.0, B::Primary);
    // one page (270) at once, gliding
    let now = frames(&mut t, 0.0, 300.0);
    assert_eq!(t.p.inner_pos(s), (0.0, 270.0));
    // held: 540, then 810, where the thumb (200..274) holds the pointer, and no further
    let now = frames(&mut t, now, 1500.0);
    assert_eq!(t.p.inner_pos(s), (0.0, 810.0));
    t.p.release(295.0, 250.0, B::Primary, false);
    // a press above the thumb pages back up, once
    t.p.press(295.0, 20.0, B::Primary);
    t.p.release(295.0, 20.0, B::Primary, false);
    frames(&mut t, now, 600.0);
    assert_eq!(t.p.inner_pos(s), (0.0, 540.0));
}

#[test]
fn a_press_on_a_bar_ends_when_the_button_comes_up_outside_and_takes_no_click() {
    let mut t = T::new(&BOX.replace("<div id=s", "<div id=s onclick='window.c=1' onmousedown='window.d=1'"));
    let s = id(&t, "s");
    t.p.mouse_move(295.0, 12.0);
    t.p.press(295.0, 12.0, B::Primary);
    t.p.mouse_move(295.0, 123.0);
    assert!(t.p.release_outside(B::Primary));
    t.p.mouse_move(295.0, 40.0);
    assert_eq!(t.p.inner_pos(s), (0.0, 450.0));
    // the window lost the pointer in the middle of another drag
    t.p.press(295.0, 123.0, B::Primary);
    assert!(t.p.release_all());
    t.p.mouse_move(295.0, 200.0);
    assert_eq!(t.p.inner_pos(s), (0.0, 450.0));
    t.step(5.0);
    assert_eq!(said(&mut t, "(window.c||0)+(window.d||0)"), "0", "the page heard no press and no click");
    // a press inside the box away from the bars is the page's as before
    t.p.press(100.0, 100.0, B::Primary);
    t.p.release(100.0, 100.0, B::Primary, false);
    t.step(6.0);
    assert_eq!(said(&mut t, "(window.c||0)+(window.d||0)"), "2");
}

#[test]
fn a_held_track_press_wants_no_frames_once_the_thumb_holds_the_pointer() {
    let mut t = T::new(BOX);
    let s = id(&t, "s");
    t.p.mouse_move(295.0, 150.0);
    t.p.press(295.0, 150.0, B::Primary);
    assert!(t.p.wants_frame(), "a page to make");
    // pages until the thumb (where its glide ends) holds the pointer, then nothing is due
    let mut now = 0.0;
    let mut frames_run = 0;
    while t.p.wants_frame() {
        now += 16.0;
        t.p.frame(now);
        t.step(now);
        frames_run += 1;
        assert!(frames_run < 400, "still wanting frames while nothing moves");
    }
    let at = t.p.inner_pos(s);
    assert_eq!(at, (0.0, 540.0));
    // still held, idle: more time passes (the window would send no frame) and nothing moves
    for _ in 0..30 {
        now += 16.0;
        t.p.frame(now);
        t.step(now);
        assert!(!t.p.wants_frame());
    }
    assert_eq!(t.p.inner_pos(s), at);
    // the pointer moves further down the track: it pages on from there
    t.p.mouse_move(295.0, 280.0);
    assert!(t.p.wants_frame(), "woken by the move");
    while t.p.wants_frame() {
        now += 16.0;
        t.p.frame(now);
        t.step(now);
        frames_run += 1;
        assert!(frames_run < 800);
    }
    assert_eq!(t.p.inner_pos(s), (0.0, 900.0));
    t.p.release(295.0, 280.0, B::Primary, false);
}

#[test]
fn a_container_that_loses_its_box_under_a_press_leaves_no_bars_behind() {
    let mut t = T::new(BOX);
    let s = id(&t, "s");
    t.p.mouse_move(295.0, 12.0);
    t.p.press(295.0, 12.0, B::Primary);
    assert_eq!(t.p.inner.bars.get(&s).copied(), Some(f64::INFINITY));
    t.p.eval("document.getElementById('s').style.display='none';");
    t.step(1.0);
    // the move after it finds no box: the press ends and the bars' mark goes with it
    t.p.mouse_move(295.0, 100.0);
    assert!(!t.p.inner.bars.contains_key(&s));
    assert!(t.p.inner.drag.is_none());
    t.p.release(295.0, 100.0, B::Primary, false);
    frames(&mut t, 1.0, 100.0);
    assert!(!t.p.wants_frame());
    // back again: the pointer over it shows its bars as before
    t.p.eval("document.getElementById('s').style.display='block';");
    t.step(200.0);
    t.p.mouse_move(100.0, 100.0);
    t.step(201.0);
    assert_eq!(bits(&t, s) & (INNER_BAR_X | INNER_BAR_Y), INNER_BAR_X | INNER_BAR_Y);
}

#[test]
fn no_bar_to_grab_where_none_is_drawn() {
    // `scrollbar-width: none`, `overflow: hidden` and a box that has nowhere to go
    for style in ["overflow:auto;scrollbar-width:none", "overflow:hidden", "overflow:auto;height:2000px"] {
        let html = format!("<body style='margin:0'><div id=s style='width:300px;height:300px;{style}'><div style='height:1200px'></div></div><div style='height:3000px'></div>");
        let mut t = T::new(&html);
        let s = id(&t, "s");
        t.p.mouse_move(295.0, 250.0);
        t.p.press(295.0, 250.0, B::Primary);
        t.p.release(295.0, 250.0, B::Primary, false);
        frames(&mut t, 0.0, 300.0);
        assert_eq!(t.p.inner_pos(s), (0.0, 0.0), "{style}");
    }
    // `thin` still shows (and grabs) a bar
    let mut t = T::new(&BOX.replace("overflow:auto", "overflow:auto;scrollbar-width:thin"));
    let s = id(&t, "s");
    t.p.mouse_move(295.0, 12.0);
    assert_ne!(bits(&t, s) & INNER_BAR_Y, 0);
    t.p.press(295.0, 12.0, B::Primary);
    t.p.mouse_move(295.0, 123.0);
    assert_eq!(t.p.inner_pos(s), (0.0, 450.0));
}
