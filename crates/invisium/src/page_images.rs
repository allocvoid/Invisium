//! Image elements as script sees them: `load` / `error`, `complete`, the natural size, and the
//! pixels `drawImage` may read.
//!
//! An `<img>` (or `<input type=image>`) starts loading when it gets an address (`src` or
//! `srcset`), in the document or not. Its outcome is queued and told to script as a task on
//! the next `pump`, never inside the setter; an outcome for an address the element no longer
//! has is dropped (a changed `src` cancels the earlier one). An element that never had an
//! address hears nothing.

use super::blobs::{is_blob, TabShare};
use super::Page;
use crate::dom::NodeId;
use crate::paint::PaintImage;
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

pub(crate) const PENDING: u8 = 1;
pub(crate) const LOADED: u8 = 2;
pub(crate) const BROKEN: u8 = 3;
/// Decoded pixels a page keeps for `drawImage`, all together.
const PIXEL_BUDGET: usize = 64 << 20;

/// `error` events one element may hear per second; more wait for the next second (a page
/// whose `onerror` sets another address that fails cannot make the browser spin).
const ERRORS_PER_SECOND: u32 = 10;
/// How long a failed address fails at once for other loads before it is tried again.
const FAILED_FOR_MS: f64 = 1000.0;

/// What one element is loading and how that went. `seq` numbers its loads: an outcome is told
/// only for the element's latest load.
pub(crate) struct ImgLoad {
    pub url: String,
    pub state: u8,
    pub size: (f32, f32),
    pub seq: u64,
}

#[derive(Default)]
pub(crate) struct ImgState {
    pub loads: HashMap<NodeId, ImgLoad>,
    next_seq: u64,
    /// Outcomes to tell script on the next `pump`: (element, its load then, loaded).
    pub events: Vec<(NodeId, u64, bool)>,
    /// `error` events held back by the per-element limit: (when, element, its load then).
    deferred: Vec<(f64, NodeId, u64)>,
    /// Per element: the start of its current one-second window and the errors told in it.
    errors: HashMap<NodeId, (f64, u32)>,
    /// Script is setting an element's address (a new load even if it names the same one).
    restart: bool,
    /// Image requests by id (to map a `resource_failed` back to its address).
    pub reqs: HashMap<u32, String>,
    /// Addresses that could not be had, and when: other loads of them fail at once for a
    /// short while, then they are tried again.
    failed: HashMap<String, f64>,
    /// Decoded pixels of images the page may read, oldest first; their size, and the size of
    /// what the whole tab keeps (`TabShare::pixels`).
    pixels: HashMap<String, Rc<(u32, u32, Vec<u8>)>>,
    order: VecDeque<String>,
    pixel_bytes: usize,
    tab_pixels: Rc<Cell<usize>>,
}

impl ImgState {
    /// Images whose pixels this document keeps (for tests).
    #[cfg(test)]
    pub fn pixels_len(&self) -> usize {
        self.pixels.len()
    }

    /// Count this (new) document's pixels against its tab's budget.
    pub fn join_tab(&mut self, share: &TabShare) {
        self.tab_pixels.set(self.tab_pixels.get().saturating_sub(self.pixel_bytes));
        self.tab_pixels = share.pixels.clone();
        self.tab_pixels.set(self.tab_pixels.get() + self.pixel_bytes);
    }
}

impl Drop for ImgState {
    fn drop(&mut self) {
        self.tab_pixels.set(self.tab_pixels.get().saturating_sub(self.pixel_bytes));
    }
}

