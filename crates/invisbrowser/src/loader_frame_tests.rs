//! Requests of framed documents through the real network stack: every one carries who asks
//! (the frame's effective origin, under the tab's document), or is not sent at all.

use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{mpsc, Mutex};
use std::time::Duration;

/// A server on 127.0.0.1 answering every path with a tiny picture; it records each head.
fn serve() -> (u16, Arc<Mutex<Vec<String>>>) {
    let png = super::download_tests::tiny_png(1, 1);
    let l = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = l.local_addr().unwrap().port();
    let heads = Arc::new(Mutex::new(Vec::new()));
    let seen = heads.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let (seen, png) = (seen.clone(), png.clone());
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
            seen.lock().unwrap().push(String::from_utf8_lossy(&buf).to_string());
            let r = format!("HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", png.len());
            let _ = s.write_all(r.as_bytes());
            let _ = s.write_all(&png);
            });
        }
    });
    (port, heads)
}

fn net() -> NetService {
    let cfg = invisium_net::NetConfig { https_only: false, dns: invisium_net::DnsMode::System, ..Default::default() };
    NetService::new(cfg)
}

fn page(url: &str, html: &str) -> Page {
    let cfg = invisium::page::PageConfig { scripting: true, ..Default::default() };
    let mut page = Page::new(url, html, url_join(), (400.0, 300.0), cfg);
    let fonts = std::rc::Rc::new(std::cell::RefCell::new(invisium::text::FontSystem::new()));
    page.set_fonts(fonts.clone());
    page.update(&mut fonts.borrow_mut());
    page.pump(0.0);
    page
}

/// Load a `data:` document into the page's first frame request (as the embedder would).
fn load_data_frame(page: &mut Page, html: &str) {
    let r = page.take_frame_requests().into_iter().find(|r| r.url.starts_with("data:")).expect("a data: frame");
    page.frame_loaded(r.node, &r.url, html, false);
    page.pump(1.0);
}

/// Fetch everything asked for; the image outcomes by address, and how many requests went.
fn fetch_images(net: &NetService, page: &mut Page, n: usize, top_local: bool) -> (Vec<(String, Result<DecodedImage, NetError>)>, usize) {
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let sink: Sink = Arc::new(move |e| {
        if let NetEvent::Image { url, result, .. } = e {
            let _ = tx.lock().unwrap().send((url, result));
        }
    });
    let handles = fetch_subresources(net, &sink, 1, 1, page, top_local);
    let got = (0..n).map(|_| rx.recv_timeout(Duration::from_secs(20)).expect("an image answer")).collect();
    (got, handles.len())
}

fn outcome(got: &[(String, Result<DecodedImage, NetError>)], end: &str) -> Result<(), NetError> {
    got.iter().find(|g| g.0.ends_with(end)).unwrap_or_else(|| panic!("no answer for {end}")).1.as_ref().map(|_| ()).map_err(|e| e.clone())
}

#[test]
fn framed_documents_ask_as_their_effective_origin_under_the_tabs_document() {
    let top = Url::parse("https://top.test/page").unwrap();
    let data = doc_asker("null", "data:text/html,x", false, true, Some(&top), false).expect("asks");
    let sandboxed = doc_asker("null", "https://top.test/page", true, true, Some(&top), false).expect("asks");
    for (a, local) in [(&data, false), (&sandboxed, true)] {
        // (in the address space of the document that embeds it)
        assert_eq!((a.top_level.as_str(), a.opaque, a.referrer.is_none(), a.initiator_local), ("https://top.test/page", true, true, local));
        assert_eq!(a.initiator.as_ref().map(|u| u.scheme()), Some("data"));
        // a script's request from it carries no credentials
        let f = invisium::page::ScriptFetch { id: 1, url: "https://top.test/account".into(), method: "GET".into(), headers: vec![], body: None, same_origin: false, credentials: 2, referrer_policy: None };
        assert_eq!(script_request(f, a).expect("a request").credentials, Credentials::Omit);
    }
    let blank = doc_asker("https://top.test", "about:blank", false, true, Some(&top), false).expect("asks");
    assert_eq!((blank.initiator.as_ref().map(Url::as_str), blank.opaque), (Some("https://top.test/"), false));
    let http = doc_asker("https://w.test", "https://w.test/f", true, true, Some(&top), false).expect("asks");
    assert_eq!((http.initiator.as_ref().map(Url::as_str), http.top_level.as_str(), http.initiator_local), (Some("https://w.test/f"), "https://top.test/page", true));
    // a framed document in one of the browser's own pages: nobody to ask as; never sent
    assert!(tab_top("invis://settings/").is_none());
    assert!(doc_asker("https://w.test", "https://w.test/f", false, true, None, false).is_none());
    let mut req = Request::get(Url::parse("https://w.test/x").unwrap(), ResourceKind::Image);
    assert!(!may_send(None, false, &mut req));
    // only the browser's own pages send as themselves
    assert!(may_send(None, true, &mut req));
}

