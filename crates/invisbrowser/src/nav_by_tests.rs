//! Who asked for a tab navigation travels with it and stays with its history entry
//! (`nav_by.rs`): a framed document's new tab, a link's referrer choice, a refused address that
//! every replay refuses again, a download asked for by the document that asked, and a
//! document's `Referrer-Policy` header handed to its page. Against a server on 127.0.0.1 only.

use crate::app::Browser;
use crate::msg::{Ask, FromPage, Pointer, ToPage};
use crate::nav_asker_tests::{browser, hdr, refused, serve, settle, tab_at};
use crate::nav_by::{AskFacts, NavBy};
use invisium::page::{FrameOpener, PointerButton, RefChoice, ReferrerPolicy};
use invisium_net::{NetError, Url};
use std::time::{Duration, Instant};

/// The heads of the requests for `path` so far (`GET /path ...`).
fn asked(heads: &std::sync::Arc<std::sync::Mutex<Vec<String>>>, path: &str) -> Vec<String> {
    heads.lock().unwrap().iter().filter(|h| h.starts_with(&format!("GET {path} "))).cloned().collect()
}

/// Document `nav` of tab `idx` says `facts` and asks for `ask` (`user`: right after input).
fn page_asks(b: &mut Browser, idx: usize, facts: AskFacts, ask: Ask, user: bool) {
    let nav = b.tabs[idx].nav;
    b.tabs[idx].gesture = user.then(Instant::now);
    b.from_page(idx, FromPage::AskFacts { nav, facts: Box::new(facts) });
    b.from_page(idx, FromPage::Action { nav, ask, user });
}

#[test]
fn a_refused_page_navigation_is_refused_again_on_every_replay_and_never_as_the_users() {
    let (port, heads) = serve();
    let (mut b, rx) = browser();
    let from = "http://public.example/page";
    let idx = tab_at(&mut b, from, false);
    let target = format!("http://127.0.0.1:{port}/router");
    assert_eq!(b.navigate_from_page(idx, from, &target, None, false), Some(idx));
    assert_eq!(settle(&mut b, &rx, idx), Err(refused(&target)));
    // the address bar does not show it as if it were shown; the entry keeps it, and who asked
    let pos = b.tabs[idx].pos;
    assert_eq!((b.tabs[idx].url.as_str(), b.tabs[idx].history[pos].as_str()), ("", target.as_str()));
    assert_eq!(b.tabs[idx].history.by(pos).map(|w| w.from.as_str()), Some(from));
    // Reload
    b.reload(idx);
    assert_eq!(settle(&mut b, &rx, idx), Err(refused(&target)));
    // Back to it from a page the user went to, and Forward again
    let user = format!("http://127.0.0.1:{port}/user");
    b.navigate(idx, &user, true, None);
    assert_eq!(settle(&mut b, &rx, idx), Ok(()));
    b.back(idx);
    assert_eq!(settle(&mut b, &rx, idx), Err(refused(&target)));
    b.forward(idx);
    assert_eq!(settle(&mut b, &rx, idx), Ok(()));
    b.back(idx);
    assert_eq!(settle(&mut b, &rx, idx), Err(refused(&target)));
    // the tab sleeps, and wakes when it is picked
    let other = b.new_tab("invis://newtab");
    let (other_id, id) = (b.tabs[other].id, b.tabs[idx].id);
    b.select_tab(other_id);
    b.tabs[idx].pages = crate::pages::Pages::Asleep;
    b.select_tab(id);
    assert_eq!(settle(&mut b, &rx, idx), Err(refused(&target)));
    assert!(asked(&heads, "/router").is_empty(), "nothing reached the local address");
    assert_eq!(asked(&heads, "/user").len(), 2);
    // the user's own: typed, it goes there, as a new entry of theirs
    b.navigate(idx, &target, true, None);
    assert_eq!(settle(&mut b, &rx, idx), Ok(()));
    assert_eq!(asked(&heads, "/router").len(), 1);
    let pos = b.tabs[idx].pos;
    assert!(b.tabs[idx].history.by(pos).is_none());
    assert_eq!(b.tabs[idx].url, target);
}

