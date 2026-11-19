//! History and bookmarks: recording rules, caps, files, internal pages and their safety.
//! Everything here is in memory or in a temporary folder of its own: never the user's.

use crate::app::Browser;
use crate::history::{History, MAX_ENTRIES};
use crate::library::{is_web, Library, MAX_FIELD};
use crate::loader::{NetEvent, Sink};
use crate::msg::FromPage;
use crate::settings::Settings;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};

/// A browser with default settings and an in-memory library; network results on a channel.
pub(crate) fn browser() -> (Browser, Receiver<NetEvent>) {
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let sink: Sink = Arc::new(move |ev| {
        let _ = tx.lock().unwrap().send(ev);
    });
    let mut b = Browser::with_settings(sink, Settings::default());
    b.viewport = (400.0, 300.0);
    (b, rx)
}

/// Tab `idx` commits a document at `url`, as if fetched (`internal`: an error page).
pub(crate) fn commit(b: &mut Browser, idx: usize, url: &str, html: &str, internal: bool) {
    let nav = b.next_nav;
    b.next_nav += 1;
    b.tabs[idx].nav = nav;
    b.tabs[idx].url = url.to_string();
    b.install(idx, nav, url.into(), html.into(), internal, false);
}

/// Run an internal page's action as its own link would: with the run's token.
pub(crate) fn act(b: &mut Browser, idx: usize, action: &str) {
    let url = format!("{action}&t={}", b.action_token);
    b.navigate(idx, &url, true, None);
}

fn text_len(t: crate::library::FileText) -> usize {
    match t {
        crate::library::FileText::Text(s) => s.len(),
        other => panic!("{other:?}"),
    }
}

pub(crate) fn urls(h: &History) -> Vec<&str> {
    h.entries().iter().map(|e| e.url.as_str()).collect()
}

/// A temporary folder of this test's own (removed first if a run before left it).
pub(crate) fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("invis-library-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn committed_web_pages_are_recorded_once_per_reload() {
    let (mut b, _rx) = browser();
    let idx = b.new_tab("invis://newtab");
    assert_eq!(b.library.history.len(), 0, "internal pages are not history");
    commit(&mut b, idx, "https://a.example/", "<title>A</title>", false);
    commit(&mut b, idx, "https://a.example/", "<title>A</title>", false);
    commit(&mut b, idx, "https://a.example/", "<title>A</title>", false);
    assert_eq!(urls(&b.library.history), ["https://a.example/"]);
    assert_eq!(b.library.history.entries()[0].visits, 1, "reloads add nothing");
    // failed loads (an error page), data: and other non-web addresses are not history
    commit(&mut b, idx, "https://down.example/", "error", true);
    commit(&mut b, idx, "data:text/html,hi", "hi", false);
    commit(&mut b, idx, "file:///C:/x.html", "x", false);
    assert_eq!(urls(&b.library.history), ["https://a.example/"]);
    // another page, then the first again: a second visit, now the newest
    commit(&mut b, idx, "https://b.example/", "", false);
    commit(&mut b, idx, "https://a.example/", "", false);
    assert_eq!(urls(&b.library.history), ["https://b.example/", "https://a.example/"]);
    assert_eq!(b.library.history.entries()[1].visits, 2);
    // the page's title, against the browser's own address (not the one the page claims)
    b.from_page(idx, FromPage::Shown { title: "Page A".into(), url: "https://b.example/".into() });
    assert_eq!(b.library.history.entries()[1].title, "Page A");
    assert_eq!(b.library.history.entries()[0].title, "");
}

#[test]
fn history_is_capped_and_fields_are_cut() {
    let mut h = History::default();
    for i in 0..MAX_ENTRIES + 5 {
        assert!(h.visit(&format!("https://e.example/{i}"), "t", i as u64));
    }
    assert_eq!(h.len(), MAX_ENTRIES);
    assert_eq!(h.entries()[0].url, "https://e.example/5", "the oldest went");
    // an address longer than the bound is not kept at all (a cut one was never visited)
    let long = format!("https://long.example/?{}", "x".repeat(3000));
    assert!(!h.visit(&long, "t", 1));
    assert!(h.entries().iter().all(|e| !e.url.starts_with("https://long.example/")));
    // a title is cut
    let title = format!("{}\t\n{}", "x".repeat(10), "\u{1F600}".repeat(1000));
    assert!(h.visit("https://long-title.example/", &title, 1));
    let e = h.entries().last().unwrap();
    assert!(e.title.len() <= MAX_FIELD && !e.title.contains(['\t', '\n']));
    for bad in ["javascript:alert(1)", "invis://settings", "data:text/html,x", "file:///etc/passwd", "ftp://x.example/", " https://x.example/"] {
        assert!(!h.visit(bad, "", 2), "{bad}");
        assert!(!is_web(bad));
    }
}

