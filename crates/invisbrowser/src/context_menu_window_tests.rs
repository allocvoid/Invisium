//! The context menu in a real `App` without a window: presses, keys, the wheel and the timer
//! go through the window's own handlers (`mouse_move`, `mouse_down`, `mouse_up`, `key`).
//! Local material only; the clipboard is the in-memory one.

use super::super::{scroll_drag, App, LoopStats};
use crate::app::Browser;
use crate::context_menu::item::*;
use crate::edit_keys::Clip;
use crate::loader::Sink;
use crate::settings::Settings;
use invis_chrome::{Chrome, ChromeState, Clipboard, MenuEntry, Mods, MouseButton, Theme};
use invisium::draw::{DrawList, Rect};
use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::event::MouseButton as WButton;
use winit::keyboard::{Key as WKey, NamedKey};

const FIELD: &str = "<style>body{margin:0;font-size:14px} .at{position:absolute;display:block;margin:0;left:0;width:300px;height:24px;padding:0;border:0}</style>\
<input class=at id=f value='field text' style='top:10px'>\
<input class=at id=g value='other' style='top:50px'>\
<a class=at id=l href='http://127.0.0.1:1/ok' style='top:100px'>link</a>\
<script>var blurs = 0, downs = 0, wheels = 0, keys = 0; document.getElementById('f').addEventListener('blur', () => blurs++);\
document.addEventListener('mousedown', () => downs++); document.addEventListener('wheel', () => wheels++); document.addEventListener('keydown', () => keys++);</script>";

/// An `App` as `window::run` makes it, without a window; `thread`: pages on a thread of their own.
fn app(thread: bool) -> App {
    let sink: Sink = Arc::new(|_| {});
    let mut browser = Browser::with_settings(sink, Settings::default());
    browser.settings.javascript = true;
    if thread {
        browser.page_wake = Some(Arc::new(|| {}));
    }
    let now = Instant::now();
    let mut a = App {
        stats: LoopStats::default(),
        browser,
        chrome: Chrome::new(Theme::invis()),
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
        page_rect: Rect::ZERO,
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
    };
    a.page_rect = a.chrome.layout(800.0, 600.0);
    a.browser.viewport = (a.page_rect.w, a.page_rect.h);
    a
}

/// Show `html` in a new front tab (laid out), waiting for a page thread if there is one.
fn show(a: &mut App, html: &str) -> usize {
    let b = &mut a.browser;
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    let nav = b.next_nav;
    b.next_nav += 1;
    b.tabs[idx].nav = nav;
    b.install(idx, nav, "https://example.test/page".into(), html.into(), false, false);
    let since = Instant::now();
    while b.tabs[idx].state.nav != nav {
        assert!(since.elapsed() < Duration::from_secs(10), "the page never showed");
        b.poll_pages();
        std::thread::sleep(Duration::from_millis(2));
    }
    b.frame_active();
    if b.tabs[idx].pages.is_thread() {
        settle(a, Duration::from_millis(100));
    }
    a.sync();
    idx
}

