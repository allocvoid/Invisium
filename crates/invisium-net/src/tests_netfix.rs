//! Fixes from the network-stack security review (route change, replays, pool partition, ...).

use crate::tests_service::*;
use crate::*;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

fn cookie_and_cache_server() -> Server {
    serve(|h| match path_of(h) {
        "/set" => b"HTTP/1.1 200 OK\r\nSet-Cookie: sid=abc; Path=/\r\nContent-Length: 0\r\n\r\n".to_vec(),
        "/fresh" => b"HTTP/1.1 200 OK\r\nCache-Control: max-age=60\r\nContent-Length: 1\r\n\r\nf".to_vec(),
        _ => ok("x"),
    })
}

#[test]
fn a_route_change_clears_cookies_and_cache() {
    let srv = cookie_and_cache_server();
    let svc = service(local_cfg());
    let fill = |svc: &NetService| {
        fetch(svc, get(&srv.url("site-a.test", "/set"))).unwrap();
        fetch(svc, get(&srv.url("site-a.test", "/fresh"))).unwrap();
        let s = svc.stats();
        assert!(s.cookies > 0 && s.cache_bytes > 0);
    };
    fill(&svc);
    // A change that leaves the route alone keeps the site data.
    svc.set_config(NetConfig { referrer: ReferrerPolicy::Never, ..local_cfg() });
    let s = svc.stats();
    assert!(s.cookies > 0 && s.cache_bytes > 0, "unrelated change cleared site data");
    // Direct -> proxy (the same holds for Tor): nothing from the direct session survives.
    let proxied = NetConfig {
        proxy: ProxyConfig::Http { host: "127.0.0.1".into(), port: 1, auth: None },
        ..local_cfg()
    };
    svc.set_config(proxied);
    let s = svc.stats();
    assert_eq!((s.cookies, s.cache_bytes), (0, 0), "direct -> proxy");
    // And back.
    svc.set_config(local_cfg());
    fill(&svc);
    svc.set_config(NetConfig { proxy: ProxyConfig::Tor, ..local_cfg() });
    let s = svc.stats();
    assert_eq!((s.cookies, s.cache_bytes), (0, 0), "direct -> Tor");
}

/// Keep-alive server, recording each request line: `/close` is answered and the connection
/// then closed (a server dropping an idle connection), `/hang` is read and never answered.
fn closing_or_hanging_server() -> (u16, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let lines = Arc::new(Mutex::new(Vec::new()));
    let log = lines.clone();
    thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { break };
            let log = log.clone();
            thread::spawn(move || {
                let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
                loop {
                    let head = read_head(&mut s);
                    if head.is_empty() {
                        return;
                    }
                    let len = head
                        .lines()
                        .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length: ").map(|v| v.trim().parse().unwrap_or(0)))
                        .unwrap_or(0usize);
                    let mut body = vec![0; len];
                    let _ = s.read_exact(&mut body);
                    log.lock().unwrap().push(head.lines().next().unwrap_or("").to_string());
                    if path_of(&head) == "/hang" {
                        thread::sleep(Duration::from_secs(3));
                        return;
                    }
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
                    if path_of(&head) == "/close" {
                        return;
                    }
                }
            });
        }
    });
    (port, lines)
}