#[test]
fn data_and_sandboxed_frames_are_in_the_address_space_of_their_embedder() {
    let (port, heads) = serve();
    let base = format!("http://127.0.0.1:{port}");
    let frames = |img: &str| format!("<img src='{base}/t{img}.png'><iframe sandbox srcdoc=\"<img src='{base}/s{img}.png'>\"></iframe><iframe src='data:text/html,x'></iframe>");
    // a page served from this machine: its frames of no origin reach it too
    let mut p = page(&format!("{base}/"), &frames("1"));
    load_data_frame(&mut p, &format!("<img src='{base}/d1.png'>"));
    let net = net();
    let (got, _) = fetch_images(&net, &mut p, 3, true);
    for img in ["/t1.png", "/s1.png", "/d1.png"] {
        assert_eq!(outcome(&got, img), Ok(()), "{img}");
    }
    // a public page: neither it nor its frames reach this machine
    let mut p = page("http://public.example/", &frames("2"));
    load_data_frame(&mut p, &format!("<img src='{base}/d2.png'>"));
    let (got, _) = fetch_images(&net, &mut p, 3, false);
    for img in ["/t2.png", "/s2.png", "/d2.png"] {
        assert_eq!(outcome(&got, img), Err(NetError::Blocked(BlockReason::PrivateNetwork)), "{img}");
    }
    assert_eq!(heads.lock().unwrap().len(), 3);
}

#[test]
fn a_tab_document_of_no_web_address_asks_as_a_document_of_no_origin() {
    let top = tab_top("data:text/html,top").expect("a top");
    let a = doc_asker("null", "data:text/html,top", false, false, Some(&top), true).expect("asks");
    assert_eq!((a.top_level.scheme(), a.initiator.as_ref().map(|u| u.scheme()), a.opaque, a.referrer.is_none(), a.top_local, a.initiator_local), ("data", Some("data"), true, true, false, false));
    // it counts as public: nothing on this machine (even if the embedder thought otherwise)
    let (port, heads) = serve();
    let mut p = page("data:text/html,top", &format!("<img src='http://127.0.0.1:{port}/x.png'>"));
    let net = net();
    let (got, _) = fetch_images(&net, &mut p, 1, true);
    assert_eq!(outcome(&got, "/x.png"), Err(NetError::Blocked(BlockReason::PrivateNetwork)));
    assert!(heads.lock().unwrap().is_empty());
}

#[test]
fn a_download_asks_as_the_document_that_asked() {
    let own = download_asker(None, "https://top.test/p", false, "https://top.test", false, false).expect("asks");
    assert_eq!((own.top_level.as_str(), own.initiator.as_ref().map(Url::as_str), own.opaque), ("https://top.test/p", Some("https://top.test/p"), false));
    let framed = download_asker(None, "https://top.test/p", false, "null", false, false).expect("asks");
    assert_eq!((framed.top_level.as_str(), framed.initiator.as_ref().map(|u| u.scheme()), framed.opaque), ("https://top.test/p", Some("data"), true));
    assert!(download_asker(None, "invis://downloads", false, "null", false, false).is_none());
    // a public page's download of an address on this machine is refused, redirects included
    let (port, heads) = serve();
    let req = download_request(Url::parse(&format!("http://127.0.0.1:{port}/f.bin")).unwrap(), Some(&own));
    let (tx, rx) = mpsc::channel();
    let net = net();
    let _h = net.fetch(req, move |r| {
        let _ = tx.send(r.err());
    });
    assert_eq!(rx.recv_timeout(Duration::from_secs(20)).expect("an answer"), Some(NetError::Blocked(BlockReason::PrivateNetwork)));
    assert!(heads.lock().unwrap().is_empty());
}

