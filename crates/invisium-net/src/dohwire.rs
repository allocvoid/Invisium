//! The DoH transport: one exchange per DNS query, POST `application/dns-message` to the
//! provider's IP with its SNI. When the TLS configuration offers `h2` and the provider picks
//! it, queries share one HTTP/2 connection to the provider; otherwise each query has its own
//! HTTP/1.1 connection (`Connection: close`), as before. These connections belong to the
//! resolver alone: they are never in the page pool, and page requests never use them.

use crate::dns::encode_query;
use crate::doh::provider_info;
use crate::h2client::{self, H2Conn, Pending, Slot};
use crate::h2conn::{Fail, Limits};
use crate::http::{read_response, Reader};
use crate::types::{DohProvider, NetError, Route};
use crate::url::Url;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;

const MAX_DNS_MESSAGE: usize = 64 * 1024;

#[derive(Default)]
pub(crate) struct DohWire {
    /// The shared HTTP/2 connection and the provider it goes to.
    h2: Mutex<Option<(DohProvider, Arc<H2Conn>)>>,
    /// One dial at a time, so concurrent lookups end up on one connection.
    dialing: tokio::sync::Mutex<()>,
    /// The provider answered an `h2` offer with HTTP/1.1: a connection per query, no waiting.
    h1_only: Mutex<Option<DohProvider>>,
    /// Moved by every `close`: a dial that started before it never leaves state behind.
    epoch: AtomicU64,
    /// Test seam: a dial waits for this before it connects.
    #[cfg(test)]
    pub(crate) hold: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    /// Test seam: the next stream on a reused connection fails to open as if it had died.
    #[cfg(test)]
    pub(crate) fail_next_open: std::sync::atomic::AtomicBool,
    /// Test seam: the provider's address and TLS name.
    #[cfg(test)]
    pub(crate) endpoint: Mutex<Option<(SocketAddr, &'static str)>>,
    /// Connections dialled (tests).
    #[cfg(test)]
    pub(crate) dials: std::sync::atomic::AtomicUsize,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Every failure of a DoH exchange is a DNS error.
fn dns(e: NetError) -> NetError {
    match e {
        NetError::Dns(m) => NetError::Dns(m),
        e => NetError::Dns(format!("DoH: {e}")),
    }
}

/// The fixed request: the same bytes on every machine for the same query.
fn request_bytes(sni: &str, path: &str, query: &[u8]) -> Vec<u8> {
    let mut req = format!(
        "POST {path} HTTP/1.1\r\nHost: {sni}\r\nAccept: application/dns-message\r\n\
         Content-Type: application/dns-message\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        query.len()
    )
    .into_bytes();
    req.extend_from_slice(query);
    req
}

async fn h1_exchange(mut tls: TlsStream<TcpStream>, req: &[u8], timeout: Duration) -> Result<Vec<u8>, NetError> {
    tls.write_all(req).await.map_err(|e| NetError::Dns(format!("DoH write failed: {e}")))?;
    tls.flush().await.map_err(|e| NetError::Dns(format!("DoH write failed: {e}")))?;
    let mut r = Reader::new(tls, timeout);
    let resp = read_response(&mut r, false, MAX_DNS_MESSAGE).await?;
    if resp.status != 200 {
        return Err(NetError::Dns(format!("DoH server returned status {}", resp.status)));
    }
    Ok(resp.body)
}

fn h2_send(slot: Slot, req: &[u8], url: &Url, timeout: Duration) -> Result<Pending, Fail> {
    let r = h2client::from_h1(req, url, false).map_err(Fail::Error)?;
    h2client::open(slot, r, timeout)
}

async fn h2_answer(pending: Pending) -> Result<Vec<u8>, Fail> {
    let (status, _, body) = pending.head().await?;
    if status != 200 {
        return Err(Fail::Error(NetError::Dns(format!("DoH server returned status {status}"))));
    }
    body.collect(MAX_DNS_MESSAGE).await.map_err(Fail::Error)
}

struct RetireOnDrop(Arc<H2Conn>);

impl Drop for RetireOnDrop {
    fn drop(&mut self) {
        self.0.retire();
    }
}

impl DohWire {
    /// Closes the shared connection (after its queries) and forgets what the provider spoke.
    pub(crate) fn close(&self) {
        // First: a dial in flight sees the change before it could store its connection.
        self.epoch.fetch_add(1, Ordering::SeqCst);
        if let Some((_, c)) = lock(&self.h2).take() {
            c.retire();
        }
        *lock(&self.h1_only) = None;
    }

    fn target(&self, provider: DohProvider) -> (SocketAddr, &'static str, &'static str) {
        let info = provider_info(provider);
        #[cfg(test)]
        if let Some((addr, sni)) = *lock(&self.endpoint) {
            return (addr, sni, info.path);
        }
        (SocketAddr::new(info.ip, 443), info.sni, info.path)
    }

    async fn connect(&self, tls: &Arc<rustls::ClientConfig>, addr: SocketAddr, sni: &'static str) -> Result<TlsStream<TcpStream>, NetError> {
        #[cfg(test)]
        {
            self.dials.fetch_add(1, Ordering::SeqCst);
            let hold = lock(&self.hold).take();
            if let Some(rx) = hold {
                let _ = rx.await;
            }
        }
        let tcp = TcpStream::connect(addr).await.map_err(|e| NetError::Dns(format!("DoH connect failed: {e}")))?;
        let _ = tcp.set_nodelay(true);
        let server = rustls::pki_types::ServerName::try_from(sni).map_err(|e| NetError::Dns(format!("DoH server name: {e}")))?;
        tokio_rustls::TlsConnector::from(tls.clone())
            .connect(server, tcp)
            .await
            .map_err(|e| NetError::Dns(format!("DoH TLS failed: {e}")))
    }

    /// A stream on the shared connection to `provider`, if it takes one; a dead one is dropped.
    fn shared_slot(&self, provider: DohProvider) -> Option<(Arc<H2Conn>, Slot)> {
        let mut h2 = lock(&self.h2);
        let (p, conn) = h2.as_ref()?;
        if *p != provider || conn.dead() {
            if conn.dead() {
                *h2 = None;
            }
            return None;
        }
        let conn = conn.clone();
        conn.try_reserve().map(|s| (conn, s))
    }

    /// Opens the query's stream on a reused connection. A connection that died after the
    /// stream was reserved fails with `Unprocessed`, which the caller may replay.
    fn send_reused(&self, slot: Slot, req: &[u8], url: &Url, timeout: Duration) -> Result<Pending, Fail> {
        #[cfg(test)]
        if self.fail_next_open.swap(false, Ordering::SeqCst) {
            drop(slot);
            return Err(Fail::Unprocessed);
        }
        h2_send(slot, req, url, timeout)
    }

    /// The shared connection (tests).
    #[cfg(test)]
    pub(crate) fn shared_conn(&self) -> Option<Arc<H2Conn>> {
        lock(&self.h2).as_ref().map(|(_, c)| c.clone())
    }

    /// Whether the provider is remembered as HTTP/1.1-only (tests).
    #[cfg(test)]
    pub(crate) fn h1_only_set(&self) -> bool {
        lock(&self.h1_only).is_some()
    }

    fn is_h1_only(&self, provider: DohProvider) -> bool {
        *lock(&self.h1_only) == Some(provider)
    }

    /// One DoH exchange for one record type. Returns the raw DNS message of a 200 response;
    /// every failure (connect, TLS, timeout, HTTP status) is a `NetError::Dns`.
    pub(crate) async fn query(
        &self,
        tls: &Arc<rustls::ClientConfig>,
        provider: DohProvider,
        name: &str,
        qtype: u16,
        timeout: Duration,
    ) -> Result<Vec<u8>, NetError> {
        let query = encode_query(name, qtype)?;
        match tokio::time::timeout(timeout, self.exchange(tls, provider, &query, timeout)).await {
            Err(_) => Err(NetError::Dns("DoH query timed out".into())),
            Ok(r) => r.map_err(dns),
        }
    }

    async fn exchange(&self, tls: &Arc<rustls::ClientConfig>, provider: DohProvider, query: &[u8], timeout: Duration) -> Result<Vec<u8>, NetError> {
        let (addr, sni, path) = self.target(provider);
        let req = request_bytes(sni, path, query);
        let offers_h2 = tls.alpn_protocols.first().is_some_and(|p| p == b"h2");
        if !offers_h2 || self.is_h1_only(provider) {
            return h1_exchange(self.connect(tls, addr, sni).await?, &req, timeout).await;
        }
        let url = Url::parse(&format!("https://{sni}{path}")).map_err(|e| NetError::Dns(format!("DoH URL: {e}")))?;
        let mut replayed = false;
        loop {
            // `unkept`: a connection not stored for others, retired once this query ends.
            let (sent, fresh, unkept) = match self.shared_slot(provider) {
                Some((_, slot)) => (self.send_reused(slot, &req, &url, timeout), false, None),
                None => {
                    let _turn = self.dialing.lock().await;
                    if let Some((_, slot)) = self.shared_slot(provider) {
                        (self.send_reused(slot, &req, &url, timeout), false, None)
                    } else if self.is_h1_only(provider) {
                        drop(_turn);
                        return h1_exchange(self.connect(tls, addr, sni).await?, &req, timeout).await;
                    } else {
                        // A `close` during the dial means the connection belongs to the time
                        // before it: it serves this one query and is never kept.
                        let epoch = self.epoch.load(Ordering::SeqCst);
                        let s = self.connect(tls, addr, sni).await?;
                        if s.get_ref().1.alpn_protocol() != Some(b"h2") {
                            {
                                let mut h1 = lock(&self.h1_only);
                                if self.epoch.load(Ordering::SeqCst) == epoch {
                                    *h1 = Some(provider);
                                }
                            }
                            drop(_turn);
                            return h1_exchange(s, &req, timeout).await;
                        }
                        let (conn, launch) = H2Conn::new(Box::new(s), Limits::standard(), Arc::default(), None, Route::Direct, false, 0);
                        let slot = conn.try_reserve().ok_or_else(|| NetError::Dns("DoH: no stream".into()))?;
                        // Handed over before the task starts: one first flight, as for fetches.
                        let sent = h2_send(slot, &req, &url, timeout);
                        launch.launch();
                        let mut h2 = lock(&self.h2);
                        let unkept = if self.epoch.load(Ordering::SeqCst) == epoch {
                            if let Some((_, old)) = h2.replace((provider, conn)) {
                                old.retire();
                            }
                            None
                        } else {
                            Some(conn)
                        };
                        drop(h2);
                        (sent, true, unkept)
                    }
                }
            };
            // Retired when this attempt is over (answered, failed or timed out): retiring
            // sooner would refuse the query's own stream.
            let _retire = unkept.map(RetireOnDrop);
            let answer = match sent {
                Ok(pending) => h2_answer(pending).await,
                Err(f) => Err(f),
            };
            match answer {
                Ok(body) => return Ok(body),
                // A DNS query can always be asked again: once, when the server did not answer
                // it on a connection that was not dialled for it.
                Err(Fail::Unprocessed | Fail::Refused) if !replayed => replayed = true,
                Err(Fail::Lost) if !replayed && !fresh => replayed = true,
                Err(f) => return Err(h2client::fail_error(f)),
            }
        }
    }
}
