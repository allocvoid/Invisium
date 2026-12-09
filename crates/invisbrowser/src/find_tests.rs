//! Find in page between the window and a page: the round trip through a page thread, a
//! busy page answering late, searching again after the page changes, the bar's state in the
//! browser, and what the bar says.

use crate::app::Browser;
use crate::find::{status_text, FindCmd, Found};
use crate::loader::Sink;
use crate::msg::{FromPage, LoadDoc, ToPage};
use crate::pagethread::PageThread;
use crate::settings::Settings;
use invisium::page::find::FindReport;
use invisium_net::NetService;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn browser() -> Browser {
    let (tx, _rx) = std::sync::mpsc::channel();
    let tx = Mutex::new(tx);
    let sink: Sink = Arc::new(move |ev| {
        let _ = tx.lock().unwrap().send(ev);
    });
    let mut b = Browser::with_settings(sink, Settings::default());
    b.settings.javascript = true;
    b.viewport = (400.0, 300.0);
    b
}

/// A tab (pages on this thread) showing `html`, laid out.
fn tab(b: &mut Browser, html: &str) -> usize {
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    let nav = b.next_nav;
    b.next_nav += 1;
    b.tabs[idx].nav = nav;
    b.install(idx, nav, "https://example.test/page".into(), html.into(), false, false);
    b.frame_active();
    idx
}

/// A page thread showing `html`, shown and laid out once.
fn thread(html: &str) -> PageThread {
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
    wait_for(&mut t, |m| matches!(m, FromPage::Shown { .. }).then_some(()));
    t.send(ToPage::Tick { now_ms: 0.0, frame: true, active: true, force: true });
    wait_for(&mut t, |m| matches!(m, FromPage::FrameDone).then_some(()));
    t
}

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

fn found(m: &FromPage) -> Option<Found> {
    match m {
        FromPage::Found(f) => Some(f.clone()),
        _ => None,
    }
}

