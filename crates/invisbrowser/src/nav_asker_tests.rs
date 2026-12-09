//! Tab navigations that page content asks for name the document that asked, on every path the
//! browser has for them (a link or script, a form, a new-tab link, headless mode), and the
//! user's own name nobody. Against a server on 127.0.0.1 only.

use crate::app::Browser;
use crate::loader::{self, NetEvent, Sink};
use crate::settings::Settings;
use invisium_net::NetError;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A tab's document kept from `to`, a local address, as page content asked.
pub(crate) fn refused(to: &str) -> NetError {
    NetError::LocalNetwork { to: to.into(), by_user: false }
}

/// A server on 127.0.0.1 answering every request with a small document; it records each head.
pub(crate) fn serve() -> (u16, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = l.local_addr().unwrap().port();
    let heads = Arc::new(Mutex::new(Vec::new()));
    let seen = heads.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let seen = seen.clone();
            std::thread::spawn(move || {
                let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
                let mut buf = Vec::new();
                let mut b = [0u8; 1024];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&buf).to_string();
                // (a form's body is read too, so the connection closes cleanly)
                let len = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0))).unwrap_or(0);
                let have = buf.len() - buf.windows(4).position(|w| w == b"\r\n\r\n").map_or(buf.len(), |i| i + 4);
                let mut rest = vec![0u8; len.saturating_sub(have)];
                let _ = s.read_exact(&mut rest);
                seen.lock().unwrap().push(head);
                let body = "<p>doc";
                let r = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                let _ = s.write_all(r.as_bytes());
            });
        }
    });
    (port, heads)
}

pub(crate) fn hdr(head: &str, name: &str) -> Option<String> {
    head.lines().find_map(|l| l.split_once(':').filter(|(n, _)| n.trim().eq_ignore_ascii_case(name)).map(|(_, v)| v.trim().to_string()))
}

/// A browser with default settings except plain HTTP allowed (the server speaks no TLS).
pub(crate) fn browser() -> (Browser, Receiver<NetEvent>) {
    // (never the user's Downloads folder, should anything become a download)
    loader::test_downloads();
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let sink: Sink = Arc::new(move |ev| {
        let _ = tx.lock().unwrap().send(ev);
    });
    let mut b = Browser::with_settings(sink, Settings::default());
    b.settings.https_only = false;
    b.settings.search = "http://127.0.0.1:1/search?q=".into();
    b.apply_settings();
    b.viewport = (400.0, 300.0);
    (b, rx)
}

/// A tab showing a document at `url` (served from a local address if `local`).
pub(crate) fn tab_at(b: &mut Browser, url: &str, local: bool) -> usize {
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    let nav = b.next_nav;
    b.next_nav += 1;
    b.tabs[idx].nav = nav;
    b.install(idx, nav, url.into(), "<p>page".into(), false, local);
    idx
}

/// The outcome of tab `idx`'s pending document, applied to the browser.
pub(crate) fn settle(b: &mut Browser, rx: &Receiver<NetEvent>, idx: usize) -> Result<(), NetError> {
    let (tab, nav) = (b.tabs[idx].id, b.tabs[idx].nav);
    loop {
        let ev = rx.recv_timeout(Duration::from_secs(20)).expect("a document answer");
        if let NetEvent::Document { tab: t, nav: n, result } = &ev {
            if (*t, *n) == (tab, nav) {
                let out = result.as_ref().map(|_| ()).map_err(|e| e.clone());
                b.on_net(ev);
                return out;
            }
        }
    }
}