/// Let a page thread work and take in what it said, for `d`.
fn settle(a: &mut App, d: Duration) {
    let until = Instant::now() + d;
    while Instant::now() < until {
        a.browser.poll_pages();
        a.page_news();
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A script expression's value in the front page (pages on this thread only).
fn eval(a: &mut App, code: &str) -> String {
    let idx = a.browser.active;
    let page = &mut a.browser.tabs[idx].pages.host().expect("a host on this thread").page.as_mut().expect("a page").page;
    page.eval(&format!("document.title = String({code});"));
    page.title.clone()
}

/// The window point of page point (x, y).
fn at(a: &App, x: f32, y: f32) -> (f32, f32) {
    (a.page_rect.x + x, a.page_rect.y + y)
}

fn right_click(a: &mut App, x: f32, y: f32, shift: bool) {
    let (wx, wy) = at(a, x, y);
    a.mouse_move(wx, wy);
    a.mods.shift = shift;
    a.mouse_down(WButton::Right);
    a.mouse_up(MouseButton::Right);
    a.mods.shift = false;
    a.page_news();
}

/// The window point of the middle of the open menu's item `id`.
fn row(a: &App, id: u32) -> (f32, f32) {
    let m = a.chrome.menu_rect().expect("a menu");
    let mut y = m.y + 4.0;
    for e in a.chrome.menu_entries() {
        match e {
            MenuEntry::Item { id: i, .. } if *i == id => return (m.x + 20.0, y + 14.0),
            MenuEntry::Item { .. } => y += 28.0,
            MenuEntry::Separator => y += 9.0,
        }
    }
    panic!("no item {id} in {:?}", a.chrome.menu_entries());
}

/// Press and release the left button on item `id` of the open menu.
fn click_item(a: &mut App, id: u32) {
    let (x, y) = row(a, id);
    a.mouse_move(x, y);
    a.mouse_down(WButton::Left);
    a.mouse_up(MouseButton::Left);
    a.page_news();
}

fn ids(a: &App) -> Vec<u32> {
    a.chrome.menu_entries().iter().filter_map(|e| if let MenuEntry::Item { id, .. } = e { Some(*id) } else { None }).collect()
}

#[test]
fn field_items_picked_with_the_mouse_edit_the_field_and_the_page_hears_no_press_or_blur() {
    let mut a = app(false);
    show(&mut a, FIELD);
    right_click(&mut a, 10.0, 20.0, false);
    assert!(a.chrome.menu_is_open() && ids(&a).contains(&SELECT_ALL_FIELD), "{:?}", a.chrome.menu_entries());
    let downs = eval(&mut a, "downs");
    click_item(&mut a, SELECT_ALL_FIELD);
    assert!(!a.chrome.menu_is_open());
    right_click(&mut a, 10.0, 20.0, false);
    click_item(&mut a, COPY_FIELD);
    assert_eq!(a.clip.get().as_deref(), Some("field text"));
    right_click(&mut a, 10.0, 20.0, false);
    click_item(&mut a, CUT_FIELD);
    assert_eq!(eval(&mut a, "document.getElementById('f').value"), "");
    a.clip.set("pasted");
    right_click(&mut a, 10.0, 20.0, false);
    click_item(&mut a, PASTE);
    assert_eq!(eval(&mut a, "document.getElementById('f').value"), "pasted");
    // the field, not the document, was edited; the field kept the keyboard throughout
    assert_eq!(eval(&mut a, "getSelection().toString().length"), "0");
    assert_eq!(eval(&mut a, "document.getElementById('g').value"), "other");
    assert_eq!(eval(&mut a, "blurs"), "0");
    // the presses on the menu items: none reached the page (each right click is one)
    assert_eq!(eval(&mut a, "downs").parse::<u32>().unwrap(), downs.parse::<u32>().unwrap() + 3);
}

#[test]
fn while_the_menu_is_open_no_pointer_wheel_or_key_reaches_the_page() {
    let mut a = app(false);
    show(&mut a, FIELD);
    right_click(&mut a, 10.0, 110.0, false);
    assert_eq!(ids(&a), vec![OPEN_LINK, COPY_LINK]);
    let before = (eval(&mut a, "downs"), eval(&mut a, "blurs"), eval(&mut a, "keys"));
    // moves anywhere, keys that would type or scroll
    let (wx, wy) = at(&a, 500.0, 400.0);
    a.mouse_move(wx, wy);
    assert!(a.menu_wheel(), "the wheel goes nowhere while it is open");
    a.key(&WKey::Character("x".into()), Some("x"));
    a.key(&WKey::Named(NamedKey::PageDown), None);
    a.key(&WKey::Named(NamedKey::ArrowDown), None);
    assert!(a.chrome.menu_is_open() && a.chrome.menu_selected().is_some(), "the arrow moved in the menu");
    // a press outside closes it, and that press goes nowhere else
    a.mouse_down(WButton::Left);
    a.mouse_up(MouseButton::Left);
    assert!(!a.chrome.menu_is_open());
    assert_eq!((eval(&mut a, "downs"), eval(&mut a, "blurs"), eval(&mut a, "keys")), before);
    assert!(!a.menu_wheel());
    // the menu key opens it again, with the first item highlighted; Escape closes it
    a.key(&WKey::Named(NamedKey::ContextMenu), None);
    assert!(a.chrome.menu_is_open() && a.chrome.menu_selected().is_some());
    a.key(&WKey::Named(NamedKey::Escape), None);
    assert!(!a.chrome.menu_is_open());
}

#[test]
fn a_late_shift_answer_never_changes_the_open_menu() {
    let mut a = app(true);
    // the page stays busy in its handler of the Shift press, then answers
    show(&mut a, &format!("{FIELD}<script>document.addEventListener('mousedown', e => {{ if (e.shiftKey) {{ const t = Date.now(); while (Date.now() - t < 700) {{}} }} }});</script>"));
    let answers = a.browser.ctx.answers;
    right_click(&mut a, 10.0, 110.0, true);
    assert!(!a.chrome.menu_is_open(), "the window does not wait, and opens nothing yet");
    let since = Instant::now();
    while !a.chrome.menu_is_open() {
        assert!(since.elapsed() < Duration::from_secs(5), "the window's own menu never opened");
        a.menu_due();
        settle(&mut a, Duration::from_millis(5));
    }
    assert!(since.elapsed() >= Duration::from_millis(150), "{:?}", since.elapsed());
    let (rows, rect) = (a.chrome.menu_entries().to_vec(), a.chrome.menu_rect());
    assert!(ids(&a).contains(&RELOAD) && !ids(&a).contains(&OPEN_LINK), "{rows:?}");
    // the answer (with the link) arrives later: the menu stays exactly as it was
    while a.browser.ctx.answers == answers {
        assert!(since.elapsed() < Duration::from_secs(10), "the answer never arrived");
        settle(&mut a, Duration::from_millis(10));
        a.menu_due();
    }
    settle(&mut a, Duration::from_millis(50));
    assert_eq!((a.chrome.menu_entries().to_vec(), a.chrome.menu_rect()), (rows, rect));
}

#[test]
fn a_quick_shift_answer_opens_one_menu_with_it() {
    let mut a = app(false);
    show(&mut a, FIELD);
    right_click(&mut a, 10.0, 110.0, true);
    assert_eq!(ids(&a), vec![OPEN_LINK, COPY_LINK]);
    let rows = a.chrome.menu_entries().to_vec();
    assert_eq!(a.menu_due(), None);
    a.page_news();
    assert_eq!(a.chrome.menu_entries(), &rows[..]);
}

#[test]
fn a_press_or_a_key_after_the_right_click_forgets_the_question() {
    for later in ["nothing", "press", "key"] {
        let mut a = app(true);
        show(&mut a, &format!("{FIELD}<script>document.addEventListener('contextmenu', () => {{ const t = Date.now(); while (Date.now() - t < 300) {{}} }});</script>"));
        let answers = a.browser.ctx.answers;
        right_click(&mut a, 10.0, 110.0, false);
        if later == "press" {
            let (wx, wy) = at(&a, 500.0, 400.0);
            a.mouse_move(wx, wy);
            a.mouse_down(WButton::Left);
            a.mouse_up(MouseButton::Left);
        } else if later == "key" {
            a.key(&WKey::Character("q".into()), Some("q"));
        }
        let since = Instant::now();
        while a.browser.ctx.answers == answers {
            assert!(since.elapsed() < Duration::from_secs(10), "the answer never arrived");
            settle(&mut a, Duration::from_millis(10));
        }
        settle(&mut a, Duration::from_millis(30));
        assert_eq!(a.chrome.menu_is_open(), later == "nothing", "after {later}");
    }
}

#[test]
fn the_menu_closes_when_its_document_goes() {
    let mut a = app(false);
    show(&mut a, FIELD);
    right_click(&mut a, 10.0, 110.0, false);
    assert!(a.chrome.menu_is_open());
    let idx = a.browser.active;
    a.browser.tabs[idx].nav += 1;
    assert!(a.menu_news());
    assert!(!a.chrome.menu_is_open());
}
