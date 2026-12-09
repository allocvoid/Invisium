//! `NetService`: owns the tokio runtime, cookie jar, cache, pool, resolver and Tor client, and
//! drives each request through the privacy pipeline hop by hop.

use crate::cache::{freshness, Cache, Cached};
use crate::connect::{pool_key, tls_config, tls_config_h2, Conn, Dialer};
use crate::h2client::{self, H2Body, H2Conn};
use crate::h2conn::{Fail, Limits};
use crate::cookies::{unix_now, CookieJar, Ctx};
use crate::cors;
use crate::decode::decode_body;
use crate::doh::Resolver;
use crate::http::{
    framing as body_framing, keep_alive, parse_content_type, read_final_head, read_response, BodyStream, Framing,
    Head, RawResponse,
};
use crate::policy::{self, Outgoing};
use crate::pool::{Pool, PoolKey, Turn};
use crate::privnet;
use crate::psl::{registrable_domain, same_site};
use crate::tor::Tor;
use crate::types::*;
use crate::url::{parse_data_url, Url};
use crate::ws::WsHandle;
use crate::netdebug::{self, netlog};
use crate::{download, filename, framing, range, stream};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::Instant;
use tokio::io::AsyncWriteExt;
use tokio::sync::oneshot;

const MAX_REDIRECTS: u8 = 10;

pub(crate) struct Inner {
    config: RwLock<NetConfig>,
    jar: Mutex<CookieJar>,
    cache: Mutex<Cache>,
    pool: Pool,
    resolver: Resolver,
    tor: Tor,
    tls: Arc<rustls::ClientConfig>,
    /// TLS for fetches that offer HTTP/2.
    tls_h2: Arc<rustls::ClientConfig>,
    requests: AtomicU64,
    blocked: AtomicU64,
    bytes: Arc<AtomicU64>,
    open: Arc<AtomicUsize>,
    /// Site-data epoch: `clear_site_data` bumps it, and a response that started under an older
    /// epoch stores no cookies or cache entries.
    epoch: AtomicU64,
    /// Tells every open WebSocket to close (1001) when site data is cleared.
    pub(crate) ws_close: tokio::sync::watch::Sender<u64>,
    #[cfg(test)]
    host_map: Mutex<std::collections::HashMap<String, crate::connect::TestRoute>>,
    /// Test seam for plain-text connections: 0 as in production, 1 HTTP/2 is offered and the
    /// server picks it (prior knowledge), 2 HTTP/2 is offered and the server picks HTTP/1.1.
    #[cfg(test)]
    pub(crate) prior_knowledge: std::sync::atomic::AtomicU8,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Inner {
    fn config(&self) -> NetConfig {
        self.config.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The configuration for a new request and the pool generation it belongs to, read
    /// atomically: `set_config` starts a new generation while holding the write lock.
    pub(crate) fn snapshot(&self) -> (NetConfig, u64) {
        let cfg = self.config.read().unwrap_or_else(|e| e.into_inner());
        (cfg.clone(), self.pool.generation())
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }


    /// Stores `Set-Cookie` values unless site data was cleared since `epoch`.
    pub(crate) fn store_cookies<'a>(&self, ctx: &Ctx<'_>, values: impl Iterator<Item = &'a str>, epoch: u64) {
        let mut jar = lock(&self.jar);
        if self.epoch() == epoch {
            for v in values {
                jar.store(ctx, v);
            }
        }
    }

    pub(crate) fn cookie_header(&self, ctx: &Ctx<'_>) -> Option<String> {
        lock(&self.jar).header_for(ctx)
    }

    pub(crate) fn dialer<'a>(&'a self, cfg: &'a NetConfig, isolation: &'a str, generation: u64, guard_local: bool, _host: &str) -> Dialer<'a> {
        Dialer {
            cfg,
            tls: &self.tls,
            open: &self.open,
            resolver: &self.resolver,
            tor: &self.tor,
            isolation,
            generation,
            guard_local,
            tls_doh: if cfg.http2 { &self.tls_h2 } else { &self.tls },
            tls_fetch: None,
            #[cfg(test)]
            prior_knowledge: false,
            #[cfg(test)]
            host_map: lock(&self.host_map).get(_host).cloned(),
        }
    }

    pub(crate) fn add_bytes(&self, n: u64) {
        self.bytes.fetch_add(n, Ordering::Relaxed);
    }
}

pub struct NetService {
    inner: Arc<Inner>,
    handle: tokio::runtime::Handle,
    rt: Option<tokio::runtime::Runtime>,
}

pub struct RequestHandle {
    cancel: Mutex<Option<oneshot::Sender<()>>>,
}

impl RequestHandle {
    /// Aborts the request; `done` then receives `Err(Cancelled)` unless it already ran.
    pub fn cancel(&self) {
        if let Some(tx) = lock(&self.cancel).take() {
            let _ = tx.send(());
        }
    }
}

impl NetService {
    pub fn new(config: NetConfig) -> NetService {
        NetService::build(config, tls_config(), tls_config_h2())
    }

    /// A service whose TLS trusts only the test CA (`src/testdata`).
    #[cfg(test)]
    pub(crate) fn with_test_root(config: NetConfig) -> NetService {
        let (tls, tls_h2) = crate::connect::test_tls_configs();
        NetService::build(config, tls, tls_h2)
    }

    /// The ALPN lists the service's TLS configurations offer: (WebSocket and DoH, fetches
    /// with HTTP/2 on), and whether `dialer` (used by WebSocket) has a fetch configuration.
    #[cfg(test)]
    pub(crate) fn alpn_offers(&self) -> (Vec<Vec<u8>>, Vec<Vec<u8>>, bool) {
        let cfg = self.inner.config();
        let d = self.inner.dialer(&cfg, "", 0, false, "x.test");
        (self.inner.tls.alpn_protocols.clone(), self.inner.tls_h2.alpn_protocols.clone(), d.tls_fetch.is_some())
    }

