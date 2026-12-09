//! Public configuration, request/response and error types (see the NET contract).

use crate::url::Url;
use std::fmt;

#[derive(Clone, Debug, PartialEq)]
pub struct NetConfig {
    pub proxy: ProxyConfig,
    pub dns: DnsMode,
    pub https_only: bool,
    pub block_trackers: bool,
    pub third_party: ThirdPartyPolicy,
    pub cookies: CookiePolicy,
    pub referrer: ReferrerPolicy,
    pub strip_tracking_params: bool,
    pub user_agent: UaProfile,
    pub generic_accept_language: bool,
    pub send_gpc: bool,
    pub tor_isolate_by_site: bool,
    pub cache_bytes: usize,
    pub max_body_bytes: usize,
    pub connect_timeout_ms: u64,
    pub data_dir: std::path::PathBuf,
    /// Offer HTTP/2 in the TLS handshake of fetches and use it when the server picks it.
    pub http2: bool,
}

impl Default for NetConfig {
    /// The "Standard" preset.
    fn default() -> Self {
        NetConfig {
            proxy: ProxyConfig::Direct,
            dns: DnsMode::Doh { provider: DohProvider::Cloudflare, strict: false },
            https_only: true,
            block_trackers: true,
            third_party: ThirdPartyPolicy::BlockCookies,
            cookies: CookiePolicy::FirstPartyOnly,
            referrer: ReferrerPolicy::OriginOnCrossSite,
            strip_tracking_params: true,
            user_agent: UaProfile::Generic,
            generic_accept_language: true,
            send_gpc: true,
            tor_isolate_by_site: true,
            cache_bytes: 32 * 1024 * 1024,
            max_body_bytes: 64 * 1024 * 1024,
            connect_timeout_ms: 15_000,
            data_dir: std::path::PathBuf::from("invisium-data"),
            http2: true,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum ProxyConfig {
    Direct,
    Http { host: String, port: u16, auth: Option<(String, String)> },
    Socks5 { host: String, port: u16, auth: Option<(String, String)> },
    Tor,
}

/// Never prints proxy credentials.
impl fmt::Debug for ProxyConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let masked = |a: &Option<(String, String)>| a.as_ref().map(|_| "***");
        match self {
            ProxyConfig::Direct => f.write_str("Direct"),
            ProxyConfig::Http { host, port, auth } => f
                .debug_struct("Http")
                .field("host", host)
                .field("port", port)
                .field("auth", &masked(auth))
                .finish(),
            ProxyConfig::Socks5 { host, port, auth } => f
                .debug_struct("Socks5")
                .field("host", host)
                .field("port", port)
                .field("auth", &masked(auth))
                .finish(),
            ProxyConfig::Tor => f.write_str("Tor"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DnsMode {
    System,
    Doh { provider: DohProvider, strict: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DohProvider {
    Quad9,
    Cloudflare,
    Mullvad,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThirdPartyPolicy {
    Allow,
    BlockCookies,
    BlockScriptsAndFrames,
    BlockAll,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CookiePolicy {
    BlockAll,
    FirstPartyOnly,
    AllowPartitioned,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReferrerPolicy {
    Never,
    OriginOnCrossSite,
    Full,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UaProfile {
    Generic,
    Custom(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ResourceKind {
    Document,
    Stylesheet,
    Image,
    Script,
    Font,
    Media,
    Frame,
    Xhr,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Method {
    Get,
    Post,
    Head,
    Put,
    Delete,
    Patch,
    Options,
}

impl Method {
    pub fn as_str(&self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Head => "HEAD",
            Method::Put => "PUT",
            Method::Delete => "DELETE",
            Method::Patch => "PATCH",
            Method::Options => "OPTIONS",
        }
    }
}

/// How the response to a request is protected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FetchMode {
    /// Navigations and ordinary subresources (the default).
    Subresource,
    /// Script request that must stay on the requesting page's origin.
    SameOrigin,
    /// Script request that may leave the page's origin if the server opts in (CORS).
    Cors,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Credentials {
    Omit,
    SameOrigin,
    Include,
}

#[derive(Clone, Debug)]
pub struct Request {
    pub url: Url,
    pub method: Method,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub kind: ResourceKind,
    pub referrer: Option<Url>,
    pub top_level: Option<Url>,
    pub mode: FetchMode,
    /// Only read when `mode != Subresource`.
    pub credentials: Credentials,
    /// The document that makes the request when it is not the tab's top-level document (a
    /// frame's URL). `None` = the top-level document.
    pub initiator: Option<Url>,
    /// The top-level document was itself served from a local address (the engine passes
    /// `Response::served_local` of that document's navigation back here).
    pub top_local: bool,
    /// The same for the initiator document.
    pub initiator_local: bool,
    /// For a frame's document: the document that started the navigation (`Sec-Fetch-Site`).
    /// `None`: not known, and no `Sec-Fetch-*` header is sent.
    pub navigated_by: Option<NavInitiator>,
    /// The referrer policy the asking document (or element) chose for `referrer`; `None`: the
    /// default (`strict-origin-when-cross-origin`). Applied at every hop (`referrer.rs`).
    pub referrer_policy: Option<RefPolicy>,
    /// A document above the asking one (in the tab's tree of frames) is of another site than
    /// it, or of no origin: whatever it asks for is cross-site (SameSite cookies, third party).
    pub foreign_ancestor: bool,
}

/// A document's or element's referrer policy (the `Referrer-Policy` values). None is ever
/// allowed to send more than the default would: see `referrer.rs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RefPolicy {
    NoReferrer,
    NoReferrerWhenDowngrade,
    Origin,
    OriginWhenCrossOrigin,
    SameOrigin,
    StrictOrigin,
    StrictOriginWhenCrossOrigin,
    UnsafeUrl,
}

/// The document that started a frame's navigation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NavInitiator {
    /// A document of this origin (an address of it).
    Origin(Url),
    /// A document whose origin is opaque (sandboxed, `data:`, ...): `cross-site` to anything.
    Opaque,
}

impl Request {
    pub fn get(url: Url, kind: ResourceKind) -> Request {
        Request {
            url,
            method: Method::Get,
            headers: Vec::new(),
            body: None,
            kind,
            referrer: None,
            top_level: None,
            mode: FetchMode::Subresource,
            credentials: Credentials::Include,
            initiator: None,
            top_local: false,
            initiator_local: false,
            navigated_by: None,
            referrer_policy: None,
            foreign_ancestor: false,
        }
    }
}

/// The start of a response, before its body.
#[derive(Clone, Debug)]
pub struct ResponseHead {
    pub url: Url,
    pub status: u16,
    /// Filtered exactly as `Response.headers` would be.
    pub headers: Headers,
    pub mime: String,
    pub charset: Option<String>,
    /// Content-Length of the encoded body, if sent.
    pub length: Option<u64>,
    /// `Content-Disposition: attachment`.
    pub attachment: bool,
    /// Safe suggested file name, never empty.
    pub filename: String,
}

/// Where the body of a `fetch_with` response goes.
pub enum BodyTarget {
    /// Deliver the body in `Response.body` as `fetch` does.
    Memory,
    /// Write the decoded body to a new file at `path`; `progress(received_bytes)` reports the
    /// decoded bytes written so far, at most about ten times a second and once at the end.
    File { path: std::path::PathBuf, progress: Box<dyn FnMut(u64) + Send> },
    /// Drop the body and finish with `NetError::Cancelled`.
    Discard,
    /// Deliver the body as sent, in pieces, to the `BodyReader` paired with this sink, as fast
    /// as its credit allows (`stream.rs`); `done` gets an empty `Response.body` at the end. Not
    /// under the whole-body cap; never cached. A content-encoded body fails with `Protocol`.
    Stream(crate::stream::StreamSink),
}

#[derive(Clone, Debug)]
pub struct WsRequest {
    /// `ws:` or `wss:`.
    pub url: Url,
    /// `Sec-WebSocket-Protocol` offers, in order.
    pub protocols: Vec<String>,
    /// The tab's document.
    pub top_level: Url,
    /// As in `Request`.
    pub initiator: Option<Url>,
    /// As in `Request`.
    pub top_local: bool,
    pub initiator_local: bool,
    /// As in `Request`.
    pub foreign_ancestor: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WsEvent {
    /// The subprotocol the server chose, "" if none.
    Open { protocol: String },
    Text(String),
    Binary(Vec<u8>),
    /// Always the last event. `clean` = the closing handshake completed.
    Closed { code: u16, reason: String, clean: bool },
}

/// Case-insensitive, ordered multimap of header fields.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Headers {
    list: Vec<(String, String)>,
}

impl Headers {
    pub fn new() -> Headers {
        Headers::default()
    }
    pub fn push(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.list.push((name.into(), value.into()));
    }
    pub fn get(&self, name: &str) -> Option<&str> {
        self.list.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    pub fn get_all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        self.list
            .iter()
            .filter(move |(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.list.iter().map(|(n, v)| (n.as_str(), v.as_str()))
    }
    pub fn len(&self) -> usize {
        self.list.len()
    }
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }
    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.list.retain(|(n, _)| keep(n));
    }
}

#[derive(Clone, Debug)]
pub struct Response {
    pub url: Url,
    pub status: u16,
    pub headers: Headers,
    pub body: Vec<u8>,
    pub mime: String,
    pub charset: Option<String>,
    pub from_cache: bool,
    pub redirects: u8,
    pub via: Route,
    /// The final response came over a direct connection whose peer address (the address
    /// actually connected to) is local. False for proxy and Tor routes; a cached response
    /// keeps the value it was stored with.
    pub served_local: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Direct,
    Proxy,
    Tor,
    Cache,
    Local,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetError {
    Blocked(BlockReason),
    InvalidUrl(String),
    Dns(String),
    Connect(String),
    Tls(String),
    Proxy(String),
    Tor(String),
    Timeout,
    TooLarge,
    TooManyRedirects,
    Protocol(String),
    Cancelled,
    /// A tab's document was kept from an address on the local network (private-network
    /// protection): `to` is the exact address refused. `by_user`: the user's own navigation,
    /// sent there by a public server's redirect (else page content started it).
    LocalNetwork { to: String, by_user: bool },
}

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NetError::Blocked(r) => write!(f, "blocked: {r:?}"),
            NetError::InvalidUrl(s) => write!(f, "invalid URL: {s}"),
            NetError::Dns(s) => write!(f, "DNS error: {s}"),
            NetError::Connect(s) => write!(f, "connection failed: {s}"),
            NetError::Tls(s) => write!(f, "TLS error: {s}"),
            NetError::Proxy(s) => write!(f, "proxy error: {s}"),
            NetError::Tor(s) => write!(f, "Tor error: {s}"),
            NetError::Timeout => f.write_str("timed out"),
            NetError::TooLarge => f.write_str("response too large"),
            NetError::TooManyRedirects => f.write_str("too many redirects"),
            NetError::Protocol(s) => write!(f, "protocol error: {s}"),
            NetError::Cancelled => f.write_str("cancelled"),
            NetError::LocalNetwork { by_user, .. } => write!(f, "blocked: PrivateNetwork (tab document, {})", if *by_user { "user" } else { "page" }),
        }
    }
}

impl std::error::Error for NetError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockReason {
    Tracker,
    ThirdParty,
    HttpsOnly,
    Scheme,
    MixedContent,
    Cors,
    PrivateNetwork,
    Framing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TorStatus {
    Off,
    Bootstrapping { percent: u8, message: String },
    Ready,
    Failed(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetStats {
    pub requests: u64,
    pub blocked: u64,
    pub bytes_received: u64,
    pub cache_bytes: usize,
    pub cookies: usize,
    pub open_connections: usize,
}
