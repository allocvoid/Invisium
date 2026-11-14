//! `blob:` addresses and `<a download>`.
//!
//! `URL.createObjectURL` registers a blob in its document's registry under a fresh address;
//! the registry dies with the document. Bytes a page made live in a reference-counted store
//! (`Held`): an address, a load in flight or nothing at all keeps them, so revoking the last
//! address frees them. Everything that loads an address resolves it when the load STARTS
//! (`fetch`, setting `src`, inserting the element, `a.click()`) and answers it later, on the
//! page's next `pump`, as a network load would be; the embedder is never asked for a `blob:`
//! address. Images are handed to the embedder with a shared handle on their bytes, only to be
//! decoded, and only a few at a time. The bounds (bytes, addresses, decodes, pixels, frames)
//! are the tab's, shared by every document in it (`TabShare`), and one `pump` answers a
//! bounded amount of every kind of load.
//!
//! A document may resolve addresses of its own registry, of the document it is framed in and
//! of the documents in its frames, when those have its origin. A document with an opaque
//! origin (a sandboxed frame without `allow-same-origin`, or an address without a host)
//! matches no other document, not even another opaque one.

use super::{decode_text, FetchResult, Page, PageAction, PickedFile, ResKind, ResourceRequest, ScriptFetch};
use crate::dom::NodeId;
use crate::script::{ConsoleLevel, ConsoleMessage};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};

/// Live addresses one tab (a document and every document framed in it) may hold.
pub(crate) const MAX_BLOB_URLS: usize = 10_000;
/// Bytes the scripts of one tab may hand to the engine for their addresses, all together.
pub(crate) const MAX_HELD_BYTES: usize = 512 << 20;
/// Images of `blob:` addresses the embedder decodes at once for one tab.
const MAX_IMAGE_DECODES: usize = 4;
/// Loads of `blob:` addresses (of every kind) answered per `pump`, and the bytes they may
/// hand over together; what does not fit waits for the next `pump`. The first load of a
/// `pump` always goes, so a single large one is never stuck.
const LOADS_PER_PUMP: usize = 32;
const BYTES_PER_PUMP: usize = 64 << 20;
const FRAMES_PER_PUMP: usize = 4;
/// The largest `blob:` content used as a script, stylesheet, font or frame document (the
/// page parses those on its own thread).
pub(crate) const MAX_PARSED_BLOB: usize = 32 << 20;
/// The largest `blob:` image handed to the embedder for decoding.
pub(crate) const MAX_BLOB_IMAGE: usize = 64 << 20;
/// Addresses pinned by element changes within one script task (see `BlobState::pins`).
const MAX_PINS: usize = 1024;

/// What one tab (a top document and every document framed in it, at any depth) uses of the
/// bounded things, counted together: a framed document gets its parent's counters when it is
/// installed, so a page cannot multiply its limits by making frames.
#[derive(Clone, Default)]
pub(crate) struct TabShare {
    /// Bytes script made and gave an address (`Held`).
    pub held: Rc<Cell<usize>>,
    /// Live `blob:` addresses.
    pub urls: Rc<Cell<usize>>,
    /// `blob:` images out with the embedder for decoding.
    pub decodes: Rc<Cell<usize>>,
    /// Decoded pixels kept for `drawImage`.
    pub pixels: Rc<Cell<usize>>,
    /// Frame documents installed.
    pub frames: Rc<Cell<usize>>,
}

/// One unit of a shared count, given back when dropped.
pub(crate) struct Counted(Rc<Cell<usize>>);

impl Counted {
    pub fn new(c: &Rc<Cell<usize>>) -> Counted {
        c.set(c.get() + 1);
        Counted(c.clone())
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.set(self.0.get().saturating_sub(1));
    }
}

/// Bytes a page's script made and gave an address. Counted against the tab's
/// `MAX_HELD_BYTES` for as long as anything holds them.
pub(crate) struct Held {
    bytes: Vec<u8>,
    total: Rc<Cell<usize>>,
}

impl Drop for Held {
    fn drop(&mut self) {
        self.total.set(self.total.get().saturating_sub(self.bytes.len()));
    }
}

#[derive(Clone)]
enum Source {
    Picked(Rc<PickedFile>),
    Held(Rc<Held>),
}

/// What an address names: a byte range of a picked file or of held bytes, and its type.
/// Cloning shares the bytes.
#[derive(Clone)]
pub(crate) struct BlobEntry {
    src: Source,
    start: usize,
    end: usize,
    pub mime: String,
}

