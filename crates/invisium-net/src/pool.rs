//! Idle keep-alive connection pool keyed by (scheme, host, port, proxy + credentials, isolation
//! key), with a generation counter that retires every connection made before a route or
//! identity change, including the ones that were in flight when it happened.

use crate::connect::Conn;
use crate::h2client::{H2Conn, Slot};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;

pub(crate) const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_PER_KEY: usize = 6;
const MAX_TOTAL: usize = 64;

/// Proxy credentials as part of a pool key: compared and hashed by value, never printed.
#[derive(Clone, Default, PartialEq, Eq, Hash)]
pub(crate) struct ProxyAuth(Option<(String, String)>);

impl ProxyAuth {
    pub fn new(auth: Option<&(String, String)>) -> ProxyAuth {
        ProxyAuth(auth.cloned())
    }
}

impl fmt::Debug for ProxyAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0.is_some() { "ProxyAuth(<redacted>)" } else { "ProxyAuth(none)" })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PoolKey {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    /// Identifies the proxy route (never shared between Direct / proxies / Tor).
    pub proxy: String,
    /// The proxy's credentials: SOCKS credentials select the stream isolation on a Tor SOCKS
    /// port, so connections made with different ones are never interchangeable.
    pub auth: ProxyAuth,
    /// Privacy partition (top-level site) on every route, so no connection is shared between
    /// sites; on Tor with site isolation off, "*" (the Tor isolation key).
    pub isolation: String,
}

type Idle = HashMap<PoolKey, Vec<(Conn, Instant)>>;

/// Shared HTTP/2 connections, at most one dial in progress per key, and the keys whose
/// server picked HTTP/1.1 (their requests do not wait for each other's dials).
#[derive(Default)]
struct H2Pool {
    conns: HashMap<PoolKey, Vec<Arc<H2Conn>>>,
    dialing: HashMap<PoolKey, (u64, watch::Receiver<()>)>,
    next_dial: u64,
    h1_only: HashSet<PoolKey>,
    /// Dials in progress per key that may become HTTP/2 connections (count toward the cap).
    pending: HashMap<PoolKey, usize>,
}

impl H2Pool {
    /// Whether one more HTTP/2 connection for `key` stays within the per-key cap. Every
    /// connection whose task has not ended counts, going-away ones included.
    fn has_room(&mut self, key: &PoolKey, generation: u64) -> bool {
        let open = self.conns.get_mut(key).map_or(0, |l| {
            l.retain(|c| !c.ended() && c.generation == generation);
            l.len()
        });
        open + self.pending.get(key).copied().unwrap_or(0) < MAX_PER_KEY
    }
}

/// What a request without a usable connection does next.
pub(crate) enum Turn<'a> {
    /// Dial; the guard tells the waiters when the dial is over.
    Dial(DialGuard<'a>),
    /// Another request is dialling this key: wait for it, then look again.
    Wait(watch::Receiver<()>),
    /// The server speaks HTTP/1.1: dial without waiting.
    H1,
    /// The key has as many HTTP/2 connections as it may: wait for a stream or a slot.
    Full,
}

pub(crate) struct DialGuard<'a> {
    pool: &'a Pool,
    key: PoolKey,
    id: u64,
    _tx: watch::Sender<()>,
}

