//! The browser driving tabs through their hosts, on local data only.

use crate::app::Browser;
use crate::loader::{self, NetEvent, Sink};
use crate::msg::{Pointer, ToPage};
use crate::settings::Settings;
use invisium::page::PointerButton;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A browser with default settings (no Tor, nothing read from the user's profile) and
/// scripting on, whose network results arrive on a channel. Nothing here reaches the network.
fn browser() -> (Browser, Receiver<NetEvent>) {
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

/// A tab showing `html` (with script) at an https address, as if it had been fetched, laid out.
fn tab_with(b: &mut Browser, html: &str) -> usize {
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    let nav = b.next_nav;
    b.next_nav += 1;
    b.tabs[idx].nav = nav;
    b.install(idx, nav, "https://example.test/page".into(), html.into(), false, false);
    b.frame_active();
    idx
}

#[test]
fn an_object_address_is_never_navigated_to() {
    let (mut b, _rx) = browser();
    let idx = b.new_tab("invis://newtab");
    let (url, nav) = (b.tabs[idx].url.clone(), b.tabs[idx].nav);
    for blob in ["blob:https://example.test/0b5e-11", " BLOB:null/x"] {
        b.notice = None;
        b.navigate(idx, blob, true, None);
        assert_eq!(b.notice.as_ref().map(|n| n.0.as_str()), Some("Cannot open an object address yet"));
        assert_eq!((b.tabs[idx].url.as_str(), b.tabs[idx].nav, b.tabs[idx].doc_pending), (url.as_str(), nav, false));
    }
    b.notice = None;
    assert_eq!(b.navigate_from_page(idx, "https://example.test/", "blob:https://example.test/1", None, false), Some(idx));
    assert!(b.notice.is_some() && !b.tabs[idx].doc_pending);
}

#[test]
fn a_blob_image_takes_no_count_from_the_tabs_requests() {
    let (mut b, rx) = browser();
    let idx = tab_with(&mut b, "<body><script>var i = new Image(); i.src = URL.createObjectURL(new Blob([new Uint8Array([1, 2, 3])], { type: 'image/png' }));</script>");
    // one real request is on its way
    b.tabs[idx].pages.host().unwrap().outstanding = 1;
    let ev = rx.recv_timeout(Duration::from_secs(10)).expect("the decode's answer");
    assert!(matches!(&ev, NetEvent::Image { url, .. } if url.starts_with("blob:")));
    b.on_net(ev);
    assert_eq!(b.tabs[idx].pages.host().unwrap().outstanding, 1, "the real request still counts");
    b.to_page(idx, ToPage::Tick { now_ms: 0.0, frame: false, active: true, force: true });
    assert!(b.tabs[idx].loading());
}

#[test]
fn a_tab_saves_one_file_its_page_made_at_a_time() {
    let dir = loader::test_downloads();
    let (mut b, rx) = browser();
    let idx = tab_with(
        &mut b,
        r#"<style>body { margin: 0 } a { display: block; height: 40px }</style><a id=a download='page-made-one.bin'>save</a><script>
        document.getElementById('a').href = URL.createObjectURL(new Blob(['made by the page'], { type: 'application/octet-stream' }));</script>"#,
    );
    // a click: the page asks, the browser allows, the host hands the bytes over
    b.to_page(idx, ToPage::Pointer(Pointer::Down { x: 10.0, y: 10.0, button: PointerButton::Primary }));
    b.to_page(idx, ToPage::Pointer(Pointer::Up { x: 10.0, y: 10.0, button: PointerButton::Primary, new_tab: false }));
    assert_eq!(b.page_made.len(), 1, "{:?}", b.notice.as_ref().map(|n| &n.0));
    assert!(b.waiting_bodies.is_empty());
    let from = "https://example.test/page";
    let url = "blob:https://example.test/x";
    // a second one while the first is being written: refused, nothing taken from the page
    b.notice = None;
    b.download_from_page(idx, from, url, "page-made-two.bin", Some((999, 16)), "");
    assert!(b.notice.as_ref().is_some_and(|n| n.0.contains("still saving")), "{:?}", b.notice.as_ref().map(|n| &n.0));
    assert_eq!(b.page_made.len(), 1);
    assert!(b.waiting_bodies.is_empty());
    // once it is written, the tab may save another
    loop {
        let ev = rx.recv_timeout(Duration::from_secs(10)).expect("the download's news");
        let done = matches!(&ev, NetEvent::Download { update: loader::DownloadUpdate::Finished(_) | loader::DownloadUpdate::Refused(_), .. });
        b.on_net(ev);
        if done {
            break;
        }
    }
    assert!(b.page_made.is_empty());
    assert_eq!(std::fs::read(dir.join("page-made-one.bin")).unwrap(), b"made by the page");
    // all tabs together hold at most 1 GiB of such files waiting
    b.page_made.push((u64::MAX, u64::MAX, loader::MAX_PAGE_FILES_PENDING - 4));
    b.notice = None;
    b.download_from_page(idx, from, url, "page-made-three.bin", Some((998, 16)), "");
    assert!(b.notice.as_ref().is_some_and(|n| n.0.contains("waiting to be saved")), "{:?}", b.notice.as_ref().map(|n| &n.0));
    assert!(!dir.join("page-made-three.bin").exists());
    // an address that does not parse is said so, not dropped in silence
    b.notice = None;
    b.download_from_page(idx, from, "http://[bad", "x.bin", None, "");
    assert!(b.notice.as_ref().is_some_and(|n| n.0.contains("not valid")), "{:?}", b.notice.as_ref().map(|n| &n.0));
    let _ = std::fs::remove_file(dir.join("page-made-one.bin"));
}

#[test]
fn a_page_that_panics_shows_the_crash_page_and_the_tab_goes_on() {
    let (mut b, _rx) = browser();
    let idx = tab_with(&mut b, "<title>first</title><p>hello");
    assert_eq!(b.tabs[idx].title, "first");
    b.to_page(idx, ToPage::Panic);
    assert_eq!(b.tabs[idx].shown_url, "https://example.test/page", "the crash page keeps the address for a reload");
    assert!(b.tabs[idx].title.contains("crashed"), "{}", b.tabs[idx].title);
    assert_eq!(b.tabs[idx].state.origin, "invis://internal");
    // the same tab shows another document afterwards
    let nav = b.next_nav;
    b.next_nav += 1;
    b.tabs[idx].nav = nav;
    b.install(idx, nav, "https://example.test/two".into(), "<title>second</title>".into(), false, false);
    assert_eq!(b.tabs[idx].title, "second");
}

/// A copy of a system font no other test loads (identical bytes would share one face).
fn own_font(tag: &str) -> Option<Vec<u8>> {
    let mut f = std::fs::read(r"C:\Windows\Fonts\arial.ttf").ok()?;
    f.extend_from_slice(tag.as_bytes());
    Some(f)
}

/// Font rounds of different browsers reclaim from one process-wide table: tests that check
/// what a round gave back run one at a time.
static FONT_ROUNDS: Mutex<()> = Mutex::new(());

#[test]
fn font_faces_are_reclaimed_only_when_no_frame_names_them() {
    use invisium::text::FontSystem;
    let _one = FONT_ROUNDS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(font) = own_font("font_faces_are_reclaimed") else { return };
    let (mut b, _rx) = browser();
    let idx = tab_with(&mut b, "<p>text");
    // a web face of a page that went away, still named by the tab's picture
    let scope = 0x7700_0001;
    let face = {
        let mut fs = b.fonts.borrow_mut();
        assert!(fs.add_web_font(scope, "gone", (400, 400), false, &[], &font));
        fs.set_scope(scope);
        let f = fs.resolve_name("gone", 400, false);
        let face = fs.glyph(f, 'a').face;
        fs.set_scope(0);
        face
    };
    b.tabs[idx].frame.as_mut().expect("a picture").glyphs.push(invisium::draw::Glyph { face, id: 1, adv: 1.0 });
    b.fonts.borrow_mut().drop_scope(scope);
    assert!(FontSystem::retired_faces().contains(face));
    let mut evicted = 0;
    b.font_tried = None;
    b.font_upkeep(&mut || evicted += 1);
    assert_eq!(evicted, 0, "the shown picture names the face: nothing is reclaimed");
    assert!(FontSystem::retired_faces().contains(face));
    // a new picture without it: the next round empties the glyph cache, then gives it back
    b.tabs[idx].frame.as_mut().unwrap().glyphs.pop();
    b.font_tried = None;
    assert!(b.font_upkeep(&mut || evicted += 1) >= 1);
    assert_eq!(evicted, 1);
    assert!(!FontSystem::retired_faces().contains(face));
}

/// A web face of the browser's font system for `scope`, given up at once (retired).
fn retired_face(b: &Browser, scope: u32, font: &[u8]) -> invisium::text::FaceId {
    let mut fs = b.fonts.borrow_mut();
    assert!(fs.add_web_font(scope, "f", (400, 400), false, &[], font));
    fs.set_scope(scope);
    let f = fs.resolve_name("f", 400, false);
    let face = fs.glyph(f, 'a').face;
    fs.set_scope(0);
    fs.drop_scope(scope);
    face
}

/// The stand-in for a hung tab: a tab whose page thread runs a script that never ends, so it
/// never answers a font round. Returns once it is busy.
fn hung_thread_tab(b: &mut Browser) -> usize {
    b.page_wake = Some(Arc::new(|| {}));
    let idx = b.new_tab("invis://newtab");
    assert!(b.tabs[idx].pages.is_thread());
    let nav = b.next_nav;
    b.next_nav += 1;
    b.tabs[idx].nav = nav;
    b.install(idx, nav, "https://example.test/busy".into(), "<script>for (;;) {}</script>".into(), false, false);
    let since = std::time::Instant::now();
    while !b.tabs[idx].pages.busy() {
        assert!(since.elapsed() < Duration::from_secs(5), "the page never got busy");
        std::thread::sleep(Duration::from_millis(2));
    }
    std::thread::sleep(Duration::from_millis(50));
    idx
}

/// Lets the font round under way look older than `FONT_ANSWER_WAIT`.
fn age_font_round(b: &mut Browser) {
    let r = b.font_round.as_mut().expect("a round");
    r.started = r.started.checked_sub(crate::app_fonts::FONT_ANSWER_WAIT + Duration::from_secs(1)).unwrap_or(r.started);
}

#[test]
fn a_silent_thread_without_a_known_safe_set_lets_nothing_be_reclaimed() {
    use invisium::text::FontSystem;
    let _one = FONT_ROUNDS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(font) = own_font("silent_thread_unknown") else { return };
    let (mut b, _rx) = browser();
    // retired before the thread starts: reclaimable, were the thread's start known
    let a = retired_face(&b, 0x7700_0103, &font);
    let idx = hung_thread_tab(&mut b);
    // the window never saw this thread start (unreachable through `make_pages` today)
    let id = b.tabs[idx].id;
    b.font_threads.remove(&id);
    let mut evicted = 0;
    b.font_tried = None;
    assert_eq!(b.font_upkeep(&mut || evicted += 1), 0);
    age_font_round(&mut b);
    b.poll_pages();
    assert_eq!(b.font_upkeep(&mut || evicted += 1), 0);
    assert_eq!(evicted, 0);
    assert!(FontSystem::retired_faces().contains(a), "nothing is given back while it is silent");
    b.tabs[idx].pages.stop_script();
}

#[test]
fn a_silent_page_thread_holds_back_only_the_faces_it_could_still_name() {
    use invisium::text::FontSystem;
    let _one = FONT_ROUNDS.lock().unwrap_or_else(|e| e.into_inner());
    let (Some(font_a), Some(font_b)) = (own_font("silent_thread_a"), own_font("silent_thread_b")) else { return };
    let (mut b, _rx) = browser();
    // face A is retired before the page thread starts: the thread can never name it
    let a = retired_face(&b, 0x7700_0101, &font_a);
    let idx = hung_thread_tab(&mut b);
    // face B is retired while it hangs: a frame of it naming B could still be on its way
    let fb = retired_face(&b, 0x7700_0102, &font_b);
    let mut evicted = 0;
    b.font_tried = None;
    assert_eq!(b.font_upkeep(&mut || evicted += 1), 0, "the round waits for the thread");
    // no answer within the wait (made to have passed): the round goes on without it
    age_font_round(&mut b);
    b.poll_pages();
    assert!(b.font_upkeep(&mut || evicted += 1) >= 1);
    assert_eq!(evicted, 1);
    let left = FontSystem::retired_faces();
    assert!(!left.contains(a), "a face the silent thread cannot name is given back");
    assert!(left.contains(fb), "a face it could still name stays retired");
    // the next round: the thread is still silent (and not asked again): B stays
    b.font_tried = None;
    b.font_upkeep(&mut || evicted += 1);
    b.font_tried = None;
    b.font_upkeep(&mut || evicted += 1);
    assert!(FontSystem::retired_faces().contains(fb));
    // the script is stopped: the thread answers the round it owed, and B is given back
    b.tabs[idx].pages.stop_script();
    let since = std::time::Instant::now();
    while FontSystem::retired_faces().contains(fb) {
        assert!(since.elapsed() < Duration::from_secs(10), "B was never given back");
        b.poll_pages();
        b.font_tried = None;
        b.font_upkeep(&mut || evicted += 1);
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_network_overflow_is_said_of_the_tab_also_without_a_page() {
    use crate::msg::FromPage;
    let (mut b, _rx) = browser();
    let idx = b.new_tab("invis://newtab");
    let host = b.tabs[idx].pages.host().unwrap();
    if let Some(lp) = host.page.take() {
        host.drop_page(lp);
    }
    host.net_overflow();
    let out = b.tabs[idx].pages.take_output();
    assert!(out.iter().any(|m| matches!(m, FromPage::NetOverflow)));
    b.notice = None;
    for m in out {
        b.from_page(idx, m);
    }
    assert_eq!(b.notice.as_ref().map(|n| n.0.as_str()), Some(crate::pagethread::NET_OVERFLOW_NOTICE));
}

#[test]
fn a_crashed_page_gives_its_web_fonts_back() {
    let Some(font) = own_font("a_crashed_page_gives_its_web_fonts_back") else { return };
    let (mut b, _rx) = browser();
    let idx = tab_with(&mut b, "<p>text");
    let scope = b.tabs[idx].pages.host().unwrap().page.as_ref().unwrap().page.font_scope();
    let before = b.fonts.borrow().web_font_bytes();
    assert!(b.fonts.borrow_mut().add_web_font(scope, "mine", (400, 400), false, &[], &font));
    assert_eq!(b.fonts.borrow().web_font_bytes(), before + font.len());
    // the page panics: it is forgotten, not dropped, but its fonts go
    b.to_page(idx, ToPage::Panic);
    assert!(b.tabs[idx].title.contains("crashed"));
    assert!(!b.fonts.borrow().has_web_family(scope, "mine"));
    assert_eq!(b.fonts.borrow().web_font_bytes(), before);
}

/// The navigation the tab shows (its current document).
fn shown_nav(b: &Browser, idx: usize) -> u64 {
    b.tabs[idx].state.nav
}

#[test]
fn an_action_from_an_old_document_is_dropped() {
    use crate::msg::{Ask, FromPage};
    let (mut b, _rx) = browser();
    let idx = tab_with(&mut b, "<p>one");
    let old = shown_nav(&b, idx);
    let nav = b.next_nav;
    b.next_nav += 1;
    b.tabs[idx].nav = nav;
    b.install(idx, nav, "https://example.test/two".into(), "<p>two".into(), false, false);
    assert_eq!(shown_nav(&b, idx), nav);
    // a timer of the old document asks for a notice and a navigation: nothing happens
    b.notice = None;
    b.from_page(idx, FromPage::Action { nav: old, ask: Ask::Notice("from the old one".into()), user: false });
    b.from_page(idx, FromPage::Action { nav: old, ask: Ask::Navigate { url: "invis://about".into(), new_tab: true }, user: false });
    assert!(b.notice.is_none());
    assert_eq!(b.tabs.len(), 1);
    // the current document is heard
    b.from_page(idx, FromPage::Action { nav, ask: Ask::Notice("from the new one".into()), user: false });
    assert_eq!(b.notice.as_ref().map(|n| n.0.as_str()), Some("from the new one"));
    // a document the tab was never given asks nothing either
    b.notice = None;
    b.from_page(idx, FromPage::Action { nav: nav + 1000, ask: Ask::Notice("made up".into()), user: false });
    assert!(b.notice.is_none());
}

#[test]
fn the_window_decides_who_asks_and_whether_it_was_the_user() {
    use crate::msg::{Ask, FromPage};
    let (mut b, _rx) = browser();
    let idx = tab_with(&mut b, "<p>a web page");
    let nav = shown_nav(&b, idx);
    // the page cannot pass for an internal page: the window knows the document's address
    b.from_page(idx, FromPage::Action { nav, ask: Ask::Navigate { url: "invis://settings".into(), new_tab: false }, user: false });
    assert_eq!(b.tabs[idx].url, "https://example.test/page");
    assert!(b.status.as_deref().is_some_and(|s| s.contains("Blocked")), "{:?}", b.status);
    // "the user did it" without input from the window: no file dialog
    b.tabs[idx].gesture = None;
    let pick = || FromPage::Action { nav, ask: Ask::PickFiles { control: 1, multiple: false, accept: String::new() }, user: true };
    b.from_page(idx, pick());
    assert!(b.pick.is_none());
    // after a click the window sent: it was the user
    b.to_page(idx, ToPage::Pointer(Pointer::Down { x: 1.0, y: 1.0, button: PointerButton::Primary }));
    b.from_page(idx, pick());
    assert!(b.pick.is_some());
    // a second later it is not any more
    b.pick = None;
    b.tabs[idx].gesture = Some(std::time::Instant::now() - crate::app::GESTURE_FOR);
    b.from_page(idx, pick());
    assert!(b.pick.is_none());
}

#[test]
fn what_a_page_puts_in_the_chrome_is_bounded() {
    use crate::msg::{Ask, FromPage};
    let (mut b, _rx) = browser();
    let idx = tab_with(&mut b, "<p>x");
    let nav = shown_nav(&b, idx);
    let mut state = b.tabs[idx].state.clone();
    state.title = "t".repeat(100_000);
    b.from_page(idx, FromPage::State(state));
    assert_eq!(b.tabs[idx].title.chars().count(), crate::app::MAX_TITLE);
    b.from_page(idx, FromPage::Shown { title: "ö".repeat(5000), url: format!("https://example.test/{}", "a".repeat(100_000)) });
    assert_eq!(b.tabs[idx].title.chars().count(), crate::app::MAX_TITLE);
    assert_eq!(b.tabs[idx].shown_url.chars().count(), crate::app::MAX_ADDRESS);
    b.from_page(idx, FromPage::Action { nav, ask: Ask::Notice("n".repeat(10_000)), user: false });
    assert_eq!(b.notice.as_ref().unwrap().0.chars().count(), crate::app::MAX_NOTICE);
    b.from_page(idx, FromPage::Hover { cursor: None, link: Some("l".repeat(100_000)) });
    assert_eq!(b.hover.as_ref().unwrap().1.as_ref().unwrap().len(), crate::app::MAX_ADDRESS);
    // and what the browser hands a page: text cut, a file selection over the limit refused
    let t = crate::msg::bounded(ToPage::Text("é".repeat(100_000))).unwrap();
    assert!(matches!(&t, ToPage::Text(s) if s.len() <= crate::msg::MAX_TEXT && s.len() > crate::msg::MAX_TEXT - 4));
    let many = (0..crate::msg::MAX_FILES + 1).map(|i| invisium::page::PickedFile { name: format!("{i}"), mime: String::new(), last_modified_ms: 0.0, bytes: Vec::new() }).collect();
    assert!(crate::msg::bounded(ToPage::Files { control: 1, files: many }).is_none());
}

#[test]
fn the_front_tab_of_a_hidden_window_is_throttled() {
    let (mut b, _rx) = browser();
    let idx = tab_with(&mut b, "<script>var n = 0; setInterval(function () { n++; document.title = 'n' + n; }, 0);</script>");
    let count = |b: &Browser| b.tabs[idx].title.trim_start_matches('n').parse::<u32>().unwrap_or(0);
    // seen: every tick runs the timer
    let start = count(&b);
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(5));
        b.tick();
    }
    assert!(count(&b) >= start + 5, "a visible tab's timer ran {} times", count(&b) - start);
    // minimised: at most once a second, as a background tab
    b.window_visible = false;
    b.tell_active();
    let start = count(&b);
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(5));
        b.tick();
    }
    assert!(count(&b) <= start + 1, "a hidden window's tab ran its timer {} times", count(&b) - start);
}