#[test]
fn a_public_page_never_sends_a_tab_to_a_local_address_and_the_user_may() {
    let (port, heads) = serve();
    let (mut b, rx) = browser();
    let from = "http://public.example/page";
    let idx = tab_at(&mut b, from, false);
    let target = format!("http://127.0.0.1:{port}/router/settings");
    // a link or script, a form's POST, a new-tab link (the right-click menu's too)
    assert_eq!(b.navigate_from_page(idx, from, &target, None, false), Some(idx));
    assert_eq!(settle(&mut b, &rx, idx), Err(refused(&target)));
    // the tab shows the browser's error page (which names the address), not the address; its
    // entry keeps it, with who asked (`nav_by_tests.rs`)
    assert_eq!((b.tabs[idx].url.as_str(), b.tabs[idx].docs.back().map(|d| d.1.as_str())), ("", Some("invis://internal")));
    assert_eq!(b.tabs[idx].history[b.tabs[idx].pos], target);
    let idx = tab_at(&mut b, from, false);
    assert_eq!(b.navigate_from_page(idx, from, &target, Some((b"dns=1".to_vec(), None)), false), Some(idx));
    assert_eq!(settle(&mut b, &rx, idx), Err(refused(&target)));
    let idx = tab_at(&mut b, from, false);
    let opened = b.navigate_from_page(idx, from, &target, None, true).expect("a new tab");
    assert_ne!(opened, idx);
    assert_eq!(settle(&mut b, &rx, opened), Err(refused(&target)));
    let idx = tab_at(&mut b, from, false);
    b.context_open(idx, from, &target);
    let opened = b.tabs.len() - 1;
    assert_eq!(settle(&mut b, &rx, opened), Err(refused(&target)));
    assert!(heads.lock().unwrap().is_empty(), "nothing reached the local address");
    // the user goes there: typed, and Reload of the error page
    b.navigate(opened, &target, true, None);
    assert_eq!(settle(&mut b, &rx, opened), Ok(()));
    b.reload(opened);
    assert_eq!(settle(&mut b, &rx, opened), Ok(()));
    assert_eq!(heads.lock().unwrap().len(), 2);
}

#[test]
fn a_page_navigation_says_who_asked_and_the_users_own_does_not() {
    let (port, heads) = serve();
    let (mut b, rx) = browser();
    // a page that is itself local may navigate the tab to a local address
    let from = format!("http://127.0.0.1:{port}/a?q=1");
    let idx = tab_at(&mut b, &from, true);
    // (its page tells the loader its referrer policy on its first fetch round)
    let until = std::time::Instant::now() + Duration::from_secs(20);
    while !crate::doc_facts::told((b.tabs[idx].id, b.tabs[idx].nav), &from, &format!("http://127.0.0.1:{port}")) {
        assert!(std::time::Instant::now() < until, "the page never told its policy");
        b.active = idx;
        b.frame_active();
        std::thread::sleep(Duration::from_millis(10));
    }
    let to = format!("http://127.0.0.1:{port}/b");
    b.navigate_from_page(idx, &from, &to, None, false);
    assert_eq!(settle(&mut b, &rx, idx), Ok(()));
    // Back (the user's): nobody named
    b.back(idx);
    assert_eq!(settle(&mut b, &rx, idx), Ok(()));
    // one of the browser's own pages: nobody named either
    let own = tab_at(&mut b, "invis://internal", false);
    b.navigate_from_page(own, "invis://internal", &to, None, false);
    assert_eq!(settle(&mut b, &rx, own), Ok(()));
    let heads = heads.lock().unwrap().clone();
    let fetch = |h: &str| [hdr(h, "Sec-Fetch-Site"), hdr(h, "Referer")];
    assert_eq!(fetch(&heads[0]), [Some("same-origin".into()), Some(from.clone())]);
    assert_eq!(fetch(&heads[1]), [None, None]);
    assert_eq!(fetch(&heads[2]), [None, None]);
}

#[test]
fn a_navigation_in_headless_mode_says_who_asked() {
    loader::test_downloads();
    let (port, heads) = serve();
    let net = invisium_net::NetService::new(invisium_net::NetConfig { https_only: false, ..Settings::default().net_config() });
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let sink: Sink = Arc::new(move |ev| {
        let _ = tx.lock().unwrap().send(ev);
    });
    let mut settings = Settings::default();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let local = format!("http://127.0.0.1:{port}/settings");
    // a script of a public page: refused, the error page instead
    let mut url = local.clone();
    let (html, _) = crate::headless::load_document(&net, &sink, &rx, &mut settings, &mut url, None, 1, deadline, false, Some(("http://public.example/", false))).expect("a page");
    assert!(html.contains("local network"), "{html}");
    assert!(heads.lock().unwrap().is_empty());
    // the address given on the command line: the user's
    let (html, _) = crate::headless::load_document(&net, &sink, &rx, &mut settings, &mut url, None, 2, deadline, false, None).expect("a page");
    assert!(html.contains("doc"), "{html}");
    assert_eq!(heads.lock().unwrap().len(), 1);
}