impl BlobEntry {
    pub fn picked(file: Rc<PickedFile>, start: usize, end: usize, mime: String) -> BlobEntry {
        BlobEntry { src: Source::Picked(file), start, end: end.max(start), mime }
    }

    pub fn bytes(&self) -> &[u8] {
        let all: &[u8] = match &self.src {
            Source::Picked(f) => &f.bytes,
            Source::Held(h) => &h.bytes,
        };
        let a = self.start.min(all.len());
        &all[a..self.end.clamp(a, all.len())]
    }
}

/// The content of a `blob:` address that a page resolved itself, shared with its registry
/// (nothing is copied until the embedder reads it).
#[derive(Clone)]
pub struct LocalBody(pub(crate) BlobEntry);

impl LocalBody {
    pub fn bytes(&self) -> &[u8] {
        self.0.bytes()
    }

    pub fn mime(&self) -> &str {
        &self.0.mime
    }
}

impl std::ops::Deref for LocalBody {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        self.0.bytes()
    }
}

impl std::fmt::Debug for LocalBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "LocalBody({} bytes, {:?})", self.bytes().len(), self.mime())
    }
}

impl PartialEq for LocalBody {
    fn eq(&self, other: &Self) -> bool {
        self.bytes() == other.bytes() && self.mime() == other.mime()
    }
}

/// One document's addresses. Its count of live addresses is the tab's (`TabShare::urls`):
/// `len` answers for the whole tab, which is what the limit is checked against;
/// `is_empty` and lookups are this document's own.
pub(crate) struct BlobMap {
    map: HashMap<String, BlobEntry>,
    count: Rc<Cell<usize>>,
}

impl BlobMap {
    fn new(count: Rc<Cell<usize>>) -> BlobMap {
        BlobMap { map: HashMap::new(), count }
    }

    /// Live addresses in the whole tab.
    pub fn len(&self) -> usize {
        self.count.get()
    }

    /// This document has no address.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn get(&self, k: &str) -> Option<&BlobEntry> {
        self.map.get(k)
    }

    pub fn insert(&mut self, k: String, e: BlobEntry) -> Option<BlobEntry> {
        let old = self.map.insert(k, e);
        if old.is_none() {
            self.count.set(self.count.get() + 1);
        }
        old
    }

    pub fn remove(&mut self, k: &str) -> Option<BlobEntry> {
        let r = self.map.remove(k);
        if r.is_some() {
            self.count.set(self.count.get().saturating_sub(1));
        }
        r
    }
}

impl Drop for BlobMap {
    fn drop(&mut self) {
        self.count.set(self.count.get().saturating_sub(self.map.len()));
    }
}

pub(crate) type Registry = Rc<RefCell<BlobMap>>;

/// Frames of `blob:` addresses waiting for the next `pump`: one entry per element (a later
/// address for the same element replaces the earlier one), answered oldest first.
#[derive(Default)]
pub(crate) struct FrameQueue {
    map: HashMap<NodeId, (u64, String, Option<BlobEntry>)>,
    seq: u64,
}

impl FrameQueue {
    pub fn push(&mut self, node: NodeId, url: String, found: Option<BlobEntry>) {
        self.seq += 1;
        self.map.insert(node, (self.seq, url, found));
    }

    pub fn remove(&mut self, node: NodeId) {
        self.map.remove(&node);
    }