#[test]
fn the_open_link_of_the_refusal_page_makes_a_new_entry_of_the_users() {
    let (port, heads) = serve();
    let (mut b, rx) = browser();
    let local = format!("http://127.0.0.1:{port}/router");
    let start = "http://public.example/start";
    let html = crate::loader::error_html(&NetError::LocalNetwork { to: local.clone(), by_user: true }, start);
    let link = html.split("href=\"").skip(1).filter_map(|h| h.split('"').next()).find(|h| h.starts_with("invis://retry")).expect("the link").replace("&amp;", "&");
    let idx = tab_at(&mut b, "invis://internal", false);
    b.install(idx, b.tabs[idx].nav, start.into(), html, true, false);
    let before = b.tabs[idx].history.len();
    assert_eq!(b.navigate_from_page(idx, "invis://internal", &link, None, false), Some(idx));
    assert_eq!(settle(&mut b, &rx, idx), Ok(()));
    let t = &b.tabs[idx];
    assert_eq!((t.history.len(), t.history[t.pos].as_str(), t.history[t.pos - 1].as_str()), (before + 1, local.as_str(), start));
    assert!(t.history.by(t.pos).is_none(), "the user's");
    assert_eq!(asked(&heads, "/router").len(), 1);
}

#[test]
fn a_new_tab_a_framed_document_asks_for_is_asked_as_that_document() {
    let (port, heads) = serve();
    let (mut b, rx) = browser();
    let base = format!("http://127.0.0.1:{port}");
    let top = format!("{base}/top?t=1");
    let idx = tab_at(&mut b, &top, true);
    // a Strict cookie of the site: only same-site, with nothing foreign above the asker
    let at = Url::parse(&top).unwrap();
    b.net.set_script_cookie(&at, &at, "s=1; SameSite=Strict");
    let (frame, to) = (format!("{base}/frame?f=1"), format!("{base}/opened"));
    let opener = FrameOpener { url: to.clone(), origin: base.clone(), address: frame.clone(), local: true, above: vec!["http://other.example".into()], policy: None };
    let facts = |opener: Option<FrameOpener>| AskFacts { url: to.clone(), choice: RefChoice::default(), opener };
    let new_tab = || Ask::Navigate { url: to.clone(), new_tab: true };
    // the frame (of the site, below a document of another site)
    let tabs = b.tabs.len();
    page_asks(&mut b, idx, facts(Some(opener.clone())), new_tab(), true);
    assert_eq!(b.tabs.len(), tabs + 1);
    assert_eq!(settle(&mut b, &rx, tabs), Ok(()));
    // the tab's own document
    page_asks(&mut b, idx, facts(None), new_tab(), true);
    assert_eq!(settle(&mut b, &rx, tabs + 1), Ok(()));
    let got = asked(&heads, "/opened");
    let named = |h: &String| (hdr(h, "Referer"), hdr(h, "Cookie"));
    assert_eq!(got.iter().map(named).collect::<Vec<_>>(), vec![(Some(frame.clone()), None), (Some(top.clone()), Some("s=1".into()))]);
    // what a page said of another address says nothing of this one: asked the least trusting
    // way (of no origin, not local: kept from the local server)
    let other = AskFacts { url: format!("{base}/elsewhere"), ..facts(Some(opener.clone())) };
    page_asks(&mut b, idx, other, new_tab(), true);
    assert_eq!(settle(&mut b, &rx, tabs + 2), Err(refused(&to)));
    assert_eq!(b.tabs[tabs + 2].history.by(0), Some(&NavBy::unknown()));
    // a framed document of no origin may not send a tab to the local network, though the
    // tab's document may
    let opaque = FrameOpener { origin: "null".into(), address: String::new(), local: false, above: vec![base.clone()], ..opener.clone() };
    page_asks(&mut b, idx, facts(Some(opaque)), new_tab(), true);
    assert_eq!(settle(&mut b, &rx, tabs + 3), Err(refused(&to)));
    // one whose response came from a local address may (its address says nothing of that)
    let lan = FrameOpener { address: "http://lan.example/f".into(), origin: "http://lan.example".into(), ..opener.clone() };
    page_asks(&mut b, idx, facts(Some(lan)), new_tab(), true);
    assert_eq!(settle(&mut b, &rx, tabs + 4), Ok(()));
    // not the user's: it would navigate this tab, and frames never do
    let (nav, n) = (b.tabs[idx].nav, b.tabs.len());
    page_asks(&mut b, idx, facts(Some(opener)), new_tab(), false);
    assert_eq!((b.tabs[idx].nav, b.tabs.len(), b.tabs[idx].doc_pending), (nav, n, false));
    assert_eq!(asked(&heads, "/opened").len(), 3);
}