    fn build(config: NetConfig, tls: Arc<rustls::ClientConfig>, tls_h2: Arc<rustls::ClientConfig>) -> NetService {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("invisium-net")
            .enable_all()
            .build()
            .expect("failed to start the network runtime");
        if netdebug::on() {
            rt.spawn(netdebug::watchdog());
        }
        NetService {
            inner: Arc::new(Inner {
                config: RwLock::new(config),
                jar: Mutex::new(CookieJar::default()),
                cache: Mutex::new(Cache::default()),
                pool: Pool::default(),
                resolver: Resolver::default(),
                tor: Tor::default(),
                tls,
                tls_h2,
                requests: AtomicU64::new(0),
                blocked: AtomicU64::new(0),
                bytes: Arc::new(AtomicU64::new(0)),
                open: Arc::new(AtomicUsize::new(0)),
                epoch: AtomicU64::new(0),
                ws_close: tokio::sync::watch::channel(0).0,
                #[cfg(test)]
                host_map: Mutex::new(std::collections::HashMap::new()),
                #[cfg(test)]
                prior_knowledge: std::sync::atomic::AtomicU8::new(0),
            }),
            handle: rt.handle().clone(),
            rt: Some(rt),
        }
    }

    pub fn config(&self) -> NetConfig {
        self.inner.config()
    }

    /// Takes effect for new requests; drops pooled connections when proxy, DNS or HTTP/2 settings change,
    /// and connections in flight at that moment are closed when their exchange completes.
    pub fn set_config(&self, config: NetConfig) {
        let mut cur = self.inner.config.write().unwrap_or_else(|e| e.into_inner());
        if cur.proxy != config.proxy || cur.dns != config.dns || cur.http2 != config.http2 {
            self.inner.pool.reset();
        }
        if cur.http2 != config.http2 {
            self.inner.resolver.wire.close();
        }
        // A DoH connection or cached answers kept across a proxy change would link lookups
        // made before and after it (e.g. around a Tor period).
        if cur.dns != config.dns || cur.proxy != config.proxy {
            self.inner.resolver.clear();
        }
        lock(&self.inner.cache).trim(config.cache_bytes);
        // Cookies or cache kept across a route change (e.g. direct, then Tor) would link the
        // sessions on either side of it. Cleared here so no caller can forget it.
        let route_changed = cur.proxy != config.proxy;
        *cur = config;
        drop(cur);
        if route_changed {
            self.clear_site_data();
        }
    }

    pub fn fetch(
        &self,
        req: Request,
        done: impl FnOnce(Result<Response, NetError>) + Send + 'static,
    ) -> RequestHandle {
        self.start(req, None, done)
    }

    /// `fetch`, with the choice of where the body goes made once the head is known (see the
    /// NET contract). With `BodyTarget::File`, `done` gets an empty `Response.body`.
    pub fn fetch_with(
        &self,
        req: Request,
        on_head: impl FnOnce(&ResponseHead) -> BodyTarget + Send + 'static,
        done: impl FnOnce(Result<Response, NetError>) + Send + 'static,
    ) -> RequestHandle {
        self.start(req, Some(Box::new(on_head)), done)
    }

    fn start(
        &self,
        req: Request,
        on_head: Option<OnHead>,
        done: impl FnOnce(Result<Response, NetError>) + Send + 'static,
    ) -> RequestHandle {
        let (tx, rx) = oneshot::channel::<()>();
        let inner = self.inner.clone();
        inner.requests.fetch_add(1, Ordering::Relaxed);
        let dbg = netdebug::on();
        if dbg {
            netdebug::IN_FLIGHT.fetch_add(1, Ordering::Relaxed);
        }
        let host = if dbg { req.url.host().to_string() } else { String::new() };
        self.handle.spawn(async move {
            let cancelled = async move {
                if rx.await.is_err() {
                    // Handle dropped without cancelling: keep running.
                    std::future::pending::<()>().await;
                }
            };
            // Cancelling drops `run`, and with it any partial download file (see `download`).
            let res = tokio::select! {
                r = run(&inner, req, on_head) => r,
                _ = cancelled => Err(NetError::Cancelled),
            };
            if matches!(res, Err(NetError::Blocked(_))) {
                inner.blocked.fetch_add(1, Ordering::Relaxed);
            }
            if dbg {
                netdebug::IN_FLIGHT.fetch_sub(1, Ordering::Relaxed);
                if let Err(e) = &res {
                    netlog!("request to {host} failed: {e:?}");
                }
            }
            // The embedder's callback runs on the blocking pool, never on a network worker
            // thread: a callback that blocks (e.g. waiting for the engine's main thread) must
            // not freeze every connection task, timer and timeout of the runtime.
            tokio::task::spawn_blocking(move || {
                let t = Instant::now();
                done(res);
                if dbg {
                    netdebug::slow_callback("done", &host, t.elapsed());
                }
            });
        });
        RequestHandle { cancel: Mutex::new(Some(tx)) }
    }

    /// Opens a WebSocket (RFC 6455) for a page script; see `ws`.
    pub fn websocket(&self, req: WsRequest, on_event: impl FnMut(WsEvent) + Send + 'static) -> WsHandle {
        self.inner.requests.fetch_add(1, Ordering::Relaxed);
        crate::ws::open(&self.handle, self.inner.clone(), req, Box::new(on_event))
    }

    pub fn clear_site_data(&self) {
        // The epoch moves first, so a response in flight cannot store into the cleared state.
        self.inner.epoch.fetch_add(1, Ordering::SeqCst);
        lock(&self.inner.jar).clear();
        lock(&self.inner.cache).clear();
        self.inner.pool.reset();
        // A kept DoH connection would link lookups from before and after the clearing.
        self.inner.resolver.wire.close();
        self.inner.ws_close.send_modify(|n| *n += 1);
    }

    pub fn new_identity(&self) {
        // Rotate the Tor circuits before the pool starts its new generation: a connection
        // stamped with the new generation must never have been dialled on an old circuit.
        self.inner.tor.new_identity();
        self.inner.resolver.clear();
        self.clear_site_data();
    }

    pub fn tor_status(&self) -> TorStatus {
        self.inner.tor.status()
    }

    pub fn stats(&self) -> NetStats {
        let i = &self.inner;
        NetStats {
            requests: i.requests.load(Ordering::Relaxed),
            blocked: i.blocked.load(Ordering::Relaxed),
            bytes_received: i.bytes.load(Ordering::Relaxed),
            cache_bytes: lock(&i.cache).bytes(),
            cookies: lock(&i.jar).count(),
            open_connections: i.open.load(Ordering::Relaxed),
        }
    }