#[test]
fn history_file_round_trip_and_damaged_files() {
    let mut h = History::default();
    h.visit("https://a.example/", "A <b>", 100);
    h.visit("https://b.example/x?y=1", "", 200);
    h.visit("https://a.example/", "A again", 300);
    let text = h.to_text();
    let back = History::from_text(&text);
    assert_eq!(back.entries(), h.entries());
    // damaged: wrong fields, huge numbers, bad schemes, missing tabs, random bytes
    let damaged = "# x\n\
        oops\n\
        1\t2\n\
        -5\t1\thttps://neg.example/\tt\n\
        99999999999999999999999\t1\thttps://big.example/\tt\n\
        10\t0\thttps://zero.example/\tt\n\
        10\t4294967295\thttps://many.example/\tmany\n\
        10\t1\tjavascript:alert(1)\tevil\n\
        10\t1\tinvis://settings/toggle?id=https_only\tevil\n\
        10\t1\tfile:///C:/x\tevil\n\
        20\t3\thttps://ok.example/\tfine\textra\tfields\n";
    let h = History::from_text(damaged);
    assert_eq!(urls(&h), ["https://many.example/", "https://ok.example/"]);
    assert_eq!(h.entries()[0].visits, 1_000_000);
    assert_eq!(h.entries()[1].title, "fine extra fields");
    // any bytes at all: no panic
    let mut seed = 7u32;
    let bytes: Vec<u8> = (0..20_000)
        .map(|_| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) as u8
        })
        .collect();
    let _ = History::from_text(&String::from_utf8_lossy(&bytes));
}