#[test]
fn a_navigation_its_page_said_nothing_of_is_asked_the_least_trusting_way() {
    let (port, heads) = serve();
    let (mut b, rx) = browser();
    let base = format!("http://127.0.0.1:{port}");
    let top = format!("{base}/top");
    let idx = tab_at(&mut b, &top, true);
    let go = |b: &mut Browser, path: &str| {
        let nav = b.tabs[idx].nav;
        b.tabs[idx].gesture = Some(Instant::now());
        b.from_page(idx, FromPage::Action { nav, ask: Ask::Navigate { url: format!("{base}{path}"), new_tab: false }, user: true });
    };
    // no facts: not the tab's (local) document, so kept from the local server
    go(&mut b, "/said-nothing");
    assert_eq!(settle(&mut b, &rx, idx), Err(refused(&format!("{base}/said-nothing"))));
    assert_eq!(b.tabs[idx].history.by(b.tabs[idx].pos), Some(&NavBy::unknown()));
    assert!(asked(&heads, "/said-nothing").is_empty());
    // what the page said of it: the tab's document asked
    let idx2 = tab_at(&mut b, &top, true);
    page_asks(&mut b, idx2, AskFacts { url: format!("{base}/said"), ..Default::default() }, Ask::Navigate { url: format!("{base}/said"), new_tab: false }, true);
    assert_eq!(settle(&mut b, &rx, idx2), Ok(()));
    assert_eq!(b.tabs[idx2].history.by(b.tabs[idx2].pos).map(|w| (w.from.as_str(), w.local, w.foreign)), Some((top.as_str(), true, false)));
    // the browser's own pages ask as the user still
    let own = tab_at(&mut b, "invis://internal", false);
    let nav = b.tabs[own].nav;
    b.tabs[own].gesture = Some(Instant::now());
    b.from_page(own, FromPage::Action { nav, ask: Ask::Navigate { url: format!("{base}/own"), new_tab: false }, user: true });
    assert_eq!(settle(&mut b, &rx, own), Ok(()));
    assert!(b.tabs[own].history.by(b.tabs[own].pos).is_none());
}

#[test]
fn what_the_loader_knows_of_a_document_is_its_tabs_and_goes_with_it() {
    use crate::doc_facts::{facts, keep, note, tab_ids};
    use invisium_net::RefPolicy;
    let (top, origin) = ("http://a.test/p", "http://a.test");
    let (known, unknown) = ((None, false), (Some(RefPolicy::NoReferrer), true));
    let t = tab_ids();
    note((t, 1), top, origin, false, None, false);
    assert_eq!(facts(Some((t, 1)), top, origin, true), known);
    // another document at that address, in this tab or another, or none named: nothing known
    assert_eq!(facts(Some((t, 2)), top, origin, true), unknown);
    assert_eq!(facts(Some((t + 1, 1)), top, origin, true), unknown);
    assert_eq!(facts(None, top, origin, true), unknown);
    note((t, 2), top, origin, false, None, false);
    keep(t, &[2]);
    assert_eq!((facts(Some((t, 1)), top, origin, true), facts(Some((t, 2)), top, origin, true)), (unknown, known));
    // a tab forgets a document once one that replaced it is shown and another comes
    let (mut b, _rx) = browser();
    let idx = tab_at(&mut b, top, false);
    let old = (b.tabs[idx].id, b.tabs[idx].nav);
    note(old, top, origin, false, None, false);
    let next = |b: &mut Browser| {
        let nav = b.next_nav;
        b.next_nav += 1;
        b.tabs[idx].nav = nav;
        b.install(idx, nav, top.into(), "<p>next".into(), false, false);
        nav
    };
    b.tabs[idx].state.nav = old.1;
    let second = next(&mut b);
    assert_eq!(facts(Some(old), top, origin, true), known, "still shown");
    b.tabs[idx].state.nav = second;
    next(&mut b);
    assert_eq!(facts(Some(old), top, origin, true), unknown);
}