#[test]
fn the_error_page_names_the_local_address_as_text() {
    let local = "http://192.168.0.1/admin?x=<b>";
    let html = loader::error_html(&refused(local), "http://public.example/page");
    assert!(html.contains("A page tried to open an address on your local network"), "{html}");
    assert!(html.contains("A web page (not you)"), "{html}");
    // the address refused, not the one the page asked for
    assert!(html.contains("http://192.168.0.1/admin?x=&lt;b&gt;"), "{html}");
    assert!(!html.contains("public.example"), "{html}");
    assert!(!html.contains("invis://retry"), "no one-click way past it");
}

/// The address of the only link of an error page that leads off it (`invis://retry?url=`).
fn way_on(html: &str) -> Vec<String> {
    html.split("href=\"").skip(1).filter_map(|h| h.split('"').next()).filter(|h| h.starts_with("invis://retry")).map(str::to_string).collect()
}

#[test]
fn the_user_sent_to_a_local_address_is_offered_exactly_that_address() {
    let (port, heads) = serve();
    let (mut b, rx) = browser();
    let local = format!("http://127.0.0.1:{port}/router?a=1&b=<2>");
    let err = NetError::LocalNetwork { to: local.clone(), by_user: true };
    let html = loader::error_html(&err, "http://public.example/start");
    assert!(html.contains("A site sent you on to your local network"), "{html}");
    assert!(html.contains("You opened http://public.example/start"), "{html}");
    assert!(html.contains(&format!("Open http://127.0.0.1:{port}/router?a=1&amp;b=&lt;2&gt;")), "{html}");
    let links = way_on(&html);
    assert_eq!(links.len(), 1, "{html}");
    assert_eq!(loader::query_param(&links[0], "url").as_deref(), Some(local.as_str()));
    // a web page cannot open that link (only the browser's own pages link to invis://)
    let from = "http://public.example/page";
    let idx = tab_at(&mut b, from, false);
    assert_eq!(b.navigate_from_page(idx, from, &links[0], None, false), None);
    assert!(b.navigate_from_page(idx, from, &links[0], None, true).is_none());
    assert!(heads.lock().unwrap().is_empty());
    // a click on the error page (which asks as the browser's own page): the user's own GET of
    // exactly that address, naming nobody, with no referrer and no body
    let idx = tab_at(&mut b, "invis://internal", false);
    b.install(idx, b.tabs[idx].nav, "http://public.example/start".into(), html, true, false);
    assert_eq!(b.navigate_from_page(idx, "invis://internal", &links[0], None, false), Some(idx));
    assert_eq!(settle(&mut b, &rx, idx), Ok(()));
    let heads = heads.lock().unwrap().clone();
    assert_eq!(heads.len(), 1);
    assert!(heads[0].starts_with("GET /router?a=1&b=%3C2%3E HTTP/1.1\r\n"), "{}", heads[0]);
    for name in ["Referer", "Sec-Fetch-Site", "Content-Length", "Origin", "Cookie"] {
        assert_eq!(hdr(&heads[0], name), None, "{name}");
    }
}

#[test]
fn a_download_asks_as_the_committed_document_whatever_the_tab_address_says() {
    let (port, heads) = serve();
    let (mut b, rx) = browser();
    let from = "http://public.example/page";
    let idx = tab_at(&mut b, from, false);
    // the tab's address already names one of the browser's own pages (a navigation that is
    // pending, or one that became a download) while the page shown still asks
    b.tabs[idx].url = "invis://downloads".into();
    b.download_from_page(idx, from, &format!("http://127.0.0.1:{port}/file.bin"), "", None, "");
    loop {
        match rx.recv_timeout(Duration::from_secs(20)).expect("a download answer") {
            NetEvent::Download { update: loader::DownloadUpdate::Refused(_), .. } => break,
            NetEvent::Download { update: loader::DownloadUpdate::Finished(r), .. } => panic!("saved: {r:?}"),
            _ => {}
        }
    }
    // asked as the public page it is: kept from the local address
    assert!(heads.lock().unwrap().is_empty());
}