#[test]
fn history_on_disk_only_when_the_setting_is_on() {
    let dir = temp_dir("keep");
    let file = dir.join(crate::library::HISTORY_FILE);
    let mut lib = Library::open(dir.clone(), Some(false));
    lib.committed(1, "https://a.example/", "A");
    lib.flush();
    assert!(!file.exists(), "memory only by default");
    lib.set_keep_history(true);
    assert!(file.exists());
    lib.committed(1, "https://b.example/", "B");
    lib.flush();
    let again = Library::open(dir.clone(), Some(true));
    assert_eq!(urls(&again.history), ["https://a.example/", "https://b.example/"]);
    assert!(!dir.join("history.tmp").exists(), "the temporary file was renamed");
    lib.set_keep_history(false);
    assert!(!file.exists(), "turning the setting off deletes the file");
    // a file left behind is deleted at start when the setting is off
    std::fs::write(&file, "1\t1\thttps://left.example/\tx\n").unwrap();
    let lib = Library::open(dir.clone(), Some(false));
    assert_eq!(lib.history.len(), 0);
    assert!(!file.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- invis://history: escaping, actions, and nothing reachable from web content

const EVIL_TITLES: [&str; 3] = ["<img src=x onerror=alert(1)>", "</title><script>alert(1)</script>", "\"><a href=\"invis://history/clear?range=all\">x</a>"];

/// No markup from `evil` survives in `html`: it is there as escaped text only.
fn assert_escaped(html: &str) {
    for bad in ["<img", "<script", "</title><script", "onerror=alert(1)>", "href=\"invis://history/clear?range=all\">x"] {
        assert!(!html.contains(bad), "{bad} in the page");
    }
    assert!(html.contains("&lt;img src=x onerror=alert(1)&gt;"));
    assert!(html.contains("&lt;/title&gt;&lt;script&gt;alert(1)&lt;/script&gt;"));
}

#[test]
fn the_history_page_shows_web_text_as_text() {
    let mut lib = Library::in_memory();
    for (i, t) in EVIL_TITLES.iter().enumerate() {
        lib.committed(i as u64, &format!("https://evil{i}.example/?q=%22%3E%3Cscript%3E"), t);
    }
    let html = crate::library_pages::history_page(&lib, "", "tok");
    assert_escaped(&html);
    // the filter box's own value is the user's text: escaped as well
    let html = crate::library_pages::history_page(&lib, "\"><script>alert(2)</script>", "tok");
    assert!(!html.contains("<script>alert(2)"), "{html}");
    // a filter finds by title or address, in any case
    let html = crate::library_pages::history_page(&lib, "EVIL1", "tok");
    assert!(html.contains("evil1.example") && !html.contains("evil0.example"));
}

#[test]
fn stored_addresses_are_links_only_when_they_are_http_or_https() {
    use invis_chrome::pages::library::{bookmarks, history, BookmarkRow, HistoryRow};
    let bad = ["javascript:alert(1)", "JAVASCRIPT:alert(1)", "invis://settings/toggle?id=https_only", "file:///C:/Windows/win.ini", "data:text/html,<script>x</script>", " https://space.example/", "https://ok.example/"];
    let rows: Vec<HistoryRow> = bad.iter().map(|u| HistoryRow { url: u.to_string(), title: "t".into(), day: "d".into(), time: "t".into(), visits: 1 }).collect();
    let marks: Vec<BookmarkRow> = bad.iter().map(|u| BookmarkRow { url: u.to_string(), title: "t".into() }).collect();
    for html in [history(&rows, "", rows.len(), false, "tok"), bookmarks(&marks, "tok")] {
        let hrefs: Vec<&str> = html.split("href=\"").skip(1).map(|s| s.split('"').next().unwrap()).filter(|h| !h.starts_with("invis://")).collect();
        assert_eq!(hrefs, ["https://ok.example/"], "only the web address is a link");
        assert!(!html.contains("href=\"invis://settings/toggle"));
    }
}

#[test]
fn history_actions_work_from_the_browser_itself() {
    let (mut b, _rx) = browser();
    let idx = b.new_tab("invis://newtab");
    for u in ["https://a.example/", "https://b.example/", "https://c.example/"] {
        commit(&mut b, idx, u, "", false);
    }
    b.navigate(idx, "invis://history", true, None);
    let entries = b.tabs[idx].history.len();
    act(&mut b, idx, "invis://history/remove?url=https%3A%2F%2Fb.example%2F");
    assert_eq!(urls(&b.library.history), ["https://a.example/", "https://c.example/"]);
    assert_eq!(b.tabs[idx].url, "invis://history");
    assert_eq!(b.tabs[idx].history.len(), entries, "an action replaces the page, it adds no entry");
    act(&mut b, idx, "invis://history/clear?range=hour");
    assert_eq!(b.library.history.len(), 0, "everything was visited within the hour");
    commit(&mut b, idx, "https://d.example/", "", false);
    act(&mut b, idx, "invis://history/clear?range=all");
    assert_eq!(b.library.history.len(), 0);
}

#[test]
fn no_web_page_can_reach_the_history_or_bookmarks_pages() {
    for to in [
        "invis://history",
        "invis://history/clear?range=all",
        "invis://history/remove?url=https%3A%2F%2Fa.example%2F",
        "INVIS://HISTORY/clear?range=all",
        " invis:history/clear?range=all",
        "invis://bookmarks",
        "invis://bookmarks/remove?url=https%3A%2F%2Fa.example%2F",
        "invis://bookmarks/rename?url=https%3A%2F%2Fa.example%2F&title=x",
        "invis://bookmarks/up?url=x",
    ] {
        for from in ["https://evil.example/", "http://evil.example/", "data:text/html,x", "about:blank", ""] {
            assert!(!crate::loader::page_may_open(from, to), "{from} -> {to}");
        }
        assert!(crate::loader::page_may_open("invis://history", to));
    }
    let (mut b, rx) = browser();
    b.settings.javascript = true;
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    commit(&mut b, idx, "https://a.example/", "", false);
    commit(&mut b, idx, "https://b.example/", "", false);
    // a link, a form, a frame and a script of a web page all ask for the clearing action
    assert_eq!(b.navigate_from_page(idx, "https://evil.example/", "invis://history/clear?range=all", None, false), None);
    assert_eq!(b.navigate_from_page(idx, "https://evil.example/", "invis://history/clear?range=all", None, true), None);
    commit(
        &mut b,
        idx,
        "https://evil.example/",
        "<style>body{margin:0} a{display:block;height:40px}</style><a href='invis://history/clear?range=all'>x</a>\
         <form action='invis://history/clear' method=get><input name=range value=all></form>\
         <iframe src='invis://history/clear?range=all'></iframe><iframe src='invis://bookmarks'></iframe>\
         <script>document.forms[0].submit(); setTimeout(function(){ location.href = 'invis://history/clear?range=all'; }, 0);</script>",
        false,
    );
    // (what follows comes from the page's own content: its form, script and a click)
    b.status = None;
    b.frame_active();
    use crate::msg::{Pointer, ToPage};
    use invisium::page::PointerButton;
    b.to_page(idx, ToPage::Pointer(Pointer::Down { x: 10.0, y: 10.0, button: PointerButton::Primary }));
    b.to_page(idx, ToPage::Pointer(Pointer::Up { x: 10.0, y: 10.0, button: PointerButton::Primary, new_tab: false }));
    let until = std::time::Instant::now() + std::time::Duration::from_millis(600);
    while std::time::Instant::now() < until {
        if let Ok(ev) = rx.recv_timeout(std::time::Duration::from_millis(20)) {
            b.on_net(ev);
        }
        b.tick();
    }
    assert_eq!(urls(&b.library.history), ["https://a.example/", "https://b.example/", "https://evil.example/"]);
    assert!(b.tabs.iter().all(|t| !t.url.starts_with("invis://history")), "no tab went to the page");
    assert_eq!(b.status.as_deref(), Some("Blocked: a web page tried to open an internal browser page"));
}

// ---- bookmarks: the store, its file, the star, the page

use crate::bookmarks::{Bookmarks, BOOKMARKS_FILE, MAX_BOOKMARKS};

fn marks(b: &Bookmarks) -> Vec<&str> {
    b.items().iter().map(|m| m.url.as_str()).collect()
}

#[test]
fn bookmarks_toggle_only_web_pages_and_are_capped() {
    let mut b = Bookmarks::default();
    assert_eq!(b.toggle("https://a.example/", "A"), Some(true));
    assert_eq!(b.toggle("https://b.example/", "B"), Some(true));
    assert_eq!(b.toggle("https://a.example/", "A"), Some(false));
    assert_eq!(marks(&b), ["https://b.example/"]);
    for bad in ["javascript:alert(1)", "invis://history", "file:///C:/x", "data:text/html,x", "about:blank", ""] {
        assert_eq!(b.toggle(bad, "x"), None, "{bad}");
    }
    let long = format!("https://l.example/{}", "a".repeat(5000));
    assert!(!b.add(&long, "x"), "an overlong address is not bookmarkable");
    assert_eq!(b.toggle(&long, "x"), None);
    assert!(b.add("https://l.example/", &"\u{263A}".repeat(5000)));
    let m = b.items().last().unwrap();
    assert!(m.title.len() <= MAX_FIELD, "a title is cut");
    for i in 0..MAX_BOOKMARKS {
        b.add(&format!("https://n.example/{i}"), "");
    }
    assert_eq!(b.items().len(), MAX_BOOKMARKS);
    assert_eq!(b.toggle("https://one-more.example/", ""), None, "the list is full");
}

#[test]
fn bookmarks_file_round_trip_and_damaged_files() {
    let mut b = Bookmarks::default();
    b.add("https://a.example/", "A <i>");
    b.add("http://b.example/x?y=1#z", "");
    b.add("https://c.example/", "C");
    assert!(b.shift("https://c.example/", true));
    assert!(!b.shift("https://a.example/", true), "the first cannot go up");
    assert!(b.rename("https://a.example/", "  Renamed\n"));
    let back = Bookmarks::from_text(&b.to_text());
    assert_eq!(back.items(), b.items());
    assert_eq!(marks(&back), ["https://a.example/", "https://c.example/", "http://b.example/x?y=1#z"]);
    // a hand-edited file: dangerous schemes, missing tabs, duplicates, odd bytes
    let text = "# hand edited\njavascript:alert(document.cookie)\tclick me\ninvis://settings/toggle?id=https_only\tx\n\
                file:///C:/Windows/win.ini\tx\ndata:text/html,<script>x</script>\tx\nhttps://no-tab.example/\n\
                \thttps://empty-url.example/\nhttps://ok.example/\tOK\nhttps://ok.example/\tagain\nHTTPS://UPPER.EXAMPLE/\tU\n";
    let b = Bookmarks::from_text(text);
    assert!(marks(&b).iter().all(|u| is_web(u)));
    assert_eq!(b.items()[0].url, "https://ok.example/");
    assert_eq!(b.items().len(), 2);
    // the whole file is capped, and any bytes at all are read without a panic
    let dir = temp_dir("bookmarks");
    let line = "https://big.example/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\tbig\n";
    let mut big = Vec::with_capacity(crate::library::MAX_FILE as usize + 4096);
    while big.len() <= crate::library::MAX_FILE as usize {
        big.extend_from_slice(line.as_bytes());
    }
    big.extend_from_slice(&[0xff, 0xfe, 0x00, b'\t', 0xc3]);
    std::fs::write(dir.join(BOOKMARKS_FILE), &big).unwrap();
    assert!(text_len(crate::library::read_bounded(&dir.join(BOOKMARKS_FILE))) <= crate::library::MAX_FILE as usize * 3);
    let lib = Library::open(dir.clone(), Some(false));
    assert_eq!(marks(&lib.bookmarks), ["https://big.example/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"]);
    std::fs::write(dir.join(BOOKMARKS_FILE), [0x80u8, 0x09, 0xff, 0x0a, 0x00, 0x09].repeat(1000)).unwrap();
    assert_eq!(Library::open(dir.clone(), Some(false)).bookmarks.items().len(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_star_follows_the_visible_page_and_is_saved() {
    let dir = temp_dir("star");
    let (mut b, _rx) = browser();
    b.library = Library::open(dir.clone(), Some(false));
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    assert_eq!(b.chrome_state().bookmarked, None, "an internal page has no star");
    b.toggle_bookmark(idx);
    assert!(b.library.bookmarks.items().is_empty());
    commit(&mut b, idx, "https://a.example/", "", false);
    b.tabs[idx].title = "Page <A>".into();
    assert_eq!(b.chrome_state().bookmarked, Some(false));
    b.toggle_bookmark(idx);
    assert_eq!(b.chrome_state().bookmarked, Some(true));
    let saved = Library::open(dir.clone(), Some(false));
    assert_eq!(saved.bookmarks.items()[0].title, "Page <A>");
    b.toggle_bookmark(idx);
    assert_eq!(b.chrome_state().bookmarked, Some(false));
    assert!(Library::open(dir.clone(), Some(false)).bookmarks.items().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_bookmarks_page_escapes_and_its_actions_work_only_from_the_browser() {
    let (mut b, _rx) = browser();
    let idx = b.new_tab("invis://newtab");
    for (i, t) in EVIL_TITLES.iter().enumerate() {
        b.library.bookmarks.add(&format!("https://m{i}.example/"), t);
    }
    assert_escaped(&crate::library_pages::bookmarks_page(&b.library, "tok"));
    // from a web page: refused
    for to in ["invis://bookmarks/remove?url=https%3A%2F%2Fm0.example%2F", "invis://bookmarks/rename?url=https%3A%2F%2Fm0.example%2F&title=pwned"] {
        assert_eq!(b.navigate_from_page(idx, "https://evil.example/", to, None, false), None);
    }
    assert_eq!(b.library.bookmarks.items().len(), 3);
    assert_eq!(b.library.bookmarks.items()[0].title, EVIL_TITLES[0]);
    // from the browser's own page (the same as the page's links): rename, reorder, remove
    act(&mut b, idx, "invis://bookmarks/rename?url=https%3A%2F%2Fm0.example%2F&title=First+one");
    assert_eq!(b.library.bookmarks.items()[0].title, "First one");
    act(&mut b, idx, "invis://bookmarks/down?url=https%3A%2F%2Fm0.example%2F");
    assert_eq!(marks(&b.library.bookmarks), ["https://m1.example/", "https://m0.example/", "https://m2.example/"]);
    act(&mut b, idx, "invis://bookmarks/up?url=https%3A%2F%2Fm2.example%2F");
    act(&mut b, idx, "invis://bookmarks/remove?url=https%3A%2F%2Fm1.example%2F");
    assert_eq!(marks(&b.library.bookmarks), ["https://m2.example/", "https://m0.example/"]);
    assert_eq!(b.tabs[idx].url, "invis://bookmarks");
}

// ---- address-bar suggestions

#[test]
fn suggestions_rank_bookmarks_then_recent_and_frequent_history() {
    use crate::app_library::suggest;
    let mut lib = Library::in_memory();
    let day = 86_400;
    lib.history.visit("https://old.example/news", "Old news", 10 * day);
    lib.history.visit("https://often.example/news", "Often", 20 * day);
    lib.history.visit("https://often.example/news", "Often", 20 * day + 5);
    lib.history.visit("https://often.example/news", "Often", 20 * day + 6);
    lib.history.visit("https://once.example/news", "Once, later that day", 20 * day + 100);
    lib.history.visit("https://marked.example/", "News I keep", 30 * day);
    lib.history.visit("https://other.example/", "Nothing to see", 40 * day);
    lib.bookmarks.add("https://zzz.example/", "Bookmarked NEWS");
    lib.bookmarks.add("https://marked.example/", "News I keep");
    let got: Vec<(String, bool)> = suggest(&lib, "news", 6).into_iter().map(|s| (s.url, s.bookmark)).collect();
    let want = [
        ("https://zzz.example/", true),
        ("https://marked.example/", true),
        ("https://often.example/news", false),
        ("https://once.example/news", false),
        ("https://old.example/news", false),
    ];
    assert_eq!(got, want.map(|(u, b)| (u.to_string(), b)));
    assert_eq!(suggest(&lib, "NEWS", 2).len(), 2);
    assert!(suggest(&lib, "   ", 6).is_empty());
    assert!(suggest(&lib, "no such thing", 6).is_empty());
    let many: Vec<_> = (0..20).map(|i| format!("https://n{i}.example/news")).collect();
    for (i, u) in many.iter().enumerate() {
        lib.history.visit(u, "", 50 * day + i as u64);
    }
    assert_eq!(suggest(&lib, "news", invis_chrome::MAX_SUGGESTIONS).len(), 6);
}

struct NoClip;
impl invis_chrome::Clipboard for NoClip {
    fn get(&mut self) -> Option<String> {
        None
    }
    fn set(&mut self, _t: &str) {}
}

#[test]
fn typing_in_the_address_bar_sends_no_request() {
    use invis_chrome::{Action, Chrome, Input, Theme};
    let (mut b, rx) = browser();
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    commit(&mut b, idx, "https://example.test/", "", false);
    b.library.bookmarks.add("https://example.org/", "Example");
    while rx.recv_timeout(std::time::Duration::from_millis(50)).is_ok() {}
    let before = b.net.stats().requests;
    let mut chrome = Chrome::new(Theme::invis());
    chrome.layout(1000.0, 700.0);
    chrome.focus_address(true);
    let state = b.chrome_state();
    let mut shown = 0;
    // what the window does with every key (`window.rs`: `Action::Suggest`)
    for ch in "example.or".chars() {
        let out = chrome.handle(&Input::Text(ch.to_string()), &state, &mut *b.fonts.borrow_mut(), &mut NoClip);
        for a in out.actions {
            match a {
                Action::Suggest(text) => {
                    let found = b.suggestions(&text);
                    chrome.set_suggestions(&text, found);
                    shown = chrome.suggestions().len();
                }
                other => panic!("typing asked for {other:?}"),
            }
        }
    }
    assert_eq!(shown, 1, "the bookmark matches");
    assert_eq!(chrome.suggestions()[0].url, "https://example.org/");
    assert!(rx.recv_timeout(std::time::Duration::from_millis(300)).is_err(), "nothing came back from the network");
    assert_eq!(b.net.stats().requests, before, "no request was made");
    assert!(b.tabs.iter().all(|t| !t.doc_pending && t.url == "https://example.test/"));
}