#[test]
fn a_tab_long_in_the_background_ends_its_pages_and_comes_back() {
    let (mut b, _rx) = browser();
    let first = b.new_tab("invis://about");
    let second = b.new_tab("invis://newtab");
    let (id0, id1) = (b.tabs[first].id, b.tabs[second].id);
    b.active = first;
    b.select_tab(id1);
    assert!(b.tabs[first].state.nav != 0);
    b.tabs[first].background_since = Some(std::time::Instant::now() - crate::app::DEEP_HIBERNATE);
    b.tick();
    assert!(b.tabs[first].pages.is_asleep(), "it hibernated");
    assert!(b.tabs[first].frame.is_none() && b.tabs[first].state.nav == 0);
    assert_eq!(b.tabs[first].url, "invis://about", "it keeps its address");
    // the front tab never sleeps
    b.tabs[second].background_since = Some(std::time::Instant::now() - crate::app::DEEP_HIBERNATE);
    b.tick();
    assert!(!b.tabs[second].pages.is_asleep());
    // selected again: new pages, the document again
    b.select_tab(id0);
    assert!(!b.tabs[first].pages.is_asleep());
    assert!(b.tabs[first].state.nav != 0, "the document is shown again");
    assert!(b.tabs[first].title.contains("About"), "{}", b.tabs[first].title);
}

#[test]
fn a_page_never_opens_a_data_document_in_a_tab() {
    let (mut b, _rx) = browser();
    let idx = tab_with(&mut b, "<p>page");
    let (url, tabs) = (b.tabs[idx].url.clone(), b.tabs.len());
    for (target, new_tab) in [("data:text/html,x", false), (" DATA:text/html,y", true)] {
        assert_eq!(b.navigate_from_page(idx, "https://example.test/page", target, None, new_tab), None, "{target}");
    }
    assert_eq!((b.tabs[idx].url.as_str(), b.tabs.len(), b.tabs[idx].doc_pending), (url.as_str(), tabs, false));
    // the user may still open one (typed in the address bar)
    b.navigate(idx, "data:text/html,typed", true, None);
    assert!(b.tabs[idx].url.starts_with("data:") || b.tabs[idx].doc_pending);
}
