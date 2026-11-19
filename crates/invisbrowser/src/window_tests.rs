//! The window's own glue, run without a window: the document's scrollbars (`scroll_drag.rs`)
//! through the same `mouse_move` / `mouse_down` / `mouse_up` / `doc_bar_tick` the event loop
//! calls, the pointer between browser UI and the bars, and keys that must not scroll. Pages
//! run on this thread (or on their own threads where a busy page is needed); the clipboard is
//! in memory; nothing is drawn.
//!
//! An `App` field added later must be added to `app` below too.

use super::scroll_drag::{bars, Axis, Bar};
use super::*;
use crate::settings::Settings;
use std::sync::Mutex;

/// Window size (logical pixels): the page area is what the chrome leaves.
const W: f32 = 600.0;
const H: f32 = 500.0;
const LONG: &str = "<body style='margin:0'><div style='height:5000px'></div>";
const WIDE: &str = "<body style='margin:0'><div style='width:3000px;height:3000px'></div>";

fn app_with(threads: bool) -> App {
    let (tx, _rx) = std::sync::mpsc::channel();
    let tx = Mutex::new(tx);
    let sink: Sink = Arc::new(move |ev| {
        let _ = tx.lock().unwrap().send(ev);
    });
    let mut browser = Browser::with_settings(sink, Settings::default());
    browser.settings.javascript = true;
    if threads {
        browser.page_wake = Some(Arc::new(|| {}));
    }
    let mut chrome = Chrome::new(Theme::invis());
    let page_rect = chrome.layout(W, H);
    browser.viewport = (page_rect.w, page_rect.h);
    let now = Instant::now();
    App {
        stats: LoopStats::default(),
        browser,
        chrome,
        state: ChromeState::default(),
        window: None,
        renderer: None,
        chrome_list: DrawList::new(),
        chrome_glyphs: Vec::new(),
        under: DrawList::new(),
        over: DrawList::new(),
        clip: Clip::memory(),
        mods: Mods::default(),
        cursor: (0.0, 0.0),
        page_press: 0,
        page_press_id: 0,
        page_press_nav: 0,
        page_rect,
        last_click: (now, 0.0, 0.0, 0),
        test_input: Vec::new(),
        last_tick: now,
        last_frame: now,
        redraw_wanted: std::cell::Cell::new(true),
        presented: false,
        auto_frame: std::cell::Cell::new(false),
        last_request: now,
        hidden: false,
        scroll_goal: None,
        caret_elapsed: 0,
        caret_on: true,
        shown_address: String::new(),
        shown_tab: 0,
        start_url: None,
        quit: false,
        shot: None,
        exit_code: 0,
        news_flag: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        shooting: false,
        doc_bars: scroll_drag::DocBars::default(),
    }
}

/// A window showing `html` in a tab of its own (pages on this thread), laid out.
fn app(html: &str) -> App {
    let mut a = app_with(false);
    open(&mut a, html);
    a
}

/// A new tab in front showing `html`; returns its index.
fn open(a: &mut App, html: &str) -> usize {
    let b = &mut a.browser;
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    load(a, idx, html);
    a.sync();
    idx
}

/// Another document in tab `idx` (a link followed, reload).
fn load(a: &mut App, idx: usize, html: &str) {
    let b = &mut a.browser;
    let nav = b.next_nav;
    b.next_nav += 1;
    b.tabs[idx].nav = nav;
    b.install(idx, nav, "https://example.test/page".into(), html.into(), false, false);
    b.frame_active();
    b.frame_active();
}

fn scroll(a: &App) -> (f32, f32) {
    a.browser.tabs[a.browser.active].state.scroll
}

/// The document's vertical bar as the window draws it now.
fn ybar(a: &App) -> Bar {
    let st = &a.browser.tabs[a.browser.active].state;
    bars(st, a.page_rect, st.scroll)[1].unwrap_or_else(|| panic!("a vertical bar: {st:?}"))
}

/// Finish the window's vertical glide (the frames the event loop would run).
fn glide(a: &mut App) {
    for _ in 0..500 {
        if a.scroll_goal.is_none() {
            return;
        }
        a.step_scroll(16.0);
    }
    panic!("the glide never ended");
}

