//! A response body delivered in pieces to memory with back-pressure (`fetch_with` with
//! `BodyTarget::Stream`): the network reads the next piece from the connection only while the
//! consumer has credit left, so a stalled consumer stalls the server's writes instead of
//! filling memory. The whole-body cap does not apply; the credit does. The request itself goes
//! through `service::run` exactly as `fetch` does (one request path).

use crate::service::{Inner, OpenBody};
use crate::types::{Headers, NetError};
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// What the consumer receives, in order: data pieces, then exactly one `End` or `Failed`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamChunk {
    Data(Vec<u8>),
    /// The body ended properly.
    End,
    /// The transfer stopped early (`Cancelled` when the request or the reader was cancelled).
    Failed(NetError),
}

#[derive(Default)]
struct State {
    queue: VecDeque<StreamChunk>,
    /// Bytes the consumer is still willing to take.
    credit: u64,
    /// `End` or `Failed` is queued: nothing more comes.
    closed: bool,
    cancelled: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    /// Wakes a consumer waiting in `recv_timeout`.
    ready: Condvar,
    /// Wakes the network task waiting for credit or cancellation.
    wake: tokio::sync::Notify,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn close(&self, last: StreamChunk) {
        let mut st = self.lock();
        if !st.closed {
            st.closed = true;
            st.queue.push_back(last);
        }
        drop(st);
        self.ready.notify_all();
    }
}

/// The network side, handed over in `BodyTarget::Stream`.
pub struct StreamSink {
    shared: Arc<Shared>,
}

/// The consumer side: gives credit, receives pieces, may cancel. Dropping it cancels.
pub struct BodyReader {
    shared: Arc<Shared>,
}

/// A connected sink and reader; the reader starts with `initial_credit` bytes of credit.
pub fn body_stream(initial_credit: u64) -> (StreamSink, BodyReader) {
    let shared = Arc::new(Shared::default());
    shared.lock().credit = initial_credit;
    (StreamSink { shared: shared.clone() }, BodyReader { shared })
}

impl BodyReader {
    /// Allows the network to deliver `bytes` more (it reads a piece only while credit is left,
    /// so it may overshoot by at most one piece of the connection's read size).
    pub fn credit(&self, bytes: u64) {
        let mut st = self.shared.lock();
        st.credit = st.credit.saturating_add(bytes);
        drop(st);
        self.shared.wake.notify_one();
    }

    /// The next chunk if one is waiting.
    pub fn try_recv(&self) -> Option<StreamChunk> {
        self.shared.lock().queue.pop_front()
    }

    /// Waits up to `timeout` for the next chunk.
    pub fn recv_timeout(&self, timeout: Duration) -> Option<StreamChunk> {
        let deadline = Instant::now() + timeout;
        let mut st = self.shared.lock();
        loop {
            if let Some(c) = st.queue.pop_front() {
                return Some(c);
            }
            let left = deadline.checked_duration_since(Instant::now())?;
            st = self.shared.ready.wait_timeout(st, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// Credit given and not yet used.
    pub fn credit_left(&self) -> u64 {
        self.shared.lock().credit
    }

    /// Stops the transfer: the network drops the connection at its next step; the request
    /// finishes with `NetError::Cancelled`.
    pub fn cancel(&self) {
        self.shared.lock().cancelled = true;
        self.shared.wake.notify_one();
    }
}

impl Drop for BodyReader {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Drop for StreamSink {
    /// A sink dropped before the end (request cancelled, task dropped) tells the reader so.
    fn drop(&mut self) {
        self.shared.close(StreamChunk::Failed(NetError::Cancelled));
    }
}

impl StreamSink {
    fn cancelled(&self) -> bool {
        self.shared.lock().cancelled
    }

    /// Returns once there is credit, `Err(Cancelled)` once the reader cancelled.
    async fn wait_credit(&self) -> Result<(), NetError> {
        loop {
            let woken = self.shared.wake.notified();
            {
                let st = self.shared.lock();
                if st.cancelled {
                    return Err(NetError::Cancelled);
                }
                if st.credit > 0 {
                    return Ok(());
                }
            }
            woken.await;
        }
    }

    /// Resolves when the reader cancels.
    async fn on_cancel(&self) {
        loop {
            let woken = self.shared.wake.notified();
            if self.cancelled() {
                return;
            }
            woken.await;
        }
    }

    fn push(&self, piece: &[u8]) {
        let mut st = self.shared.lock();
        st.credit = st.credit.saturating_sub(piece.len() as u64);
        st.queue.push_back(StreamChunk::Data(piece.to_vec()));
        drop(st);
        self.shared.ready.notify_all();
    }
}

/// Whether the body is sent without a content coding (a stream delivers the bytes as sent;
/// `Range` offsets count those bytes).
fn identity(headers: &Headers) -> bool {
    headers
        .get_all("content-encoding")
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .all(|c| c.is_empty() || c.eq_ignore_ascii_case("identity"))
}

/// Streams `open` into `sink` as the reader's credit allows.
pub(crate) async fn to_stream(inner: &Inner, mut open: OpenBody, headers: &Headers, sink: StreamSink) -> Result<(), NetError> {
    let res = async {
        if !identity(headers) {
            return Err(NetError::Protocol("content-encoded body cannot be streamed".into()));
        }
        loop {
            sink.wait_credit().await?;
            let piece = tokio::select! {
                p = open.next() => p?,
                _ = sink.on_cancel() => return Err(NetError::Cancelled),
            };
            match piece {
                Some(p) => sink.push(p),
                None => return Ok(()),
            }
        }
    }
    .await;
    open.finish(inner, res.is_ok());
    sink.shared.close(match &res {
        Ok(()) => StreamChunk::End,
        Err(e) => StreamChunk::Failed(e.clone()),
    });
    res
}

#[cfg(test)]
#[test]
fn only_an_unencoded_body_is_streamed() {
    let with = |v: &str| {
        let mut h = Headers::new();
        h.push("Content-Encoding", v);
        identity(&h)
    };
    assert!(identity(&Headers::new()));
    assert!(with("identity") && with(" Identity , "));
    assert!(!with("gzip") && !with("identity, br"));
}

/// `Stream` for a body that is already in memory (data: URL or cache hit): handed over whole,
/// whatever the credit (it is in memory already and within the in-memory cap).
pub(crate) fn write_whole(body: &[u8], sink: StreamSink) {
    if !body.is_empty() {
        sink.push(body);
    }
    sink.shared.close(StreamChunk::End);
}