    /// What `document.cookie` returns for a document at `url` whose tab shows `top_level`.
    /// Never includes `HttpOnly` cookies; obeys the cookie policy and partitioning.
    pub fn script_cookies(&self, url: &Url, top_level: &Url) -> String {
        self.script_cookies_in(url, top_level, &[])
    }

    /// `script_cookies` for a framed document: `above` are the documents above it (`None`: one
    /// of no web origin). Third party if the tab's document or ANY of them is of another site.
    pub fn script_cookies_in(&self, url: &Url, top_level: &Url, above: &[Option<Url>]) -> String {
        let cfg = self.inner.config();
        let Some(access) = ScriptCookieAccess::new(&cfg, url, top_level, foreign_above(url, above)) else { return String::new() };
        lock(&self.inner.jar).script_string(&access.ctx(url))
    }

    /// `document.cookie = "..."`: stored like a `Set-Cookie` header from `url`, except that
    /// `HttpOnly` cookies cannot be created or overwritten from script.
    pub fn set_script_cookie(&self, url: &Url, top_level: &Url, cookie: &str) {
        self.set_script_cookie_in(url, top_level, &[], cookie)
    }

    /// `set_script_cookie` for a framed document (`above` as for `script_cookies_in`).
    pub fn set_script_cookie_in(&self, url: &Url, top_level: &Url, above: &[Option<Url>], cookie: &str) {
        let cfg = self.inner.config();
        let Some(access) = ScriptCookieAccess::new(&cfg, url, top_level, foreign_above(url, above)) else { return };
        lock(&self.inner.jar).store_from_script(&access.ctx(url), cookie);
    }

    /// Test seam: plain-text connections made from now on are offered HTTP/2 and the server
    /// picks it (`true`) or picks HTTP/1.1 (`false`).
    #[cfg(test)]
    pub(crate) fn h2_prior_knowledge(&self, server_picks_h2: bool) {
        self.inner.prior_knowledge.store(if server_picks_h2 { 1 } else { 2 }, Ordering::SeqCst);
    }

    /// Test seam: the DoH provider is at `addr` with TLS name `sni`.
    #[cfg(test)]
    pub(crate) fn set_doh_endpoint(&self, addr: std::net::SocketAddr, sni: &'static str) {
        *self.inner.resolver.wire.endpoint.lock().unwrap() = Some((addr, sni));
    }

    /// The resolver's shared DoH connection (tests).
    #[cfg(test)]
    pub(crate) fn doh_conn(&self) -> Option<Arc<crate::h2client::H2Conn>> {
        self.inner.resolver.wire.shared_conn()
    }

    /// Shared HTTP/2 connections that are open (tests).
    #[cfg(test)]
    pub(crate) fn h2_connections(&self) -> usize {
        self.inner.pool.h2_count()
    }

    /// Test resolver seam: `host` resolves to `ip`, and that is where the socket goes.
    #[cfg(test)]
    pub(crate) fn map_host(&self, host: &str, ip: std::net::IpAddr) {
        let route = crate::connect::TestRoute { addrs: vec![(ip, Some(ip))] };
        lock(&self.inner.host_map).insert(host.to_string(), route);
    }

    /// Test resolver seam: `host` resolves to a public address (TEST-NET-3), whose stand-in is
    /// `listener`, and then to 127.0.0.1, which is never dialled (the socket lands on the first).
    #[cfg(test)]
    pub(crate) fn map_public_and_local_host(&self, host: &str, listener: std::net::IpAddr) {
        let public = std::net::IpAddr::from([203, 0, 113, 10]);
        let local = std::net::IpAddr::from([127, 0, 0, 1]);
        let route = crate::connect::TestRoute { addrs: vec![(public, Some(listener)), (local, None)] };
        lock(&self.inner.host_map).insert(host.to_string(), route);
    }

    /// Test resolver seam: `host` resolves to a public address (TEST-NET-3), so every
    /// private-network check sees a public server, while the socket goes to `listener`.
    #[cfg(test)]
    pub(crate) fn map_public_host(&self, host: &str, listener: std::net::IpAddr) {
        let resolved = std::net::IpAddr::from([203, 0, 113, 10]);
        let route = crate::connect::TestRoute { addrs: vec![(resolved, Some(listener))] };
        lock(&self.inner.host_map).insert(host.to_string(), route);
    }
}

/// Whether, and in which partition, a document's script may touch cookies.
/// A document above `url` is of another site (or of none).
fn foreign_above(url: &Url, above: &[Option<Url>]) -> bool {
    above.iter().any(|a| a.as_ref().map_or(true, |a| !a.is_http() || !same_site(a, url)))
}

struct ScriptCookieAccess {
    partition: String,
    cross_site: bool,
}

impl ScriptCookieAccess {
    fn new(cfg: &NetConfig, url: &Url, top_level: &Url, foreign_above: bool) -> Option<ScriptCookieAccess> {
        let cross_site = policy::is_third_party(Some(top_level), url) || foreign_above;
        (url.is_http() && policy::cookies_allowed(cfg, cross_site)).then(|| ScriptCookieAccess {
            partition: registrable_domain(top_level.host()).to_string(),
            cross_site,
        })
    }

    fn ctx<'a>(&'a self, url: &'a Url) -> Ctx<'a> {
        Ctx {
            partition: &self.partition,
            url,
            cross_site: self.cross_site,
            top_level_get: false,
            now: unix_now(),
        }
    }
}

impl Drop for NetService {
    fn drop(&mut self) {
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
    }
}

fn data_response(url: Url, redirects: u8, max: usize) -> Result<Response, NetError> {
    let (mime_full, body) = parse_data_url(url.without_fragment())
        .ok_or_else(|| NetError::InvalidUrl("malformed data: URL".into()))?;
    if body.len() > max {
        return Err(NetError::TooLarge);
    }
    let (mime, charset) = parse_content_type(&mime_full);
    let mut headers = Headers::new();
    headers.push("Content-Type", mime_full);
    let via = Route::Local;
    Ok(Response { url, status: 200, headers, body, mime, charset, from_cache: false, redirects, via, served_local: false })
}

