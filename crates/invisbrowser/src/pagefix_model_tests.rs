//! A tab's history under navigations that end every way (ROUND5 PAGEFIX rounds 4-5): named
//! cases, then a random-sequence test that drives the real browser code (`app_history.rs`,
//! `app_pending.rs`, `tab_history.rs`) with a fake host and checks the invariants after every
//! step. Nothing is fetched: addresses use a scheme the network stack refuses, or
//! `Browser::no_network` keeps documents pending until the test answers.

use crate::app::Browser;
use crate::loader::{DownloadUpdate, NetEvent};
use crate::msg::{Ask, FromPage, Pointer, ToPage};
use crate::nav_by::NavBy;
use crate::pagefix_tests::{browser, shown_now};
use crate::tab_history::{Entry, MAX_ENTRIES};
use invisium::page::{PointerButton, SameDocNav};

const H: &str = "x-test://h";

/// What a hand-back must give back.
type State = (Vec<Entry>, usize, String, u64);

fn state(b: &Browser, idx: usize) -> State {
    let t = &b.tabs[idx];
    (t.history.entries().to_vec(), t.pos, t.url.clone(), t.nav)
}

/// A tab that went through `pages` in order, each shown (entry 0 is the new-tab page).
fn tab_through(b: &mut Browser, pages: &[&str]) -> usize {
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    for p in pages {
        b.navigate(idx, &format!("{H}/{p}"), true, None);
        shown_now(b, idx, &format!("{H}/{p}"), &format!("<body>{p}"));
    }
    idx
}

fn download(b: &mut Browser, idx: usize) {
    let (tab, nav) = (b.tabs[idx].id, b.tabs[idx].nav);
    let update = DownloadUpdate::Started { name: "f".into(), path: std::path::PathBuf::from("never-written"), total: None };
    b.on_net(NetEvent::Download { tab, nav, id: 900 + nav, update });
}

fn press(b: &mut Browser, idx: usize) {
    b.to_page(idx, ToPage::Pointer(Pointer::Up { x: 1.0, y: 1.0, button: PointerButton::Primary, new_tab: false }));
}

#[test]
fn two_backs_then_stop_or_a_download_leave_the_tab_as_it_was() {
    for end in ["stop", "download"] {
        let (mut b, _rx) = browser();
        let idx = tab_through(&mut b, &["a", "b", "c", "d"]);
        let before = state(&b, idx);
        b.back(idx);
        b.back(idx);
        assert_eq!(b.tabs[idx].pos, 2, "{end}: on the way to b");
        if end == "stop" {
            b.stop(idx);
        } else {
            download(&mut b, idx);
        }
        assert_eq!(state(&b, idx), before, "{end}");
        assert!(!b.tabs[idx].pending.under_way());
        // d writes only its own entry
        let d = b.tabs[idx].state.nav;
        b.same_doc(idx, d, SameDocNav { url: format!("{H}/d#x"), sid: 1, from: 0, replace: true }, false, u64::MAX);
        assert_eq!(b.tabs[idx].history[3], format!("{H}/c"), "{end}");
        assert_eq!(b.tabs[idx].history[4], format!("{H}/d#x"), "{end}");
    }
}

#[test]
fn back_then_a_typed_address_then_a_download_or_stop_leave_the_tab_as_it_was() {
    for end in ["stop", "download"] {
        let (mut b, _rx) = browser();
        let idx = tab_through(&mut b, &["a", "b", "c", "d"]);
        let before = state(&b, idx);
        b.back(idx);
        b.navigate(idx, &format!("{H}/typed"), true, None);
        assert_eq!(b.tabs[idx].history.len(), 5, "{end}: d's entry was cut while under way");
        if end == "stop" {
            b.stop(idx);
        } else {
            download(&mut b, idx);
        }
        assert_eq!(state(&b, idx), before, "{end}");
    }
}

#[test]
fn a_no_content_answer_or_a_refused_back_leave_the_tab_as_it_was() {
    let (mut b, _rx) = browser();
    let idx = tab_through(&mut b, &["a", "b", "c"]);
    let before = state(&b, idx);
    b.back(idx);
    b.navigate(idx, &format!("{H}/empty"), true, None);
    let resp = invisium_net::Response {
        url: invisium_net::Url::parse(&format!("{H}/empty")).expect("url"),
        status: 204,
        headers: invisium_net::Headers::new(),
        body: Vec::new(),
        mime: String::new(),
        charset: None,
        from_cache: false,
        redirects: 0,
        via: invisium_net::Route::Direct,
        served_local: false,
    };
    let (tab, nav) = (b.tabs[idx].id, b.tabs[idx].nav);
    b.on_net(NetEvent::Document { tab, nav, result: Ok(resp) });
    assert_eq!(state(&b, idx), before, "no content");
    assert!(!b.tabs[idx].pending.under_way());
    // Back to an entry whose address may not be opened (an object address) starts nothing
    let mut h = b.tabs[idx].history.clone();
    *h.get_mut(2).unwrap() = "blob:x-test://h/1".into();
    b.tabs[idx].history = h;
    let before = state(&b, idx);
    b.back(idx);
    assert_eq!(state(&b, idx), before, "refused");
    assert!(!b.tabs[idx].pending.under_way());
}