    pub fn contains(&self, node: NodeId) -> bool {
        self.map.contains_key(&node)
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// The oldest entry (the queue is bounded by the frame limit, so a scan is cheap).
    fn pop(&mut self) -> Option<(NodeId, String, Option<BlobEntry>)> {
        let node = *self.map.iter().min_by_key(|e| e.1 .0)?.0;
        self.map.remove(&node).map(|(_, url, found)| (node, url, found))
    }

    fn front_len(&self) -> usize {
        self.map.values().min_by_key(|e| e.0).and_then(|e| e.2.as_ref()).map_or(0, |e| e.bytes().len())
    }
}

/// A page's `blob:` state.
pub(crate) struct BlobState {
    pub registry: Registry,
    /// The registry of the document this one is framed in, and that document's origin
    /// (`None`: opaque).
    pub parent: Option<(Registry, Option<String>)>,
    /// This document's origin is opaque whatever its address says (a sandboxed frame).
    pub opaque: bool,
    /// The tab's counters (shared with every document of the tab).
    pub share: TabShare,
    /// Held bytes by id (script's blobs remember the id to reuse them).
    held: HashMap<u32, Weak<Held>>,
    next_held: u32,
    prune_at: usize,
    /// Element loads of `blob:` addresses, resolved when they started, for the next `pump`.
    pub loads: VecDeque<(ResourceRequest, Option<BlobEntry>)>,
    /// Resolved images waiting for a decode slot, and the addresses being decoded (each
    /// holding one of the tab's decode slots).
    images_wait: VecDeque<ResourceRequest>,
    images_out: HashMap<String, Counted>,
    /// Script requests, resolved when script made them (by request id until the effects of
    /// that script task are applied).
    pub fetches: VecDeque<(ScriptFetch, Option<BlobEntry>)>,
    pub resolved: HashMap<u32, Option<BlobEntry>>,
    pub frames: FrameQueue,
    /// Addresses named by elements that script changed or inserted, resolved at that moment:
    /// the loads those changes start (when the task's effects are applied) use these, so an
    /// address revoked later in the same task still loads.
    pub pins: Vec<(String, BlobEntry)>,
}

impl Default for BlobState {
    fn default() -> Self {
        let share = TabShare::default();
        BlobState {
            registry: Rc::new(RefCell::new(BlobMap::new(share.urls.clone()))),
            parent: None,
            opaque: false,
            share,
            held: HashMap::new(),
            next_held: 1,
            prune_at: 64,
            loads: VecDeque::new(),
            images_wait: VecDeque::new(),
            images_out: HashMap::new(),
            fetches: VecDeque::new(),
            resolved: HashMap::new(),
            frames: FrameQueue::default(),
            pins: Vec::new(),
        }
    }
}

impl BlobState {
    /// Count this (new, still empty) document's use against `share`, a tab's counters.
    pub fn join_tab(&mut self, share: TabShare) {
        self.registry = Rc::new(RefCell::new(BlobMap::new(share.urls.clone())));
        self.share = share;
    }

    /// Bytes script may still hand over.
    pub fn room(&self) -> usize {
        MAX_HELD_BYTES.saturating_sub(self.share.held.get())
    }

    /// Keep `bytes` (already checked against `room`); returns their id and an entry for them.
    pub fn hold(&mut self, bytes: Vec<u8>, mime: String) -> (u32, BlobEntry) {
        if self.held.len() >= self.prune_at {
            self.held.retain(|_, w| w.strong_count() > 0);
            self.prune_at = (self.held.len() * 2).max(64);
        }
        self.share.held.set(self.share.held.get() + bytes.len());
        let end = bytes.len();
        let h = Rc::new(Held { bytes, total: self.share.held.clone() });
        let id = self.next_held;
        self.next_held = self.next_held.wrapping_add(1).max(1);
        self.held.insert(id, Rc::downgrade(&h));
        (id, BlobEntry { src: Source::Held(h), start: 0, end, mime })
    }

    /// An entry for held bytes that are still alive.
    pub fn held_entry(&self, id: u32, mime: String) -> Option<BlobEntry> {
        let h = self.held.get(&id)?.upgrade()?;
        let end = h.bytes.len();
        Some(BlobEntry { src: Source::Held(h), start: 0, end, mime })
    }

    /// Bytes held for this document's tab right now (for tests).
    #[cfg(test)]
    pub fn held_bytes(&self) -> usize {
        self.share.held.get()
    }

    /// Something is queued that the next `pump` would do.
    pub fn work_pending(&self) -> bool {
        !self.loads.is_empty() || !self.fetches.is_empty() || !self.frames.is_empty() || (!self.images_wait.is_empty() && self.share.decodes.get() < MAX_IMAGE_DECODES)
    }

    /// Loads waiting to be answered (for `frames_loading`).
    pub fn loading(&self) -> usize {
        self.loads.len() + self.fetches.len() + self.frames.len() + self.images_wait.len() + self.images_out.len()
    }
}

pub(crate) fn is_blob(url: &str) -> bool {
    url.as_bytes().get(..5).is_some_and(|b| b.eq_ignore_ascii_case(b"blob:"))
}

fn key(url: &str) -> &str {
    url.split('#').next().unwrap_or("")
}

/// A random version-4 UUID, from 16 random bytes.
pub(crate) fn uuid(mut b: Vec<u8>) -> String {
    b.resize(16, 0);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32])
}

/// The charset parameter of a MIME type, if it names one.
fn charset(mime: &str) -> Option<&str> {
    let low = mime.to_ascii_lowercase().find("charset=")?;
    Some(mime.get(low + 8..)?.split(';').next().unwrap_or("").trim_matches(|c: char| c == '"' || c == ' '))
}