fn response(url: Url, status: u16, headers: Headers, body: Vec<u8>, redirects: u8, via: Route, served_local: bool) -> Response {
    let (mime, charset) = headers.get("content-type").map(parse_content_type).unwrap_or_default();
    let from_cache = via == Route::Cache;
    Response { url, status, headers, body, mime, charset, from_cache, redirects, via, served_local }
}

/// Everything needed to put one hop's requests (preflight and actual) on the wire.
struct Wire<'a> {
    inner: &'a Inner,
    cfg: &'a NetConfig,
    generation: u64,
    url: &'a Url,
    isolation: &'a str,
    /// Private-network protection applies to this request (public page, not a navigation).
    guard_local: bool,
    /// The scheme was upgraded by HTTPS-only: a failed connection is never downgraded.
    upgraded: bool,
}

pub(crate) type OnHead = Box<dyn FnOnce(&ResponseHead) -> BodyTarget + Send>;

/// A response body still on its connection (`fetch_with`). Always handed around boxed.
#[allow(clippy::large_enum_variant)]
pub(crate) enum OpenBody {
    H1 {
        conn: Conn,
        key: PoolKey,
        stream: BodyStream,
        keep_alive: bool,
        /// `conn.reader.received` already added to the statistics.
        counted: u64,
    },
    /// On an HTTP/2 stream; its bytes are counted by the connection task.
    H2(H2Body),
}

impl OpenBody {
    /// The next piece of the body, `None` at its end.
    pub(crate) async fn next(&mut self) -> Result<Option<&[u8]>, NetError> {
        match self {
            OpenBody::H1 { conn, stream, .. } => stream.next(&mut conn.reader).await,
            OpenBody::H2(b) => b.next().await,
        }
    }

    /// Accounts the bytes read and, if the body was read to its end, returns the connection
    /// to the pool (which refuses it if a route or identity change happened meanwhile). An
    /// HTTP/2 body not read to its end resets its stream (dropping it does).
    pub(crate) fn finish(self, inner: &Inner, complete: bool) {
        if let OpenBody::H1 { conn, key, keep_alive, counted, .. } = self {
            inner.add_bytes(conn.reader.received - counted);
            if complete && keep_alive && conn.reader.drained() {
                inner.pool.put(key, conn);
            }
        }
    }

    /// Reads the whole body into memory under the in-memory cap.
    async fn collect(mut self, inner: &Inner, max: usize) -> Result<Vec<u8>, NetError> {
        let mut out = Vec::new();
        let res = async {
            while let Some(piece) = self.next().await? {
                if out.len() + piece.len() > max {
                    return Err(NetError::TooLarge);
                }
                out.extend_from_slice(piece);
            }
            Ok(())
        }
        .await;
        self.finish(inner, res.is_ok());
        res.map(|_| out)
    }
}

/// A response whose head was read; its body is either read already or still on the wire.
enum Got {
    Full(RawResponse),
    Open(Head, Box<OpenBody>),
}

impl Got {
    fn status(&self) -> u16 {
        match self {
            Got::Full(r) => r.status,
            Got::Open(h, _) => h.status,
        }
    }
    fn headers(&self) -> &Headers {
        match self {
            Got::Full(r) => &r.headers,
            Got::Open(h, _) => &h.headers,
        }
    }
}

/// One answered request.
struct Answer {
    got: Got,
    route: Route,
    /// The answer came straight from a local address (see `Conn::local_peer`).
    local_peer: bool,
}

impl Wire<'_> {
    /// Sends one request. With `open`, only the head is read and the body stays on the wire.
    async fn send(&self, head: &[u8], head_req: bool, open: bool) -> Result<Answer, NetError> {
        match exchange(self, head, head_req, open).await {
            Err(NetError::Tls(_) | NetError::Connect(_)) if self.upgraded => {
                Err(NetError::Blocked(BlockReason::HttpsOnly))
            }
            other => other,
        }
    }
}

/// A tab's document kept from a local address says which address, and whether the user's own
/// navigation was redirected there (else page content started it).
fn tab_refusal(e: NetError, tab_doc: bool, req: &Request, url: &Url) -> NetError {
    match e {
        NetError::Blocked(BlockReason::PrivateNetwork) if tab_doc => NetError::LocalNetwork { to: url.to_string(), by_user: req.navigated_by.is_none() },
        e => e,
    }
}