impl Page {
    /// An image element was found, inserted or given another address. `named`: it has a
    /// `src` or `srcset` attribute; `abs`: the address that gives, if any is usable.
    pub(crate) fn image_source(&mut self, n: NodeId, named: bool, abs: Option<String>) {
        if !named {
            self.img.loads.remove(&n);
            return;
        }
        let Some(url) = abs else {
            if self.img.loads.get(&n).is_some_and(|l| l.url.is_empty()) {
                return; // already broken for the same reason
            }
            self.new_load(n, String::new());
            self.image_settled(n, None);
            return;
        };
        let retry = self.img.restart && self.img.loads.get(&n).is_some_and(|l| l.state == BROKEN);
        if !retry && self.img.loads.get(&n).is_some_and(|l| l.url == url) {
            // the same address again (inserted again, or set to what it was while it loads or
            // after it loaded): nothing new
            self.request_image(url, n);
            return;
        }
        self.new_load(n, url.clone());
        let now = self.clock_ms;
        match self.img.failed.get(&url) {
            Some(&t) if now - t < FAILED_FOR_MS && now >= t => {
                self.image_settled(n, None);
                return;
            }
            Some(_) => {
                // failed a while ago: try it again
                self.img.failed.remove(&url);
                self.requested_images.remove(&url);
            }
            None => {}
        }
        if !self.cfg.load_images {
            self.image_settled(n, None);
            return;
        }
        self.request_image(url.clone(), n);
        // decoded before for another element (or an earlier `src`)
        if let Some(img) = self.bg_images.get(&url).copied() {
            self.image_settled(n, Some((img.width, img.height)));
        }
    }

    /// Script gave image element `n` an address (or took it away): its load starts now, so
    /// that `complete`, `decode()` and the address it resolves are right at once.
    pub(crate) fn image_attr_changed(&mut self, n: NodeId) {
        self.img.restart = true;
        self.discover_node(n, false);
        self.img.restart = false;
    }

    /// Element `n` starts loading `url`: a new load, whose outcome replaces any earlier one.
    fn new_load(&mut self, n: NodeId, url: String) {
        self.img.next_seq += 1;
        let seq = self.img.next_seq;
        self.img.loads.insert(n, ImgLoad { url, state: PENDING, size: (0.0, 0.0), seq });
    }

    /// An element's image loaded (with its natural size) or failed: queue the event.
    fn image_settled(&mut self, n: NodeId, size: Option<(f32, f32)>) {
        let Some(l) = self.img.loads.get_mut(&n) else { return };
        if l.state != PENDING {
            return;
        }
        l.state = if size.is_some() { LOADED } else { BROKEN };
        l.size = size.unwrap_or((0.0, 0.0));
        let seq = l.seq;
        if self.cfg.scripting && self.img.events.len() < 10_000 {
            self.img.events.push((n, seq, size.is_some()));
        }
    }

    /// When the next held-back `error` event is due, if any.
    pub(crate) fn image_events_due(&self) -> Option<f64> {
        if !self.img.events.is_empty() {
            return Some(self.clock_ms);
        }
        self.img.deferred.iter().map(|d| d.0).fold(None, |m, t| Some(m.map_or(t, |m: f64| m.min(t))))
    }

    /// Does element `n` show `url` now (or is it an element nobody tracks)?
    pub(crate) fn image_current(&self, n: NodeId, url: &str) -> bool {
        self.img.loads.get(&n).map_or(true, |l| l.url == url)
    }

    /// `image_ready` for the elements that asked for `url`.
    pub(crate) fn images_loaded(&mut self, url: &str, image: PaintImage) {
        self.img.reqs.retain(|_, u| u != url);
        let nodes = self.image_nodes.get(url).cloned().unwrap_or_default();
        for n in nodes {
            if self.image_current(n, url) {
                self.image_settled(n, Some((image.width, image.height)));
            }
        }
    }

    /// An image could not be had (the embedder could not fetch or decode it, or a `blob:`
    /// address named nothing): its elements hear `error`.
    pub fn image_failed(&mut self, url: &str) {
        self.image_answered(url);
        self.img.reqs.retain(|_, u| u != url);
        if self.img.failed.len() >= 10_000 {
            let now = self.clock_ms;
            self.img.failed.retain(|_, t| now - *t < FAILED_FOR_MS && now >= *t);
        }
        if self.img.failed.len() < 10_000 {
            self.img.failed.insert(url.to_string(), self.clock_ms);
        }
        let nodes = self.image_nodes.get(url).cloned().unwrap_or_default();
        for n in nodes {
            if self.image_current(n, url) {
                self.image_settled(n, None);
            }
        }
    }