#[test]
fn a_stale_pooled_connection_replays_once_but_never_after_a_timeout() {
    let (port, lines) = closing_or_hanging_server();
    let svc = service(NetConfig { connect_timeout_ms: 600, ..local_cfg() });
    let url = |p: &str| format!("http://site-a.test:{port}{p}");
    let count = |m: &str| lines.lock().unwrap().iter().filter(|l| l.starts_with(m)).count();
    let post = |p: &str| {
        let mut r = get(&url(p));
        r.method = Method::Post;
        r.body = Some(b"a=1".to_vec());
        r
    };
    // The server closes the pooled connection while it is idle: the POST meets EOF on it and
    // is sent once more on a new connection, where it succeeds.
    assert_eq!(fetch(&svc, get(&url("/close"))).unwrap().body, b"ok");
    thread::sleep(Duration::from_millis(200));
    assert_eq!(fetch(&svc, post("/form")).unwrap().body, b"ok");
    assert_eq!(count("POST /form "), 1);
    // The POST's new connection is pooled; the server reads the next POST on it and sits on
    // it: a timeout, never replayed.
    assert_eq!(fetch(&svc, post("/hang")).unwrap_err(), NetError::Timeout);
    assert_eq!(count("POST /hang "), 1, "a POST was replayed after a timeout");
    // The same holds for a GET.
    assert_eq!(fetch(&svc, get(&url("/x"))).unwrap().body, b"ok");
    assert_eq!(fetch(&svc, get(&url("/hang"))).unwrap_err(), NetError::Timeout);
    assert_eq!(count("GET /hang "), 1, "a GET was replayed after a timeout");
}

/// Answers every request with a keep-alive response; counts the connections it accepted.
fn keep_alive_counting() -> (u16, Arc<std::sync::atomic::AtomicUsize>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let conns = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let c2 = conns.clone();
    thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { break };
            c2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            thread::spawn(move || {
                let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
                while !read_head(&mut s).is_empty() {
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
                }
            });
        }
    });
    (port, conns)
}

#[test]
fn idle_connections_are_not_shared_between_top_level_sites_off_tor() {
    let (port, conns) = keep_alive_counting();
    let svc = service(local_cfg());
    let res = |n: u8| format!("http://site-a.test:{port}/px{n}");
    let n = || conns.load(std::sync::atomic::Ordering::SeqCst);
    fetch(&svc, sub(&res(1), "http://one.example/", ResourceKind::Image)).unwrap();
    fetch(&svc, sub(&res(2), "http://one.example/", ResourceKind::Image)).unwrap();
    assert_eq!(n(), 1, "same top-level site reuses the connection");
    fetch(&svc, sub(&res(3), "http://two.example/", ResourceKind::Image)).unwrap();
    assert_eq!(n(), 2, "another top-level site gets its own connection");
    fetch(&svc, sub(&res(4), "http://one.example/", ResourceKind::Image)).unwrap();
    assert_eq!(n(), 2, "and the first site's connection is still its own");
}

#[test]
fn secure_cookies_are_not_shadowed_and_prefixes_ignore_case() {
    use crate::cookies::{CookieJar, Ctx};
    let secure = Url::parse("https://example.com/").unwrap();
    let plain = Url::parse("http://www.example.com/a/b").unwrap();
    let s = Ctx { partition: "example.com", url: &secure, cross_site: false, top_level_get: true, now: 100 };
    let p = Ctx { url: &plain, ..s };
    let mut jar = CookieJar::default();
    jar.store(&s, "sid=1; Secure; Domain=example.com; Path=/");
    assert_eq!(jar.count(), 1);
    // Another domain and path than the Secure cookie's, but both match it: refused.
    jar.store(&p, "sid=2; Path=/a");
    jar.store(&p, "sid=3; Domain=example.com; Path=/");
    assert_eq!(jar.count(), 1, "a non-secure origin shadowed a Secure cookie");
    assert_eq!(jar.header_for(&p), None);
    // Another name is unaffected.
    jar.store(&p, "other=1; Path=/");
    assert_eq!(jar.count(), 2);
    // Prefixes in any case still demand what they stand for.
    jar.store(&s, "__secure-a=1");
    jar.store(&s, "__HOST-b=1; Path=/");
    jar.store(&s, "__host-c=1; Secure; Path=/x");
    assert_eq!(jar.count(), 2, "a prefixed cookie in another case escaped its rules");
    jar.store(&s, "__Host-d=1; Secure; Path=/");
    assert_eq!(jar.count(), 3);
}