/// The window wants frames for the document's scrolling and bars (everything in
/// `App::wants_frames` but the window being out of sight, which it always is here).
fn wants_frames(a: &App) -> bool {
    a.scroll_goal.is_some() || a.browser.active_wants_frame() || a.doc_bars.wants_frames()
}

#[test]
fn browser_ui_over_the_bar_gets_the_pointer_first() {
    let mut a = app(LONG);
    let r = a.page_rect;
    let strip = r.right() - 4.0;
    a.chrome.open_find();
    a.chrome.set_find_text("hello world");
    // the find bar's right end lies over the bar's strip (top right of the page area)
    let bar_y = r.y + 8.0 + 20.0;
    assert!(ybar(&a).hit.contains(strip - 6.0, bar_y));
    a.mouse_move(strip - 6.0, bar_y);
    assert_eq!(a.doc_bars.hot(), None, "the find bar has the pointer there, the scrollbar does not widen");
    // below the find bar the strip is the scrollbar's
    a.mouse_move(strip, r.y + 200.0);
    assert_eq!(a.doc_bars.hot(), Some(Axis::Y));
    // back onto the find bar: not wide any more
    a.mouse_move(strip - 6.0, bar_y);
    assert_eq!(a.doc_bars.hot(), None);
    // a drag in the find bar's field passing through the strip keeps reaching the field:
    // pressed at the field's start, moved into the strip, the selection runs to the end
    // (the bar is 380 wide, 8 from the right edge; its field starts 10 into it)
    let field_x = W - 8.0 - 380.0 + 10.0;
    a.mouse_move(field_x, bar_y);
    a.mouse_down(WButton::Left);
    a.mouse_move(field_x + 60.0, bar_y);
    a.mouse_move(strip - 6.0, bar_y);
    a.mouse_up(MouseButton::Left);
    a.chrome_input(Input::Key { key: Key::Char('c'), mods: Mods { ctrl: true, ..Mods::default() } });
    assert_eq!(invis_chrome::Clipboard::get(&mut a.clip).as_deref(), Some("hello world"));
    assert_eq!(scroll(&a), (0.0, 0.0), "the document did not move");
}

#[test]
fn a_thumb_drag_ends_on_release_on_focus_loss_on_another_tab_and_another_document() {
    let mut a = app(LONG);
    let r = a.page_rect;
    let strip = r.right() - 4.0;
    // grabbed 5 px into the thumb, dragged 100 px down: the document follows at once
    let start = |a: &mut App| {
        let b = ybar(a);
        let y0 = b.track0 + b.thumb0 + 5.0;
        a.mouse_move(strip, y0);
        a.mouse_down(WButton::Left);
        assert!(a.doc_bars.dragging());
        a.mouse_move(strip - 200.0, y0 + 100.0);
        let want = b.scroll_for(y0 + 100.0, 5.0);
        assert!(want > 0.0);
        assert_eq!(scroll(a).1, want, "dragging sideways off the bar still drags");
        want
    };
    let at = start(&mut a);
    a.mouse_up(MouseButton::Left);
    assert!(!a.doc_bars.dragging());
    a.mouse_move(strip, r.y + 300.0);
    assert_eq!(scroll(&a).1, at, "released: moves no longer drag");
    // the window loses the focus in the middle of a drag
    a.mouse_move(strip, r.y + 5.0);
    let at = start(&mut a);
    a.doc_bar_focus_lost();
    a.mouse_move(strip, r.bottom() - 5.0);
    assert_eq!(scroll(&a).1, at);
    // another tab comes to the front during a drag: neither document follows the pointer
    let one = a.browser.active;
    let at = start(&mut a);
    let two = open(&mut a, LONG);
    a.mouse_move(strip, r.bottom() - 5.0);
    assert!(!a.doc_bars.dragging());
    assert_eq!(scroll(&a), (0.0, 0.0));
    assert_eq!(a.browser.tabs[one].state.scroll.1, at);
    // another document in the same tab during a drag
    start(&mut a);
    load(&mut a, two, LONG);
    a.mouse_move(strip, r.bottom() - 5.0);
    assert!(!a.doc_bars.dragging());
    assert_eq!(scroll(&a), (0.0, 0.0));
}