#[test]
fn try_again_on_an_error_page_asks_as_the_entry_did_and_adds_no_entry() {
    let (port, heads) = serve();
    let (mut b, rx) = browser();
    let base = format!("http://127.0.0.1:{port}");
    let from = format!("{base}/page");
    let idx = tab_at(&mut b, &from, true);
    // a page's navigation that failed (the network said it took too long)
    let target = format!("{base}/slow");
    let by = NavBy::document(&from, true, Some(RefChoice::default()), None);
    b.no_network = true;
    b.navigate_by(idx, &target, true, None, Some(by.clone()));
    b.no_network = false;
    let nav = b.tabs[idx].nav;
    b.doc_failed(idx, nav, NetError::Timeout);
    let (len, pos) = (b.tabs[idx].history.len(), b.tabs[idx].pos);
    assert_eq!((b.tabs[idx].history[pos].as_str(), b.tabs[idx].history.by(pos)), (target.as_str(), Some(&by)));
    let html = crate::loader::error_html(&NetError::Timeout, &target);
    let link = html.split("href=\"").skip(1).filter_map(|h| h.split('"').next()).find(|h| h.starts_with("invis://retry")).expect("the link").replace("&amp;", "&");
    // its "Try again": the same entry, asked again as that page asked
    assert_eq!(b.navigate_from_page(idx, "invis://internal", &link, None, false), Some(idx));
    assert_eq!(settle(&mut b, &rx, idx), Ok(()));
    let t = &b.tabs[idx];
    assert_eq!((t.history.len(), t.pos, t.history.by(t.pos)), (len, pos, Some(&by)));
    let got = asked(&heads, "/slow");
    assert_eq!((got.len(), hdr(&got[0], "Referer")), (1, Some(from.clone())));
    // one for an address the entry is not at does nothing
    let other = link.replace("slow", "other");
    b.navigate_from_page(idx, "invis://internal", &other, None, false);
    assert!(!b.tabs[idx].doc_pending && asked(&heads, "/other").is_empty());
}

#[test]
fn a_links_referrer_choice_goes_with_its_navigation_and_every_replay() {
    let (port, heads) = serve();
    let (mut b, rx) = browser();
    let base = format!("http://127.0.0.1:{port}");
    let top = format!("{base}/top?secret=1");
    let idx = tab_at(&mut b, &top, true);
    let to = format!("{base}/chosen");
    let choice = RefChoice { policy: Some(ReferrerPolicy::Origin) };
    page_asks(&mut b, idx, AskFacts { url: to.clone(), choice, opener: None }, Ask::Navigate { url: to.clone(), new_tab: false }, true);
    assert_eq!(settle(&mut b, &rx, idx), Ok(()));
    b.reload(idx);
    assert_eq!(settle(&mut b, &rx, idx), Ok(()));
    let sent = |h: &String| (hdr(h, "Referer"), hdr(h, "Sec-Fetch-Site"));
    let want = (Some(format!("{base}/")), Some("same-origin".to_string()));
    assert_eq!(asked(&heads, "/chosen").iter().map(sent).collect::<Vec<_>>(), vec![want.clone(), want]);
    // a form's choice too
    let post = format!("{base}/form");
    let ask = Ask::Submit { url: post.clone(), body: None, content_type: None };
    page_asks(&mut b, idx, AskFacts { url: post.clone(), choice, opener: None }, ask, true);
    assert_eq!(settle(&mut b, &rx, idx), Ok(()));
    assert_eq!(asked(&heads, "/form").iter().map(sent).collect::<Vec<_>>(), vec![(Some(format!("{base}/")), Some("same-origin".to_string()))]);
}

#[test]
fn a_download_is_asked_as_the_document_that_asked_for_it() {
    let (port, heads) = serve();
    let (mut b, _rx) = browser();
    let base = format!("http://127.0.0.1:{port}");
    let a = format!("{base}/a");
    let idx = tab_at(&mut b, &a, true);
    // a later document of the tab (a pending target) is public: it would be kept from the
    // local server
    b.tabs[idx].docs.push_back((9999, "http://public.example/next".into(), false));
    b.download_from_page_by(idx, &a, Some((&base, true, false)), &format!("{base}/file.bin"), "", None, "");
    let until = Instant::now() + Duration::from_secs(20);
    while asked(&heads, "/file.bin").is_empty() {
        assert!(Instant::now() < until, "the download was never asked for");
        std::thread::sleep(Duration::from_millis(20));
    }
    // a document of the tab's own origin below a foreign frame: what it asks for is cross-site
    let doc = Some((b.tabs[idx].id, b.tabs[idx].nav));
    crate::doc_facts::note(doc.unwrap(), &a, &base, false, None, false);
    let below = crate::loader::download_asker(doc, &a, true, &base, true, true).expect("asks");
    assert!(below.foreign_ancestor);
    assert!(!crate::loader::download_asker(doc, &a, true, &base, true, false).expect("asks").foreign_ancestor);
}