#[test]
fn requests_from_a_data_frame_meet_the_mixed_content_rule() {
    let mut p = page("https://top.test/", "<iframe src='data:text/html,x'></iframe>");
    load_data_frame(&mut p, "<img src='http://plain.invalid/m.png'>");
    let net = net();
    let (got, _) = fetch_images(&net, &mut p, 1, false);
    assert_eq!(outcome(&got, "/m.png"), Err(NetError::Blocked(BlockReason::MixedContent)));
}

#[test]
fn a_framed_document_with_nobody_to_ask_as_sends_nothing() {
    let (port, heads) = serve();
    let base = format!("http://127.0.0.1:{port}");
    // the tab's document is one of the browser's own pages: its frame's requests are refused
    let mut p = page("invis://settings/", "<iframe src='https://w.test/f'></iframe>");
    for r in p.take_frame_requests() {
        p.frame_loaded(r.node, &r.url, &format!("<img src='{base}/x.png'><link rel=stylesheet href='{base}/x.css'>"), false);
    }
    p.pump(1.0);
    let (tx, _rx) = mpsc::channel::<()>();
    let tx = Mutex::new(tx);
    let sink: Sink = Arc::new(move |_| {
        let _ = tx.lock().unwrap().send(());
    });
    let net = net();
    let handles = fetch_subresources(&net, &sink, 1, 1, &mut p, false);
    assert_eq!(handles.len(), 0);
    std::thread::sleep(Duration::from_millis(200));
    assert!(heads.lock().unwrap().is_empty());
}

#[test]
fn a_frame_that_navigates_itself_asks_as_itself() {
    let (port, heads) = serve();
    let base = format!("http://127.0.0.1:{port}");
    let mut p = page(&format!("{base}/top"), "<iframe id=f src='https://w.test/f'></iframe>");
    for r in p.take_frame_requests() {
        p.frame_loaded(r.node, &format!("{base}/frame"), "<p>frame", true);
    }
    p.pump(1.0);
    // the frame's own content navigates it
    p.for_each_page(&mut |q| {
        if q.is_frame() {
            q.eval(&format!("location.href = '{base}/next';"));
        }
    });
    p.pump(2.0);
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let sink: Sink = Arc::new(move |e| {
        if let NetEvent::Frame { result, .. } = e {
            let _ = tx.lock().unwrap().send(result.is_ok());
        }
    });
    let net = net();
    let handles = fetch_subresources(&net, &sink, 1, 1, &mut p, true);
    assert_eq!(handles.len(), 1);
    assert!(rx.recv_timeout(Duration::from_secs(20)).expect("an answer"));
    let heads = heads.lock().unwrap().clone();
    let next = heads.iter().find(|h| h.starts_with("GET /next")).expect("asked for");
    let referer = next.lines().find_map(|l| l.strip_prefix("Referer: ").or_else(|| l.strip_prefix("referer: "))).unwrap_or("");
    assert_eq!(referer, format!("{base}/frame"), "{next}");
}


#[test]
fn document_cookie_of_a_frame_is_judged_under_the_tabs_document() {
    use invisium_net::{CookiePolicy, ThirdPartyPolicy};
    let at = |u: &str| Url::parse(u).unwrap();
    let (tab, frame) = ("https://example.test/page", "https://w.test/x");
    for (cookies, third_party) in [(CookiePolicy::FirstPartyOnly, ThirdPartyPolicy::BlockCookies), (CookiePolicy::AllowPartitioned, ThirdPartyPolicy::Allow)] {
        let net = Arc::new(NetService::new(invisium_net::NetConfig { https_only: false, cookies, third_party, ..Default::default() }));
        // the frame's site has a cookie of its own, set when it was the tab's document
        net.set_script_cookie(&at(frame), &at(frame), "own=1");
        let (get, set) = cookie_access(net.clone(), tab);
        let up = ["https://example.test".to_string()];
        set(tab, &[], "t=1");
        // (a document embedded cross-site may only plant SameSite=None cookies)
        set(frame, &up, "f=1; SameSite=None; Secure");
        let (in_tab, in_frame) = (get(tab, &[]), get(frame, &up));
        assert_eq!(in_tab, "t=1", "{cookies:?}");
        if cookies == CookiePolicy::FirstPartyOnly {
            // default: a frame of another site is third party, reads nothing, writes nothing
            assert_eq!(in_frame, "", "{cookies:?}");
        } else {
            // partitioned: the partition of (the tab's site, the frame's), never its own
            assert_eq!(in_frame, "f=1", "{cookies:?}");
        }
        assert_eq!(net.script_cookies(&at(frame), &at(frame)), "own=1", "{cookies:?}: its own partition is untouched");
        // the browser's own pages have no cookies for anything framed in them
        let (get, _) = cookie_access(net.clone(), "invis://settings/");
        assert_eq!(get(tab, &[]), "");
    }
}

