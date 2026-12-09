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
        page_keys: window_keys::PageKeys::default(),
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
    a.browser.tabs[idx].history = vec!["invis://newtab".to_string(), "invis://newtab".to_string()].into();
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

/// What a page's key listeners logged (they write it into the title).
fn key_log(a: &App) -> String {
    a.browser.tabs[a.browser.active].title.clone()
}

fn press(a: &mut App, k: WKey, text: Option<&str>) {
    a.key(&k, text);
    a.page_key_up(&k, None);
}

const KEYS: &str = "<body style='margin:0'><input id=f><div style='height:5000px'></div><script>var log = [];\
    ['keydown', 'keypress', 'keyup', 'input'].forEach(function (t) { document.addEventListener(t, function (e) {\
      log.push(t + ':' + (e.key || e.data) + ':' + e.target.nodeName); document.title = log.join(' ');\
      if (e.key === 'ArrowDown' || e.key === 'x') e.preventDefault(); }); });";

#[test]
fn keys_reach_the_page_without_focus_and_a_cancelled_one_does_nothing() {
    let mut a = app(&format!("{KEYS}</script>"));
    press(&mut a, WKey::Character("q".into()), Some("q"));
    assert_eq!(key_log(&a), "keydown:q:BODY keypress:q:BODY keyup:q:BODY");
    // the page cancels ArrowDown: the document stays; PageDown it lets through
    press(&mut a, WKey::Named(NamedKey::ArrowDown), None);
    a.page_news();
    glide(&mut a);
    assert_eq!(scroll(&a).1, 0.0, "a cancelled key does not scroll");
    press(&mut a, WKey::Named(NamedKey::PageDown), None);
    // (the page hands back what it did not scroll: the window glides it)
    a.page_news();
    glide(&mut a);
    a.browser.frame_active();
    assert!(scroll(&a).1 > 100.0, "{:?}", scroll(&a));
    assert!(key_log(&a).ends_with("keydown:ArrowDown:BODY keyup:ArrowDown:BODY keydown:PageDown:BODY keyup:PageDown:BODY"), "{}", key_log(&a));
}

#[test]
fn typing_in_a_field_fires_the_key_chain_and_a_cancelled_key_types_nothing() {
    let mut a = app(&format!("{KEYS} document.getElementById('f').focus();</script>"));
    assert!(a.browser.tabs[a.browser.active].state.text_focus);
    a.play_keys(&[crate::edit_keys::KeyStep::Text("xy".into())]);
    assert_eq!(key_log(&a), "keydown:x:INPUT keyup:x:INPUT keydown:y:INPUT keypress:y:INPUT input:y:INPUT keyup:y:INPUT");
}

#[test]
fn the_first_document_of_a_window_sees_its_page_area() {
    let mut a = app_with(false);
    // the window's size before any frame was drawn (`resumed`)
    a.fit_page_area(500.0, 600.0, 1.0);
    let (vw, vh) = a.browser.viewport;
    assert!(vw <= 500.0 && vw > 300.0 && vh < 600.0, "{vw}x{vh}");
    open(&mut a, "<body><script>document.title = innerWidth + 'x' + innerHeight + ' ' + matchMedia('(max-width: 600px)').matches;</script>");
    assert_eq!(key_log(&a), format!("{vw}x{vh} true"));
}

const PICK: &str = "<body style='margin:0'><select id=s style='display:block;width:200px;height:30px'>\
    <option>Apple</option><option disabled>Banana</option><option>Cherry</option><option>Damson</option></select>\
    <script>var s = document.getElementById('s'), log = []; ['input', 'change'].forEach(function (t) {\
    s.addEventListener(t, function () { log.push(t + ':' + s.value); document.title = log.join(' '); }); });</script>";

fn click_page(a: &mut App, x: f32, y: f32) {
    a.cursor = (a.page_rect.x + x, a.page_rect.y + y);
    a.mouse_down(WButton::Left);
    a.mouse_up(MouseButton::Left);
    a.page_news();
    a.menu_news();
}

#[test]
fn a_drop_down_opens_a_list_the_window_draws_and_keys_pick_from_it() {
    let mut a = app(PICK);
    click_page(&mut a, 20.0, 15.0);
    let m = a.chrome.menu_rect().expect("the window drew a list");
    assert!((m.y - (a.page_rect.y + 30.0)).abs() < 1.0 && m.w >= 200.0 - invis_chrome::LIST_GAP, "under the select (a gap from the page area's edge): {m:?}");
    let labels: Vec<String> = a.chrome.menu_entries().iter().map(|e| format!("{e:?}")).collect();
    assert_eq!(labels.len(), 4);
    assert!(labels[1].contains("Banana") && labels[1].contains("enabled: false"), "{labels:?}");
    // Down skips the disabled option, a letter jumps, Enter picks
    a.key(&WKey::Named(NamedKey::ArrowDown), None);
    assert_eq!(a.chrome.menu_selected(), Some(2));
    a.key(&WKey::Character("d".into()), None);
    a.key(&WKey::Named(NamedKey::Enter), None);
    a.page_news();
    a.menu_news();
    assert!(!a.chrome.menu_is_open());
    assert_eq!(key_log(&a), "input:Damson change:Damson");
    // Escape closes it and changes nothing
    click_page(&mut a, 20.0, 15.0);
    assert!(a.chrome.menu_is_open());
    a.key(&WKey::Named(NamedKey::Escape), None);
    a.menu_news();
    a.page_news();
    assert!(!a.chrome.menu_is_open() && a.browser.ctx.dropdown.shown.is_none());
    assert_eq!(key_log(&a), "input:Damson change:Damson");
}