async fn run(inner: &Inner, req: Request, mut on_head: Option<OnHead>) -> Result<Response, NetError> {
    let (cfg, generation) = inner.snapshot();
    let epoch = inner.epoch();
    let top = req.top_level.as_ref();
    // The document that asks: a frame's own URL when set, else the tab's document. Third-party
    // decisions, partitioning and the referrer policy stay with `top`.
    let page = req.initiator.as_ref().or(top);
    let script = req.mode != FetchMode::Subresource;
    if script && top.is_none() {
        return Err(NetError::Blocked(BlockReason::Cors));
    }
    // A top-level navigation that page content started (a link, a form, a script): the
    // document that started it decides its SameSite cookies, its `Sec-Fetch-*` and whether it
    // may reach the local network. One the user made has no `navigated_by` and none of this.
    let page_nav = top.is_none() && req.kind == ResourceKind::Document && req.navigated_by.is_some();
    // (behind a proxy, names the proxy may resolve on the user's network count as local too:
    // a page on one is a local page, and a public page may not reach one)
    let proxied = cfg.proxy != crate::ProxyConfig::Direct;
    let mut guard_local = privnet::guards_for(top, req.top_local, req.initiator.as_ref(), req.initiator_local, proxied)
        || (page_nav && privnet::guards_navigation(req.navigated_by.as_ref(), req.initiator_local, proxied));
    // A tab's document, the user's own navigation included: the address asked for may be
    // local, and so may the next hop that a local server redirects to; once a public server
    // has redirected, no hop may be local (it must not send the browser into the user's router).
    let tab_doc = top.is_none() && req.kind == ResourceKind::Document;
    let mut url = req.url.clone();
    let mut method = req.method;
    let mut body = req.body.clone();
    let mut extra = if script { cors::script_headers(&req.headers) } else { req.headers.clone() };
    let mut chain = cors::Chain::default();
    let mut redirects: u8 = 0;
    // `Sec-Fetch-Site` of a frame's document: the farthest relation of any hop so far
    let mut site = 0usize;
    loop {
        // Private-network protection comes first on every hop, in every mode.
        privnet::check_host_via(guard_local, url.host(), proxied).map_err(|e| tab_refusal(e, tab_doc, &req, &url))?;
        let upgraded = policy::check(&cfg, &mut url, top, req.kind)?;
        if let Some(by) = &req.navigated_by {
            site = site.max(policy::site_of(by, &url));
        }
        if url.scheme() == "data" {
            if script && redirects > 0 {
                return Err(NetError::Blocked(BlockReason::Cors));
            }
            // a redirect never leads to a `data:` document (it would be served as if it came
            // from the address that redirected)
            if redirects > 0 {
                return Err(NetError::Blocked(BlockReason::Scheme));
            }
            let resp = data_response(url, redirects, cfg.max_body_bytes)?;
            return deliver_whole(resp, on_head);
        }
        // Rules 1-3: refuses a hop the script may not make before anything is sent.
        let hop = cors::plan_hop(page, &url, req.mode, req.credentials, chain)?;
        let opaque_asker = policy::of_no_origin(req.initiator.as_ref());
        // The asking document is of another site than the address, or one above it is of
        // another site (or of none): cross-site, as a request to another site than the tab's is.
        let foreign = req.foreign_ancestor || req.initiator.as_ref().is_some_and(|i| i.is_http() && !same_site(i, &url));
        let third = policy::is_third_party(top, &url) || (top.is_some() && foreign);
        let partition = registrable_domain(top.unwrap_or(&url).host()).to_string();
        let cache_key = url.without_fragment().to_string();
        // Script requests are never cached: no response crosses (origin, mode, credentials);
        // nor are those of a document of no origin (it shares no cache with the tab's site).
        let cacheable = !script && !opaque_asker && method == Method::Get && cfg.cache_bytes > 0
            // (a range request neither takes the whole resource from the cache nor stores a part)
            && !range::asks(&req.headers);
        if cacheable {
            let hit = lock(&inner.cache).get(&partition, &cache_key, Instant::now());
            if let Some(hit) = hit {
                if req.kind == ResourceKind::Frame && !framing::allowed(&hit.headers, &url, top) {
                    return Err(NetError::Blocked(BlockReason::Framing));
                }
                let resp = response(url, hit.status, hit.headers, hit.body, redirects, Route::Cache, hit.served_local);
                return deliver_whole(resp, on_head);
            }
        }
        // a document of an opaque origin (named by an address without one: `data:`) is of no
        // site: what it asks for is third party, whatever the address
        let cookies_ok = hop.cookies && policy::cookies_allowed(&cfg, third || opaque_asker);
        let cross_site = third
            || opaque_asker
            || (top.is_none() && req.referrer.as_ref().is_some_and(|r| !same_site(r, &url)))
            // (`site`: the farthest of every hop so far, 2 = cross-site; a chain with one such hop is)
            || (page_nav && site == 2)
            || foreign;
        let ctx = Ctx {
            partition: &partition,
            url: &url,
            cross_site,
            top_level_get: top.is_none() && method == Method::Get,
            now: unix_now(),
        };
        // Also the pool partition: off Tor, idle connections are never shared between top-level
        // sites either (a third party embedded on two sites would see both on one connection).
        let isolation = if cfg.tor_isolate_by_site || cfg.proxy != ProxyConfig::Tor { partition.as_str() } else { "*" };
        let wire = Wire { inner, cfg: &cfg, generation, url: &url, isolation, guard_local, upgraded };
        let referer = crate::referrer::referer(cfg.referrer, req.referrer.as_ref(), req.referrer_policy, &url);
        if let Some(origin) = hop.origin.as_deref() {
            let unsafe_names = cors::unsafe_header_names(&extra);
            if cors::needs_preflight(method, &unsafe_names) {
                let asks = cors::preflight_headers(method, &unsafe_names);
                let head = policy::build_request(
                    &cfg,
                    &Outgoing {
                        url: &url,
                        method: Method::Options,
                        kind: ResourceKind::Other,
                        extra: &asks,
                        referer: referer.clone(),
                        origin: Some(origin),
                        cookie: None,
                        body: None,
                        fetch_site: None,
                    },
                );
                let pre = wire.send(&head, false, false).await?.got;
                if !cors::preflight_passes(pre.status(), pre.headers(), origin, hop.include, method, &unsafe_names) {
                    return Err(NetError::Blocked(BlockReason::Cors));
                }
            }
        }
        let cookie = if cookies_ok { inner.cookie_header(&ctx) } else { None };
        let head = policy::build_request(
            &cfg,
            &Outgoing {
                url: &url,
                method,
                kind: req.kind,
                extra: &extra,
                referer,
                origin: hop.origin.as_deref(),
                cookie,
                body: body.as_deref(),
                fetch_site: req
                    .navigated_by
                    .as_ref()
                    .filter(|_| (req.kind == ResourceKind::Frame || page_nav) && policy::trustworthy(&url))
                    .map(|_| policy::SITES[site]),
            },
        );
        let Answer { got, route, local_peer } = wire.send(&head, method == Method::Head, on_head.is_some()).await.map_err(|e| tab_refusal(e, tab_doc, &req, &url))?;
        // The CORS check covers every cross-origin response, redirects included, and runs
        // before anything from the response is used or stored.
        if let Some(origin) = hop.origin.as_deref() {
            if !cors::cors_check(got.headers(), origin, hop.include) {
                return Err(NetError::Blocked(BlockReason::Cors));
            }
        }
        if cookies_ok {
            // (a top-level navigation's response sets its SameSite cookies, whoever started it)
            let store = Ctx { cross_site: cross_site && top.is_some(), ..ctx };
            inner.store_cookies(&store, got.headers().get_all("set-cookie"), epoch);
        }
        let status = got.status();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if let Some(loc) = got.headers().get("location").map(str::to_string) {
                // A redirect's body is never used: an open one is dropped with its connection.
                drop(got);
                if redirects >= MAX_REDIRECTS {
                    return Err(NetError::TooManyRedirects);
                }
                let next = url.join(&loc).map_err(|e| NetError::InvalidUrl(e.to_string()))?;
                redirects += 1;
                let to_get = (status == 303 && method != Method::Head)
                    || (matches!(status, 301 | 302) && method == Method::Post);
                if to_get {
                    method = Method::Get;
                    body = None;
                    extra.retain(|(n, _)| !n.eq_ignore_ascii_case("content-type"));
                }
                if let Some(page) = page.filter(|_| script) {
                    chain.redirect(page, &url, &next);
                    if !cors::same_origin(&url, &next) {
                        extra.retain(|(n, _)| !n.eq_ignore_ascii_case("authorization"));
                    }
                }
                // (a hop is local by its address, or by the address actually connected to,
                // whatever the route: a proxy between two local servers changes nothing; behind
                // a proxy, also by a local kind of name)
                if tab_doc && !(privnet::classify_via(url.host(), proxied) == Some(true) || local_peer) {
                    guard_local = true;
                }
                url = next;
                continue;
            }
        }
        // Framing rules: checked on the final response before any of it reaches the caller.
        if req.kind == ResourceKind::Frame && !framing::allowed(got.headers(), &url, top) {
            return Err(NetError::Blocked(BlockReason::Framing));
        }
        // A `206` is a part: accepted only when it matches the range asked for (`range.rs`).
        range::check_response(&req.headers, status, got.headers())?;
        // `local_peer` is the address actually connected to, never one the name merely
        // resolves to; proxy and Tor connections are never local.
        let served_local = route == Route::Direct && local_peer;
        let (headers, raw_body, open) = match got {
            Got::Full(raw) => (raw.headers, raw.body, None),
            Got::Open(head, open) => (head.headers, Vec::new(), Some(*open)),
        };
        let mut visible = headers.clone();
        if script {
            cors::filter_response_headers(&mut visible, hop.cross(), hop.include);
        }
        let raw_body = match (open, on_head.take()) {
            (Some(open), Some(on_head)) => match timed_on_head(on_head, &response_head(&url, status, &visible)) {
                BodyTarget::Memory => open.collect(inner, cfg.max_body_bytes).await?,
                BodyTarget::Discard => return Err(NetError::Cancelled),
                BodyTarget::File { path, progress } => {
                    // Written as it arrives, never cached, never held whole in memory.
                    download::to_file(inner, open, &headers, &path, progress, cfg.max_body_bytes).await?;
                    return Ok(response(url, status, visible, Vec::new(), redirects, route, served_local));
                }
                BodyTarget::Stream(sink) => {
                    // Delivered as the reader's credit allows, never cached, never held whole.
                    stream::to_stream(inner, open, &headers, sink).await?;
                    return Ok(response(url, status, visible, Vec::new(), redirects, route, served_local));
                }
            },
            _ => raw_body,
        };
        let body = decode_body(raw_body, &headers, cfg.max_body_bytes)?;
        // Nothing that came from a local address is cached, so the cache can never hand local
        // content to a request that private-network protection would have refused.
        if cacheable && !local_peer {
            if let Some(ttl) = freshness(status, &headers) {
                let entry = Cached { status, headers, body: body.clone(), served_local };
                let mut cache = lock(&inner.cache);
                if inner.epoch() == epoch {
                    cache.put(&partition, &cache_key, entry, ttl, cfg.cache_bytes, Instant::now());
                }
            }
        }
        return Ok(response(url, status, visible, body, redirects, route, served_local));
    }
}