/// Press and release at (`x`, `y`) in the tab's page; what its host said.
fn click(b: &mut Browser, idx: usize, x: f32, y: f32) -> Vec<FromPage> {
    let mut out = crate::pagefix_tests::host_says(b, idx, ToPage::Pointer(Pointer::Down { x, y, button: PointerButton::Primary }));
    out.extend(crate::pagefix_tests::host_says(b, idx, ToPage::Pointer(Pointer::Up { x, y, button: PointerButton::Primary, new_tab: false })));
    out
}

fn facts_of(out: &[FromPage]) -> Option<AskFacts> {
    out.iter().find_map(|m| match m {
        FromPage::AskFacts { facts, .. } => Some((**facts).clone()),
        _ => None,
    })
}

#[test]
fn the_host_says_who_asked_for_a_new_tab_or_a_download_and_what_policy_applies() {
    let (mut b, _rx) = crate::pagefix_tests::browser();
    let frame = "<body style='margin:0'><a href='https://example.test/y' target=_blank style='display:block;height:50px'>f</a><a download=f.txt href='data:text/plain,x' style='display:block;height:50px'>d</a>";
    let html = format!(
        "<body style='margin:0'><a href='https://example.test/x' target=_blank referrerpolicy=origin style='display:block;height:50px'>top</a><a href='https://example.test/z' style='display:block;height:50px'>plain</a><iframe sandbox='allow-popups allow-downloads' style='border:0;width:300px;height:200px;display:block' srcdoc=\"{frame}\"></iframe>"
    );
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    let nav = b.next_nav;
    b.next_nav += 1;
    b.tabs[idx].nav = nav;
    // its response said `Referrer-Policy: no-referrer`
    let url = "https://example.test/page".to_string();
    b.install_doc(idx, nav, url.clone(), url, html, false, false, Some(ReferrerPolicy::NoReferrer));
    for _ in 0..6 {
        b.frame_active();
    }
    // the tab's document: its link's choice, else its header's policy; no framed document
    let top = facts_of(&click(&mut b, idx, 10.0, 10.0)).expect("facts");
    assert_eq!((top.url.as_str(), top.choice.policy, top.opener.is_none()), ("https://example.test/x", Some(ReferrerPolicy::Origin), true));
    let plain = facts_of(&click(&mut b, idx, 10.0, 60.0)).expect("facts");
    assert_eq!((plain.url.as_str(), plain.choice.policy), ("https://example.test/z", Some(ReferrerPolicy::NoReferrer)));
    // the framed document (sandboxed: of no origin), below the tab's
    let framed = facts_of(&click(&mut b, idx, 10.0, 110.0)).expect("facts");
    let o = framed.opener.expect("the frame asked");
    assert_eq!((o.url.as_str(), o.origin.as_str(), o.address.as_str(), o.above.clone()), ("https://example.test/y", "null", "", vec!["https://example.test".to_string()]));
    // its download: a document above it is foreign to it
    let out = click(&mut b, idx, 10.0, 160.0);
    let foreign = out.iter().find_map(|m| match m {
        FromPage::Action { ask: Ask::Download { by, foreign, .. }, .. } => Some((by.clone(), *foreign)),
        _ => None,
    });
    assert_eq!(foreign, Some(("null".to_string(), true)));
}

#[test]
fn a_documents_referrer_policy_header_reaches_its_page() {
    use std::io::{Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf);
            let body = "<body style='margin:0'><a href='/next' style='display:block;height:50px'>next</a>";
            let r = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nReferrer-Policy: origin\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            let _ = s.write_all(r.as_bytes());
        }
    });
    let (mut b, rx) = browser();
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    b.navigate(idx, &format!("http://127.0.0.1:{port}/page"), true, None);
    assert_eq!(settle(&mut b, &rx, idx), Ok(()));
    for _ in 0..4 {
        b.frame_active();
    }
    let facts = facts_of(&click(&mut b, idx, 10.0, 10.0)).expect("facts");
    assert_eq!((facts.url, facts.choice.policy), (format!("http://127.0.0.1:{port}/next"), Some(ReferrerPolicy::Origin)));
}