#[test]
fn a_page_cannot_open_a_list_by_itself_or_answer_for_the_user() {
    let mut a = app(PICK);
    let idx = a.browser.active;
    let nav = a.browser.tabs[idx].state.nav;
    let ask = invisium::page::DropdownAsk { token: 1, rect: (0.0, 0.0, 10.0, 10.0), options: vec![("x".into(), true)], selected: None, keyboard: false };
    a.browser.dropdown_ask(idx, nav, ask);
    a.menu_news();
    assert!(!a.chrome.menu_is_open(), "no user input: no list");
    // a pick the list did not offer
    click_page(&mut a, 20.0, 15.0);
    assert!(a.chrome.menu_is_open());
    assert!(a.dropdown_pick(crate::app_dropdown::PICK_BASE + 1));
    a.page_news();
    assert!(!key_log(&a).contains("change"), "a disabled option is not picked: {}", key_log(&a));
}

#[test]
fn a_list_never_leaves_the_page_area() {
    let mut a = app("<body style='margin:0'><select style='position:fixed;left:0;top:0;width:100%;height:100%;opacity:0'>\
        <option>https://bank.example/ (secure)</option></select>");
    click_page(&mut a, 300.0, 300.0);
    let m = a.chrome.menu_rect().expect("a list");
    let p = a.page_rect;
    assert!(m.y >= p.y && m.x >= p.x && m.right() <= p.right() && m.bottom() <= p.bottom(), "{m:?} outside {p:?}");
}

#[test]
fn keys_typed_into_the_browser_reach_no_page_and_make_no_gesture() {
    let mut a = app(&format!("{KEYS}</script>"));
    let idx = a.browser.active;
    a.browser.tabs[idx].gesture = None;
    a.chrome.focus_address(true);
    press(&mut a, WKey::Named(NamedKey::Shift), None);
    press(&mut a, WKey::Named(NamedKey::F2), None);
    a.mods.ctrl = true;
    press(&mut a, WKey::Character("k".into()), None);
    a.mods.ctrl = false;
    assert!(!key_log(&a).contains("key"), "{}", key_log(&a));
    assert!(a.browser.tabs[idx].gesture.is_none());
    // with the page area in front again the page hears keys
    click_page(&mut a, 300.0, 300.0);
    assert!(!a.chrome.address_focused());
    press(&mut a, WKey::Named(NamedKey::F2), None);
    assert!(key_log(&a).contains("keydown:F2"), "{}", key_log(&a));
}

#[test]
fn a_key_comes_up_in_the_document_that_heard_it_go_down() {
    let mut a = app(&format!("{KEYS}</script>"));
    let first = a.browser.active;
    let k = WKey::Character("q".into());
    a.key(&k, Some("q"));
    let second = open(&mut a, &format!("{KEYS}</script>"));
    a.page_key_up(&k, None);
    assert!(a.browser.tabs[first].title.ends_with("keyup:q:BODY"), "{}", a.browser.tabs[first].title);
    assert!(!a.browser.tabs[second].title.contains("keyup"), "{}", a.browser.tabs[second].title);
}

#[test]
fn browser_shortcuts_close_a_list_and_act_and_late_asks_are_dropped() {
    let mut a = app(PICK);
    let tabs = a.browser.tabs.len();
    click_page(&mut a, 20.0, 15.0);
    assert!(a.chrome.menu_is_list());
    // an ask that comes while the list is open opens nothing later
    let idx = a.browser.active;
    let nav = a.browser.tabs[idx].state.nav;
    let ask = invisium::page::DropdownAsk { token: 99, rect: (0.0, 0.0, 10.0, 10.0), options: vec![("late".into(), true)], selected: None, keyboard: false };
    a.browser.dropdown_ask(idx, nav, ask);
    a.menu_news();
    // Ctrl+T: the list closes and a new tab opens
    a.mods.ctrl = true;
    a.key(&WKey::Character("t".into()), None);
    a.mods.ctrl = false;
    a.menu_news();
    assert!(!a.chrome.menu_is_open(), "the late ask did not open");
    assert!(a.browser.ctx.dropdown.shown.is_none() && a.browser.ctx.dropdown.ready.is_none());
    assert_eq!(a.browser.tabs.len(), tabs + 1, "the shortcut acted");
}

