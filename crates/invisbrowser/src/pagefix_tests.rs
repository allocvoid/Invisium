//! Faults found by driving the real window (ROUND5 PAGEFIX): redraws after script that runs
//! outside input, inline handlers, keys, the first viewport, same-document history, `select`.

use crate::app::Browser;
use crate::loader::{NetEvent, Sink};
use crate::msg::{FromPage, ToPage};
use crate::settings::Settings;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};

/// A browser with default settings and scripting on; nothing reaches the network.
pub(crate) fn browser() -> (Browser, Receiver<NetEvent>) {
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let sink: Sink = Arc::new(move |ev| {
        let _ = tx.lock().unwrap().send(ev);
    });
    let mut b = Browser::with_settings(sink, Settings::default());
    b.settings.javascript = true;
    b.viewport = (400.0, 300.0);
    (b, rx)
}

/// A tab showing `html` at an https address, as if it had been fetched, laid out and drawn.
pub(crate) fn tab_with(b: &mut Browser, html: &str) -> usize {
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    let nav = b.next_nav;
    b.next_nav += 1;
    b.tabs[idx].nav = nav;
    b.install(idx, nav, "https://example.test/page".into(), html.into(), false, false);
    b.frame_active();
    b.frame_active();
    idx
}

/// Send `msg` straight to the tab's host and return what it said.
pub(crate) fn host_says(b: &mut Browser, idx: usize, msg: ToPage) -> Vec<FromPage> {
    let h = b.tabs[idx].pages.host().expect("an in-process host");
    h.send(msg);
    h.take_output()
}

fn tick(now_ms: f64) -> ToPage {
    ToPage::Tick { now_ms, frame: false, active: true, force: false }
}

fn redraws(out: &[FromPage]) -> usize {
    out.iter().filter(|m| matches!(m, FromPage::Redraw)).count()
}

#[test]
fn a_change_made_only_by_a_timer_asks_for_a_picture() {
    let (mut b, _rx) = browser();
    let idx = tab_with(
        &mut b,
        "<body><p id=p>start</p><script>setTimeout(function () { document.getElementById('p').textContent = 'later'; Promise.resolve().then(function () { document.body.style.background = 'red'; }); }, 100000);</script>",
    );
    let out = host_says(&mut b, idx, tick(1.0e7));
    assert_eq!(redraws(&out), 1, "the timer changed the document: the window must draw it");
    // drawn: nothing more to say
    b.frame_active();
    let out = host_says(&mut b, idx, tick(1.0e7 + 100.0));
    assert!(out.is_empty(), "{} messages from an idle page", out.len());
}

#[test]
fn a_timer_that_changes_nothing_asks_for_no_picture() {
    let (mut b, _rx) = browser();
    let idx = tab_with(&mut b, "<body><p id=p>start</p><script>var n = 0; setInterval(function () { n++; }, 100000);</script>");
    for i in 1..20 {
        let out = host_says(&mut b, idx, tick(1.0e7 + i as f64 * 200000.0));
        assert_eq!(redraws(&out), 0, "a timer that changed nothing woke the window");
    }
}

#[test]
fn a_scroll_made_by_a_timer_asks_for_a_picture() {
    let (mut b, _rx) = browser();
    let idx = tab_with(&mut b, "<body style='height: 5000px'><script>setTimeout(function () { window.scrollTo(0, 700); }, 100000);</script>");
    let out = host_says(&mut b, idx, tick(1.0e7));
    assert_eq!(redraws(&out), 1);
}

fn doc(nav: u64, html: &str) -> crate::msg::LoadDoc {
    crate::msg::LoadDoc { nav, url: "https://example.test/".into(), html: html.into(), internal: false, served_local: false, scripting: true, dark: false, load_images: true, show_now: true, referrer_policy: None }
}

const SEE_SIZE: &str = "<body><script>document.title = innerWidth + 'x' + innerHeight + ' ' + document.documentElement.clientWidth + ' ' + matchMedia('(max-width: 600px)').matches;</script>";

