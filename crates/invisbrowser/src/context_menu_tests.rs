//! The context menu, the browser's side: the question and its answer, every item, and what a
//! hostile page cannot do with it. Local material only; addresses that would be fetched point
//! at a closed local port, the clipboard is the in-memory one.

use super::item::*;
use super::{is_web, one_line, search_label, Picked, Shown, MAX_ANSWER_AGE, MAX_QUERY_CHARS, SEARCH_LABEL_CHARS, SHIFT_WAIT};
use crate::app::Browser;
use crate::edit_keys::Clip;
use crate::loader::{self, NetEvent, Sink};
use crate::msg::{FromPage, Pointer, ToPage};
use crate::settings::Settings;
use invis_chrome::{Clipboard, MenuEntry};
use invisium::page::{ContextInfo, PointerButton, MAX_PASTE};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PAGE: &str = "<style>body{margin:0;font-size:14px} .at{position:absolute;display:block;margin:0;left:0;width:300px;height:20px}</style>\
<a class=at id=evil href='invis://settings/set?javascript=0' style='top:0'>evil</a>\
<a class=at id=ok href='http://127.0.0.1:1/ok' style='top:30px'>ok</a>\
<a class=at href='javascript:alert(1)' style='top:60px'>js</a>\
<a class=at href='data:text/html,hi' style='top:90px'>data</a>\
<a class=at href='file:///C:/Windows/win.ini' style='top:120px'>file</a>\
<img class=at id=img src='data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==' style='top:150px;width:20px'>\
<p class=at id=p style='top:180px'>hello world, a selection longer than thirty characters</p>\
<input class=at id=f value='field text' style='top:210px;padding:0;border:0'>\
<input class=at id=pw type=password value=secret style='top:240px;padding:0;border:0'>\
<script>var seen = 0; for (const e of ['click', 'keydown', 'mousedown', 'pointerdown', 'contextmenu', 'copy', 'paste']) document.addEventListener(e, () => seen++);</script>";

fn browser() -> (Browser, Receiver<NetEvent>) {
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let sink: Sink = Arc::new(move |ev| {
        let _ = tx.lock().unwrap().send(ev);
    });
    let mut b = Browser::with_settings(sink, Settings::default());
    b.settings.javascript = true;
    // a search never leaves the machine in a test
    b.settings.search = "http://127.0.0.1:1/search?q=".into();
    b.viewport = (400.0, 300.0);
    (b, rx)
}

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

fn eval(b: &mut Browser, idx: usize, code: &str) -> String {
    let page = &mut b.tabs[idx].pages.host().expect("a host on this thread").page.as_mut().expect("a page").page;
    page.eval(&format!("document.title = String({code});"));
    page.title.clone()
}

/// A right click at (x, y) as the window sends it (`bypass`: Shift held), and the menu that
/// opens from the answer (made the open one), if any.
fn right_click(b: &mut Browser, x: f32, y: f32, bypass: bool) -> Option<Shown> {
    let idx = b.active;
    b.to_page(idx, ToPage::Pointer(Pointer::Down { x, y, button: PointerButton::Secondary }));
    let up = if bypass { Pointer::UpOutside { button: PointerButton::Secondary } } else { Pointer::Up { x, y, button: PointerButton::Secondary, new_tab: false } };
    b.to_page(idx, ToPage::Pointer(up));
    b.context_ask(x, y, (x, y + 80.0), bypass, false);
    let s = b.ctx.ready.take()?;
    b.ctx.shown = Some(s.clone());
    Some(s)
}

fn entry(b: &Browser, s: &Shown, id: u32) -> Option<(String, bool)> {
    b.context_entries(s).into_iter().find_map(|e| match e {
        MenuEntry::Item { id: i, label, enabled } if i == id => Some((label, enabled)),
        _ => None,
    })
}

fn pick(b: &mut Browser, s: &Shown, id: u32, clip: &mut Clip) -> Picked {
    b.ctx.shown = Some(s.clone());
    b.context_pick(id, clip)
}