#[test]
fn a_held_track_press_pages_then_idles_without_frames_until_the_pointer_moves() {
    let mut a = app(LONG);
    let r = a.page_rect;
    let strip = r.right() - 4.0;
    let at = r.y + r.h * 0.5;
    a.mouse_move(strip, at);
    a.mouse_down(WButton::Left);
    assert!(a.scroll_goal.is_some(), "one page at once, gliding");
    // the event loop: frames while something is due, the bar's tick each time
    let t0 = Instant::now();
    let mut ms = 0u64;
    let mut run = |a: &mut App| {
        let mut ticks = 0;
        while wants_frames(a) {
            glide(a);
            ms += 70;
            a.doc_bar_tick(t0 + Duration::from_millis(400 + ms));
            ticks += 1;
            assert!(ticks < 100, "still wanting frames while nothing moves");
        }
    };
    run(&mut a);
    // the thumb holds the pointer: the press is still held, nothing is due, no frames
    let b = ybar(&a);
    assert_eq!(b.track_dir(at), None, "{b:?}");
    let idle_at = scroll(&a).1;
    assert!(idle_at > 0.0);
    assert!(a.doc_bars.dragging() && !wants_frames(&a));
    for k in 0..20 {
        // (ticks that come anyway, from timers: they do nothing)
        a.doc_bar_tick(t0 + Duration::from_secs(60 + k));
        assert!(!wants_frames(&a));
    }
    assert_eq!(scroll(&a).1, idle_at);
    // the pointer moves further down the track: it pages on, and idles again there
    let lower = r.bottom() - 10.0;
    a.mouse_move(strip, lower);
    assert!(wants_frames(&a), "woken by the move");
    let t0 = Instant::now();
    let mut ms = 0u64;
    let mut ticks = 0;
    while wants_frames(&a) {
        glide(&mut a);
        ms += 70;
        a.doc_bar_tick(t0 + Duration::from_millis(100 + ms));
        ticks += 1;
        assert!(ticks < 100);
    }
    assert!(scroll(&a).1 > idle_at);
    assert_eq!(ybar(&a).track_dir(lower), None);
    a.mouse_up(MouseButton::Left);
    assert!(!a.doc_bars.dragging());
}

#[test]
fn a_press_that_lost_its_release_ends_at_the_next_press_and_leaving_unwidens() {
    let mut a = app(LONG);
    let r = a.page_rect;
    let strip = r.right() - 4.0;
    let b = ybar(&a);
    a.mouse_move(strip, b.track0 + b.thumb0 + 5.0);
    a.mouse_down(WButton::Left);
    a.mouse_move(strip, r.y + 100.0);
    let at = scroll(&a).1;
    assert!(at > 0.0 && a.doc_bars.dragging());
    // the release never arrived; the next press goes to the page, and the document no
    // longer follows the pointer
    a.mouse_move(100.0, r.y + 100.0);
    a.mouse_down(WButton::Left);
    assert!(!a.doc_bars.dragging());
    assert_ne!(a.page_press, 0, "the press went to the page");
    a.mouse_move(100.0, r.y + 300.0);
    assert_eq!(scroll(&a).1, at);
    a.mouse_up(MouseButton::Left);
    // the pointer over the bar widens it; leaving the window un-widens it
    a.mouse_move(strip, r.y + 200.0);
    assert_eq!(a.doc_bars.hot(), Some(Axis::Y));
    a.doc_bar_left();
    assert_eq!(a.doc_bars.hot(), None);
    // a drag leaving the window with its button held keeps going (the system sends its moves
    // and its release from outside the window)
    let b = ybar(&a);
    a.mouse_move(strip, b.track0 + b.thumb0 + 5.0);
    a.mouse_down(WButton::Left);
    a.doc_bar_left();
    assert!(a.doc_bars.dragging());
    a.mouse_move(strip, r.bottom() + 400.0);
    let max = ybar(&a).max;
    assert_eq!(scroll(&a).1, max);
    // with no button known to be down (its release was heard elsewhere), leaving ends it
    a.doc_bar_released(MouseButton::Left);
    a.doc_bar_left();
    assert!(!a.doc_bars.dragging());
    assert_eq!(a.doc_bars.hot(), None);
}