#[test]
fn a_document_loaded_while_a_frame_is_out_starts_with_the_latest_page_area() {
    use crate::pagethread::PageThread;
    use std::time::{Duration, Instant};
    let net = Arc::new(invisium_net::NetService::new(Settings::default().net_config()));
    let mut t = PageThread::spawn(7, net, Instant::now(), Arc::new(|| {}), None).expect("a page thread");
    t.send(ToPage::Viewport { w: 1200.0, h: 700.0, raster_scale: 1.0 });
    // a frame is out: a new page area waits for it ... unless a document comes
    t.send(ToPage::Tick { now_ms: 0.0, frame: true, active: true, force: false });
    t.send(ToPage::Viewport { w: 500.0, h: 400.0, raster_scale: 1.0 });
    t.send(ToPage::Load(Box::new(doc(1, SEE_SIZE))));
    let until = Instant::now() + Duration::from_secs(10);
    let mut title = String::new();
    while title.is_empty() {
        assert!(Instant::now() < until, "no title");
        for m in t.poll() {
            if let FromPage::State(s) = m {
                title = s.title;
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(title, "500x400 500 true");
    assert!(t.shutdown(Duration::from_secs(1)));
}

const FRAG: &str = "<body style='margin:0'><a href='#s' style='display:block;height:40px'>to s</a><div style='height:2000px'></div>\
    <div id=s style='height:3000px'>s</div><script>var log = []; addEventListener('popstate', function () { log.push('pop'); document.title = log.join(' '); });\
    addEventListener('hashchange', function () { log.push('hash'); document.title = log.join(' '); });</script>";

fn click(b: &mut Browser, idx: usize, x: f32, y: f32) {
    use crate::msg::Pointer;
    use invisium::page::PointerButton;
    b.to_page(idx, ToPage::Pointer(Pointer::Down { x, y, button: PointerButton::Primary }));
    b.to_page(idx, ToPage::Pointer(Pointer::Up { x, y, button: PointerButton::Primary, new_tab: false }));
}

#[test]
fn a_fragment_link_adds_an_entry_and_back_and_forward_stay_in_the_document() {
    let (mut b, _rx) = browser();
    let idx = tab_with(&mut b, FRAG);
    let nav = b.tabs[idx].nav;
    click(&mut b, idx, 10.0, 10.0);
    let t = &b.tabs[idx];
    assert_eq!((t.history.len(), t.pos, t.url.as_str()), (2, 1, "https://example.test/page#s"));
    assert!(t.state.scroll.1 >= 2000.0, "{:?}", t.state.scroll);
    assert!(b.chrome_state().can_back);
    b.back(idx);
    let t = &b.tabs[idx];
    assert_eq!((t.nav, t.pos, t.url.as_str(), t.doc_pending), (nav, 0, "https://example.test/page", false), "no load");
    assert_eq!(t.state.scroll.1, 0.0);
    b.forward(idx);
    let t = &b.tabs[idx];
    assert_eq!((t.nav, t.pos, t.url.as_str()), (nav, 1, "https://example.test/page#s"));
    assert!(t.state.scroll.1 >= 2000.0);
    assert_eq!(t.title, "hash pop hash pop hash");
}

#[test]
fn a_page_cannot_flood_the_history_or_leave_its_origin() {
    let (mut b, _rx) = browser();
    let idx = tab_with(&mut b, "<body><script>for (var i = 0; i < 500; i++) history.pushState(null, '', '/p' + i);</script>");
    let t = &b.tabs[idx];
    assert_eq!(t.history.len(), crate::tab_history::MAX_ENTRIES, "pushes without a user action are bounded");
    assert_eq!(t.url, "https://example.test/p499", "the address bar follows the last one");
    let nav = t.nav;
    // what a page could claim by itself: another origin, an internal page, an old document
    for (n, url) in [(nav, "https://other.test/"), (nav, "invis://settings"), (nav - 1, "https://example.test/old")] {
        b.same_doc(idx, n, invisium::page::SameDocNav { url: url.into(), sid: 900, from: 0, replace: false }, true, 0);
    }
    let t = &b.tabs[idx];
    assert_eq!((t.history.len(), t.url.as_str()), (crate::tab_history::MAX_ENTRIES, "https://example.test/p499"));
}

fn key_down(b: &mut Browser, idx: usize, key: &str, code: &str) {
    let k = invisium::page::KeyIn { key: key.into(), code: code.into(), repeat: false, location: 0 };
    b.to_page(idx, ToPage::KeyDown { key: k.clone(), text: None });
    b.to_page(idx, ToPage::KeyUp(k));
}

/// A tab with a page before the test document in its history.
fn tab_after_another(b: &mut Browser, html: &str) -> usize {
    let idx = tab_with(b, html);
    let t = &mut b.tabs[idx];
    t.history.insert(0, "https://example.test/before".into());
    t.pos += 1;
    idx
}

#[test]
fn entries_a_page_adds_without_the_user_do_not_keep_back_from_leaving() {
    let (mut b, _rx) = browser();
    let idx = tab_after_another(
        &mut b,
        "<body style='margin:0'><div style='height:300px'></div><script>var k = 0;\
         addEventListener('keydown', function () { for (var i = 0; i < 64; i++) history.pushState(null, '', '/k' + (k++)); });\
         addEventListener('click', function () { for (var i = 0; i < 3; i++) history.pushState(null, '', '/c' + (k++)); });</script>",
    );
    // Alt alone (as Alt+Left sends it) is no user action: Back still leaves at once
    key_down(&mut b, idx, "Alt", "AltLeft");
    assert!(b.tabs[idx].history.len() > 2);
    assert_eq!(b.back_target(idx), Some(0), "Back leaves the page");
    // a click credits one entry, not three
    click(&mut b, idx, 10.0, 10.0);
    let t = &b.tabs[idx];
    // (past the bound for unprompted entries, the two others only rewrite the click's entry)
    let at_click = t.history.iter().position(|u| u.ends_with("/c66")).unwrap_or_else(|| panic!("the click's entry: {:?}", t.history));
    assert_eq!(at_click, t.history.len() - 1);
    // the entries the key added belong to the document's own entry: Back goes there
    assert_eq!(b.back_target(idx), Some(1), "Back goes to where the user was before the click");
    b.back(idx);
    assert_eq!((b.tabs[idx].pos, b.tabs[idx].doc_pending), (1, false));
    assert_eq!(b.back_target(idx), Some(0));
    b.back(idx);
    assert_eq!((b.tabs[idx].pos, b.tabs[idx].doc_pending), (0, true), "the second Back leaves");
}

#[test]
fn the_window_parses_and_cleans_a_same_document_address() {
    let (mut b, _rx) = browser();
    let idx = tab_with(&mut b, "<body>");
    let nav = b.tabs[idx].state.nav;
    let n = invisium::page::SameDocNav { url: "https://EXAMPLE.test/a/../b\u{202E}c\u{7}d".into(), sid: 1, from: 0, replace: false };
    b.same_doc(idx, nav, n, false, 0);
    let t = &b.tabs[idx];
    assert_eq!(t.url, "https://example.test/b%E2%80%AEc%07d");
    assert_eq!(t.history.last().unwrap(), &t.url);
    assert_eq!(crate::app_history::shown_form("a\u{202E}b\u{2066}c\u{200F}d\ne"), "abcde");
}

#[test]
fn a_navigation_that_became_a_download_leaves_same_document_history_working() {
    let (mut b, _rx) = browser();
    let idx = tab_with(&mut b, FRAG);
    let shown = b.tabs[idx].state.nav;
    // a link was followed and turned out to be a file: the tab is handed back to the document
    // it shows (`a_navigation_that_became_a_download_hands_the_tab_back_to_its_document`)
    click(&mut b, idx, 10.0, 10.0);
    assert_eq!(b.tabs[idx].history.len(), 2, "the fragment link still adds its entry");
    b.back(idx);
    let t = &b.tabs[idx];
    assert_eq!((t.pos, t.doc_pending, t.state.nav), (0, false, shown), "Back stays in the document");
    // something the document said before it heard of that move does not count
    let n = invisium::page::SameDocNav { url: "https://example.test/stale".into(), sid: 9, from: 1, replace: true };
    b.same_doc(idx, shown, n, false, 0);
    assert_eq!(b.tabs[idx].url, "https://example.test/page");
}

#[test]
fn history_back_from_script_moves_but_never_onto_an_internal_page() {
    let (mut b, _rx) = browser();
    let idx = tab_with(&mut b, &format!("{FRAG}<script>setTimeout(function () {{ history.back(); }}, 100000);</script>"));
    click(&mut b, idx, 10.0, 10.0);
    assert_eq!(b.tabs[idx].pos, 1);
    b.to_page(idx, tick(1.0e7));
    let t = &b.tabs[idx];
    assert_eq!((t.pos, t.url.as_str(), t.doc_pending), (0, "https://example.test/page", false));
    // the entry before is an internal page: history.back() goes nowhere
    let idx = tab_with(&mut b, "<body><script>setTimeout(function () { history.back(); }, 100000);</script>");
    let t = &mut b.tabs[idx];
    t.history.insert(0, "invis://settings".into());
    t.pos += 1;
    b.to_page(idx, tick(1.0e7));
    assert_eq!((b.tabs[idx].pos, b.tabs[idx].doc_pending), (1, false));
}

#[test]
fn a_change_a_worker_makes_after_the_frame_asks_for_a_picture() {
    let (mut b, _rx) = browser();
    let idx = tab_with(
        &mut b,
        "<body><p id=p>start</p><script>var w = new Worker(URL.createObjectURL(new Blob(['onmessage = function (e) { postMessage(e.data + 1); };'])));\
         w.onmessage = function (e) { document.getElementById('p').textContent = document.title = 'worker ' + e.data; };\
         setTimeout(function () { document.body.style.background = 'red'; w.postMessage(1); }, 100000);</script>",
    );
    // the timer changes the document (asked for) and asks the worker; no frame yet
    let out = host_says(&mut b, idx, tick(1.0e7));
    assert_eq!(redraws(&out), 1);
    std::thread::sleep(std::time::Duration::from_millis(300));
    // the frame is made, then the worker's answer changes the document again
    let frame = ToPage::Tick { now_ms: 1.0e7 + 16.0, frame: true, active: true, force: false };
    let out = host_says(&mut b, idx, frame);
    let h = b.tabs[idx].pages.host().unwrap();
    assert_eq!(h.page.as_ref().unwrap().page.title, "worker 2", "the worker answered within the frame's message");
    assert!(h.page.as_ref().unwrap().page.needs_update());
    assert_eq!(redraws(&out), 1, "the change after the frame must be drawn");
}

#[test]
fn a_timer_that_only_paints_a_canvas_asks_for_a_picture() {
    let (mut b, _rx) = browser();
    let idx = tab_with(
        &mut b,
        "<body><canvas id=c width=50 height=50></canvas><script>setTimeout(function () {\
         var g = document.getElementById('c').getContext('2d'); g.fillStyle = 'red'; g.fillRect(0, 0, 50, 50); }, 100000);</script>",
    );
    let out = host_says(&mut b, idx, tick(1.0e7));
    assert_eq!(redraws(&out), 1, "new canvas pixels must be drawn");
}

// ---------------------------------------------------------------- fix round 2

/// Tab `idx` now shows `html` from `url`, as a finished navigation would leave it (the
/// address is a `data:` one: nothing is fetched from anywhere).
pub(crate) fn shown_now(b: &mut Browser, idx: usize, url: &str, html: &str) {
    let nav = b.tabs[idx].nav;
    let t = &mut b.tabs[idx];
    t.doc_pending = false;
    t.doc_handle = None;
    b.install(idx, nav, url.into(), html.into(), false, false);
    b.frame_active();
    b.frame_active();
}

#[test]
fn a_page_cannot_undo_the_users_back_within_its_document() {
    let (mut b, _rx) = browser();
    let idx = tab_after_another(&mut b, &format!("{FRAG}<script>addEventListener('popstate', function () {{ history.go(1); history.forward(); }});</script>"));
    click(&mut b, idx, 10.0, 10.0);
    assert_eq!(b.tabs[idx].pos, 2);
    b.back(idx);
    assert_eq!((b.tabs[idx].pos, b.tabs[idx].doc_pending), (1, false), "the popstate handler did not take the user forward again");
    assert_eq!(b.back_target(idx), Some(0), "the next Back leaves");
}

#[test]
fn a_page_that_goes_forward_when_back_returns_to_it_does_not_trap_back() {
    let (mut b, _rx) = browser();
    // A sends the tab on to B; each time A is shown it tries to go forward again
    let a = "<body><script>history.forward(); setTimeout(function () { history.forward(); }, 100000);</script>";
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    b.navigate(idx, "data:text/html,a", true, None);
    shown_now(&mut b, idx, "data:text/html,a", a);
    b.navigate(idx, "data:text/html,b", true, None);
    shown_now(&mut b, idx, "data:text/html,b", "<body>b");
    let back_to = b.back_target(idx).expect("an entry for A");
    b.back(idx);
    shown_now(&mut b, idx, "data:text/html,a", a);
    b.to_page(idx, tick(1.0e7));
    let t = &b.tabs[idx];
    assert_eq!((t.pos, t.doc_pending, t.url.as_str()), (back_to, false, "data:text/html,a"), "A stays: its history.forward() was ignored");
}

#[test]
fn script_traversals_without_the_user_are_rate_limited() {
    let (mut b, _rx) = browser();
    let idx = tab_with(&mut b, "<body><script>for (var i = 0; i < 8; i++) history.pushState(null, '', '/p' + i);\
        setInterval(function () { history.back(); }, 1000);</script>");
    assert_eq!(b.tabs[idx].pos, 8);
    for i in 1..=8 {
        b.to_page(idx, tick(1.0e7 + i as f64 * 2000.0));
    }
    let moved = 8 - b.tabs[idx].pos;
    assert_eq!(moved, crate::app_history::MAX_SCRIPT_MOVES as usize, "at most this many moves without the user in a while");
}

#[test]
fn skip_marks_live_with_their_entries() {
    let (mut b, _rx) = browser();
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    b.navigate(idx, "data:text/html,a", true, None);
    // A adds entries by itself (marked: Back passes over them), then the page goes back to
    // its first entry and on to another document: the entries and their marks go
    shown_now(&mut b, idx, "data:text/html,a", "<body><script>for (var i = 0; i < 20; i++) history.pushState(null, '', '#p' + i);</script>");
    let first = b.tabs[idx].pos - 20;
    b.tabs[idx].pos = first;
    b.navigate(idx, "data:text/html,c", true, None);
    shown_now(&mut b, idx, "data:text/html,c", "<body>c");
    let t = &b.tabs[idx];
    assert_eq!((t.pos, t.history.len()), (first + 1, first + 2));
    assert_eq!(b.back_target(idx), Some(first), "Back goes to A, not past it");
    assert_eq!(t.history.marked(), 1, "only A's own entry keeps its mark: none is left of the entries that went");
    // a mark names its document: one of another document is never traversed in this one
    let shown = t.state.nav;
    let t = &mut b.tabs[idx];
    t.history.set_mark(first, Some(crate::tab_history::DocMark { nav: shown + 1, sid: 1, skip: false }));
    t.history.set_mark(first + 1, Some(crate::tab_history::DocMark { nav: shown, sid: 0, skip: false }));
    assert!(!b.traverse_same_doc(idx, first), "entry of another document: a load, not a traversal");
}

#[test]
fn the_old_document_is_not_heard_once_a_new_one_is_on_its_way() {
    let (mut b, _rx) = browser();
    let idx = tab_after_another(&mut b, FRAG);
    let shown = b.tabs[idx].state.nav;
    // a new navigation's bytes came: it is no longer pending, the old document is still shown
    b.tabs[idx].nav = shown + 7;
    b.tabs[idx].doc_pending = false;
    let n = invisium::page::SameDocNav { url: "https://example.test/page#late".into(), sid: 5, from: 0, replace: false };
    b.same_doc(idx, shown, n, false, 0);
    b.history_go(idx, shown, -1);
    let t = &b.tabs[idx];
    assert_eq!((t.history.len(), t.pos), (2, 1), "neither a new entry nor a move from the old document");
}

#[test]
fn a_navigation_that_became_a_download_hands_the_tab_back_to_its_document() {
    let (mut b, _rx) = browser();
    let idx = tab_with(&mut b, FRAG);
    let shown = b.tabs[idx].state.nav;
    let id = b.tabs[idx].id;
    b.tabs[idx].nav = shown + 5;
    b.tabs[idx].doc_pending = true;
    let started = crate::loader::DownloadUpdate::Started { name: "f".into(), path: std::path::PathBuf::from("never-written"), total: None };
    b.on_net(NetEvent::Download { tab: id, nav: shown + 5, id: 77, update: started });
    assert_eq!((b.tabs[idx].nav, b.tabs[idx].doc_pending), (shown, false));
    click(&mut b, idx, 10.0, 10.0);
    assert_eq!(b.tabs[idx].history.len(), 2, "the fragment link still adds its entry");
}

#[test]
fn a_credit_is_the_documents_short_lived_and_not_earned_by_auto_repeat() {
    let (mut b, _rx) = browser();
    let idx = tab_with(&mut b, "<body><script>addEventListener('keydown', function () { history.pushState(null, '', '/k' + Math.random()); });</script>");
    let nav = b.tabs[idx].state.nav;
    let k = invisium::page::KeyIn { key: "a".into(), code: "KeyA".into(), repeat: true, location: 0 };
    b.to_page(idx, ToPage::KeyDown { key: k, text: None });
    assert_eq!(b.back_target(idx), None, "an auto-repeat earned nothing: the entry is skipped");
    // a credit another document earned does not count here, nor one that is too old
    b.history_credit(idx, &ToPage::Pointer(crate::msg::Pointer::Up { x: 1.0, y: 1.0, button: invisium::page::PointerButton::Primary, new_tab: false }));
    let n = |s: &str| invisium::page::SameDocNav { url: format!("https://example.test/{s}"), sid: 50, from: 0, replace: false };
    b.tabs[idx].nav = nav + 1;
    b.same_doc(idx, nav + 1, n("other"), true, 0);
    b.tabs[idx].nav = nav;
    b.history_credit(idx, &ToPage::Pointer(crate::msg::Pointer::Up { x: 1.0, y: 1.0, button: invisium::page::PointerButton::Primary, new_tab: false }));
    b.tabs[idx].same_doc.age_for_test(std::time::Duration::from_secs(5));
    b.same_doc(idx, nav, n("old"), true, 0);
    assert_eq!(b.back_target(idx), None, "no entry so far was the user's");
}

#[test]
fn a_blur_or_a_wheel_is_no_user_action_on_the_page_side() {
    let (mut b, _rx) = browser();
    let idx = tab_with(&mut b, "<body><input id=f><script>var f = document.getElementById('f');\
        f.addEventListener('blur', function () { history.pushState(null, '', '/blurred'); }); f.focus();</script>");
    let out = host_says(&mut b, idx, ToPage::Key(crate::msg::PageKey::Blur));
    let user = out.iter().find_map(|m| match m {
        FromPage::SameDoc { user, .. } => Some(*user),
        _ => None,
    });
    assert_eq!(user, Some(false), "the browser taking the keyboard is not the user acting on the page");
}

// ---------------------------------------------------------------- fix round 3

/// (a scheme the network stack refuses at once: nothing is fetched from anywhere)
const L: &str = "x-test://h";

/// A tab that went through `x`, then `a` (showing `a_html`), then `b`: history [x, a, b].
fn x_a_b(b: &mut Browser, a_html: &str) -> usize {
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    for (path, html) in [("/x", "<body>x"), ("/a", a_html), ("/b", "<body>b")] {
        b.navigate(idx, &format!("{L}{path}"), true, None);
        shown_now(b, idx, &format!("{L}{path}"), html);
    }
    idx
}

fn urls(b: &Browser, idx: usize) -> Vec<String> {
    let t = &b.tabs[idx];
    (0..t.history.len()).map(|i| t.history[i].trim_start_matches(L).to_string()).collect()
}

fn user_back_to_a(b: &mut Browser, idx: usize, a_html: &str) {
    b.back(idx);
    assert_eq!(b.tabs[idx].pos, 2, "Back goes to a");
    shown_now(b, idx, &format!("{L}/a"), a_html);
}

#[test]
fn a_page_that_sends_back_to_where_the_user_came_from_while_loading_replaces_itself() {
    for a in [
        format!("<body><script>location = '{L}/b';</script>"),
        format!("<body><script>addEventListener('load', function () {{ location.assign('{L}/b'); }});</script>"),
        format!("<body><script>addEventListener('pageshow', function () {{ location.href = '{L}/b'; }});</script>"),
    ] {
        let (mut b, _rx) = browser();
        let idx = x_a_b(&mut b, "<body>a");
        user_back_to_a(&mut b, idx, &a);
        assert!(b.tabs[idx].doc_pending, "{a}: sent on");
        shown_now(&mut b, idx, &format!("{L}/b"), "<body>b");
        assert_eq!((urls(&b, idx), b.tabs[idx].pos), (vec!["invis://newtab".into(), "/x".into(), "/b".into(), "/b".into()], 2), "{a}: a's entry was replaced");
        assert_eq!(b.back_target(idx), Some(1), "{a}: one Back leaves");
    }
}

#[test]
fn a_page_that_sends_on_by_itself_after_loading_is_stepped_over() {
    let a = format!("<body><script>setTimeout(function () {{ location = '{L}/b'; }}, 100000);</script>");
    let (mut b, _rx) = browser();
    let idx = x_a_b(&mut b, "<body>a");
    user_back_to_a(&mut b, idx, &a);
    b.to_page(idx, tick(1.0e7));
    assert_eq!((urls(&b, idx), b.tabs[idx].pos), (vec!["invis://newtab".into(), "/x".into(), "/a".into(), "/b".into()], 3));
    shown_now(&mut b, idx, &format!("{L}/b"), "<body>b");
    assert_eq!(b.back_target(idx), Some(1), "Back passes over a");
    // location.replace after load replaces; reload() adds nothing
    for script in ["location.replace('/b')", "location.reload()"] {
        let (mut b, _rx) = browser();
        let idx = x_a_b(&mut b, "<body>a");
        user_back_to_a(&mut b, idx, &format!("<body><script>setTimeout(function () {{ {script}; }}, 100000);</script>"));
        b.to_page(idx, tick(1.0e7));
        let t = &b.tabs[idx];
        assert_eq!((t.history.len(), t.pos, t.doc_pending), (4, 2, true), "{script}: on its way, in a's entry");
    }
}

#[test]
fn a_page_that_sends_on_from_popstate_or_a_frame_does_not_trap_back() {
    // popstate after the user's own Back within the page: no activation, the entry is passed over
    let a = format!("<body style='margin:0'><a href='#s' style='display:block;height:40px'>s</a><div style='height:3000px'></div>\
        <script>addEventListener('popstate', function () {{ location = '{L}/b'; }});</script>");
    let (mut b, _rx) = browser();
    let idx = x_a_b(&mut b, "<body>a");
    user_back_to_a(&mut b, idx, &a);
    click(&mut b, idx, 10.0, 10.0);
    assert_eq!(b.tabs[idx].pos, 3, "the fragment entry");
    b.back(idx);
    shown_now(&mut b, idx, &format!("{L}/b"), "<body>b");
    assert_eq!(urls(&b, idx), ["invis://newtab", "/x", "/a", "/b"]);
    assert_eq!(b.back_target(idx), Some(1), "Back passes over a");
    // a frame cannot send the top document anywhere
    let (mut b, _rx) = browser();
    let top = format!("<body><script>addEventListener('message', function (e) {{ document.title = e.data; }});</script>\
        <iframe srcdoc=\"<script>try {{ top.location = '{L}/b'; }} catch (e) {{}} parent.postMessage('ran', '*');</script>\"></iframe>");
    let idx = x_a_b(&mut b, "<body>a");
    user_back_to_a(&mut b, idx, &top);
    for i in 0..4 {
        b.to_page(idx, tick(1.0e7 + i as f64 * 100.0));
        b.frame_active();
    }
    assert_eq!(b.tabs[idx].title, "ran", "the frame's script ran");
    assert_eq!((urls(&b, idx), b.tabs[idx].pos, b.tabs[idx].doc_pending), (vec!["invis://newtab".into(), "/x".into(), "/a".into(), "/b".into()], 2, false));
}

#[test]
fn a_link_whose_handler_sets_the_location_is_an_ordinary_step() {
    let a = format!("<body style='margin:0'><a id=l href='#' style='display:block;height:40px'>go</a>\
        <script>document.getElementById('l').onclick = function (e) {{ e.preventDefault(); location = '{L}/b'; }};</script>");
    let (mut b, _rx) = browser();
    let idx = x_a_b(&mut b, "<body>a");
    user_back_to_a(&mut b, idx, &a);
    click(&mut b, idx, 10.0, 10.0);
    shown_now(&mut b, idx, &format!("{L}/b"), "<body>b");
    assert_eq!(urls(&b, idx), ["invis://newtab", "/x", "/a", "/b"]);
    assert_eq!(b.back_target(idx), Some(2), "Back goes to a");
}

#[test]
fn a_navigation_handed_back_leaves_the_history_as_it_was() {
    let (mut b, _rx) = browser();
    let idx = x_a_b(&mut b, "<body>a");
    shown_now(&mut b, idx, &format!("{L}/b"), "<body>b<script>setTimeout(function () { history.go(-1); }, 100000);</script>");
    let before = (urls(&b, idx), b.tabs[idx].pos, b.tabs[idx].url.clone(), b.tabs[idx].state.nav);
    b.to_page(idx, tick(1.0e7));
    assert_eq!(b.tabs[idx].pos, 2, "on its way to a");
    // a answers with a file
    let (id, nav) = (b.tabs[idx].id, b.tabs[idx].nav);
    let started = crate::loader::DownloadUpdate::Started { name: "f".into(), path: std::path::PathBuf::from("never-written"), total: None };
    b.on_net(NetEvent::Download { tab: id, nav, id: 78, update: started });
    let t = &b.tabs[idx];
    assert_eq!((urls(&b, idx), t.pos, t.url.clone(), t.nav), before);
    // stopping a navigation hands back the same way
    b.back(idx);
    b.stop(idx);
    let t = &b.tabs[idx];
    assert_eq!((urls(&b, idx), t.pos, t.url.clone(), t.nav), before);
}

#[test]
fn a_new_document_starts_its_entry_without_old_marks() {
    let (mut b, _rx) = browser();
    let idx = tab_with(&mut b, "<body><script>history.pushState(null, '', '/p');</script>");
    assert!(b.tabs[idx].history.mark(1).is_some_and(|m| m.skip));
    // it is loaded again (as a reload commits; nothing is fetched here)
    b.tabs[idx].nav = b.next_nav;
    b.next_nav += 1;
    shown_now(&mut b, idx, "https://example.test/p", "<body>p");
    assert_eq!(b.tabs[idx].history.mark(1), None);
}

#[test]
fn escape_is_no_activation_and_a_press_is_one_with_its_release() {
    let k = |key: &str| ToPage::KeyDown { key: invisium::page::KeyIn { key: key.into(), code: key.into(), repeat: false, location: 0 }, text: None };
    assert!(!crate::app_history::is_activation(&k("Escape")));
    assert!(crate::app_history::is_activation(&k("a")));
    // a page whose own buttons act on mousedown: forward() works after the user's Back
    let (mut b, _rx) = browser();
    let idx = tab_with(&mut b, &format!("{FRAG}<script>addEventListener('mousedown', function () {{ if (location.hash !== '#s') history.forward(); }});</script>"));
    click(&mut b, idx, 10.0, 10.0);
    b.back(idx);
    assert_eq!(b.tabs[idx].pos, 0);
    click(&mut b, idx, 300.0, 200.0);
    assert_eq!(b.tabs[idx].pos, 1, "the press counted");
    // one press and release is one credit, not two
    let idx = tab_with(&mut b, "<body style='height:500px'><script>var k = 0; addEventListener('mousedown', function () { history.pushState(null, '', '/d' + (k++)); });\
        addEventListener('mouseup', function () { history.pushState(null, '', '/u' + (k++)); });</script>");
    click(&mut b, idx, 10.0, 10.0);
    assert_eq!(b.tabs[idx].history.len(), 3);
    assert_eq!(b.back_target(idx), Some(0), "the second entry was the page's, the first the user's");
    assert!(!b.tabs[idx].history.mark(1).unwrap().skip && b.tabs[idx].history.mark(2).unwrap().skip);
}