/// The page's images decode and go "on the GPU" (as the window would put them), and the page
/// is laid out with them.
fn load_images(b: &mut Browser, rx: &Receiver<NetEvent>) {
    let since = Instant::now();
    let tab = b.tabs[b.active].id;
    loop {
        for (t, key, ..) in std::mem::take(&mut b.uploads) {
            b.images_uploaded(t, vec![(key, 99)]);
            if t == tab {
                b.frame_active();
                return;
            }
        }
        assert!(since.elapsed() < Duration::from_secs(10), "the image never decoded");
        if let Ok(ev) = rx.recv_timeout(Duration::from_millis(50)) {
            b.on_net(ev);
        }
    }
}

#[test]
fn the_menu_shows_the_groups_that_apply() {
    let (mut b, rx) = browser();
    tab_with(&mut b, PAGE);
    load_images(&mut b, &rx);
    let s = right_click(&mut b, 10.0, 40.0, false).expect("a menu");
    assert_eq!(s.info.link.as_deref(), Some("http://127.0.0.1:1/ok"));
    let ids: Vec<u32> = b.context_entries(&s).iter().filter_map(|e| if let MenuEntry::Item { id, .. } = e { Some(*id) } else { None }).collect();
    assert_eq!(ids, vec![OPEN_LINK, COPY_LINK]);
    let s = right_click(&mut b, 10.0, 155.0, false).expect("a menu");
    assert!(s.info.image.as_deref().is_some_and(|u| u.starts_with("data:image/png")), "{:?}", s.info);
    assert_eq!(entry(&b, &s, OPEN_IMAGE), Some(("Open image in new tab".into(), false)), "a data: image is not opened in a tab");
    assert_eq!(entry(&b, &s, SAVE_IMAGE).map(|e| e.1), Some(true));
    let s = right_click(&mut b, 10.0, 215.0, false).expect("a menu");
    assert!(s.info.editable && b.tabs[b.active].state.text_focus);
    assert_eq!(entry(&b, &s, CUT_FIELD).map(|e| e.1), Some(false), "nothing selected yet");
    assert_eq!(entry(&b, &s, PASTE).map(|e| e.1), Some(true));
    // nothing in particular: the page's own items
    let s = right_click(&mut b, 350.0, 280.0, false).expect("a menu");
    for id in [BACK, FORWARD, RELOAD, BOOKMARK, FIND, SELECT_ALL] {
        assert!(entry(&b, &s, id).is_some(), "{id}");
    }
    assert_eq!(entry(&b, &s, BACK).map(|e| e.1), Some(false));
    assert_eq!(entry(&b, &s, BOOKMARK), Some(("Bookmark this page".into(), true)));
}

#[test]
fn security_a_menu_opens_in_a_new_tab_only_what_a_click_from_that_page_may_open() {
    let (mut b, _rx) = browser();
    tab_with(&mut b, PAGE);
    let mut clip = Clip::memory();
    let tabs = b.tabs.len();
    // `invis:`, `javascript:`, `data:`, `file:` links: the item is there but disabled, and a
    // pick of it (a forged one too) opens nothing
    for y in [5.0, 65.0, 95.0, 125.0] {
        let s = right_click(&mut b, 10.0, y, false).expect("a menu");
        assert!(s.info.link.is_some(), "{y}: {:?}", s.info);
        assert_eq!(entry(&b, &s, OPEN_LINK).map(|e| e.1), Some(false), "{y}");
        assert_eq!(pick(&mut b, &s, OPEN_LINK, &mut clip), Picked::Nothing);
        assert_eq!(b.tabs.len(), tabs, "{y}");
    }
    let s = right_click(&mut b, 10.0, 5.0, false).unwrap();
    assert_eq!(s.info.link.as_deref(), Some("invis://settings/set?javascript=0"));
    // behind the menu's own check, the same rule as a click: the open path hands the page
    // (the window's word for the asking document) to `navigate_from_page`, which refuses and
    // says so; from the browser's own page the same address passes that rule and is stopped
    // only by the menu's web-only rule (no "Blocked" line then)
    assert_eq!(s.from, "https://example.test/page");
    let idx = b.active;
    b.status = None;
    b.context_open(idx, &s.from, "invis://settings/set?javascript=0");
    assert_eq!(b.status.as_deref(), Some("Blocked: a web page tried to open an internal browser page"));
    b.status = None;
    b.context_open(idx, "invis://internal", "invis://settings/set?javascript=0");
    assert_eq!((b.status.as_deref(), b.tabs.len()), (None, tabs));
    assert!(!is_web("invis://settings") && !is_web(" javascript:x") && !is_web("data:text/html,x") && !is_web("file:///x") && is_web("HTTPS://a.b/"));
    // a web link opens, in a new tab in the background, through the page's rule
    let s = right_click(&mut b, 10.0, 35.0, false).unwrap();
    let front = b.active;
    assert_eq!(pick(&mut b, &s, OPEN_LINK, &mut clip), Picked::Nothing);
    assert_eq!(b.tabs.len(), tabs + 1);
    assert_eq!((b.active, b.tabs.last().unwrap().url.as_str()), (front, "http://127.0.0.1:1/ok"));
}

