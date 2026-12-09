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
        let f = invisium::page::ScriptFetch { id: 1, url: "https://top.test/account".into(), method: "GET".into(), headers: vec![], body: None, same_origin: false, credentials: 2 };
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
    let own = download_asker("https://top.test/p", false, "https://top.test", false).expect("asks");
    assert_eq!((own.top_level.as_str(), own.initiator.as_ref().map(Url::as_str), own.opaque), ("https://top.test/p", Some("https://top.test/p"), false));
    let framed = download_asker("https://top.test/p", false, "null", false).expect("asks");
    assert_eq!((framed.top_level.as_str(), framed.initiator.as_ref().map(|u| u.scheme()), framed.opaque), ("https://top.test/p", Some("data"), true));
    assert!(download_asker("invis://downloads", false, "null", false).is_none());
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
        set(tab, "t=1");
        // (a document embedded cross-site may only plant SameSite=None cookies)
        set(frame, "f=1; SameSite=None; Secure");
        let (in_tab, in_frame) = (get(tab), get(frame));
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
        assert_eq!(get(tab), "");
    }
}