impl Drop for DialGuard<'_> {
    fn drop(&mut self) {
        let mut h2 = self.pool.lock_h2();
        if h2.dialing.get(&self.key).is_some_and(|(id, _)| *id == self.id) {
            h2.dialing.remove(&self.key);
        }
        if let Some(n) = h2.pending.get_mut(&self.key) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                h2.pending.remove(&self.key);
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct Pool {
    idle: Mutex<Idle>,
    h2: Mutex<H2Pool>,
    /// Only changed and compared while `idle` is locked, so a `put` can never slip a
    /// connection in behind a concurrent `reset`.
    generation: AtomicU64,
}

impl Pool {
    fn lock(&self) -> std::sync::MutexGuard<'_, Idle> {
        self.idle.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lock_h2(&self) -> std::sync::MutexGuard<'_, H2Pool> {
        self.h2.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A stream on a shared HTTP/2 connection for `key` of the current generation, if one
    /// has room. Connections that ended are dropped from the pool here.
    pub fn h2_slot(&self, key: &PoolKey, generation: u64) -> Option<(Arc<H2Conn>, Slot)> {
        let mut h2 = self.lock_h2();
        if generation != self.generation() {
            return None;
        }
        let list = h2.conns.get_mut(key)?;
        // Ended connections leave; dead ones still sending their last frames stay counted.
        list.retain(|c| !c.ended() && c.generation == generation);
        let found = list.iter().find_map(|c| c.try_reserve().map(|s| (c.clone(), s)));
        if list.is_empty() {
            h2.conns.remove(key);
        }
        found
    }

    /// Shares a new HTTP/2 connection under `key`. One dialled under an older generation is
    /// not shared and is retired (it still carries the request that dialled it).
    pub fn h2_put(&self, key: PoolKey, conn: Arc<H2Conn>) {
        let mut h2 = self.lock_h2();
        if conn.generation != self.generation() {
            conn.retire();
            return;
        }
        h2.h1_only.remove(&key);
        h2.conns.entry(key).or_default().push(conn);
    }

    /// Whether this request dials, waits for another request's dial, dials HTTP/1.1, or
    /// waits because the key is at its HTTP/2 connection cap.
    pub fn h2_turn(&self, key: &PoolKey) -> Turn<'_> {
        let mut h2 = self.lock_h2();
        if h2.h1_only.contains(key) {
            return Turn::H1;
        }
        if let Some((_, rx)) = h2.dialing.get(key) {
            return Turn::Wait(rx.clone());
        }
        if !h2.has_room(key, self.generation()) {
            return Turn::Full;
        }
        let (tx, rx) = watch::channel(());
        h2.next_dial += 1;
        let id = h2.next_dial;
        h2.dialing.insert(key.clone(), (id, rx));
        *h2.pending.entry(key.clone()).or_default() += 1;
        Turn::Dial(DialGuard { pool: self, key: key.clone(), id, _tx: tx })
    }

    /// A dial of its own for a request that already waited once for another's dial; `None`
    /// when the key is at its HTTP/2 connection cap.
    pub fn h2_extra_dial(&self, key: &PoolKey) -> Option<DialGuard<'_>> {
        let mut h2 = self.lock_h2();
        if !h2.h1_only.contains(key) && !h2.has_room(key, self.generation()) {
            return None;
        }
        *h2.pending.entry(key.clone()).or_default() += 1;
        // Id 0 is never in `dialing`: nobody waits for this dial.
        Some(DialGuard { pool: self, key: key.clone(), id: 0, _tx: watch::channel(()).0 })
    }

    /// The server for `key` answered with HTTP/1.1 (ALPN or HTTP_1_1_REQUIRED).
    pub fn mark_h1_only(&self, key: &PoolKey) {
        self.lock_h2().h1_only.insert(key.clone());
    }

    /// Open HTTP/2 connections (tests).
    #[cfg(test)]
    pub fn h2_count(&self) -> usize {
        self.lock_h2().conns.values().flatten().filter(|c| !c.dead()).count()
    }

    /// The current generation. A request reads it together with its configuration and stamps
    /// it on every connection it dials.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// Most recently used idle connection for `key` that has not timed out. A request that
    /// started under an older generation gets nothing, and only connections of the current
    /// generation are ever handed out.
    pub fn take(&self, key: &PoolKey, generation: u64) -> Option<Conn> {
        let mut map = self.lock();
        if generation != self.generation() {
            return None;
        }
        let list = map.get_mut(key)?;
        let now = Instant::now();
        list.retain(|(c, t)| c.generation == generation && now.duration_since(*t) < IDLE_TIMEOUT);
        let c = list.pop().map(|(c, _)| c);
        if list.is_empty() {
            map.remove(key);
        }
        c
    }

    /// Keeps `conn` for reuse, unless it was dialled under an older generation: such a
    /// connection is closed instead.
    pub fn put(&self, key: PoolKey, conn: Conn) {
        let mut map = self.lock();
        if conn.generation != self.generation() {
            return;
        }
        let now = Instant::now();
        map.retain(|_, l| {
            l.retain(|(_, t)| now.duration_since(*t) < IDLE_TIMEOUT);
            !l.is_empty()
        });
        if map.values().map(Vec::len).sum::<usize>() >= MAX_TOTAL {
            return;
        }
        let list = map.entry(key).or_default();
        if list.len() >= MAX_PER_KEY {
            list.remove(0);
        }
        list.push((conn, now));
    }

    /// Closes every idle connection and starts a new generation, so that connections still in
    /// flight are closed when their exchange completes instead of coming back to the pool.
    pub fn reset(&self) {
        let mut map = self.lock();
        let mut h2 = self.lock_h2();
        self.generation.fetch_add(1, Ordering::SeqCst);
        map.clear();
        for c in h2.conns.drain().flat_map(|(_, l)| l) {
            c.retire();
        }
        h2.dialing.clear();
        h2.h1_only.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connect::{pool_key, tls_config, Dialer};
    use crate::types::{NetConfig, ProxyConfig};
    use crate::url::Url;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;

    /// Dials real connections to a local listener, so the pool has something to hold.
    struct Fixture {
        rt: tokio::runtime::Runtime,
        _listener: std::net::TcpListener,
        url: Url,
        open: Arc<AtomicUsize>,
    }

    impl Fixture {
        fn new() -> Fixture {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            Fixture {
                rt: tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap(),
                _listener: listener,
                url: Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap(),
                open: Arc::default(),
            }
        }

        fn dial(&self, generation: u64) -> Conn {
            let cfg = NetConfig { proxy: ProxyConfig::Direct, ..NetConfig::default() };
            let dialer = Dialer {
                cfg: &cfg,
                tls: &tls_config(),
                open: &self.open,
                resolver: &Default::default(),
                tor: &Default::default(),
                isolation: "",
                generation,
                guard_local: false,
                tls_doh: &tls_config(),
                tls_fetch: None,
                prior_knowledge: false,
                host_map: None,
            };
            self.rt.block_on(dialer.connect(&self.url)).unwrap()
        }

        /// Connections that are alive (pooled or held by the test).
        fn open(&self) -> usize {
            self.open.load(Ordering::Relaxed)
        }
    }

    #[test]
    fn connections_of_an_older_generation_are_neither_pooled_nor_handed_out() {
        let fx = Fixture::new();
        let pool = Pool::default();
        let key = pool_key(&fx.url, &NetConfig::default(), "");
        let g0 = pool.generation();

        pool.put(key.clone(), fx.dial(g0));
        assert!(pool.take(&key, g0).is_some(), "same generation: pooled and handed out");
        assert_eq!(fx.open(), 0);

        // One connection rests in the pool, one is out on a request, when the generation ends.
        pool.put(key.clone(), fx.dial(g0));
        let in_flight = fx.dial(g0);
        assert_eq!(fx.open(), 2);
        pool.reset();
        let g1 = pool.generation();
        assert_ne!(g0, g1);
        assert_eq!(fx.open(), 1, "reset closes the idle connection");
        pool.put(key.clone(), in_flight);
        assert_eq!(fx.open(), 0, "the in-flight connection is closed instead of pooled");
        assert!(pool.take(&key, g1).is_none());

        // A request that started before the reset is not served; a current one is.
        pool.put(key.clone(), fx.dial(g1));
        assert!(pool.take(&key, g0).is_none());
        assert!(pool.take(&key, g1).is_some());
    }

    #[test]
    fn keys_that_differ_only_in_proxy_credentials_never_share_a_connection() {
        let fx = Fixture::new();
        let pool = Pool::default();
        let g = pool.generation();
        for socks in [true, false] {
            let key = |auth: Option<(&str, &str)>| {
                let auth = auth.map(|(u, p)| (u.to_string(), p.to_string()));
                let (host, port) = ("127.0.0.1".to_string(), 1080);
                let proxy = if socks {
                    ProxyConfig::Socks5 { host, port, auth }
                } else {
                    ProxyConfig::Http { host, port, auth }
                };
                pool_key(&fx.url, &NetConfig { proxy, ..NetConfig::default() }, "")
            };
            let alice = key(Some(("alice-user", "s3cret-pass")));
            assert_eq!(alice, key(Some(("alice-user", "s3cret-pass"))));
            let others = [
                key(Some(("bob-user", "s3cret-pass"))),
                key(Some(("alice-user", "other-pass"))),
                key(Some(("alice-users3cret-pass", ""))),
                key(None),
            ];
            pool.put(alice.clone(), fx.dial(g));
            for other in &others {
                assert_ne!(&alice, other);
                assert!(pool.take(other, g).is_none(), "{other:?} got {alice:?}'s connection");
            }
            assert!(pool.take(&alice, g).is_some());
            let shown = format!("{alice:?}");
            assert!(!shown.contains("alice-user") && !shown.contains("s3cret-pass"), "{shown}");
        }
    }
}