    /// Tell script the image outcomes queued since the last call. True if any was told.
    pub(crate) fn dispatch_image_events(&mut self) -> bool {
        let events = std::mem::take(&mut self.img.events);
        // a page whose script never ran has nobody to tell (and no engine to start for it)
        if self.script.is_none() {
            self.img.deferred.clear();
            return false;
        }
        let now = self.clock_ms;
        // held-back errors that are due go first, in order
        let mut due = Vec::new();
        if !self.img.deferred.is_empty() {
            let (ready, wait): (Vec<_>, Vec<_>) = std::mem::take(&mut self.img.deferred).into_iter().partition(|d| d.0 <= now);
            self.img.deferred = wait;
            due.extend(ready.into_iter().map(|d| (d.1, d.2, false)));
        }
        if self.img.errors.len() > 4096 {
            self.img.errors.retain(|_, w| now - w.0 < 1000.0);
        }
        let mut told = false;
        for (n, seq, ok) in due.into_iter().chain(events) {
            let current = self.img.loads.get(&n).is_some_and(|l| l.seq == seq);
            if !current || !self.doc.is_valid(n) {
                continue;
            }
            if !ok {
                let w = self.img.errors.entry(n).or_insert((now, 0));
                if now - w.0 >= 1000.0 || now < w.0 {
                    *w = (now, 0);
                }
                if w.1 >= ERRORS_PER_SECOND {
                    let at = w.0 + 1000.0;
                    if self.img.deferred.len() < 10_000 {
                        self.img.deferred.push((at, n, seq));
                    }
                    continue;
                }
                w.1 += 1;
            }
            self.resource_event(n, ok);
            told = true;
        }
        told
    }

    /// The decoded pixels of an image (`width` x `height`, RGBA, top row first), for
    /// `drawImage`. Only images whose bytes the page made itself (`blob:` and `data:`
    /// addresses) are kept: reading another origin's image would read its data.
    pub fn image_pixels(&mut self, url: &str, width: u32, height: u32, rgba: Vec<u8>) {
        let own = is_blob(url) || url.as_bytes().get(..5).is_some_and(|b| b.eq_ignore_ascii_case(b"data:"));
        if !own || rgba.len() != width as usize * height as usize * 4 || rgba.len() > PIXEL_BUDGET || self.img.pixels.contains_key(url) {
            return;
        }
        // the budget is the tab's: this document gives up its oldest pixels to make room, and
        // keeps nothing if the other documents of the tab hold the rest
        let im = &mut self.img;
        while im.tab_pixels.get() + rgba.len() > PIXEL_BUDGET {
            let Some(old) = im.order.pop_front() else { return };
            if let Some(p) = im.pixels.remove(&old) {
                im.pixel_bytes -= p.2.len();
                im.tab_pixels.set(im.tab_pixels.get().saturating_sub(p.2.len()));
            }
        }
        im.pixel_bytes += rgba.len();
        im.tab_pixels.set(im.tab_pixels.get() + rgba.len());
        self.img.order.push_back(url.to_string());
        self.img.pixels.insert(url.to_string(), Rc::new((width, height, rgba)));
    }

    /// The pixels of image element `n` if it has loaded and the page may read them.
    pub(crate) fn element_pixels(&self, n: NodeId) -> Option<Rc<(u32, u32, Vec<u8>)>> {
        let l = self.img.loads.get(&n).filter(|l| l.state == LOADED)?;
        self.img.pixels.get(&l.url).cloned()
    }

    /// Script's view of image element `n`: (state, natural width, natural height, address);
    /// state 0 = no address, 1 = loading, 2 = loaded, 3 = broken.
    pub(crate) fn image_state(&self, n: NodeId) -> (u8, f32, f32, String) {
        match self.img.loads.get(&n) {
            Some(l) => (l.state, l.size.0, l.size.1, l.url.clone()),
            None => (0, 0.0, 0.0, String::new()),
        }
    }
}