#[test]
fn stop_after_the_document_went_to_the_host_and_before_it_is_shown_leaves_the_tab_as_it_was() {
    let (mut b, _rx) = browser();
    let idx = tab_through(&mut b, &["a", "b"]);
    let (before, shown, title) = (state(&b, idx), b.tabs[idx].state.nav, b.tabs[idx].title.clone());
    b.navigate(idx, &format!("{H}/slow"), true, None);
    // its answer came; its stylesheet keeps the host from showing it
    let nav = b.tabs[idx].nav;
    b.tabs[idx].doc_pending = false;
    b.tabs[idx].doc_handle = None;
    b.install(idx, nav, format!("{H}/slow"), format!("<link rel=stylesheet href='{H}/s.css'><title>new</title><body>slow"), false, false);
    b.frame_active();
    assert_eq!(b.tabs[idx].state.nav, shown, "not shown yet");
    assert!(b.tabs[idx].pending.under_way());
    b.stop(idx);
    assert_eq!(state(&b, idx), before);
    assert_eq!((b.tabs[idx].title.clone(), b.tabs[idx].url.clone()), (title, format!("{H}/b")));
    assert!(!b.tabs[idx].pending.under_way());
}

#[test]
fn a_click_during_the_load_adds_an_entry_and_an_explicit_replace_does_not() {
    for (explicit, want) in [(false, 5), (true, 4)] {
        let (mut b, _rx) = browser();
        let idx = tab_through(&mut b, &["a", "b", "c"]);
        let nav = b.tabs[idx].state.nav;
        press(&mut b, idx);
        b.from_page(idx, FromPage::NavReplace { nav, explicit });
        b.from_page(idx, FromPage::Action { nav, ask: Ask::Navigate { url: format!("{H}/next"), new_tab: false }, user: true });
        assert_eq!(b.tabs[idx].history.len(), want, "explicit {explicit}");
    }
}

