//! The dedicated workers of a document's scripts (`new Worker`).
//!
//! The page does not run workers. A script that makes a `Worker` leaves a request here; the
//! embedder starts a `crate::worker::WorkerScope` on a thread of its own for it, carries
//! messages both ways (`take_worker_posts`, `worker_message`) and reports how the worker
//! ends. Every worker has a stop handle the page keeps: `terminate()` and the document going
//! away stop the worker's script at once, from this thread.
//!
//! A tab (a page and every document framed in it) has `MAX_WORKERS` slots. A worker holds
//! one from `new Worker` until the embedder confirms it is over (`worker_closed`,
//! `worker_failed`), also after it was stopped; the stop notices of every document of the
//! tab, also of frames that are gone, wait in the tab's shared list for `take_worker_stops`.

use super::Page;
use crate::script::natives_worker::{self as natives_clone, Channel, Outgoing, MAX_FLIGHT_BYTES, MAX_QUEUED};
pub(crate) use ports::Loc;
use crate::script::StopHandle;
pub use crate::worker::WorkerError;
use crate::worker::WorkerStart;
use crate::worker::CloneData;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU32, Ordering};

/// The tab's router for MessagePort messages.
#[path = "page_ports.rs"]
mod ports;

/// Names a worker in the `Page` methods (unique in the process).
pub type WorkerId = u32;

/// Workers one tab (a page and the documents framed in it) may hold slots for.
pub(crate) const MAX_WORKERS: usize = 16;

static NEXT_WORKER: AtomicU32 = AtomicU32::new(1);

/// What the documents of one tab share about workers.
struct TabWorkers {
    /// The tab's shared counters (`TabShare::held`): the entry is the tab's while they live.
    alive: Weak<Cell<usize>>,
    /// Workers holding a slot: live ones, and stopped ones not confirmed over yet.
    slots: HashSet<WorkerId>,
    /// Stopped workers the embedder has not been told of.
    stops: Vec<WorkerId>,
    /// Where the tab's entangled MessagePorts are.
    ports: ports::Router,
}

thread_local! {
    /// Per tab, by the address of the tab's shared counters (kept from reuse by `alive`).
    static TABS: RefCell<HashMap<usize, TabWorkers>> = RefCell::new(HashMap::new());
}

/// A worker a script asked for. The embedder starts a `WorkerScope` for it with
/// `WorkerRequest::start`, `stop` and a `WorkerEnv`.
#[derive(Clone)]
pub struct WorkerRequest {
    pub id: WorkerId,
    /// The script's absolute address.
    pub url: String,
    /// The script's text when the page already has it (`blob:` and `data:` addresses);
    /// `None`: the embedder fetches `url` (same-origin `http(s)`, a script MIME type).
    pub source: Option<String>,
    pub module: bool,
    pub name: String,
    /// The owner document's origin ("null" for an opaque one, and for `data:` workers).
    pub origin: String,
    /// The owner document's address (referrer, cookies, site of the fetch).
    pub document_url: String,
    /// Stops the worker's script; the page raises it on `terminate()` and when it goes away.
    pub stop: StopHandle,
    /// The tab's `ImageBitmap` budget, which the worker's bitmaps count against.
    pub bitmaps: crate::worker::BitmapShare,
}

impl WorkerRequest {
    /// What the worker starts from: `url` is the script's final address (after redirects),
    /// `source` its text.
    pub fn start(&self, url: String, source: String) -> WorkerStart {
        WorkerStart { id: self.id, url, source, module: self.module, name: self.name.clone(), origin: self.origin.clone(), bitmaps: self.bitmaps.clone() }
    }
}

impl std::fmt::Debug for WorkerRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkerRequest").field("id", &self.id).field("url", &self.url).field("module", &self.module).field("name", &self.name).finish()
    }
}

/// Something that happened to a worker, for its `Worker` object.
pub(crate) enum OwnerEvent {
    Message(CloneData),
    Error(WorkerError),
    /// Its script could not be loaded.
    Failed(String),
}

#[derive(Default)]
pub(crate) struct PageWorkers {
    requests: Vec<WorkerRequest>,
    posts: Vec<(WorkerId, Outgoing)>,
    /// Per worker: messages in `posts` and their bytes.
    queued: HashMap<WorkerId, (usize, usize)>,
    /// This document's live workers and their stop handles.
    live: HashMap<WorkerId, StopHandle>,
    /// Workers that ended by themselves, for script to forget (`workerEnded`).
    ended: Vec<WorkerId>,
}

impl Page {
    /// The tab's worker state (None while the thread is being torn down).
    fn with_tab<R>(&self, f: impl FnOnce(&mut TabWorkers) -> R) -> Option<R> {
        let held = &self.blob.share.held;
        let k = Rc::as_ptr(held) as usize;
        TABS.try_with(|t| {
            let mut t = t.try_borrow_mut().ok()?;
            if !t.contains_key(&k) {
                t.retain(|_, e| e.alive.strong_count() > 0);
                t.insert(k, TabWorkers { alive: Rc::downgrade(held), slots: HashSet::new(), stops: Vec::new(), ports: ports::Router::default() });
            }
            t.get_mut(&k).map(f)
        })
        .ok()
        .flatten()
    }