impl Page {
    /// This document's origin for `blob:` purposes; `None` if it is opaque.
    pub(crate) fn blob_origin(&self) -> Option<String> {
        if self.blob.opaque {
            return None;
        }
        Some(self.origin()).filter(|o| o != "null")
    }

    /// The blob an address names, as this document may see it (see the module comment).
    pub(crate) fn find_blob(&self, url: &str) -> Option<BlobEntry> {
        let k = key(url);
        if let Some(e) = self.blob.registry.borrow().get(k) {
            return Some(e.clone());
        }
        let mine = self.blob_origin()?;
        if let Some((reg, Some(origin))) = &self.blob.parent {
            if *origin == mine {
                if let Some(e) = reg.borrow().get(k) {
                    return Some(e.clone());
                }
            }
        }
        self.frames.values().filter(|f| f.page.blob_origin().as_deref() == Some(mine.as_str())).find_map(|f| f.page.blob.registry.borrow().get(k).cloned())
    }

    /// The blob an element load of `url` that starts now uses: what the address named when
    /// script pointed the element at it in this task, else what it names now.
    pub(crate) fn blob_for_load(&self, url: &str) -> Option<BlobEntry> {
        let k = key(url);
        match self.blob.pins.iter().rev().find(|p| p.0 == k) {
            Some(p) => Some(p.1.clone()),
            None => self.find_blob(url),
        }
    }

    /// Could any address resolve here (a quick test before walking inserted subtrees)?
    pub(crate) fn blobs_reachable(&self) -> bool {
        !self.blob.registry.borrow().is_empty() || self.blob.parent.as_ref().is_some_and(|p| !p.0.borrow().is_empty()) || !self.frames.is_empty()
    }

    /// Script pointed an element at `url` (or inserted one that names it).
    pub(crate) fn pin_blob(&mut self, url: &str) {
        if self.blob.pins.len() >= MAX_PINS || self.blob.pins.iter().any(|p| p.0 == key(url)) {
            return;
        }
        if let Some(e) = self.find_blob(url) {
            self.blob.pins.push((key(url).to_string(), e));
        }
    }

    /// Answer the loads of `blob:` addresses asked for since the last call (within the
    /// per-pump bounds). Returns true if there were any.
    pub(crate) fn serve_blobs(&mut self) -> bool {
        let mut did = false;
        // every kind of load shares one budget per pump: (loads answered, bytes handed over)
        let mut budget = (0usize, 0usize);
        let fits = |b: (usize, usize), len: usize| b.0 == 0 || (b.0 < LOADS_PER_PUMP && b.1 + len <= BYTES_PER_PUMP);
        loop {
            let len = match self.blob.loads.front() {
                None => break,
                // an image is only handed on (its bytes are not touched here)
                Some((r, found)) => match found {
                    Some(e) if r.kind != ResKind::Image && e.bytes().len() <= MAX_PARSED_BLOB => e.bytes().len(),
                    _ => 0,
                },
            };
            if !fits(budget, len) {
                break;
            }
            let Some((r, found)) = self.blob.loads.pop_front() else { break };
            budget = (budget.0 + 1, budget.1 + len);
            did = true;
            // what the page would parse on its own thread has a size bound; images are
            // bounded by what the decoder is given
            let limit = if r.kind == ResKind::Image { MAX_BLOB_IMAGE } else { MAX_PARSED_BLOB };
            let found = found.filter(|e| e.bytes().len() <= limit);
            match (r.kind, found) {
                (ResKind::Image, Some(e)) => self.blob.images_wait.push_back(ResourceRequest { local: Some(LocalBody(e)), ..r }),
                (ResKind::Image, None) => self.image_failed(&r.url),
                (ResKind::Stylesheet, Some(e)) => {
                    let css = decode_text(e.bytes(), Some(charset(&e.mime).unwrap_or("utf-8")));
                    self.stylesheet_loaded(r.id, &css);
                }
                (ResKind::Script, Some(e)) => {
                    let js = decode_text(e.bytes(), Some(charset(&e.mime).unwrap_or("utf-8")));
                    self.script_loaded(r.id, &js);
                }
                (ResKind::Font, Some(e)) => match self.fonts.clone() {
                    Some(fonts) => match fonts.try_borrow_mut() {
                        Ok(mut f) => {
                            self.font_loaded(r.id, e.bytes(), &mut f);
                        }
                        Err(_) => self.resource_failed(r.id),
                    },
                    None => self.resource_failed(r.id),
                },
                (_, None) => self.resource_failed(r.id),
            }
        }
        did |= self.hand_out_images();
        loop {
            let Some((_, found)) = self.blob.fetches.front() else { break };
            if !fits(budget, found.as_ref().map_or(0, |e| e.bytes().len())) {
                break;
            }
            let Some((f, found)) = self.blob.fetches.pop_front() else { break };
            budget.0 += 1;
            did = true;
            let result = found.map(|e| {
                let body = e.bytes().to_vec();
                budget.1 += body.len();
                let mut headers = Vec::new();
                if !e.mime.is_empty() {
                    headers.push(("content-type".to_string(), e.mime.clone()));
                }
                headers.push(("content-length".to_string(), body.len().to_string()));
                FetchResult { status: 200, url: f.url.clone(), headers, body }
            });
            self.fetch_done(f.id, result);
        }
        for _ in 0..FRAMES_PER_PUMP {
            let len = self.blob.frames.front_len();
            if self.blob.frames.is_empty() || !fits(budget, len.min(MAX_PARSED_BLOB + 1)) {
                break;
            }
            let Some((node, url, found)) = self.blob.frames.pop() else { break };
            budget = (budget.0 + 1, budget.1 + len.min(MAX_PARSED_BLOB + 1));
            did = true;
            match found.filter(|e| e.bytes().len() <= MAX_PARSED_BLOB) {
                Some(e) => {
                    let text = decode_text(e.bytes(), charset(&e.mime));
                    let mime = e.mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
                    let html = if mime.is_empty() || mime == "text/html" || mime == "application/xhtml+xml" {
                        text
                    } else if mime.starts_with("text/") {
                        format!("<pre>{}</pre>", text.replace('&', "&amp;").replace('<', "&lt;"))
                    } else {
                        String::new()
                    };
                    self.install_frame(node, &url, &html, false);
                }
                None => self.frame_failed(node),
            }
        }
        did
    }