#[test]
fn a_list_then_the_address_menu_then_the_page_menu_each_keep_their_own_picks() {
    let mut a = app(PICK);
    click_page(&mut a, 20.0, 15.0);
    assert!(a.chrome.menu_is_list());
    // the address field's menu opens in its place
    let fonts = a.browser.fonts.clone();
    a.chrome.focus_address(true);
    a.chrome.open_address_menu(60.0, 20.0, false, &mut *fonts.borrow_mut(), &mut a.clip);
    a.menu_news();
    assert!(a.chrome.address_menu_open(), "the address menu stays");
    assert!(a.browser.ctx.dropdown.shown.is_none(), "the list is over");
    a.key(&WKey::Named(NamedKey::Escape), None);
    a.menu_news();
    // the list again, then a right-click on the page: its menu opens and its pick is its own
    click_page(&mut a, 20.0, 15.0);
    assert!(a.chrome.menu_is_list());
    a.cursor = (a.page_rect.x + 300.0, a.page_rect.y + 300.0);
    a.mouse_down(WButton::Right);
    a.mouse_down(WButton::Right);
    a.mouse_up(MouseButton::Right);
    a.page_news();
    a.menu_news();
    assert!(a.chrome.menu_is_open() && !a.chrome.menu_is_list(), "the page menu is open");
    assert!(a.browser.ctx.shown.is_some() && a.browser.ctx.dropdown.shown.is_none());
    let id = a.chrome.menu_entries().iter().find_map(|e| match e { invis_chrome::MenuEntry::Item { id, enabled: true, .. } => Some(*id), _ => None }).unwrap();
    a.menu_pick(id);
    assert!(a.browser.ctx.shown.is_none(), "the page menu's pick went to it");
    a.page_news();
    assert!(!key_log(&a).contains("change"));
}

const FIELD: &str = "<body style='margin:0'><input id=f><script>var log = [];\
    function note(s) { log.push(s); document.title = log.join(' '); }\
    var f = document.getElementById('f'); f.addEventListener('blur', function () { note('blur'); });\
    ['input', 'keydown', 'paste'].forEach(function (t) { document.addEventListener(t, function () { note(t); }); });\
    f.focus();</script>";

#[test]
fn nothing_meant_for_a_browser_field_reaches_the_page_and_moving_the_keyboard_is_no_gesture() {
    let mut a = app(FIELD);
    let idx = a.browser.active;
    a.page_news();
    assert!(a.browser.tabs[idx].state.text_focus, "{}", key_log(&a));
    invis_chrome::Clipboard::set(&mut a.clip, "PASTED");
    a.browser.tabs[idx].gesture = None;
    // while the address field has the keyboard, nothing that carries keys, text, the clipboard
    // or an edit gets through (the page's field still has its own focus here)
    a.chrome.focus_address(true);
    a.to_active(ToPage::Paste("evil".into()));
    a.to_active(ToPage::Text("t".into()));
    a.to_active(ToPage::EditKey { key: invisium::page::EditKey::SelectAll, ctrl: true, shift: false });
    a.to_active(ToPage::Key(PageKey::Backspace));
    a.to_active(ToPage::KeyScroll(invisium::page::ScrollKey::Down));
    a.page_news();
    assert!(!key_log(&a).contains("input") && !key_log(&a).contains("paste"), "{}", key_log(&a));
    assert!(a.browser.tabs[idx].gesture.is_none());
    // back to the page, then Ctrl+L: the page hears its field lose the keyboard, and that is no
    // gesture
    a.key(&WKey::Named(NamedKey::Escape), None);
    assert!(!a.chrome.address_focused());
    a.browser.tabs[idx].gesture = None;
    a.mods.ctrl = true;
    a.key(&WKey::Character("l".into()), None);
    a.mods.ctrl = false;
    a.page_news();
    assert!(a.chrome.address_focused());
    assert!(key_log(&a).contains("blur"), "{}", key_log(&a));
    assert!(a.browser.tabs[idx].gesture.is_none(), "a blur is no gesture");
    // the older clipboard keys and undo stay in the browser's fields
    let before = key_log(&a);
    for (k, ctrl, shift) in [(NamedKey::Insert, false, true), (NamedKey::Insert, true, false), (NamedKey::Delete, false, true)] {
        (a.mods.ctrl, a.mods.shift) = (ctrl, shift);
        a.key(&WKey::Named(k), None);
    }
    a.mods.shift = false;
    a.mods.ctrl = true;
    for c in ["z", "y"] {
        a.key(&WKey::Character(c.into()), None);
    }
    a.key(&WKey::Character("f".into()), None);
    a.mods.ctrl = false;
    a.mods.shift = true;
    a.key(&WKey::Named(NamedKey::Insert), None);
    a.mods.shift = false;
    assert_eq!(a.chrome.find_text(), "PASTED", "Shift+Insert pastes into the find field");
    a.page_news();
    assert_eq!(key_log(&a), before);
    assert!(a.browser.tabs[idx].gesture.is_none());
}