#[test]
fn the_document_bar_is_worked_while_its_page_spins() {
    let mut a = app_with(true);
    let idx = a.browser.new_tab("invis://newtab");
    a.browser.active = idx;
    let nav = a.browser.next_nav;
    a.browser.next_nav += 1;
    a.browser.tabs[idx].nav = nav;
    a.browser.install(idx, nav, "https://example.test/busy".into(), format!("{LONG}<script>setTimeout(function(){{for(;;){{}}}},300);</script>"), false, false);
    // its state (a 5000 px document) arrives, then it spins
    let since = Instant::now();
    while a.browser.tabs[idx].state.content.1 < 5000.0 || a.browser.tabs[idx].state.nav != nav {
        a.browser.frame_active();
        a.browser.poll_pages();
        assert!(since.elapsed() < Duration::from_secs(5), "no state");
        std::thread::sleep(Duration::from_millis(2));
    }
    while !a.browser.tabs[idx].pages.busy() {
        a.browser.frame_active();
        a.browser.poll_pages();
        assert!(since.elapsed() < Duration::from_secs(5), "the page never got busy");
        std::thread::sleep(Duration::from_millis(2));
    }
    std::thread::sleep(Duration::from_millis(50));
    let r = a.page_rect;
    let strip = r.right() - 4.0;
    let t = Instant::now();
    let b = ybar(&a);
    a.mouse_move(strip, b.track0 + b.thumb0 + 5.0);
    a.mouse_down(WButton::Left);
    a.mouse_move(strip, b.track0 + b.thumb0 + 105.0);
    assert_eq!(scroll(&a).1, b.scroll_for(b.track0 + b.thumb0 + 105.0, 5.0), "moved at once");
    a.mouse_up(MouseButton::Left);
    // a track press too
    a.mouse_move(strip, r.bottom() - 10.0);
    a.mouse_down(WButton::Left);
    glide(&mut a);
    a.mouse_up(MouseButton::Left);
    assert!(scroll(&a).1 > b.scroll_for(b.track0 + b.thumb0 + 105.0, 5.0));
    assert!(t.elapsed() < Duration::from_secs(2), "nothing waited for the page");
    assert!(a.browser.tabs[idx].pages.busy(), "the page was still busy");
    a.browser.tabs[idx].pages.stop_script();
    a.browser.shutdown_pages(Duration::from_millis(500));
}

#[test]
fn alt_left_right_navigate_and_arrows_in_the_bars_never_scroll() {
    let mut a = app(WIDE);
    let key = |a: &mut App, k: NamedKey, alt: bool| {
        a.mods = Mods { alt, ..Mods::default() };
        a.key(&WKey::Named(k), None);
        a.mods = Mods::default();
    };
    // plain Right on the page scrolls sideways (the document can)
    key(&mut a, NamedKey::ArrowRight, false);
    assert!(a.doc_bars.goal_x.is_some());
    a.doc_bars.goal_x = None;
    // Alt+Right / Alt+Left: forward / back, and nothing scrolls sideways as well
    let idx = a.browser.active;
    a.browser.tabs[idx].history = vec!["invis://newtab".into(), "invis://newtab".into()];
    a.browser.tabs[idx].pos = 0;
    key(&mut a, NamedKey::ArrowRight, true);
    assert_eq!(a.browser.tabs[idx].pos, 1, "forward");
    assert!(a.doc_bars.goal_x.is_none() && a.scroll_goal.is_none());
    key(&mut a, NamedKey::ArrowLeft, true);
    assert_eq!(a.browser.tabs[idx].pos, 0, "back");
    assert!(a.doc_bars.goal_x.is_none() && a.scroll_goal.is_none());
    // plain Left / Right in the address bar and in the find bar move the caret only
    let mut a = app(WIDE);
    a.chrome.focus_address(false);
    for k in [NamedKey::ArrowRight, NamedKey::ArrowLeft, NamedKey::ArrowRight] {
        key(&mut a, k, false);
    }
    assert!(a.doc_bars.goal_x.is_none());
    a.chrome.open_find();
    a.chrome.set_find_text("abc");
    for k in [NamedKey::ArrowRight, NamedKey::ArrowLeft, NamedKey::ArrowRight] {
        key(&mut a, k, false);
    }
    assert!(a.doc_bars.goal_x.is_none() && a.scroll_goal.is_none());
    assert_eq!(scroll(&a), (0.0, 0.0));
}
