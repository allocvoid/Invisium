//! `<img>` requests through the real network stack, against servers on this machine: a CORS
//! image the server does not allow fails, one it allows arrives marked as allowed, and a CORS
//! request for an address already had without CORS goes to the server again (with `Origin`)
//! and is checked again.

use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{mpsc, Mutex};
use std::time::Duration;

/// A server on 127.0.0.1 answering every path with `png`; paths starting with `/allow` also
/// allow the requesting origin (CORS). It records each request head.
fn serve(png: Vec<u8>) -> (u16, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = l.local_addr().unwrap().port();
    let heads = Arc::new(Mutex::new(Vec::new()));
    let seen = heads.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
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
            let path = head.split(' ').nth(1).unwrap_or("").to_string();
            let origin = head.lines().find_map(|l| l.strip_prefix("Origin: ").or_else(|| l.strip_prefix("origin: "))).map(str::to_string);
            seen.lock().unwrap().push(head);
            let mut r = format!("HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nCache-Control: max-age=600\r\nConnection: close\r\n", png.len());
            if path.starts_with("/allow") {
                r.push_str(&format!("Access-Control-Allow-Origin: {}\r\n", origin.unwrap_or_else(|| "*".into())));
            }
            r.push_str("\r\n");
            let _ = s.write_all(r.as_bytes());
            let _ = s.write_all(&png);
        }
    });
    (port, heads)
}

fn net() -> NetService {
    let cfg = invisium_net::NetConfig { https_only: false, dns: invisium_net::DnsMode::System, ..Default::default() };
    NetService::new(cfg)
}

/// Fetch what the page asks for; the image outcomes by address.
fn images(net: &NetService, page: &mut Page, n: usize) -> Vec<(String, Result<DecodedImage, NetError>)> {
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let sink: Sink = Arc::new(move |e| {
        if let NetEvent::Image { url, result, .. } = e {
            let _ = tx.lock().unwrap().send((url, result));
        }
    });
    let _handles = fetch_subresources(net, &sink, 1, 1, page, true);
    (0..n).map(|_| rx.recv_timeout(Duration::from_secs(20)).expect("an image answer")).collect()
}

#[test]
fn cors_image_requests_are_checked_by_the_network_stack() {
    let png = super::download_tests::tiny_png(2, 1);
    let (page_port, _) = serve(png.clone());
    let (port, heads) = serve(png);
    let other = format!("http://127.0.0.1:{port}");
    let cfg = invisium::page::PageConfig { scripting: true, ..Default::default() };
    let html = format!(
        "<img src='{other}/deny.png'><img crossorigin src='{other}/allow.png'><img crossorigin src='{other}/deny2.png'>
        <script>window.again = function () {{ var i = new Image(); i.crossOrigin = 'anonymous'; i.src = '{other}/deny.png'; }};</script>"
    );
    let mut page = Page::new(&format!("http://127.0.0.1:{page_port}/"), &html, url_join(), (400.0, 300.0), cfg);
    let fonts = std::rc::Rc::new(std::cell::RefCell::new(invisium::text::FontSystem::new()));
    page.set_fonts(fonts.clone());
    page.update(&mut fonts.borrow_mut());
    page.pump(0.0);
    let net = net();
    let got = images(&net, &mut page, 3);
    let outcome = |end: &str| got.iter().find(|g| g.0.ends_with(end)).map(|g| g.1.as_ref().map(|i| i.cors).map_err(|e| e.clone()));
    // without CORS: had, not marked as allowed; with CORS and the server's permission: allowed;
    // with CORS and no permission: refused by the network stack
    assert_eq!(outcome("/deny.png"), Some(Ok(false)));
    assert_eq!(outcome("/allow.png"), Some(Ok(true)));
    assert_eq!(outcome("/deny2.png"), Some(Err(NetError::Blocked(BlockReason::Cors))));
    // the address had without CORS, now asked for with it: the server is asked again, with an
    // `Origin`, and the answer is checked again
    page.eval("again()");
    let again = images(&net, &mut page, 1);
    assert_eq!(again[0].0, format!("{other}/deny.png"));
    assert!(matches!(again[0].1, Err(NetError::Blocked(BlockReason::Cors))), "{:?}", again[0].1.as_ref().err());
    let heads = heads.lock().unwrap().clone();
    let deny: Vec<&String> = heads.iter().filter(|h| h.starts_with("GET /deny.png")).collect();
    assert_eq!(deny.len(), 2, "{heads:?}");
    let has_origin = |h: &str| h.lines().any(|l| l.to_ascii_lowercase().starts_with("origin:"));
    assert!(!has_origin(deny[0]) && has_origin(deny[1]), "{deny:?}");
}