    /// `new Worker`, once script resolved and checked the address: registers the worker and
    /// leaves its request for the embedder. Err: the name and text of the exception.
    pub(crate) fn worker_add(&mut self, url: String, source: Option<String>, module: bool, name: String, origin: String) -> Result<WorkerId, (&'static str, String)> {
        let id = NEXT_WORKER.fetch_add(1, Ordering::Relaxed);
        let room = self.with_tab(|t| {
            if t.slots.len() >= MAX_WORKERS {
                return false;
            }
            t.slots.insert(id);
            true
        });
        if room != Some(true) {
            return Err(("QuotaExceededError", format!("Failed to construct 'Worker': a page may have at most {MAX_WORKERS} workers")));
        }
        let stop = StopHandle::new();
        self.workers.live.insert(id, stop.clone());
        let document_url = self.url.clone();
        let bitmaps = self.blob.share.bitmaps.clone();
        self.workers.requests.push(WorkerRequest { id, url, source, module, name, origin, document_url, stop, bitmaps });
        Ok(id)
    }

    /// Bytes a message to live worker `id` may still have, or the text of the
    /// `QuotaExceededError` (None: the worker is over for this document).
    pub(crate) fn worker_room(&self, id: WorkerId) -> Option<Result<usize, String>> {
        if !self.workers.live.contains_key(&id) {
            return None;
        }
        let (n, bytes) = self.workers.queued.get(&id).copied().unwrap_or((0, 0));
        Some(if n >= MAX_QUEUED || bytes >= MAX_FLIGHT_BYTES {
            Err(format!("Failed to execute 'postMessage': the messages waiting for this worker would hold more than {MAX_FLIGHT_BYTES} bytes or {MAX_QUEUED} messages."))
        } else {
            Ok(MAX_FLIGHT_BYTES - bytes)
        })
    }

    /// `worker.postMessage` (the room was checked) from the document whose port key is
    /// `from`: a message for the embedder to carry, in order. One for a worker that is over
    /// is dropped (its modules unparked, the partners of its ports told).
    pub(crate) fn worker_post(&mut self, id: WorkerId, data: CloneData, from: u32) {
        self.port_note(&data, Loc::Worker(id), Loc::Doc(from));
        if !self.workers.live.contains_key(&id) {
            self.port_orphan(Loc::Doc(from), data);
            return;
        }
        let q = self.workers.queued.entry(id).or_insert((0, 0));
        q.0 += 1;
        q.1 += data.byte_size();
        self.workers.posts.push((id, data));
    }

    /// A message for a port in live worker `id` of this document, from the tab's router. Given
    /// back if the worker is over or has no room for it.
    fn worker_forward(&mut self, id: WorkerId, data: CloneData) -> Option<CloneData> {
        match self.worker_room(id) {
            Some(Ok(room)) if data.byte_size() <= room => {
                let q = self.workers.queued.entry(id).or_insert((0, 0));
                q.0 += 1;
                q.1 += data.byte_size();
                self.workers.posts.push((id, data));
                None
            }
            _ => Some(data),
        }
    }

    /// The worker is over for this document. `stop`: its script is stopped and the
    /// embedder told (`take_worker_stops`), unless the embedder never had its request.
    fn worker_gone(&mut self, id: WorkerId, stop: bool) -> bool {
        let Some(h) = self.workers.live.remove(&id) else { return false };
        // (dropped messages unpark their modules)
        self.workers.posts.retain(|p| p.0 != id);
        self.port_forget(Loc::Worker(id));
        self.workers.queued.remove(&id);
        let unseen = match self.workers.requests.iter().position(|r| r.id == id) {
            Some(i) => {
                self.workers.requests.remove(i);
                true
            }
            None => false,
        };
        // stopped first: whatever it parks after this is dropped by its own scope
        if stop {
            h.stop();
        } else {
            self.workers.ended.push(id);
        }
        natives_clone::purge_worker(id);
        self.with_tab(|t| {
            if !stop || unseen {
                t.slots.remove(&id);
            } else {
                t.stops.push(id);
            }
        });
        true
    }

    /// `worker.terminate()`.
    pub(crate) fn worker_terminate(&mut self, id: WorkerId) {
        self.worker_gone(id, true);
    }

    /// Workers that ended by themselves since the last call (script forgets them).
    pub(crate) fn take_workers_ended(&mut self) -> Vec<WorkerId> {
        std::mem::take(&mut self.workers.ended)
    }

    /// The document goes away: its workers stop.
    pub(crate) fn drop_workers(&mut self) {
        if let Some(k) = self.doc_port_key() {
            self.port_forget(Loc::Doc(k));
        }
        let ids: Vec<WorkerId> = self.workers.live.keys().copied().collect();
        for id in ids {
            self.worker_gone(id, true);
        }
        self.workers.requests.clear();
    }

    /// Collects one kind of outgoing item from this page and the documents framed in it.
    fn gather<T>(&mut self, pick: fn(&mut PageWorkers) -> Vec<T>) -> Vec<T> {
        let mut out = Vec::new();
        self.for_each_page(&mut |p| out.extend(pick(&mut p.workers)));
        out
    }