#[cfg(test)]
mod h2_tests {
    use super::*;
    use crate::connect::pool_key;
    use crate::h2client::H2Conn;
    use crate::h2conn::Limits;
    use crate::types::{NetConfig, ProxyConfig, Route};
    use crate::url::Url;
    use std::sync::atomic::AtomicU64;

    #[test]
    fn http2_connections_are_never_shared_between_pool_keys() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let pool = Pool::default();
            let g = pool.generation();
            let url = Url::parse("https://site.test/").unwrap();
            let tor = NetConfig { proxy: ProxyConfig::Tor, ..NetConfig::default() };
            let socks = |user: &str| NetConfig {
                proxy: ProxyConfig::Socks5 { host: "127.0.0.1".into(), port: 9050, auth: Some((user.into(), "p".into())) },
                ..NetConfig::default()
            };
            let mine = pool_key(&url, &tor, "site-a.test");
            let others = [
                pool_key(&url, &tor, "site-b.test"),
                pool_key(&url, &NetConfig::default(), "site-a.test"),
                pool_key(&url, &socks("alice"), ""),
                pool_key(&Url::parse("https://other.test/").unwrap(), &tor, "site-a.test"),
                pool_key(&Url::parse("http://site.test/").unwrap(), &tor, "site-a.test"),
            ];
            assert_ne!(pool_key(&url, &socks("alice"), ""), pool_key(&url, &socks("bob"), ""));
            let (c, _s) = tokio::io::duplex(1024);
            let conn = H2Conn::start(Box::new(c), Limits::standard(), Arc::new(AtomicU64::new(0)), None, Route::Tor, false, g);
            pool.h2_put(mine.clone(), conn);
            for other in &others {
                assert!(pool.h2_slot(other, g).is_none(), "{other:?} got a connection of {mine:?}");
            }
            assert!(pool.h2_slot(&mine, g).is_some());
            assert!(pool.h2_slot(&mine, g + 1).is_none(), "a request of another generation");
            pool.reset();
            assert!(pool.h2_slot(&mine, pool.generation()).is_none(), "reset drops shared connections");
        });
    }
}