/// Calls the embedder's `on_head` (logs it when it took long).
fn timed_on_head(on_head: OnHead, head: &ResponseHead) -> BodyTarget {
    let t = Instant::now();
    // Like `done`: the worker hands its other tasks to another thread while the embedder's
    // code runs, so a blocking `on_head` cannot stall the connections (multi-thread runtime).
    let target = tokio::task::block_in_place(|| on_head(head));
    netdebug::slow_callback("on_head", head.url.host(), t.elapsed());
    match target {
        BodyTarget::File { path, mut progress } => {
            // Download progress is the embedder's code too.
            let progress: Box<dyn FnMut(u64) + Send> = Box::new(move |n| tokio::task::block_in_place(|| progress(n)));
            BodyTarget::File { path, progress }
        }
        other => other,
    }
}

/// The head handed to `on_head`, built from the headers the caller may see.
fn response_head(url: &Url, status: u16, visible: &Headers) -> ResponseHead {
    let (mime, charset) = visible.get("content-type").map(parse_content_type).unwrap_or_default();
    ResponseHead {
        url: url.clone(),
        status,
        headers: visible.clone(),
        mime,
        charset,
        length: visible.get("content-length").and_then(|v| v.trim().parse().ok()),
        attachment: filename::is_attachment(visible),
        filename: filename::suggested(visible, url),
    }
}

/// `fetch_with` for a response that is already in memory (data: URL or cache hit).
fn deliver_whole(resp: Response, on_head: Option<OnHead>) -> Result<Response, NetError> {
    let Some(on_head) = on_head else { return Ok(resp) };
    match timed_on_head(on_head, &response_head(&resp.url, resp.status, &resp.headers)) {
        BodyTarget::Memory => Ok(resp),
        BodyTarget::Discard => Err(NetError::Cancelled),
        BodyTarget::File { path, progress } => {
            download::write_whole(&path, &resp.body, progress)?;
            Ok(Response { body: Vec::new(), ..resp })
        }
        BodyTarget::Stream(sink) => {
            stream::write_whole(&resp.body, sink);
            Ok(Response { body: Vec::new(), ..resp })
        }
    }
}

enum Transacted {
    Full(RawResponse),
    Open(Head, Framing),
}

/// Prefix of the error `transact` gives when sending the request failed (see `h1_write_failed`).
const H1_WRITE_FAILED: &str = "write failed: ";

/// The request could not be sent on its connection, so the server cannot have acted on it.
fn h1_write_failed(e: &NetError) -> bool {
    matches!(e, NetError::Connect(m) if m.starts_with(H1_WRITE_FAILED))
}