    /// Hand resolved images to the embedder while the tab has fewer than `MAX_IMAGE_DECODES`
    /// out (the other documents of the tab take theirs on their own `pump`).
    fn hand_out_images(&mut self) -> bool {
        let mut did = false;
        while self.blob.share.decodes.get() < MAX_IMAGE_DECODES {
            let Some(r) = self.blob.images_wait.pop_front() else { break };
            let slot = Counted::new(&self.blob.share.decodes);
            // the same address twice in one document is one decode (`requested_images`)
            self.blob.images_out.insert(r.url.clone(), slot);
            self.requests.push(r);
            did = true;
        }
        did
    }

    /// The embedder answered an image request (decoded or failed): a `blob:` image frees its
    /// decode slot for the next one.
    pub(crate) fn image_answered(&mut self, url: &str) {
        if self.blob.images_out.remove(url).is_some() {
            self.hand_out_images();
        }
    }

    /// What activating a link to `url` with a `download` attribute (`name`) does. `user`: the
    /// activation is the user's own click or happens while a user input event is handled;
    /// otherwise a user input must have reached this document within the last 5 seconds.
    /// `Err` carries the console message of a download that was refused.
    pub(crate) fn link_download(&mut self, url: String, name: String, new_tab: bool, now: f64, user: bool) -> Result<PageAction, String> {
        super::downloads::link_download(self, url, name, new_tab, now, user)
    }

    /// What the page hands the embedder: a navigation or submission to a `blob:` address
    /// never leaves the engine (the embedder would treat it as a network address). It is
    /// refused with a console line, and the embedder shows the notice.
    pub(crate) fn outgoing(&mut self, a: PageAction) -> PageAction {
        match &a {
            PageAction::Navigate { url, .. } | PageAction::Submit { url, .. } if is_blob(url.trim_start()) => {
                let text = format!("Navigation to {url} refused: cannot open an object address yet");
                if self.console.len() < 5000 {
                    self.console.push(ConsoleMessage { level: ConsoleLevel::Warn, text });
                }
                PageAction::Notice("Cannot open an object address yet".to_string())
            }
            _ => a,
        }
    }

    /// `link_download` for a click the engine handles itself; a refusal goes to the console.
    pub(crate) fn click_download(&mut self, url: String, name: String, new_tab: bool) -> PageAction {
        let now = self.clock_ms;
        // with script, dispatching the click already counted it as the user's input (and a
        // listener may have used it up); without, this click is that input
        if self.script.is_none() {
            self.dl.user_input(now);
        }
        match self.link_download(url, name, new_tab, now, true) {
            Ok(a) => a,
            Err(text) => {
                self.console.push(ConsoleMessage { level: ConsoleLevel::Warn, text });
                PageAction::None
            }
        }
    }
}