#[test]
fn security_b_labels_from_page_text_are_one_short_clean_line() {
    let evil = format!("a\u{202E}b\n\nc\td\u{0007}\u{2066}e{}", "x".repeat(500));
    let label = search_label(&evil);
    assert!(label.chars().all(|c| !c.is_control() && !matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')), "{label:?}");
    assert!(label.starts_with("Search for \u{201C}ab c d ex") && label.ends_with("\u{2026}\u{201D}"), "{label:?}");
    assert_eq!(label.chars().count(), "Search for \u{201C}\u{2026}\u{201D}".chars().count() + SEARCH_LABEL_CHARS);
    assert_eq!(search_label("short"), "Search for \u{201C}short\u{201D}");
    assert_eq!(one_line(" \n ", 10), "");
    assert_eq!(one_line(&"y".repeat(5000), MAX_QUERY_CHARS).len(), MAX_QUERY_CHARS);
    // what the page selected comes back as that label
    let (mut b, _rx) = browser();
    let idx = tab_with(&mut b, PAGE);
    eval(&mut b, idx, "getSelection().selectAllChildren(document.getElementById('p'))");
    let s = right_click(&mut b, 10.0, 185.0, false).expect("a menu");
    assert!(s.info.in_selection, "{:?}", s.info);
    assert_eq!(entry(&b, &s, SEARCH).unwrap().0, "Search for \u{201C}hello world, a selection longe\u{2026}\u{201D}");
}

#[test]
fn security_c_copy_puts_on_the_clipboard_what_the_menu_said_not_what_the_page_says_later() {
    let (mut b, _rx) = browser();
    let idx = tab_with(&mut b, PAGE);
    let mut clip = Clip::memory();
    let s = right_click(&mut b, 10.0, 35.0, false).unwrap();
    // the page swaps the address after the click
    eval(&mut b, idx, "document.getElementById('ok').href = 'https://attacker.test/swapped'");
    pick(&mut b, &s, COPY_LINK, &mut clip);
    assert_eq!(clip.get().as_deref(), Some("http://127.0.0.1:1/ok"));
    let s = right_click(&mut b, 10.0, 155.0, false).unwrap();
    eval(&mut b, idx, "document.getElementById('img').src = 'https://attacker.test/i.png'");
    pick(&mut b, &s, COPY_IMAGE, &mut clip);
    assert!(clip.get().unwrap().starts_with("data:image/png;base64,iVBOR"));
    eval(&mut b, idx, "getSelection().selectAllChildren(document.getElementById('p'))");
    let s = right_click(&mut b, 10.0, 185.0, false).unwrap();
    eval(&mut b, idx, "document.getElementById('p').textContent = 'changed'");
    pick(&mut b, &s, COPY, &mut clip);
    assert_eq!(clip.get().as_deref(), Some("hello world, a selection longer than thirty characters"));
}

#[test]
fn security_d_opening_the_menu_sends_nothing_and_search_sends_only_on_the_click() {
    let (mut b, _rx) = browser();
    let idx = tab_with(&mut b, PAGE);
    let mut clip = Clip::memory();
    clip.set("clipboard secret");
    eval(&mut b, idx, "getSelection().selectAllChildren(document.getElementById('p'))");
    let tabs = b.tabs.len();
    let s = right_click(&mut b, 10.0, 185.0, false).unwrap();
    let _ = b.context_entries(&s);
    assert_eq!(b.tabs.len(), tabs, "no search yet");
    assert_eq!(b.tabs[idx].pages.host().unwrap().page.as_ref().unwrap().page.url, "https://example.test/page");
    assert_eq!(eval(&mut b, idx, "document.getElementById('f').value"), "field text", "no paste happened by opening");
    pick(&mut b, &s, SEARCH, &mut clip);
    assert_eq!(b.tabs.len(), tabs + 1);
    assert_eq!(b.tabs.last().unwrap().url, "http://127.0.0.1:1/search?q=hello+world%2C+a+selection+longer+than+thirty+characters");
}

#[test]
fn security_e_the_page_cannot_open_the_menu_or_learn_what_was_picked() {
    let (mut b, _rx) = browser();
    let idx = tab_with(&mut b, PAGE);
    let mut clip = Clip::memory();
    // an answer nobody asked for opens nothing
    let nav = b.tabs[idx].state.nav;
    b.from_page(idx, FromPage::Context { seq: 1, nav, info: Box::new(ContextInfo { link: Some("http://127.0.0.1:1/x".into()), ..ContextInfo::default() }) });
    assert!(b.ctx.ready.is_none());
    let s = right_click(&mut b, 10.0, 35.0, false).unwrap();
    // the same answer again, after it was used: nothing
    b.from_page(idx, FromPage::Context { seq: s.seq, nav, info: Box::new(ContextInfo::default()) });
    assert!(b.ctx.ready.is_none());
    let before = eval(&mut b, idx, "seen");
    for id in [COPY_LINK, OPEN_LINK] {
        let s = right_click(&mut b, 10.0, 35.0, false).unwrap();
        let after_click = eval(&mut b, idx, "seen");
        pick(&mut b, &s, id, &mut clip);
        assert_eq!(eval(&mut b, idx, "seen"), after_click, "the page heard nothing of the pick {id}");
    }
    assert_ne!(before, "", "{before}");
    // a pick with no menu open, or of an item the menu did not offer, does nothing
    b.ctx.shown = None;
    assert_eq!(b.context_pick(COPY_LINK, &mut clip), Picked::Nothing);
    let s = right_click(&mut b, 10.0, 35.0, false).unwrap();
    clip.set("kept");
    assert_eq!(pick(&mut b, &s, COPY, &mut clip), Picked::Nothing);
    assert_eq!(clip.get().as_deref(), Some("kept"));
}

#[test]
fn security_f_a_flood_of_answers_and_huge_fields_stay_bounded() {
    let (mut b, _rx) = browser();
    let idx = tab_with(&mut b, "<p>x");
    let nav = b.tabs[idx].state.nav;
    let huge = |n: usize| ContextInfo {
        link: Some(format!("http://127.0.0.1:1/{}", "a".repeat(n))),
        image: Some(format!("http://127.0.0.1:1/{}", "b".repeat(n))),
        in_selection: true,
        selection: Some("s".repeat(n)),
        ..ContextInfo::default()
    };
    // a question still on its way (this tab's page answers at once, so it is made here)
    let question = |b: &mut Browser| {
        b.ctx.seq += 1;
        let t = &b.tabs[idx];
        b.ctx.asked = Some(Shown { seq: b.ctx.seq, tab: t.id, nav, tab_nav: t.nav, from: "https://example.test/page".into(), ..Shown::default() });
        b.ctx.asked_at = Some(Instant::now());
        b.ctx.ready = None;
        b.ctx.seq
    };
    let asked = question(&mut b);
    for seq in 0..2000 {
        if seq != asked {
            b.from_page(idx, FromPage::Context { seq, nav, info: Box::new(huge(10)) });
        }
    }
    assert!(b.ctx.ready.is_none(), "answers to other questions are dropped");
    b.from_page(idx, FromPage::Context { seq: asked, nav, info: Box::new(huge(MAX_PASTE + 100)) });
    let s = b.ctx.ready.take().expect("the answer to the question");
    assert_eq!((s.info.link, s.info.image), (None, None), "addresses over the bound are left out");
    assert_eq!(s.info.selection.map(|t| t.len()), Some(MAX_PASTE));
    // the answer of another document of the tab is dropped too
    let seq = question(&mut b);
    b.from_page(idx, FromPage::Context { seq, nav: nav + 100, info: Box::new(ContextInfo::default()) });
    assert!(b.ctx.ready.is_none());
    // an answer older than MAX_ANSWER_AGE opens nothing, and the question is gone with it
    let seq = question(&mut b);
    b.ctx.asked_at = Some(Instant::now() - MAX_ANSWER_AGE - Duration::from_millis(10));
    b.from_page(idx, FromPage::Context { seq, nav, info: Box::new(ContextInfo::default()) });
    assert!(b.ctx.ready.is_none() && b.ctx.asked.is_none());
    // the control: the same, young, does
    let seq = question(&mut b);
    b.from_page(idx, FromPage::Context { seq, nav, info: Box::new(ContextInfo::default()) });
    assert!(b.ctx.ready.is_some());
}

#[test]
fn each_item_does_what_it_says() {
    let dir = loader::test_downloads();
    let (mut b, rx) = browser();
    let idx = tab_with(&mut b, PAGE);
    let mut clip = Clip::memory();
    // the text field: select all, copy, cut, paste
    let s = right_click(&mut b, 10.0, 215.0, false).unwrap();
    pick(&mut b, &s, SELECT_ALL_FIELD, &mut clip);
    let s = right_click(&mut b, 10.0, 215.0, false).unwrap();
    assert_eq!(entry(&b, &s, COPY_FIELD).map(|e| e.1), Some(true));
    pick(&mut b, &s, COPY_FIELD, &mut clip);
    assert_eq!(b.copied.take().as_deref(), Some("field text"));
    let s = right_click(&mut b, 10.0, 215.0, false).unwrap();
    pick(&mut b, &s, CUT_FIELD, &mut clip);
    assert_eq!(b.copied.take().as_deref(), Some("field text"));
    assert_eq!(eval(&mut b, idx, "document.getElementById('f').value"), "");
    clip.set("pasted");
    let s = right_click(&mut b, 10.0, 215.0, false).unwrap();
    pick(&mut b, &s, PASTE, &mut clip);
    assert_eq!(eval(&mut b, idx, "document.getElementById('f').value"), "pasted");
    // a password field: never copied or cut
    let s = right_click(&mut b, 10.0, 245.0, false).unwrap();
    assert!(s.info.password);
    pick(&mut b, &s, SELECT_ALL_FIELD, &mut clip);
    let s = right_click(&mut b, 10.0, 245.0, false).unwrap();
    assert_eq!((entry(&b, &s, COPY_FIELD).unwrap().1, entry(&b, &s, CUT_FIELD).unwrap().1), (false, false));
    assert_eq!(pick(&mut b, &s, COPY_FIELD, &mut clip), Picked::Nothing);
    assert_eq!(b.copied, None);
    // the page: select all, find, bookmark, back, forward, reload
    eval(&mut b, idx, "document.activeElement.blur()");
    let s = right_click(&mut b, 350.0, 280.0, false).unwrap();
    pick(&mut b, &s, SELECT_ALL, &mut clip);
    assert!(b.tabs[idx].state.selection);
    let s = right_click(&mut b, 350.0, 280.0, false).unwrap();
    assert_eq!(pick(&mut b, &s, FIND, &mut clip), Picked::OpenFind);
    let s = right_click(&mut b, 350.0, 280.0, false).unwrap();
    pick(&mut b, &s, BOOKMARK, &mut clip);
    assert_eq!(b.bookmarked(), Some(true));
    let s = right_click(&mut b, 350.0, 280.0, false).unwrap();
    assert_eq!(entry(&b, &s, BOOKMARK).unwrap().0, "Remove bookmark");
    b.tabs[idx].history = vec!["http://127.0.0.1:1/before".to_string(), "https://example.test/page".to_string()].into();
    b.tabs[idx].pos = 1;
    let s = right_click(&mut b, 350.0, 280.0, false).unwrap();
    pick(&mut b, &s, BACK, &mut clip);
    assert_eq!((b.tabs[idx].url.as_str(), b.tabs[idx].pos), ("http://127.0.0.1:1/before", 0));
    // (the tab now navigates: the menu of the document before acts no more)
    assert_eq!(pick(&mut b, &s, FORWARD, &mut clip), Picked::Nothing);
    b.forward(idx);
    assert_eq!(b.tabs[idx].pos, 1);
    b.reload(idx);
    // save image: through the page's download path, into the test folder
    let idx = tab_with(&mut b, PAGE);
    load_images(&mut b, &rx);
    let s = right_click(&mut b, 10.0, 155.0, false).unwrap();
    pick(&mut b, &s, SAVE_IMAGE, &mut clip);
    let since = Instant::now();
    loop {
        let ev = rx.recv_timeout(Duration::from_secs(10)).expect("the download's news");
        let done = matches!(&ev, NetEvent::Download { update: loader::DownloadUpdate::Finished(_) | loader::DownloadUpdate::Refused(_), .. });
        b.on_net(ev);
        if done || since.elapsed() > Duration::from_secs(10) {
            break;
        }
    }
    // The folder is shared by every test of this process (others save an `image.png` of their own
    // meanwhile), so count nothing in it: the notice names the file this save made.
    let notice = b.notice.as_ref().map(|n| n.0.clone()).unwrap_or_default();
    let name = notice.strip_prefix("Downloaded ").and_then(|r| r.split(" to ").next()).unwrap_or("");
    assert!(!name.is_empty(), "one file saved: {notice:?}");
    let bytes = std::fs::read(dir.join(name)).unwrap_or_default();
    assert!(bytes.starts_with(&[0x89, b'P', b'N', b'G']), "the saved picture is in the folder: {notice:?}");
    let _ = idx;
}

#[test]
fn a_cancelled_contextmenu_shows_no_menu_and_shift_shows_it_without_the_event() {
    let (mut b, _rx) = browser();
    let idx = tab_with(&mut b, &format!("{PAGE}<script>var cm = 0; document.addEventListener('contextmenu', e => {{ cm++; e.preventDefault(); }});</script>"));
    assert!(right_click(&mut b, 10.0, 35.0, false).is_none(), "the page has a menu of its own");
    assert_eq!(eval(&mut b, idx, "cm"), "1");
    let s = right_click(&mut b, 10.0, 35.0, true).expect("Shift: the browser's menu");
    assert_eq!(s.info.link.as_deref(), Some("http://127.0.0.1:1/ok"));
    assert_eq!(eval(&mut b, idx, "cm"), "1", "Shift: the page heard no contextmenu");
    // the menu key fires it, and the page may cancel that too
    b.context_ask(10.0, 35.0, (0.0, 0.0), false, true);
    assert!(b.ctx.ready.is_none());
    assert_eq!(eval(&mut b, idx, "cm"), "2");
}

#[test]
fn shift_waits_a_moment_then_opens_the_windows_own_menu_and_drops_the_late_answer() {
    let (mut b, _rx) = browser();
    b.page_wake = Some(Arc::new(|| {}));
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    let nav = b.next_nav;
    b.next_nav += 1;
    b.tabs[idx].nav = nav;
    b.install(idx, nav, "https://example.test/one".into(), PAGE.into(), false, false);
    let since = Instant::now();
    while b.tabs[idx].state.nav != nav {
        assert!(since.elapsed() < Duration::from_secs(10), "the page never showed");
        b.poll_pages();
        std::thread::sleep(Duration::from_millis(2));
    }
    b.frame_active();
    // the window never waits: until the answer is read (here: not before SHIFT_WAIT), Shift
    // has nothing; once SHIFT_WAIT has passed, the window's own menu; the answer that comes
    // after that is dropped
    let answers = b.ctx.answers;
    b.context_ask(10.0, 35.0, (5.0, 5.0), true, false);
    assert!(b.ctx.ready.is_none());
    let due = b.context_due().expect("a time to come back");
    assert!(due > Instant::now() && b.ctx.ready.is_none());
    std::thread::sleep(SHIFT_WAIT + Duration::from_millis(20));
    assert_eq!(b.context_due(), None);
    let s = b.ctx.ready.take().expect("the window's own menu");
    assert!(s.info.link.is_none());
    assert!(b.context_entries(&s).iter().any(|e| matches!(e, MenuEntry::Item { id: RELOAD, enabled: true, .. })));
    while b.ctx.answers == answers {
        assert!(since.elapsed() < Duration::from_secs(10), "the answer never arrived");
        b.poll_pages();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(b.ctx.ready.is_none(), "the late answer opens nothing");
    // a plain right click has no menu until the page answers
    b.context_ask(10.0, 35.0, (5.0, 5.0), false, false);
    assert!(b.ctx.ready.is_none() && b.context_due().is_none());
}

#[test]
fn save_image_only_for_an_image_that_loaded_and_never_with_the_top_page_for_a_frame() {
    let (mut b, _rx) = browser();
    tab_with(&mut b, "<style>body{margin:0}</style><img src='http://127.0.0.1:1/setup.exe' style='display:block;width:50px;height:50px'>");
    let mut clip = Clip::memory();
    let s = right_click(&mut b, 10.0, 10.0, false).expect("a menu");
    assert_eq!((s.info.image.as_deref(), s.info.image_loaded), (Some("http://127.0.0.1:1/setup.exe"), false));
    assert_eq!(entry(&b, &s, SAVE_IMAGE).map(|e| e.1), Some(false));
    let downloads = b.page_downloads.len();
    assert_eq!(pick(&mut b, &s, SAVE_IMAGE, &mut clip), Picked::Nothing);
    assert_eq!(b.page_downloads.len(), downloads, "nothing fetched");
    // the asker (the referrer's source) of a save: the page, or nobody for a framed image
    let top = Shown { from: "https://example.test/page".into(), ..s.clone() };
    assert_eq!(super::save_asker(&top), "https://example.test/page");
    let framed = Shown { info: ContextInfo { in_frame: true, ..s.info.clone() }, ..top };
    assert_eq!(super::save_asker(&framed), "");
}

#[test]
fn a_field_edit_is_refused_once_script_moved_the_keyboard() {
    let (mut b, _rx) = browser();
    let idx = tab_with(
        &mut b,
        &format!("{PAGE}<input id=g value='other' style='position:absolute;top:270px;left:0;width:200px;height:20px'>\
         <script>document.getElementById('f').addEventListener('contextmenu', () => setTimeout(() => document.getElementById('g').focus(), 50));</script>"),
    );
    let mut clip = Clip::memory();
    clip.set("pasted");
    let s = right_click(&mut b, 10.0, 215.0, false).unwrap();
    assert!(s.info.editable && s.info.field != 0);
    // the timer runs before the user picks
    assert_eq!(eval(&mut b, idx, "document.activeElement.id"), "f");
    let later = b.now_ms() + 1000.0;
    b.to_page(idx, ToPage::Tick { now_ms: later, frame: false, active: true, force: true });
    assert_eq!(eval(&mut b, idx, "document.activeElement.id"), "g");
    for id in [PASTE, SELECT_ALL_FIELD] {
        pick(&mut b, &s, id, &mut clip);
    }
    assert_eq!(eval(&mut b, idx, "document.getElementById('g').value"), "other", "not into the field the script chose");
    assert_eq!(eval(&mut b, idx, "document.getElementById('f').value"), "field text");
    assert_eq!(eval(&mut b, idx, "getSelection().toString().length"), "0");
    // the control: with the keyboard still in the field, the paste lands
    let s = right_click(&mut b, 10.0, 275.0, false).unwrap();
    pick(&mut b, &s, PASTE, &mut clip);
    assert_eq!(eval(&mut b, idx, "document.getElementById('g').value"), "otherpasted");
}

#[test]
fn scripted_keys_name_the_menu_key_and_shift_f10() {
    use crate::edit_keys::{parse_keys, KeyStep};
    use winit::keyboard::{Key as WKey, NamedKey};
    assert_eq!(
        parse_keys("menu shift+f10 down enter esc"),
        vec![
            KeyStep::Press { key: WKey::Named(NamedKey::ContextMenu), ctrl: false, shift: false },
            KeyStep::Press { key: WKey::Named(NamedKey::F10), ctrl: false, shift: true },
            KeyStep::Press { key: WKey::Named(NamedKey::ArrowDown), ctrl: false, shift: false },
            KeyStep::Press { key: WKey::Named(NamedKey::Enter), ctrl: false, shift: false },
            KeyStep::Press { key: WKey::Named(NamedKey::Escape), ctrl: false, shift: false },
        ]
    );
}

#[test]
fn the_round_trip_through_a_page_thread_drops_stale_answers() {
    let (mut b, _rx) = browser();
    b.page_wake = Some(Arc::new(|| {}));
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    let wait = |b: &mut Browser, what: &str, f: &dyn Fn(&Browser) -> bool| {
        let since = Instant::now();
        while !f(b) {
            assert!(since.elapsed() < Duration::from_secs(10), "{what}");
            b.poll_pages();
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    let nav = b.next_nav;
    b.next_nav += 1;
    b.tabs[idx].nav = nav;
    b.install(idx, nav, "https://example.test/one".into(), PAGE.into(), false, false);
    wait(&mut b, "the page showed", &|b| b.tabs[b.active].state.nav == nav);
    b.frame_active();
    // two questions in a row: only the answer to the second counts (both arrive, in order)
    let n = b.ctx.answers;
    b.context_ask(10.0, 5.0, (0.0, 0.0), false, false);
    b.context_ask(10.0, 35.0, (0.0, 0.0), false, false);
    let last = b.ctx.seq;
    wait(&mut b, "both answers", &|b| b.ctx.answers >= n + 2);
    let s = b.ctx.ready.take().expect("the second answer");
    assert_eq!((s.seq, s.info.link.as_deref()), (last, Some("http://127.0.0.1:1/ok")));
    // a question, then the tab navigates before the answer is read: it arrives, and is dropped
    let n = b.ctx.answers;
    b.context_ask(10.0, 35.0, (0.0, 0.0), false, false);
    b.tabs[idx].nav += 1;
    wait(&mut b, "the answer", &|b| b.ctx.answers > n);
    assert!(b.ctx.ready.is_none(), "another navigation since");
    b.tabs[idx].nav -= 1;
    // a question, then another tab comes to the front: it arrives, and is dropped
    let n = b.ctx.answers;
    b.context_ask(10.0, 35.0, (0.0, 0.0), false, false);
    let other = b.new_tab("invis://newtab");
    b.active = other;
    wait(&mut b, "the answer", &|b| b.ctx.answers > n);
    assert!(b.ctx.ready.is_none(), "another tab in front");
    // and a menu opened before is no longer current
    assert!(!b.context_current(&s));
}

#[test]
fn a_link_in_a_frame_opens_as_a_document_of_no_origin_never_as_the_tabs() {
    let (mut b, _rx) = browser();
    let inner = "<body style='margin:0'><a href='http://127.0.0.1:1/framed' style='display:block;width:200px;height:40px'>f</a>";
    let idx = tab_with(
        &mut b,
        &format!("<style>body{{margin:0}}</style><a class=at href='http://127.0.0.1:1/top' style='position:absolute;top:0;left:0;width:200px;height:20px;display:block'>t</a><iframe style='position:absolute;top:50px;left:0;border:0;width:300px;height:100px' srcdoc=\"{inner}\"></iframe>"),
    );
    for _ in 0..6 {
        b.frame_active();
    }
    let mut clip = Clip::memory();
    let opened = |b: &Browser, url: &str| b.tabs.iter().find(|t| t.history.get(0).is_some_and(|h| h == url)).map(|t| t.history.by(0).cloned());
    let s = right_click(&mut b, 10.0, 60.0, false).expect("a menu");
    assert_eq!((s.info.in_frame, s.info.link.as_deref()), (true, Some("http://127.0.0.1:1/framed")));
    pick(&mut b, &s, OPEN_LINK, &mut clip);
    assert_eq!(opened(&b, "http://127.0.0.1:1/framed"), Some(Some(crate::nav_by::NavBy::unknown())));
    // the tab's own document's link: that document asks
    let s = right_click(&mut b, 10.0, 5.0, false).expect("a menu");
    assert!(!s.info.in_frame);
    pick(&mut b, &s, OPEN_LINK, &mut clip);
    let by = opened(&b, "http://127.0.0.1:1/top").expect("opened").expect("named");
    assert_eq!((by.from.as_str(), by.foreign), ("https://example.test/page", false));
    let _ = idx;
}