/// The connection was found closed before any response byte: a failed write, EOF before the
/// status line, or a failed read (reset). Not a timeout.
fn h1_closed(e: &NetError) -> bool {
    h1_write_failed(e)
        || matches!(e, NetError::Protocol(m) if m == "connection closed before response" || m.starts_with("read failed: "))
}

async fn transact(c: &mut Conn, head: &[u8], head_req: bool, max: usize, open: bool) -> Result<Transacted, NetError> {
    let io = &mut c.reader.io;
    io.write_all(head).await.map_err(|e| NetError::Connect(format!("{H1_WRITE_FAILED}{e}")))?;
    io.flush().await.map_err(|e| NetError::Connect(format!("{H1_WRITE_FAILED}{e}")))?;
    if open {
        let h = read_final_head(&mut c.reader, false).await?;
        let f = body_framing(&h, head_req)?;
        return Ok(Transacted::Open(h, f));
    }
    Ok(Transacted::Full(read_response(&mut c.reader, head_req, max).await?))
}

/// Times one request is sent again on HTTP/2 after a GOAWAY that did not process it or a
/// shared connection that died before answering (REFUSED_STREAM has its own single retry).
const H2_RETRIES: u8 = 2;

/// What to do after an HTTP/2 stream failed before its response head.
enum Next {
    Again,
    Http11,
    Fail(NetError),
}

/// How often one request may be sent again on HTTP/2.
struct Replays {
    /// GET, HEAD or OPTIONS without a body: may be replayed whenever the server cannot have
    /// acted on it, including a connection lost without a word.
    safe: bool,
    retries: u8,
    refused: bool,
    total: u8,
}

/// Where the body starts in request bytes (after the blank line ending the head).
fn head_end(head: &[u8]) -> Option<usize> {
    const BLANK: [u8; 4] = [13, 10, 13, 10];
    head.windows(4).position(|w| w == BLANK).map(|i| i + 4)
}

impl Replays {
    fn new(head: &[u8]) -> Replays {
        let method = head.split(|&b| b == b' ').next().unwrap_or(b"");
        let body = head_end(head).is_some_and(|i| head.len() > i);
        let safe = matches!(method, b"GET" | b"HEAD" | b"OPTIONS") && !body;
        Replays { safe, retries: 0, refused: false, total: 0 }
    }

    /// What to do after a stream failed before its response head. Only failures the server
    /// declared unprocessed (GOAWAY above its last stream id, REFUSED_STREAM,
    /// HTTP_1_1_REQUIRED) are replayed for every request, and a request that is not safe at
    /// most once in total. A connection that died without saying so (`Lost`) replays only
    /// safe requests, and never one whose connection was dialled for it.
    fn after(&mut self, f: Fail, fresh: bool) -> Next {
        let budget = self.safe || self.total == 0;
        let next = match f {
            Fail::Unprocessed if budget && self.retries < H2_RETRIES => {
                self.retries += 1;
                Next::Again
            }
            Fail::Refused if budget && !self.refused => {
                self.refused = true;
                Next::Again
            }
            Fail::Lost if self.safe && !fresh && self.retries < H2_RETRIES => {
                self.retries += 1;
                Next::Again
            }
            Fail::Http11Required if budget => Next::Http11,
            f => Next::Fail(h2client::fail_error(f)),
        };
        if !matches!(next, Next::Fail(_)) {
            self.total += 1;
        }
        next
    }
}

/// A connection whose server picked `h2`, with its task not started yet (see `Launch`).
fn new_h2(inner: &Inner, c: Conn, host: &str) -> (Arc<H2Conn>, crate::h2client::Launch) {
    let (route, local_peer, generation) = (c.route, c.local_peer, c.generation);
    let (io, _nothing_read_yet, guard) = c.into_stream();
    let made = H2Conn::new(io, Limits::standard(), inner.bytes.clone(), Some(guard), route, local_peer, generation);
    netlog!("h2 #{} connected to {host}", made.0.debug_id());
    made
}

/// Hands one request to a stream of an HTTP/2 connection (nothing awaited).
fn h2_send(w: &Wire<'_>, slot: crate::h2client::Slot, head: &[u8], head_req: bool) -> Result<crate::h2client::Pending, Fail> {
    let req = h2client::from_h1(head, w.url, head_req).map_err(Fail::Error)?;
    let idle = std::time::Duration::from_millis(w.cfg.connect_timeout_ms.max(1));
    h2client::open(slot, req, idle)
}

/// Waits for the response of a request handed over by `h2_send`.
async fn h2_answer(w: &Wire<'_>, conn: &H2Conn, pending: crate::h2client::Pending, open: bool) -> Result<Answer, Fail> {
    let (status, headers, body) = pending.head().await?;
    let got = if open {
        Got::Open(Head { status, http11: true, headers }, Box::new(OpenBody::H2(body)))
    } else {
        let body = body.collect(w.cfg.max_body_bytes).await.map_err(Fail::Error)?;
        Got::Full(RawResponse { status, headers, body, reusable: false })
    };
    Ok(Answer { got, route: conn.route, local_peer: conn.local_peer })
}