/// Ways of writing a `data:` address that the URL parser reads as one.
const DATA_SPELLINGS: [&str; 5] = ["d\tata:text/html,x", "data\n:text/html,x", "DaTa:text/html,x", "\u{1}\u{0} data:text/html,x", "\r\nda\rta:text/html,x"];

#[test]
fn every_route_reads_a_data_address_as_the_url_parser_does() {
    let (mut b, _rx) = browser();
    let from = "https://example.test/page";
    for v in DATA_SPELLINGS {
        assert_eq!(invisium_net::Url::parse(v).map(|u| u.scheme().to_string()).as_deref(), Ok("data"), "{v:?}");
        assert!(loader::is_data_address(v), "{v:?}");
        // a link or script, a new tab, a form
        let idx = tab_at(&mut b, from, false);
        let tabs = b.tabs.len();
        assert_eq!(b.navigate_from_page(idx, from, v, None, false), None, "{v:?}");
        assert_eq!(b.navigate_from_page(idx, from, v, None, true), None, "{v:?}");
        assert_eq!(b.page_navigation(idx, from, v, Some((b"a=1".to_vec(), None)), false, true), None, "{v:?}");
        assert_eq!((b.tabs.len(), b.tabs[idx].doc_pending, b.tabs[idx].url.as_str()), (tabs, false, from), "{v:?}");
        // headless mode
        assert!(!crate::headless::may_follow(from, v, false), "{v:?}");
        // a download: decoded here as the page's own bytes, never fetched
        let fetched = b.page_downloads.len();
        b.download_from_page(idx, from, v, "", None, "");
        assert_eq!(b.page_downloads.len(), fetched, "{v:?}");
        b.page_made.clear();
    }
    // the same reading for the browser's own pages and object addresses
    assert!(!loader::page_may_open(from, "in\tvis://settings/") && !loader::page_may_open(from, " INVIS:settings"));
    assert!(loader::is_object_address("b\nlob:https://example.test/x") && loader::is_object_address("\u{7} BLOB:x"));
    // and the engine's (its targets come through the same parser)
    let mut page = invisium::page::Page::new(from, "<p>x", loader::url_join(), (400.0, 300.0), invisium::page::PageConfig { scripting: true, ..Default::default() });
    for v in DATA_SPELLINGS {
        page.eval(&format!("location.href = {};", js_string(v)));
        page.pump(1.0);
        let a = page.take_action();
        assert!(matches!(a, None | Some(invisium::page::PageAction::None)), "{v:?}: {a:?}");
    }
}

/// `s` as a script string literal.
fn js_string(s: &str) -> String {
    let mut o = String::from("'");
    for c in s.chars() {
        o.push_str(&format!("\\u{:04x}", c as u32));
    }
    o.push('\'');
    o
}

#[test]
fn a_data_document_the_user_opened_may_reload_itself_only() {
    let (mut b, _rx) = browser();
    let me = "data:text/html,<p>mine";
    let idx = tab_at(&mut b, me, false);
    // another data: address, its own in a new tab, a form to its own address: refused
    assert_eq!(b.navigate_from_page(idx, me, "data:text/html,other", None, false), None);
    assert_eq!(b.navigate_from_page(idx, me, me, None, true), None);
    assert_eq!(b.page_navigation(idx, me, me, None, false, true), None);
    assert!(!crate::headless::may_follow(me, me, true) && !crate::headless::may_follow(me, "data:,x", false));
    // `location.reload()`: its own address
    assert!(crate::headless::may_follow(me, me, false));
    assert_eq!(b.navigate_from_page(idx, me, me, None, false), Some(idx));
}