#[test]
fn a_query_and_steps_go_through_the_page_thread_and_changes_are_searched_again() {
    let mut t = thread(
        "<p>one cat</p><p>two cat</p><div style='height:3000px'></div><p>far cat</p>
         <script>setTimeout(function () { document.body.appendChild(document.createElement('p')).textContent = 'late cat'; }, 300);</script>",
    );
    t.send(ToPage::Find(FindCmd::Query { seq: 1, text: "CAT".into(), case: false }));
    let f = wait_for(&mut t, found);
    assert_eq!((f.seq, f.report.count, f.report.current), (1, 3, Some(0)));
    assert!(f.report.rect.is_some());
    t.send(ToPage::Find(FindCmd::Step { seq: 2, back: true }));
    // the far match was brought into view: the window hears the new scroll position with
    // the answer
    let (mut f, mut scroll) = (None, None);
    let until = Instant::now() + Duration::from_secs(5);
    while f.is_none() || scroll.is_none() {
        for m in t.poll() {
            f = f.or(found(&m));
            if let FromPage::State(s) = &m {
                scroll = Some(s.scroll);
            }
        }
        assert!(Instant::now() < until, "waited in vain");
        std::thread::sleep(Duration::from_millis(1));
    }
    let f = f.unwrap();
    assert_eq!((f.seq, f.report.current), (2, Some(2)), "back from the first is the last");
    assert!(scroll.unwrap().1 > 1000.0, "{scroll:?}");
    // the page adds a match by itself: searched again with its next frame, said unasked
    let start = Instant::now();
    let f = loop {
        let now = start.elapsed().as_secs_f64() * 1000.0 + 10.0;
        t.send(ToPage::Tick { now_ms: now, frame: true, active: true, force: true });
        // (read whole batches: the answer comes after the frame's `FrameDone`)
        let mut got = None;
        let mut done = false;
        while !done {
            for m in t.poll() {
                done |= matches!(m, FromPage::FrameDone);
                got = got.or(found(&m));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        if let Some(f) = got {
            break f;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "never searched again");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!((f.seq, f.report.count), (2, 4));
    t.send(ToPage::Find(FindCmd::Close));
    t.send(ToPage::Shutdown);
}

#[test]
fn a_busy_page_answers_late_and_the_window_never_waits() {
    let mut t = thread("<p>needle</p><script>setTimeout(function(){var t=Date.now();while(Date.now()-t<800){}},50);</script>");
    // let the spin start
    std::thread::sleep(Duration::from_millis(80));
    t.send(ToPage::Tick { now_ms: 100.0, frame: false, active: true, force: true });
    std::thread::sleep(Duration::from_millis(50));
    let t0 = Instant::now();
    t.send(ToPage::Find(FindCmd::Query { seq: 7, text: "needle".into(), case: false }));
    let _ = t.poll();
    assert!(t0.elapsed() < Duration::from_millis(50), "sending and polling do not wait for the page");
    let f = wait_for(&mut t, found);
    assert_eq!((f.seq, f.report.count), (7, 1));
    assert!(t0.elapsed() > Duration::from_millis(200), "it answered after the script: {:?}", t0.elapsed());
    t.send(ToPage::Shutdown);
}

#[test]
fn the_browser_keeps_the_bar_state_and_drops_stale_answers() {
    let mut b = browser();
    let idx = tab(&mut b, "<p id=p>cat dog cat</p><p>cat</p>");
    b.find_query("cat", false);
    assert_eq!(b.find.report.as_ref().map(|r| (r.count, r.current)), Some((3, Some(0))));
    b.find_step(false);
    b.find_step(false);
    assert_eq!(b.find.report.as_ref().and_then(|r| r.current), Some(2));
    // an answer to an older command is stale
    let seq = b.find.seq;
    b.from_page(idx, FromPage::Found(Found { seq: seq - 1, report: FindReport { count: 99, ..FindReport::default() }, seed: None }));
    assert_eq!(b.find.report.as_ref().map(|r| r.count), Some(3));
    // a page's word is kept within what the bar can say
    b.from_page(idx, FromPage::Found(Found { seq, report: FindReport { count: u32::MAX, capped: true, current: Some(u32::MAX), rect: None }, seed: None }));
    assert_eq!(b.find.report.as_ref().map(|r| (r.count, r.current)), Some((10_000, None)));
    // an empty query clears; closing resets
    b.find_query("  ", false);
    assert_eq!(b.find.report, None);
    b.find_query("dog", true);
    assert_eq!(b.find.report.as_ref().map(|r| r.count), Some(1));
    b.find_close();
    assert!(!b.find.open && b.find.text.is_empty() && b.find.report.is_none());
}

/// The last find command tab `idx`'s page heard (0: none), and whether it shows a current
/// match (its highlights).
fn heard(b: &mut Browser, idx: usize) -> (u64, bool) {
    let host = b.tabs[idx].pages.host().expect("a host on this thread");
    let seq = host.find_seq;
    let lit = !host.page.as_ref().expect("a page").page.find_current_rects().is_empty();
    (seq, lit)
}

#[test]
fn ctrl_f_with_text_selected_starts_from_it() {
    let mut b = browser();
    let one = tab(&mut b, "<p id=p>pick me</p><p>pick me</p>");
    {
        let host = b.tabs[one].pages.host().expect("a host on this thread");
        let page = &mut host.page.as_mut().expect("a page").page;
        page.eval("getSelection().selectAllChildren(document.getElementById('p'));");
    }
    b.frame_active();
    assert!(b.tabs[one].state.selection);
    b.find_open(true);
    assert_eq!(b.find.seed.as_deref(), Some("pick me"));
    let seed = b.find.seed.take().unwrap();
    b.find_query(&seed, false);
    assert_eq!(b.find.report.as_ref().map(|r| r.count), Some(2));
}

#[test]
fn the_query_never_follows_the_user_to_another_tab() {
    let mut b = browser();
    let one = tab(&mut b, "<p>pick me</p><p>pick me</p>");
    b.find_query("pick", false);
    assert_eq!(b.find.report.as_ref().map(|r| r.count), Some(2));
    let old_seq = b.find.seq;
    assert_eq!(heard(&mut b, one), (old_seq, true));
    // another tab comes to the front: it hears nothing, and the bar shows ITS OWN query
    // (none: never searched) and says nothing
    let two = tab(&mut b, "<p>pick me pick me pick me</p>");
    assert_eq!(b.active, two);
    for _ in 0..3 {
        b.find_follow();
        b.frame_active();
    }
    assert_eq!(heard(&mut b, two), (0, false), "no query reached the new tab");
    assert_eq!(heard(&mut b, one), (old_seq, true), "the tab behind keeps its own highlights, and was sent nothing");
    assert_eq!(b.find.report, None, "the bar says nothing (not \"no matches\")");
    assert_eq!(crate::find::status_text(b.find.report.as_ref()), None);
    assert!(b.find.open && b.find.text.is_empty(), "the field shows the new tab's own (empty) query");
    // (d) a late answer from the tab behind does not show for this one
    b.from_page(one, FromPage::Found(Found { seq: old_seq, report: FindReport { count: 2, current: Some(1), ..FindReport::default() }, seed: None }));
    assert_eq!(b.find.report, None);
    // Enter / F3 with the new tab's own (empty) query searches nothing
    b.find_step(false);
    assert_eq!(heard(&mut b, two), (0, false));
    // switching back shows that tab's own query, count and current match (the latest
    // answer its page gave while behind), and sends nothing to anyone
    b.active = one;
    assert!(b.find_follow());
    assert!(b.find.field_changed, "the bar is to show it");
    // (the window's `news` puts it into the bar)
    b.find.field_changed = false;
    assert_eq!((b.find.text.as_str(), b.find.case), ("pick", false));
    assert_eq!(b.find.report.as_ref().map(|r| (r.count, r.current)), Some((2, Some(1))));
    assert_eq!(heard(&mut b, one), (old_seq, true));
    assert_eq!(heard(&mut b, two), (0, false));
    // (c) Enter there steps ITS query
    b.find_step(false);
    assert!(heard(&mut b, one).0 > old_seq);
    // typed while the second tab is in front: that tab's own query, sent to it alone
    b.active = two;
    b.find_follow();
    b.find.field_changed = false;
    b.find_query("me", true);
    let (seq, lit) = heard(&mut b, two);
    assert!(seq > old_seq && lit);
    assert_eq!(b.find.at.map(|a| a.0), Some(b.tabs[two].id));
    assert_eq!(b.find.report.as_ref().map(|r| (r.count, r.current)), Some((3, Some(0))));
    // an answer from the tab behind, even with the current number, does not bring its count
    let seq = b.find.seq;
    b.from_page(one, FromPage::Found(Found { seq, report: FindReport { count: 2, ..FindReport::default() }, seed: None }));
    assert_eq!(b.find.report.as_ref().map(|r| r.count), Some(3));
    // closing the bar takes the highlights off in every tab and forgets every query
    b.find_close();
    assert!(!heard(&mut b, one).1 && !heard(&mut b, two).1);
    b.active = one;
    b.find_follow();
    assert!(b.find.text.is_empty() && b.find.report.is_none());
}

#[test]
fn no_keystroke_typed_for_one_site_reaches_another_sites_page() {
    use invis_chrome::{Action, Chrome, Theme};
    let mut b = browser();
    let mut chrome = Chrome::new(Theme::invis());
    let one = tab(&mut b, "<p>secret secret</p>");
    chrome.open_find();
    crate::find::action(&mut b, Action::FindOpen);
    chrome.set_find_text("secret");
    crate::find::action(&mut b, Action::FindQuery { text: "secret".into(), case: true });
    crate::find::news(&mut b, &mut chrome);
    let seq_one = heard(&mut b, one).0;
    assert!(seq_one > 0);
    // another site comes to the front; before the bar has looked again, keystrokes typed
    // for the first site arrive (the field still holds its text): none reaches the new page
    let two = tab(&mut b, "<p>secret secretx secret</p>");
    crate::find::action(&mut b, Action::FindQuery { text: "secretx".into(), case: true });
    crate::find::action(&mut b, Action::FindStep { back: false });
    crate::find::action(&mut b, Action::FindQuery { text: "secretxy".into(), case: true });
    assert_eq!(heard(&mut b, two), (0, false), "nothing typed for the first site reached the second");
    // the bar shows the second site's own query (empty, case off) and says nothing
    crate::find::news(&mut b, &mut chrome);
    assert_eq!((chrome.find_text(), chrome.find_case()), ("", false));
    // Enter, F3 and the next keystroke act on the second site's own query only
    crate::find::action(&mut b, Action::FindStep { back: false });
    assert_eq!(heard(&mut b, two), (0, false));
    crate::find::action(&mut b, Action::FindQuery { text: "x".into(), case: false });
    assert!(heard(&mut b, two).0 > seq_one);
    // back to the first site: its own query in the bar, its highlights, nothing sent
    let seq_two = heard(&mut b, two).0;
    b.active = one;
    crate::find::news(&mut b, &mut chrome);
    assert_eq!((chrome.find_text(), chrome.find_case()), ("secret", true));
    assert_eq!(heard(&mut b, one), (seq_one, true));
    assert_eq!(heard(&mut b, two).0, seq_two);
    assert_eq!(b.find.report.as_ref().map(|r| r.count), Some(2));
    // the first site's selected text (Ctrl+F), not yet taken by the bar when the second site
    // comes to the front, does not become the second site's query
    b.find.seed = Some("from one".into());
    b.active = two;
    crate::find::news(&mut b, &mut chrome);
    assert_eq!(chrome.find_text(), "x");
    assert_eq!(heard(&mut b, two).0, seq_two);
    b.active = one;
    crate::find::news(&mut b, &mut chrome);
    assert_eq!(chrome.find_text(), "secret");
    assert_eq!(heard(&mut b, one), (seq_one, true), "the first site heard nothing of it");
}

#[test]
fn the_query_never_follows_the_user_to_another_document_in_the_same_tab() {
    let mut b = browser();
    let idx = tab(&mut b, "<p>pick me</p>");
    b.find_query("pick", false);
    assert_eq!(b.find.report.as_ref().map(|r| r.count), Some(1));
    let old_seq = b.find.seq;
    // a link followed (or reload, back, forward): another document in the same tab
    let nav = b.next_nav;
    b.next_nav += 1;
    b.tabs[idx].nav = nav;
    b.install(idx, nav, "https://example.test/next".into(), "<p>pick pick pick pick</p>".into(), false, false);
    b.frame_active();
    for _ in 0..3 {
        b.find_follow();
        b.frame_active();
    }
    assert_eq!(heard(&mut b, idx), (old_seq, false), "the new document heard no query and shows nothing");
    assert_eq!(b.find.report, None);
    assert!(b.find.open && b.find.text == "pick");
    // a late answer from the document before is dropped
    b.from_page(idx, FromPage::Found(Found { seq: old_seq, report: FindReport { count: 1, current: Some(0), ..FindReport::default() }, seed: None }));
    assert_eq!(b.find.report, None);
    // Enter searches the new document
    b.find_step(false);
    assert!(heard(&mut b, idx).1);
    assert_eq!(b.find.report.as_ref().map(|r| (r.count, r.current)), Some((4, Some(0))));
}

#[test]
fn what_the_bar_says() {
    let r = |count, capped, current| FindReport { count, capped, current, rect: None };
    assert_eq!(status_text(None), None);
    assert_eq!(status_text(Some(&r(0, false, None))).as_deref(), Some("no matches"));
    assert_eq!(status_text(Some(&r(17, false, Some(2)))).as_deref(), Some("3 of 17"));
    assert_eq!(status_text(Some(&r(10_000, true, Some(9_999)))).as_deref(), Some("10,000 of 10,000+"));
    assert_eq!(crate::find::clean(&format!("a\u{7}b{}", "x".repeat(2000))).chars().count(), 1000);
}