/// The `Referer` each path was asked with (`None`: none), once all of them have arrived.
fn referers(heads: &Arc<Mutex<Vec<String>>>, paths: &[&str]) -> Vec<Option<String>> {
    let until = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let got: Vec<Option<Option<String>>> = {
            let heads = heads.lock().unwrap();
            paths
                .iter()
                .map(|p| {
                    heads.iter().find(|h| h.starts_with(&format!("GET {p} "))).map(|h| {
                        h.lines().find_map(|l| l.split_once(':').filter(|(n, _)| n.eq_ignore_ascii_case("referer")).map(|(_, v)| v.trim().to_string()))
                    })
                })
                .collect()
        };
        if got.iter().all(Option::is_some) {
            return got.into_iter().flatten().collect();
        }
        assert!(std::time::Instant::now() < until, "not all asked for: {paths:?} in {:?}", heads.lock().unwrap());
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn what_a_page_loads_carries_the_referrer_its_policies_allow() {
    let ((port, heads), (other, other_heads)) = (serve(), serve());
    let net = net();
    let sink: Sink = Arc::new(|_| {});
    let base = format!("http://127.0.0.1:{port}");
    let page_url = format!("{base}/dir/page?q=1");
    let cross = format!("http://127.0.0.1:{other}");
    // the default: all of it to the same origin, the origin elsewhere; an element's own choice,
    // never more than that; `rel=noreferrer`; frames as their element says
    let html = format!(
        "<img src=/same.png><img src={cross}/cross.png><img referrerpolicy=unsafe-url src={cross}/unsafe.png>
         <img referrerpolicy=no-referrer src=/none.png><link rel='stylesheet noreferrer' href=/s.css>
         <iframe src=/f1 referrerpolicy=no-referrer></iframe><iframe src=/f2></iframe>"
    );
    let mut p = page(&page_url, &html);
    let _h = fetch_subresources(&net, &sink, 1, 1, &mut p, true);
    let origin = Some(format!("{base}/"));
    assert_eq!(referers(&heads, &["/same.png", "/none.png", "/s.css", "/f1", "/f2"]), vec![Some(page_url.clone()), None, None, None, Some(page_url.clone())]);
    assert_eq!(referers(&other_heads, &["/cross.png", "/unsafe.png"]), vec![origin.clone(), origin]);
    // the document's meta, inherited by an inline frame
    let html = format!("<meta name=referrer content=no-referrer><img src=/meta.png><iframe src=/f3></iframe>{}", inline_frame("<img src=/inline.png>"));
    let mut p = page(&format!("{base}/m"), &html);
    p.pump(1.0);
    let _h = fetch_subresources(&net, &sink, 1, 2, &mut p, true);
    assert_eq!(referers(&heads, &["/meta.png", "/inline.png", "/f3"]), vec![None, None, None]);
    // the document's header (handed to its page with it), and a meta of its own that replaces it
    let mut h = invisium_net::Headers::new();
    h.push("Referrer-Policy", "unsafe-url, same-origin");
    let served = |path: &str, body: String| invisium_net::Response {
        url: Url::parse(&format!("{base}{path}")).unwrap(),
        status: 200,
        headers: h.clone(),
        body: body.into_bytes(),
        mime: "text/html".into(),
        charset: None,
        from_cache: false,
        redirects: 0,
        via: invisium_net::Route::Direct,
        served_local: true,
    };
    let with_header = |path: &str, body: String| {
        let resp = served(path, body);
        let html = document_html(&resp);
        assert!(!html.contains("referrer\""), "nothing is put in the markup: {html}");
        let mut p = page(&format!("{base}{path}"), &html);
        p.set_header_referrer_policy(document_referrer_policy(&resp));
        p
    };
    let mut p = with_header("/h", format!("<!doctype html><img src={cross}/header.png><img src=/header-own.png>"));
    let _h = fetch_subresources(&net, &sink, 1, 3, &mut p, true);
    let mut p = with_header("/l?x", "<meta name=referrer content=origin><img src=/later.png>".into());
    let _h = fetch_subresources(&net, &sink, 1, 4, &mut p, true);
    assert_eq!(referers(&other_heads, &["/header.png"]), vec![None]);
    assert_eq!(referers(&heads, &["/header-own.png", "/later.png"]), vec![Some(format!("{base}/h")), Some(format!("{base}/"))]);
}

/// An inline frame holding `body`.
pub(super) fn inline_frame(body: &str) -> String {
    format!("<iframe srcdoc=\"{}\"></iframe>", body.replace('&', "&amp;").replace('"', "&quot;"))
}

#[test]
fn a_tab_navigation_carries_the_referrer_its_document_allows() {
    let (port, heads) = serve();
    let net = net();
    let sink: Sink = Arc::new(|_| {});
    let base = format!("http://127.0.0.1:{port}");
    let from = format!("{base}/from?secret=1");
    let go = |path: &str, from: &str, choice: Option<invisium::page::RefChoice>| {
        let by = crate::nav_by::NavBy::document(from, true, choice, Some((1, 1)));
        let _ = fetch_document_by(&net, &sink, 1, 1, Url::parse(&format!("{base}{path}")).unwrap(), None, Some(&by), false);
    };
    // a page that did not say: the document's policy as its page last told the loader
    let (none, plain) = (format!("{base}/from-none"), format!("{base}/from-plain"));
    crate::doc_facts::note((1, 1), &none, &base, false, Some(invisium_net::RefPolicy::NoReferrer), false);
    go("/told-none", &none, None);
    crate::doc_facts::note((1, 1), &plain, &base, false, None, false);
    go("/told-default", &plain, None);
    // nothing told about that document: nothing sent
    go("/unknown", &from, None);
    // the page's own choice, carried with the navigation (a link's `referrerpolicy`)
    go("/chosen", &from, Some(invisium::page::RefChoice { policy: Some(invisium::page::ReferrerPolicy::Origin) }));
    assert_eq!(referers(&heads, &["/told-none", "/told-default", "/unknown", "/chosen"]), vec![None, Some(plain.clone()), None, Some(format!("{base}/"))]);
}

#[test]
fn a_documents_referrer_policy_header_is_read_as_a_policy_name_only() {
    use invisium::page::ReferrerPolicy;
    let mut h = invisium_net::Headers::new();
    assert_eq!(crate::nav_referrer::header_policy(&h), None);
    h.push("referrer-policy", "bogus\"><script>");
    assert_eq!(crate::nav_referrer::header_policy(&h), None, "an unknown value is ignored");
    h.push("Referrer-Policy", "NO-REFERRER");
    assert_eq!(crate::nav_referrer::header_policy(&h), Some(ReferrerPolicy::NoReferrer));
    // a framed document's: the header until a meta of its own, which replaces it
    let mut p = page("http://example.test/", "<iframe src=/f></iframe>");
    p.pump(1.0);
    let n = p.take_frame_requests()[0].node;
    let policy_of = |p: &mut Page, url: &str| {
        let mut seen = None;
        p.for_each_page(&mut |q| {
            if q.url == url {
                seen = Some(q.referrer_policy());
            }
        });
        seen.expect("the framed document")
    };
    p.frame_loaded_as(n, "http://example.test/f", "<p>x", false, Some(ReferrerPolicy::Origin));
    assert_eq!(policy_of(&mut p, "http://example.test/f"), Some(ReferrerPolicy::Origin));
    p.frame_loaded_as(n, "http://example.test/g", "<meta name=referrer content=same-origin>", false, Some(ReferrerPolicy::Origin));
    assert_eq!(policy_of(&mut p, "http://example.test/g"), Some(ReferrerPolicy::SameOrigin));
}

#[test]
fn document_cookie_of_a_frame_below_a_frame_of_another_site_is_third_party() {
    let net = Arc::new(net());
    let tab = "http://example.test/page";
    let at = |u: &str| Url::parse(u).unwrap();
    net.set_script_cookie(&at(tab), &at(tab), "k=v");
    let (get, set) = cookie_access(net.clone(), tab);
    let inner = "http://example.test/inner";
    let (direct, under_other, under_opaque) = (["http://example.test".to_string()], ["http://w.test".to_string(), "http://example.test".to_string()], ["null".to_string(), "http://example.test".to_string()]);
    // a document of the tab's site, framed by the tab's document: first party
    assert_eq!(get(inner, &direct), "k=v");
    // the same document inside a frame of another site (or of no origin): third party
    assert_eq!(get(inner, &under_other), "");
    assert_eq!(get(inner, &under_opaque), "");
    set(inner, &under_other, "w=1");
    assert_eq!(get(inner, &direct), "k=v", "its write was dropped");
}

/// The `name` header each request (`"GET /path"`, `"POST /path"`) was made with (`None`:
/// none), once all of them have arrived.
fn header_of(heads: &Arc<Mutex<Vec<String>>>, wanted: &[&str], name: &str) -> Vec<Option<String>> {
    let until = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let got: Vec<Option<Option<String>>> = {
            let heads = heads.lock().unwrap();
            let value = |h: &String| h.lines().find_map(|l| l.split_once(':').filter(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim().to_string()));
            wanted.iter().map(|w| heads.iter().find(|h| h.starts_with(&format!("{w} "))).map(value)).collect()
        };
        if got.iter().all(Option::is_some) {
            return got.into_iter().flatten().collect();
        }
        assert!(std::time::Instant::now() < until, "not all asked for: {wanted:?} in {:?}", heads.lock().unwrap());
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn what_a_frame_of_another_site_or_one_below_it_asks_for_is_cross_site() {
    let (port, heads) = serve();
    let net = net();
    let sink: Sink = Arc::new(|_| {});
    let base = format!("http://127.0.0.1:{port}");
    let top = format!("{base}/top");
    let at = |u: &str| Url::parse(u).unwrap();
    // a cookie of the tab's site (SameSite=Lax, the default), set as the tab's own document
    net.set_script_cookie(&at(&top), &at(&top), "k=v");
    // the tab's document frames: one of its own site; one of another site (`w.test`), which
    // frames one of the tab's site in turn; and one of another site asking the tab's site
    // (the one of the tab's own site is at the same address as the one below, with a policy)
    let mut p = page(&top, "<iframe src=/mid></iframe><iframe src=/direct></iframe><iframe src=/other></iframe>");
    for r in p.take_frame_requests() {
        let (url, html) = match r.url.rsplit('/').next() {
            Some("direct") => (format!("{base}/inner"), "<meta name=referrer content=origin><img src=/img-direct>".to_string()),
            Some("mid") => ("http://w.test/mid".to_string(), format!("<iframe src={base}/inner></iframe>")),
            _ => ("http://w.test/other".to_string(), format!("<img src={base}/img-other>")),
        };
        p.frame_loaded(r.node, &url, &html, true);
    }
    p.pump(1.0);
    // the document of the tab's site below the frame of another site: everything it asks for
    let inner = "<img src=/img-inner><iframe src=/doc-inner></iframe>
        <form id=f method=post action=/post-inner><input name=a value=1></form>
        <script>fetch('/fetch-inner'); var x = new XMLHttpRequest(); x.open('GET', '/xhr-inner'); x.send();
        document.getElementById('f').submit();</script>";
    p.for_each_page(&mut |q| {
        if q.url == "http://w.test/mid" {
            for r in q.take_frame_requests() {
                q.frame_loaded(r.node, &format!("{base}/inner"), inner, true);
            }
        }
    });
    for t in 2..6 {
        p.pump(t as f64);
        let _h = fetch_subresources(&net, &sink, 1, 1, &mut p, true);
    }
    let cookies = header_of(&heads, &["GET /img-direct", "GET /img-other", "GET /img-inner", "GET /doc-inner", "POST /post-inner", "GET /fetch-inner", "GET /xhr-inner"], "Cookie");
    let first = Some("k=v".to_string());
    assert_eq!(cookies, vec![first, None, None, None, None, None, None]);
    // its workers start as it is (two documents at one address: the stricter of both), and the tab's
    // own document's as it is
    assert_eq!(crate::workers::owner_facts(&mut p, &format!("{base}/inner")), (Some(invisium_net::RefPolicy::NoReferrer), true));
    assert_eq!(crate::workers::owner_facts(&mut p, &top), (None, false));
    // a download a framed document of another site asks for, and its sockets: cross-site too
    let framed = download_asker(Some((1, 1)), &top, true, "http://w.test", true, false).expect("asks");
    assert!(framed.foreign_ancestor);
    assert!(!download_asker(Some((1, 1)), &top, true, &base, true, false).expect("asks").foreign_ancestor, "the tab's own");
    // below a document of no origin, of another site, or only of its own
    let at_a = |above: &[&str]| crate::doc_facts::foreign_above("http://a.test", &above.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    assert!(at_a(&["null"]) && at_a(&["http://www.a.test", "http://b.test"]) && !at_a(&["http://www.a.test", "https://a.test"]) && !at_a(&[]));
    let ws = invisium::page::SocketRequest { id: 1, url: "ws://127.0.0.1:1/".into(), protocols: Vec::new() };
    assert!(socket_request(&ws, &framed).expect("a socket").foreign_ancestor);
}

#[test]
fn a_scripts_fetch_and_a_download_send_no_more_referrer_than_their_document_allows() {
    let (port, heads) = serve();
    let net = net();
    let sink: Sink = Arc::new(|_| {});
    let base = format!("http://127.0.0.1:{port}");
    let run = |url: &str, html: &str| {
        let mut p = page(url, html);
        for t in 1..4 {
            p.pump(t as f64);
            let _h = fetch_subresources(&net, &sink, 1, 1, &mut p, true);
        }
    };
    let plain = format!("{base}/plain?q=1");
    run(
        &plain,
        "<script>fetch('/a', { referrerPolicy: 'no-referrer' }); fetch('/b', { referrer: '' }); fetch('/c');
         fetch('/d', { referrerPolicy: 'origin' }); fetch(new Request('/e', { referrerPolicy: 'no-referrer' }));
         fetch('/f', { referrerPolicy: 'bogus' });</script>",
    );
    let got = header_of(&heads, &["GET /a", "GET /b", "GET /c", "GET /d", "GET /e", "GET /f"], "Referer");
    assert_eq!(got, vec![None, None, Some(plain.clone()), Some(format!("{base}/")), None, Some(plain.clone())]);
    // a document's policy: a request may ask for less, never for more (nor for another kind)
    let strict = format!("{base}/strict");
    run(&strict, "<meta name=referrer content=same-origin><script>fetch('/g', { referrerPolicy: 'unsafe-url' }); fetch('/h', { referrerPolicy: 'origin' }); fetch('/i');</script>");
    assert_eq!(header_of(&heads, &["GET /g", "GET /h", "GET /i"], "Referer"), vec![Some(strict.clone()), None, Some(strict.clone())]);
    // a download the document asks for carries its policy (as its page last told the loader)
    let none = format!("{base}/none");
    run(&none, "<meta name=referrer content=no-referrer>");
    let asker = download_asker(Some((1, 1)), &none, true, &base, true, false).expect("asks");
    assert_eq!(asker.referrer_policy, Some(invisium_net::RefPolicy::NoReferrer));
    assert_eq!(download_asker(Some((1, 1)), &plain, true, &base, true, false).expect("asks").referrer_policy, None);
}

#[test]
fn a_referrer_meta_is_read_again_when_its_content_changes() {
    let base = "http://127.0.0.1:9/";
    let mut p = page(base, "<meta id=m name=referrer content=no-referrer>");
    assert_eq!(p.referrer_policy(), Some(invisium::page::ReferrerPolicy::NoReferrer));
    p.eval("document.getElementById('m').setAttribute('content', 'origin')");
    p.pump(1.0);
    assert_eq!(p.referrer_policy(), Some(invisium::page::ReferrerPolicy::Origin));
    // a meta made a referrer one by its name
    p.eval("var n = document.createElement('meta'); n.setAttribute('content', 'same-origin'); document.head.appendChild(n); n.setAttribute('name', 'referrer');");
    p.pump(2.0);
    assert_eq!(p.referrer_policy(), Some(invisium::page::ReferrerPolicy::SameOrigin));
    // a meta out of the document changes nothing
    p.eval("var o = document.createElement('meta'); o.setAttribute('name', 'referrer'); o.setAttribute('content', 'unsafe-url');");
    p.pump(3.0);
    assert_eq!(p.referrer_policy(), Some(invisium::page::ReferrerPolicy::SameOrigin));
}