    /// Workers scripts started since the last call (in this page and its frames). For each
    /// the embedder makes a `WorkerScope` on a thread of its own (fetching `url` first when
    /// `source` is `None`; if that fails: `worker_failed`).
    pub fn take_worker_requests(&mut self) -> Vec<WorkerRequest> {
        self.gather(|w| std::mem::take(&mut w.requests))
    }

    /// Messages scripts posted to their workers, in order. One for a worker that has not
    /// started yet is kept by the embedder until it has.
    pub fn take_worker_posts(&mut self) -> Vec<(WorkerId, CloneData)> {
        // messages the documents left for ports in workers go out with these
        self.route_ports();
        self.gather(|w| {
            w.queued.clear();
            std::mem::take(&mut w.posts)
        })
    }

    /// Workers that were stopped (terminated, or their document went away; their stop
    /// handles are raised already), in this tab: the embedder drops their scopes, forgets
    /// what is queued for them and confirms with `worker_closed` once each thread is over.
    pub fn take_worker_stops(&mut self) -> Vec<WorkerId> {
        self.with_tab(|t| std::mem::take(&mut t.stops)).unwrap_or_default()
    }

    /// Workers that are live (in this page and its frames).
    pub fn live_workers(&mut self) -> usize {
        let mut n = 0;
        self.for_each_page(&mut |p| n += p.workers.live.len());
        n
    }

    /// The document (this one or a framed one) that owns worker `id`.
    fn worker_owner(&mut self, id: WorkerId) -> Option<&mut Page> {
        if self.workers.live.contains_key(&id) {
            return Some(self);
        }
        self.frames.values_mut().find_map(|f| f.page.worker_owner(id))
    }

    /// A message the worker posted (`WorkerOutput::posts`): its `message` event, or
    /// `messageerror` if it cannot be rebuilt here.
    pub fn worker_message(&mut self, id: WorkerId, data: CloneData) {
        // a message for a MessagePort: the router knows where that is
        if data.port != 0 {
            if self.with_tab(|t| t.slots.contains(&id)) == Some(true) {
                self.route_port(Loc::Worker(id), data);
            }
            return;
        }
        match self.worker_owner(id) {
            Some(p) => {
                if let Some(k) = p.doc_port_key() {
                    p.port_note(&data, Loc::Doc(k), Loc::Worker(id));
                }
                p.script(|e| {
                    e.state().borrow_mut().clone.receiving = Some(Channel { worker: id, to_worker: false });
                    e.worker_event(id, OwnerEvent::Message(data));
                    e.state().borrow_mut().clone.receiving = None;
                });
            }
            // a worker that was stopped: what it sent is dropped
            None => {
                if self.with_tab(|t| t.slots.contains(&id)) == Some(true) {
                    natives_clone::purge_worker(id);
                }
            }
        }
    }

    /// An error the worker did not handle (`WorkerOutput::errors`): an `ErrorEvent`.
    pub fn worker_error(&mut self, id: WorkerId, error: WorkerError) {
        if let Some(p) = self.worker_owner(id) {
            p.script(|e| e.worker_event(id, OwnerEvent::Error(error)));
        }
    }

    /// The worker is over (`WorkerOutput::closed`, or its thread ended after a stop): its
    /// slot is free again.
    pub fn worker_closed(&mut self, id: WorkerId) {
        if let Some(p) = self.worker_owner(id) {
            p.worker_gone(id, false);
        }
        if self.with_tab(|t| t.slots.remove(&id)) == Some(true) {
            natives_clone::purge_worker(id);
        }
    }

    /// The worker's script could not be loaded: an `error` event, and the worker is over.
    pub fn worker_failed(&mut self, id: WorkerId, reason: &str) {
        if let Some(p) = self.worker_owner(id) {
            p.worker_gone(id, false);
            let reason = reason.to_string();
            p.script(|e| e.worker_event(id, OwnerEvent::Failed(reason)));
        }
        if self.with_tab(|t| t.slots.remove(&id)) == Some(true) {
            natives_clone::purge_worker(id);
        }
    }

    /// The bytes and type a `blob:` address names for this document (its registry, then the
    /// same-origin documents it may read), for the embedder to answer a worker's
    /// `importScripts`, module imports and `fetch` of addresses its owner minted.
    pub fn blob_bytes(&self, url: &str) -> Option<(Vec<u8>, String)> {
        let e = self.find_blob(url)?;
        Some((e.bytes().to_vec(), e.mime.clone()))
    }

    /// `blob_bytes` as the document that owns worker `id` resolves it (a worker of a framed
    /// document reads its own document's addresses).
    pub fn worker_blob_bytes(&mut self, id: WorkerId, url: &str) -> Option<(Vec<u8>, String)> {
        self.worker_owner(id)?.blob_bytes(url)
    }

    /// The size of what `worker_blob_bytes` would give, without copying anything.
    pub fn worker_blob_len(&mut self, id: WorkerId, url: &str) -> Option<usize> {
        Some(self.worker_owner(id)?.find_blob(url)?.bytes().len())
    }
}