/// Sends one request: on a shared HTTP/2 connection for its pool key if there is one with
/// room, else on a pooled keep-alive HTTP/1.1 connection if one is idle (retrying once on a
/// fresh connection if the pooled one turns out to be stale), else on a new connection,
/// which speaks HTTP/2 when the server picks it. Requests that find another request of the
/// same key dialling a connection that may become HTTP/2 wait for that dial.
/// `generation` is the pool generation the request started under.
async fn exchange(w: &Wire<'_>, head: &[u8], head_req: bool, open: bool) -> Result<Answer, NetError> {
    let Wire { inner, cfg, generation, url, isolation, guard_local, .. } = *w;
    let key: PoolKey = pool_key(url, cfg, isolation);
    #[cfg(test)]
    let prior = inner.prior_knowledge.load(Ordering::SeqCst) != 0;
    #[cfg(not(test))]
    let prior = false;
    let mut h2_ok = cfg.http2 && (url.is_secure() || prior);
    let mut replays = Replays::new(head);
    // Waits for another request's dial at most once: if that dial failed, requests dial on
    // their own instead of one after the other.
    let mut waited = false;
    let mut stale_replayed = false;
    let mut full_since: Option<std::time::Instant> = None;
    loop {
        if h2_ok {
            if let Some((conn, slot)) = inner.pool.h2_slot(&key, generation) {
                if let Some(since) = full_since.take() {
                    netlog!("request to {} got a stream after waiting {} ms at the connection cap", key.host, since.elapsed().as_millis());
                }
                if guard_local && conn.local_peer {
                    // Dialled for a navigation or a local page: a public page must not ride on it.
                    return Err(NetError::Blocked(BlockReason::PrivateNetwork));
                }
                let res = match h2_send(w, slot, head, head_req) {
                    Ok(pending) => h2_answer(w, &conn, pending, open).await,
                    Err(f) => Err(f),
                };
                match res {
                    Ok(a) => return Ok(a),
                    Err(f) => match replays.after(f, false) {
                        Next::Again => continue,
                        Next::Http11 => {
                            inner.pool.mark_h1_only(&key);
                            h2_ok = false;
                            continue;
                        }
                        Next::Fail(e) => return Err(e),
                    },
                }
            }
        }
        if let Some(mut c) = inner.pool.take(&key, generation) {
            if guard_local && c.local_peer {
                inner.pool.put(key, c);
                return Err(NetError::Blocked(BlockReason::PrivateNetwork));
            }
            let before = c.reader.received;
            match transact(&mut c, head, head_req, cfg.max_body_bytes, open).await {
                Ok(t) => return Ok(settle(inner, key, c, t, before)),
                Err(e) if c.reader.received > before => {
                    inner.add_bytes(c.reader.received - before);
                    return Err(e);
                }
                // A stale keep-alive connection (the server closed it while idle: EOF, reset or
                // a failed write, no response byte) is the ordinary case: the request goes again
                // on another connection, once for an unsafe method. Never after a timeout or any
                // other error: the server may have the request and be acting on it.
                Err(e) if !h1_closed(&e) || !(replays.safe || !stale_replayed) => return Err(e),
                Err(_) => stale_replayed = true,
            }
        }
        let mut turn = None;
        if h2_ok {
            let limit = std::time::Duration::from_millis(cfg.connect_timeout_ms.max(1));
            let full = match inner.pool.h2_turn(&key) {
                Turn::Wait(mut rx) if !waited => {
                    waited = true;
                    let t = Instant::now();
                    let _ = tokio::time::timeout(limit, rx.changed()).await;
                    if t.elapsed() >= std::time::Duration::from_millis(500) {
                        netlog!("request to {} waited {} ms for another request's dial", key.host, t.elapsed().as_millis());
                    }
                    continue;
                }
                Turn::Wait(_) => match inner.pool.h2_extra_dial(&key) {
                    Some(g) => {
                        turn = Some(g);
                        false
                    }
                    None => true,
                },
                Turn::Dial(g) => {
                    turn = Some(g);
                    false
                }
                Turn::H1 => false,
                Turn::Full => true,
            };
            if full {
                // At the per-key cap: no dial, wait for a stream or a connection slot to free
                // up, at most for the connect timeout.
                if full_since.is_none() {
                    netlog!("request to {} waits: {} has as many HTTP/2 connections as allowed and no free stream", key.host, key.host);
                }
                let since = *full_since.get_or_insert_with(std::time::Instant::now);
                if since.elapsed() >= limit {
                    netlog!("request to {} gave up waiting for a stream after {} ms", key.host, since.elapsed().as_millis());
                    return Err(NetError::Timeout);
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                continue;
            }
        }
        let mut dialer = inner.dialer(cfg, isolation, generation, guard_local, url.host());
        if h2_ok {
            dialer.tls_fetch = Some(&inner.tls_h2);
            #[cfg(test)]
            {
                dialer.prior_knowledge = inner.prior_knowledge.load(Ordering::SeqCst) == 1;
            }
        }
        let mut c = dialer.connect(url).await?;
        if c.h2 {
            // The first request is handed over before the task starts, so the preface, our
            // SETTINGS, the connection WINDOW_UPDATE and its HEADERS leave in one write.
            let (conn, launch) = new_h2(inner, c, &key.host);
            let sent = conn.try_reserve().map(|slot| h2_send(w, slot, head, head_req));
            launch.launch();
            inner.pool.h2_put(key.clone(), conn.clone());
            drop(turn);
            let res = match sent {
                Some(Ok(pending)) => h2_answer(w, &conn, pending, open).await,
                Some(Err(f)) => Err(f),
                None => continue,
            };
            match res {
                Ok(a) => return Ok(a),
                Err(f) => match replays.after(f, true) {
                    Next::Again => continue,
                    Next::Http11 => {
                        inner.pool.mark_h1_only(&key);
                        h2_ok = false;
                        continue;
                    }
                    Next::Fail(e) => return Err(e),
                },
            }
        }
        if turn.is_some() {
            // The server picked HTTP/1.1: requests for this key stop waiting for dials.
            inner.pool.mark_h1_only(&key);
        }
        drop(turn);
        return match transact(&mut c, head, head_req, cfg.max_body_bytes, open).await {
            Ok(t) => Ok(settle(inner, key, c, t, 0)),
            Err(e) => {
                inner.add_bytes(c.reader.received);
                Err(e)
            }
        };
    }
}

/// Returns a reusable connection to the pool (the pool closes it instead if a route or
/// identity change happened since the request that dialled it started), or keeps it with the
/// open body. `before` is what the connection had received before this request.
fn settle(inner: &Inner, key: PoolKey, c: Conn, t: Transacted, before: u64) -> Answer {
    let (route, local_peer) = (c.route, c.local_peer);
    let got = match t {
        Transacted::Full(raw) => {
            inner.add_bytes(c.reader.received - before);
            if raw.reusable {
                inner.pool.put(key, c);
            }
            Got::Full(raw)
        }
        Transacted::Open(head, f) => {
            let keep_alive = keep_alive(&head, f);
            let open = OpenBody::H1 { stream: BodyStream::new(f), keep_alive, counted: before, conn: c, key };
            Got::Open(head, Box::new(open))
        }
    };
    Answer { got, route, local_peer }
}