#[test]
fn sixty_navigations_leave_fifty_entries() {
    let (mut b, _rx) = browser();
    let names: Vec<String> = (0..60).map(|i| format!("n{i}")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let idx = tab_through(&mut b, &refs);
    let t = &b.tabs[idx];
    assert_eq!((t.history.len(), t.pos), (MAX_ENTRIES, MAX_ENTRIES - 1));
    assert_eq!(t.history[t.pos], format!("{H}/n59"));
    assert_eq!(t.history[0], format!("{H}/n10"));
    assert_eq!(b.back_target(idx), Some(MAX_ENTRIES - 2));
}

// ---------------------------------------------------------------- round 5: who may end it

/// A tab through `pages` at a web address (nothing fetched: `no_network`), then its pages
/// run by the test (`Pages::Asleep`).
fn web_tab(b: &mut Browser, pages: &[&str]) -> usize {
    b.no_network = true;
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    for p in pages {
        let url = format!("https://a.test/{p}");
        b.navigate(idx, &url, true, None);
        shown_now(b, idx, &url, &format!("<body>{p}"));
    }
    b.tabs[idx].pages = crate::pages::Pages::Asleep;
    idx
}

#[test]
fn history_go_from_a_timer_never_undoes_the_users_navigation() {
    for how in ["reload", "bookmark", "back"] {
        let (mut b, _rx) = browser();
        let idx = web_tab(&mut b, &["a", "b"]);
        let shown = b.tabs[idx].state.nav;
        // a click in the page, then (within the second) the user goes elsewhere
        press(&mut b, idx);
        std::thread::sleep(std::time::Duration::from_millis(2));
        match how {
            "reload" => b.reload(idx),
            "bookmark" => b.navigate(idx, "https://a.test/c", true, None),
            _ => b.back(idx),
        }
        let started = state(&b, idx);
        b.from_page(idx, FromPage::HistoryGo { nav: shown, delta: 0 });
        b.from_page(idx, FromPage::HistoryGo { nav: shown, delta: -1 });
        assert_eq!(state(&b, idx), started, "{how}: a click before it started ends nothing");
        assert!(b.tabs[idx].pending.under_way(), "{how}");
        if how == "back" {
            // a click after the Back: the page's go(0) still ends nothing
            press(&mut b, idx);
            b.from_page(idx, FromPage::HistoryGo { nav: shown, delta: 0 });
            assert_eq!(state(&b, idx), started, "go(0)");
        }
    }
}

#[test]
fn a_link_to_a_refused_address_does_not_end_the_users_navigation() {
    for to in ["invis://settings", "data:text/html,x"] {
        let (mut b, _rx) = browser();
        let idx = web_tab(&mut b, &["a", "b"]);
        let shown = b.tabs[idx].state.nav;
        b.navigate(idx, "https://a.test/slow", true, None);
        let started = state(&b, idx);
        std::thread::sleep(std::time::Duration::from_millis(2));
        press(&mut b, idx);
        b.from_page(idx, FromPage::Action { nav: shown, ask: Ask::Navigate { url: to.into(), new_tab: false }, user: true });
        assert_eq!(state(&b, idx), started, "{to}");
        assert!(b.tabs[idx].pending.under_way(), "{to}");
    }
}

#[test]
fn a_click_on_a_link_in_the_old_page_while_a_slow_one_loads_wins() {
    let (mut b, _rx) = browser();
    let idx = web_tab(&mut b, &["a", "b"]);
    let (before, shown) = (state(&b, idx), b.tabs[idx].state.nav);
    b.navigate(idx, "https://a.test/slow", true, None);
    std::thread::sleep(std::time::Duration::from_millis(2));
    press(&mut b, idx);
    b.from_page(idx, FromPage::Action { nav: shown, ask: Ask::Navigate { url: "https://a.test/link".into(), new_tab: false }, user: true });
    let t = &b.tabs[idx];
    assert_eq!(t.url, "https://a.test/link");
    // judged against the tab as it was: the slow one's entry is gone, the link's follows b
    let urls: Vec<&str> = t.history.iter().map(String::as_str).collect();
    assert_eq!(urls, [before.0.iter().map(|e| e.url.as_str()).collect::<Vec<_>>(), vec!["https://a.test/link"]].concat());
    // the shown page's own history.go after a click: the move is made against the old list
    let (mut b, _rx) = browser();
    let idx = web_tab(&mut b, &["a", "b"]);
    let shown = b.tabs[idx].state.nav;
    b.navigate(idx, "https://a.test/slow", true, None);
    std::thread::sleep(std::time::Duration::from_millis(2));
    press(&mut b, idx);
    b.from_page(idx, FromPage::HistoryGo { nav: shown, delta: -1 });
    assert_eq!((b.tabs[idx].pos, b.tabs[idx].history.len()), (1, 3));
    assert_eq!(b.tabs[idx].url, "https://a.test/a");
}

#[test]
fn the_document_stop_was_pressed_on_asks_for_nothing_until_the_host_drops_it() {
    let (mut b, _rx) = browser();
    let idx = web_tab(&mut b, &["a", "b"]);
    let before = state(&b, idx);
    b.navigate(idx, "https://a.test/held", true, None);
    let nav = b.tabs[idx].nav;
    b.tabs[idx].doc_pending = false;
    b.install(idx, nav, "https://a.test/held".into(), "<body>".into(), false, false);
    b.stop(idx);
    // its timers, before the host's answer
    b.from_page(idx, FromPage::NavReplace { nav, explicit: false });
    b.from_page(idx, FromPage::Action { nav, ask: Ask::Navigate { url: "https://a.test/away".into(), new_tab: false }, user: false });
    b.from_page(idx, FromPage::SameDoc { nav, nav_to: SameDocNav { url: "https://a.test/held#x".into(), sid: 1, from: 0, replace: false }, user: false, traversal: u64::MAX });
    // (even were it the document the tab last heard of as shown)
    b.tabs[idx].state.nav = nav;
    b.from_page(idx, FromPage::HistoryGo { nav, delta: -1 });
    b.tabs[idx].state.nav = before.3;
    assert_eq!(b.tabs[idx].nav, nav, "nothing started");
    assert_eq!(b.tabs[idx].history.len(), 4);
    b.from_page(idx, FromPage::Dropped { nav });
    assert_eq!(state(&b, idx), before);
}

#[test]
fn a_crash_after_stop_shows_the_crash_page_at_the_shown_documents_address() {
    let (mut b, _rx) = browser();
    let idx = web_tab(&mut b, &["a", "b"]);
    let before = state(&b, idx);
    b.navigate(idx, "https://a.test/held", true, None);
    let nav = b.tabs[idx].nav;
    b.tabs[idx].doc_pending = false;
    b.install(idx, nav, "https://a.test/held".into(), "<body>".into(), false, false);
    b.stop(idx);
    b.from_page(idx, FromPage::Crashed { nav });
    let t = &b.tabs[idx];
    assert_eq!((t.url.as_str(), t.pos, t.history.len()), ("https://a.test/b", before.1, before.0.len()));
}

#[test]
fn a_document_shown_late_after_many_newer_ones_has_its_own_address() {
    let (mut b, _rx) = browser();
    let idx = web_tab(&mut b, &["a", "b"]);
    let mut first = 0;
    for i in 0..6 {
        let url = format!("https://a.test/n{i}");
        b.navigate(idx, &url, false, None);
        let nav = b.tabs[idx].nav;
        b.tabs[idx].doc_pending = false;
        b.install(idx, nav, url, "<body>".into(), false, false);
        if i == 0 {
            first = nav;
        }
    }
    // the host had shown the first before it heard of the rest
    b.from_page(idx, FromPage::Shown { title: "n0".into(), url: "https://a.test/n0".into() });
    b.from_page(idx, FromPage::Committed { nav: first });
    b.stop(idx);
    let last = b.tabs[idx].nav;
    b.from_page(idx, FromPage::Dropped { nav: last });
    let t = &b.tabs[idx];
    assert!(!t.pending.under_way());
    assert_eq!((t.nav, t.url.as_str(), t.history[t.pos].as_str()), (first, "https://a.test/n0", "https://a.test/n0"));
    // who asked for it is not known any more: never taken to be the user
    assert_eq!(t.history.by(t.pos), Some(&NavBy::unknown()));
}

#[test]
fn a_tab_put_to_sleep_with_a_document_at_the_host_is_as_it_was() {
    let (mut b, _rx) = browser();
    b.no_network = true;
    let idx = b.new_tab("invis://newtab");
    for p in ["a", "b"] {
        let url = format!("https://a.test/{p}");
        b.navigate(idx, &url, true, None);
        shown_now(&mut b, idx, &url, "<body>");
    }
    let before = state(&b, idx);
    b.navigate(idx, "https://a.test/c", true, None);
    let nav = b.tabs[idx].nav;
    b.tabs[idx].doc_pending = false;
    b.install(idx, nav, "https://a.test/c".into(), format!("<link rel=stylesheet href='{H}/s.css'><body>c"), false, false);
    b.put_to_sleep(idx);
    assert_eq!(state(&b, idx), before);
    assert!(!b.tabs[idx].pending.under_way());
}

#[test]
fn only_shown_documents_go_to_the_history_library() {
    let (mut b, _rx) = browser();
    let idx = web_tab(&mut b, &["one"]);
    // (stopped after the host had it)
    b.navigate(idx, "https://a.test/two", true, None);
    let nav = b.tabs[idx].nav;
    b.tabs[idx].doc_pending = false;
    b.install(idx, nav, "https://a.test/two".into(), "<body>".into(), false, false);
    b.stop(idx);
    b.from_page(idx, FromPage::Dropped { nav });
    // (a download)
    b.navigate(idx, "https://a.test/three", true, None);
    download(&mut b, idx);
    let seen: Vec<String> = b.library.history.entries().iter().map(|e| e.url.clone()).collect();
    assert!(seen.iter().any(|u| u.contains("/one")), "{seen:?}");
    assert!(!seen.iter().any(|u| u.contains("/two") || u.contains("/three")), "{seen:?}");
}

// ---------------------------------------------------------------- the random-sequence test

/// xorshift64*: the same steps for the same seed, everywhere.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// Two web origins (`Browser::no_network`: nothing is fetched; the test answers).
const ORIGINS: [&str; 2] = ["https://a.test", "https://b.test"];

/// The host as the browser sees it, run by the test.
struct Fake {
    /// The document handed over and not shown yet, and its address.
    incoming: Option<(u64, String)>,
    /// The host heard Stop for `incoming`: it drops it at its next turn.
    cancelled: bool,
    /// What is on screen: its document and address.
    showing: (u64, String),
    /// `State` for the shown document not sent yet (the host sends it after `Committed`).
    state_due: Option<u64>,
    /// What the tab looked like (as the test saw it) right after each document was handed over.
    at_install: Vec<(u64, State)>,
}

/// What a hand-back must give.
#[derive(Clone)]
enum Expect {
    /// The tab as the test saw it before the first navigation of the chain.
    Exactly(State),
    /// An earlier document of the chain was shown late: the tab must be that one's, at its
    /// own address, the entries before `min_pos` of `start` kept.
    Shows { nav: u64, start: State, min_pos: usize },
}

fn origin_of(url: &str) -> String {
    match url.find("://") {
        Some(i) => {
            let rest = &url[i + 3..];
            let end = rest.find(['/', '#', '?']).unwrap_or(rest.len());
            url[..i + 3 + end].to_string()
        }
        None => String::new(),
    }
}

fn normal(url: &str) -> String {
    invisium_net::Url::parse(url).map(|u| u.as_str().to_string()).unwrap_or_default()
}

/// Entries `from[..keep]` are all still there, unchanged and in order, in `post` (the cap may
/// have dropped some: entries Back passes over, or the oldest).
fn kept(from: &[Entry], keep: usize, post: &[Entry]) -> Result<(), String> {
    let at_cap = post.len() >= MAX_ENTRIES;
    let mut j = 0;
    for (i, e) in from[..keep.min(from.len())].iter().enumerate() {
        if j < post.len() && post[j] == *e {
            j += 1;
        } else if !(at_cap && (e.left || e.mark.is_some_and(|m| m.skip) || j == 0)) {
            return Err(format!("entry {i} {e:?} changed or went"));
        }
    }
    Ok(())
}

fn check(b: &Browser, idx: usize, fake: &Fake, at: &dyn Fn() -> String) {
    let t = &b.tabs[idx];
    // I5
    assert!(t.history.len() <= MAX_ENTRIES, "{}", at());
    if t.pending.under_way() || t.doc_pending {
        return;
    }
    // I1: the tab is what the host shows: its document, its address, its entry
    assert_eq!((t.nav, t.url.as_str()), (fake.showing.0, fake.showing.1.as_str()), "{}", at());
    assert_eq!(t.history[t.pos], t.url, "{}", at());
    assert_eq!(t.url, t.shown_url, "{}", at());
    if let Some(m) = t.history.mark(t.pos) {
        assert_eq!(m.nav, fake.showing.0, "{}", at());
    }
    // I6 (also): the entries of one document have one asker (`nav_by.rs`)
    for w in t.history.entries().windows(2) {
        if let (Some(a), Some(c)) = (w[0].mark, w[1].mark) {
            if a.nav == c.nav {
                assert_eq!(w[0].by, w[1].by, "{}", at());
            }
        }
    }
    // I4: Back never lands on an entry Back passes over, and it is not off while an earlier
    // entry of another document that it does not pass over exists
    let target = b.back_target(idx);
    if let Some(to) = target {
        assert!(!t.history.skipped(to), "{}", at());
    }
    let base = |u: &str| u.split('#').next().unwrap_or("").to_string();
    let other = (0..t.pos).any(|i| !t.history.skipped(i) && base(&t.history[i]) != base(&t.url) && t.history.mark(i).map_or(true, |m| m.nav != fake.showing.0));
    if other {
        assert!(target.is_some(), "Back is off: {}", at());
    }
}

/// What a run went through (so the test is known to reach each case).
#[derive(Default, Debug)]
struct Seen {
    hand_backs: u32,
    commits: u32,
    restarts: u32,
    refused: u32,
    early_shown: u32,
    stop_gap_calls: u32,
    path_changes: u32,
    cross_origin_refused: u32,
    at_cap: u32,
    /// The user's Back / Forward / Reload sent again an entry a page asked for.
    page_replays: u32,
}

fn model_run(seed: u64, steps: usize) -> Seen {
    let mut seen = Seen::default();
    let (mut b, _rx) = browser();
    b.no_network = true;
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    let first = format!("{}/start", ORIGINS[0]);
    b.navigate(idx, &first, true, None);
    shown_now(&mut b, idx, &first, "<body>start");
    b.tabs[idx].pages = crate::pages::Pages::Asleep;
    let mut rng = Rng(seed);
    let mut fake = Fake { incoming: None, cancelled: false, showing: (b.tabs[idx].nav, b.tabs[idx].url.clone()), state_due: None, at_install: Vec::new() };
    let mut expect: Option<Expect> = None;
    // the lowest position the tab was at since the chain started
    let mut chain_min = usize::MAX;
    // the last click in a page: its step and the document (`state.nav`) it went to, while it
    // still counts (a second passing ends that)
    let mut click: Option<(usize, u64)> = None;
    // the step the latest navigation started
    let (mut last_start, mut max_nav) = (0usize, b.tabs[idx].nav);
    // Stop with the document at the host: that document, until the host drops it
    let mut stopped: Option<u64> = None;
    // the latest navigation that went to the network, and who its entry must name
    let mut expect_by: Option<(u64, Option<NavBy>)> = None;
    let mut k = 0u64;
    for step in 0..steps {
        k += 1;
        if rng.below(3) == 0 {
            // a second passes: clicks and gestures before it count no more
            b.tabs[idx].same_doc.age_for_test(crate::app_history::CREDIT_FOR);
            b.tabs[idx].gesture = None;
            click = None;
        }
        let pre = state(&b, idx);
        let was = b.tabs[idx].pending.under_way();
        let mut committed = false;
        // a page call: its document
        let mut call: Option<u64> = None;
        // a page navigation: who asked, as its entry must name it
        let mut asker: Option<NavBy> = None;
        // a document of the tab's navigation was put in its entry
        let mut installed: Option<u64> = None;
        let op = rng.below(22);
        let origin = ORIGINS[rng.below(2) as usize];
        let what: String;
        match op {
            0 | 1 => {
                what = if op == 0 { "user Back" } else { "user Forward" }.into();
                let shown_before = b.tabs[idx].shown_url.clone();
                if op == 0 {
                    b.back(idx);
                } else {
                    b.forward(idx);
                }
                let t = &b.tabs[idx];
                if !t.pending.under_way() && t.nav == fake.showing.0 && t.shown_url != shown_before {
                    // a move within the shown document: it is told where it is
                    fake.showing.1 = t.shown_url.clone();
                }
            }
            2 | 3 => {
                what = "typed".into();
                b.navigate(idx, &format!("{origin}/t{k}"), true, None);
            }
            4 => {
                what = "reload".into();
                b.reload(idx);
            }
            5 => {
                what = "stop".into();
                b.stop(idx);
                if let Some((m, _)) = &fake.incoming {
                    fake.cancelled = true;
                    if *m == b.tabs[idx].nav {
                        stopped = Some(*m);
                    }
                }
            }
            6 | 7 if b.tabs[idx].doc_pending => {
                what = "document arrives".into();
                let (nav, url) = (b.tabs[idx].nav, b.tabs[idx].url.clone());
                b.tabs[idx].doc_pending = false;
                b.tabs[idx].doc_handle = None;
                // (the host's load drops what it had not shown)
                if let Some((m, _)) = fake.incoming.take() {
                    b.from_page(idx, FromPage::Dropped { nav: m });
                }
                b.install(idx, nav, url.clone(), "<body>".into(), false, false);
                installed = Some(nav);
                fake.at_install.push((nav, state(&b, idx)));
                fake.incoming = Some((nav, url));
                fake.cancelled = false;
            }
            8 if b.tabs[idx].doc_pending => {
                what = "download".into();
                download(&mut b, idx);
            }
            9 if b.tabs[idx].doc_pending => {
                what = "failure page".into();
                let (nav, url) = (b.tabs[idx].nav, b.tabs[idx].url.clone());
                b.tabs[idx].doc_pending = false;
                b.tabs[idx].doc_handle = None;
                if let Some((m, _)) = fake.incoming.take() {
                    b.from_page(idx, FromPage::Dropped { nav: m });
                }
                b.install(idx, nav, url.clone(), "<body>error".into(), true, false);
                installed = Some(nav);
                // (an internal page is shown at once)
                b.from_page(idx, FromPage::Shown { title: "error".into(), url: url.clone() });
                b.from_page(idx, FromPage::Committed { nav });
                fake.showing = (nav, url);
                fake.state_due = Some(nav);
                committed = nav == b.tabs[idx].nav;
            }
            10 | 11 if fake.incoming.is_some() && !fake.cancelled => {
                // (also one the host has not yet heard it should drop)
                what = "shown".into();
                let (nav, url) = fake.incoming.take().unwrap();
                b.from_page(idx, FromPage::Shown { title: format!("doc {nav}"), url: url.clone() });
                b.from_page(idx, FromPage::Committed { nav });
                fake.showing = (nav, url.clone());
                fake.state_due = Some(nav);
                if nav == pre.3 {
                    committed = true;
                } else if was {
                    // an earlier navigation was shown while a later one is under way
                    seen.early_shown += 1;
                    let start = match &expect {
                        Some(Expect::Exactly(s)) => s.clone(),
                        Some(Expect::Shows { start, .. }) => start.clone(),
                        None => pre.clone(),
                    };
                    // (positions the chain passed through: entries below them are untouched)
                    expect = Some(Expect::Shows { nav, min_pos: chain_min, start });
                }
            }
            12 => {
                what = "click".into();
                press(&mut b, idx);
                click = Some((step, b.tabs[idx].state.nav));
            }
            13..=20 => {
                // a page: the one on screen mostly, the incoming one sometimes
                let from_incoming = rng.below(4) == 0 && fake.incoming.is_some();
                let nav = if from_incoming { fake.incoming.as_ref().unwrap().0 } else { fake.showing.0 };
                let home = b.tabs[idx].asker(nav).unwrap_or("").to_string();
                if !home.starts_with("https:") {
                    what = "(no script)".into();
                } else {
                    // a click and the call it runs, now
                    if !from_incoming && rng.below(3) == 0 {
                        press(&mut b, idx);
                        click = Some((step, b.tabs[idx].state.nav));
                    }
                    let user = click.is_some_and(|c| c.1 == nav) && rng.below(4) != 0;
                    call = Some(nav);
                    match op {
                        13 | 14 => {
                            let cross = rng.below(4) == 0;
                            let o = if cross { origin.to_string() } else { origin_of(&home) };
                            let url = if rng.below(2) == 0 { format!("{o}/p{k}") } else { format!("{}#f{k}", home.split('#').next().unwrap_or("")) };
                            what = format!("{} {url}", if op == 13 { "pushState" } else { "replaceState" });
                            let before_url = b.tabs[idx].shown_url.clone();
                            let n = SameDocNav { url: url.clone(), sid: k as u32, from: 0, replace: op == 14 };
                            b.from_page(idx, FromPage::SameDoc { nav, nav_to: n, user, traversal: u64::MAX });
                            let t = &b.tabs[idx];
                            if t.shown_url != before_url {
                                assert_eq!(t.shown_url, normal(&url), "seed {seed} step {step}: an address the page did not ask for");
                                assert_eq!(origin_of(&t.shown_url), origin_of(&home), "seed {seed} step {step}: another origin's address");
                                if url.contains("/p") {
                                    seen.path_changes += 1;
                                }
                                if nav == fake.showing.0 {
                                    fake.showing.1 = t.shown_url.clone();
                                }
                            } else if origin_of(&url) != origin_of(&home) {
                                seen.cross_origin_refused += 1;
                            }
                            // (the incoming document's own address moves with what it wrote)
                            if from_incoming && nav == b.tabs[idx].nav {
                                let u = b.tabs[idx].url.clone();
                                fake.incoming.as_mut().unwrap().1 = u;
                                let now = state(&b, idx);
                                if let Some(s) = fake.at_install.iter_mut().find(|s| s.0 == nav) {
                                    s.1 = now;
                                }
                            }
                        }
                        15 => {
                            let delta = rng.below(5) as i32 - 2;
                            what = format!("history.go({delta})");
                            let shown_before = b.tabs[idx].shown_url.clone();
                            b.from_page(idx, FromPage::HistoryGo { nav, delta });
                            let t = &b.tabs[idx];
                            if !t.pending.under_way() && t.nav == fake.showing.0 && t.shown_url != shown_before {
                                // a move within the shown document: it is told where it is
                                fake.showing.1 = t.shown_url.clone();
                            }
                        }
                        _ => {
                            let (url, replace) = match op {
                                16 | 17 => (format!("{origin}/l{k}"), None),
                                18 => (format!("{origin}/r{k}"), Some(true)),
                                19 => (home.clone(), Some(true)),
                                _ => (if rng.below(2) == 0 { "invis://settings".to_string() } else { "data:text/html,x".to_string() }, None),
                            };
                            what = format!("{} {url} user={user}", match op {
                                16 | 17 => "location =",
                                18 => "location.replace",
                                19 => "reload()",
                                _ => "link to a refused address",
                            });
                            // (a document still loading says so: its navigations replace unless
                            // the user clicked)
                            let replace = if replace.is_none() && from_incoming { Some(false) } else { replace };
                            if let Some(explicit) = replace {
                                b.from_page(idx, FromPage::NavReplace { nav, explicit });
                            }
                            // its page says what it chose with it, or (a page that says nothing)
                            // it is asked the least trusting way
                            let local = b.tabs[idx].docs.iter().rev().find(|d| d.1 == home).is_some_and(|d| d.2);
                            asker = Some(if rng.below(2) == 0 {
                                let facts = crate::nav_by::AskFacts { url: url.clone(), choice: Default::default(), opener: None };
                                b.from_page(idx, FromPage::AskFacts { nav, facts: Box::new(facts) });
                                NavBy { from: home.clone(), local, foreign: false, policy: None }
                            } else {
                                NavBy::unknown()
                            });
                            b.from_page(idx, FromPage::Action { nav, ask: Ask::Navigate { url, new_tab: false }, user });
                        }
                    }
                }
            }
            _ => what = "nothing".into(),
        }
        // (what the step itself did, before the host's turn)
        let post_op = state(&b, idx);
        // I6: an entry keeps who asked for it. The user's Back / Forward / Reload never change
        // that of any entry (they send it again as that document asked); a page navigation that
        // started is its document's, a typed one the user's
        let started = b.tabs[idx].nav > pre.3;
        let bys = |s: &State| s.0.iter().map(|e| e.by.clone()).collect::<Vec<_>>();
        if matches!(op, 0 | 1 | 4) {
            assert_eq!(bys(&post_op), bys(&pre), "seed {seed} step {step} ({what}): a replay changed who asked");
        }
        if started && b.tabs[idx].doc_pending {
            // who the entry its document is put in will name
            let want = match (&asker, op) {
                (Some(h), _) => Some(Some(h.clone())),
                (None, 2 | 3) => Some(None),
                (None, 0 | 1 | 4) => Some(pre.0.get(post_op.1).and_then(|e| e.by.clone())),
                _ => None,
            };
            if want.as_ref().is_some_and(Option::is_some) && matches!(op, 0 | 1 | 4) {
                seen.page_replays += 1;
            }
            // (an entry it added names it at once)
            if let (Some(w), true) = (&want, b.tabs[idx].nav_pushed) {
                assert_eq!(post_op.0[post_op.1].by, *w, "seed {seed} step {step} ({what}): the new entry names another asker");
            }
            expect_by = want.map(|w| (b.tabs[idx].nav, w));
        }
        if let (Some((n, want)), Some(n2)) = (&expect_by, installed) {
            if *n == n2 {
                let pos = b.tabs[idx].pos;
                assert_eq!(b.tabs[idx].history.by(pos), want.as_ref(), "seed {seed} step {step} ({what}): the entry names another asker");
            }
        }
        // the host's turn (not always at once): it drops what it heard it should not show
        // (a newer navigation, Stop), and says which document it shows
        if rng.below(2) == 0 {
            if let Some((m, _)) = &fake.incoming {
                if fake.cancelled || *m != b.tabs[idx].nav {
                    let m = *m;
                    fake.incoming = None;
                    fake.cancelled = false;
                    b.from_page(idx, FromPage::Dropped { nav: m });
                }
            }
            if let Some(n) = fake.state_due.take() {
                b.tabs[idx].state.nav = n;
            }
        }
        if fake.incoming.is_none() {
            stopped = None;
        }
        fake.at_install.retain(|s| s.0 + 8 >= b.tabs[idx].nav);
        let now = b.tabs[idx].pending.under_way();
        let post = state(&b, idx);
        let trace = std::env::var_os("PAGEFIX_TRACE").is_some();
        let at = || {
            let t = &b.tabs[idx];
            format!("seed {seed} step {step} ({what}): nav {} shown {:?} pend {now} pos {} {:?}", t.nav, fake.showing, t.pos, t.history.iter().collect::<Vec<_>>())
        };
        if trace {
            eprintln!("{}", at());
        }
        if post.0.len() >= MAX_ENTRIES {
            seen.at_cap += 1;
        }
        check(&b, idx, &fake, &at);
        // a pending navigation is ended or replaced by the document still shown only after a
        // click in that document that came after the navigation started
        let restart = was && call.is_some_and(|n| n != pre.3) && post_op != pre;
        if restart {
            let n = call.unwrap();
            assert!(click.is_some_and(|(s, d)| d == n && s > last_start), "{}: the shown page ended a navigation without a click after it started (click {click:?}, start {last_start})", at());
            seen.restarts += 1;
        } else if was && call.is_some_and(|n| n != pre.3) {
            seen.refused += 1;
        }
        // Stop holds: the stopped document asks for nothing until the host has dropped it
        if let (Some(n), Some(s)) = (call, stopped) {
            if n == s {
                seen.stop_gap_calls += 1;
                assert_eq!(post_op, pre, "{}: the stopped document acted", at());
            }
        }
        // I2: a chain of navigations that ended with the old document still shown left the
        // tab as it was before the first of them started (or, an earlier one shown late, as
        // that one's)
        let chain = expect.clone();
        if !was && now {
            expect = Some(Expect::Exactly(pre.clone()));
            chain_min = pre.1;
        }
        if now {
            chain_min = chain_min.min(post_op.1).min(post.1);
        }
        if was && !now && !committed && !restart {
            match expect.clone().expect("a start") {
                Expect::Exactly(want) => assert_eq!(post, want, "{}: handed back", at()),
                Expect::Shows { nav, start, min_pos } => {
                    assert_eq!((post.3, post.2.as_str()), (nav, fake.showing.1.as_str()), "{}: handed back to the late one", at());
                    assert_eq!(post.0[post.1].url, post.2, "{}", at());
                    if let Err(e) = kept(&start.0, min_pos, &post.0) {
                        panic!("{}: {e}", at());
                    }
                }
            }
        }
        if now {
            if let Some(Expect::Shows { min_pos, .. }) = &mut expect {
                *min_pos = (*min_pos).min(post.1);
            }
        } else {
            expect = None;
        }
        if was && !now {
            if committed {
                seen.commits += 1;
            } else {
                seen.hand_backs += 1;
            }
        }
        // I3: a document's history writes reach only its own entry and what follows it (at
        // the cap too); a restart acts on the tab as it was
        if call.is_some() {
            let (from, keep) = match (&chain, restart) {
                (Some(Expect::Exactly(s)), true) => (s.clone(), s.1),
                (Some(Expect::Shows { start, min_pos, .. }), true) => (start.clone(), *min_pos),
                _ => (pre.clone(), pre.1),
            };
            if let Err(e) = kept(&from.0, keep, &post_op.0) {
                panic!("{}: {e}", at());
            }
        }
        if b.tabs[idx].nav > max_nav {
            max_nav = b.tabs[idx].nav;
            last_start = step;
        }
    }
    seen
}

#[test]
fn random_sequences_keep_the_history_invariants() {
    let mut all = Seen::default();
    for seed in [0x9E37_79B9_7F4A_7C15, 0x1234_5678_9ABC_DEF1, 0xDEAD_BEEF_CAFE_F00D, 7, 4242, 99, 31337] {
        let s = model_run(seed, 4000);
        all.hand_backs += s.hand_backs;
        all.commits += s.commits;
        all.restarts += s.restarts;
        all.refused += s.refused;
        all.early_shown += s.early_shown;
        all.stop_gap_calls += s.stop_gap_calls;
        all.path_changes += s.path_changes;
        all.cross_origin_refused += s.cross_origin_refused;
        all.at_cap += s.at_cap;
        all.page_replays += s.page_replays;
    }
    eprintln!("{all:?}");
    let a = &all;
    assert!(a.hand_backs > 100 && a.commits > 100 && a.restarts > 10 && a.refused > 10 && a.early_shown > 0 && a.stop_gap_calls > 0 && a.path_changes > 10 && a.cross_origin_refused > 10 && a.at_cap > 100 && a.page_replays > 10, "{all:?}");
}

// ---------------------------------------------------------------- NAVFIX: the address shown

/// The address bar and lock of tab `idx` as the chrome shows them.
fn shown_address(b: &Browser, idx: usize) -> (String, invis_chrome::Security) {
    let id = b.tabs[idx].id;
    let s = b.chrome_state();
    let t = s.tabs.iter().find(|t| t.id == id).expect("tab");
    (t.url.clone(), t.security.clone())
}

/// A tab showing `url`, committed (nothing fetched: `no_network`).
fn committed_tab(b: &mut Browser, url: &str) -> usize {
    b.no_network = true;
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    b.navigate(idx, url, true, None);
    shown_now(b, idx, url, "<body>a");
    let nav = b.tabs[idx].nav;
    b.from_page(idx, FromPage::Committed { nav });
    assert!(!b.tabs[idx].pending.under_way());
    idx
}

#[test]
fn a_page_asked_navigation_shows_its_target_only_once_committed() {
    use invis_chrome::Security;
    let old = "http://a.test/a";
    let to = "https://bank.test:8443/";
    for end in ["commit", "stop"] {
        let (mut b, _rx) = browser();
        let idx = committed_tab(&mut b, old);
        b.navigate_by(idx, to, true, None, Some(NavBy::unknown()));
        assert!(b.tabs[idx].pending.under_way(), "{end}");
        assert_eq!(shown_address(&b, idx), (old.to_string(), Security::Insecure), "{end}: while the asker is on screen");
        assert_eq!(b.tabs[idx].address(), old, "{end}");
        if end == "commit" {
            shown_now(&mut b, idx, to, "<body>bank");
            let nav = b.tabs[idx].nav;
            b.from_page(idx, FromPage::Committed { nav });
            assert_eq!(shown_address(&b, idx), (to.to_string(), Security::Secure));
        } else {
            b.stop(idx);
            assert_eq!(shown_address(&b, idx), (old.to_string(), Security::Insecure));
            assert_eq!(b.tabs[idx].url, old);
        }
    }
}

#[test]
fn a_navigation_the_user_asked_for_shows_its_target_at_once() {
    use invis_chrome::Security;
    let (mut b, _rx) = browser();
    let idx = committed_tab(&mut b, "http://a.test/a");
    b.navigate(idx, "https://bank.test:8443/", true, None);
    assert!(b.tabs[idx].pending.under_way());
    assert_eq!(shown_address(&b, idx), ("https://bank.test:8443/".to_string(), Security::Secure));
    b.stop(idx);
    assert_eq!(shown_address(&b, idx), ("http://a.test/a".to_string(), Security::Insecure));
}

#[test]
fn a_scripts_back_to_an_entry_the_user_asked_for_asks_as_the_page() {
    let (mut b, _rx) = browser();
    let idx = web_tab(&mut b, &["a", "b"]);
    assert_eq!(b.tabs[idx].history.by(1), None, "the user asked for a");
    let shown = b.tabs[idx].state.nav;
    b.from_page(idx, FromPage::HistoryGo { nav: shown, delta: -1 });
    let t = &b.tabs[idx];
    assert_eq!(t.pos, 1);
    let by = t.pending.asked.as_ref().and_then(|a| a.1.clone()).expect("asked as the page");
    assert_eq!(by.from, "https://a.test/b");
    // the user's own Back is the user's
    let (mut b, _rx) = browser();
    let idx = web_tab(&mut b, &["a", "b"]);
    b.back(idx);
    assert_eq!(b.tabs[idx].pending.asked.as_ref().map(|a| a.1.clone()), Some(None));
}
