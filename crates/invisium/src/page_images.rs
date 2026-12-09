//! Image elements as script sees them: `load` / `error`, `complete`, the natural size, and the
//! pixels `drawImage` may read.
//!
//! An `<img>` (or `<input type=image>`) starts loading when it gets an address (`src` or
//! `srcset`), in the document or not. Its outcome is queued and told to script as a task on
//! the next `pump`, never inside the setter; an outcome for an address the element no longer
//! has is dropped (a changed `src` cancels the earlier one). An element that never had an
//! address hears nothing.

use super::blobs::{is_blob, TabShare};
use super::frames::origin_of;
use super::{Page, ResKind};
use crate::dom::NodeId;
use crate::paint::PaintImage;
use std::cell::Cell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

pub(crate) const PENDING: u8 = 1;
pub(crate) const LOADED: u8 = 2;
pub(crate) const BROKEN: u8 = 3;
/// Decoded pixels a page keeps for `drawImage`, all together.
const PIXEL_BUDGET: usize = 64 << 20;
/// Addresses one document asks for as CORS requests (`<img crossorigin>`).
const MAX_CORS_URLS: usize = 4096;

/// The decoded pixels of a picture (straight-alpha RGBA8, top row first) and whether the page
/// may read them: `clean` is false for a picture of another origin fetched without that
/// origin's permission (drawing it taints a 2D canvas, WebGL refuses it).
pub(crate) struct Pic {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
    pub clean: bool,
}

/// Is this an address of bytes the page made itself (`blob:`, `data:`)?
pub(crate) fn is_own_address(url: &str) -> bool {
    is_blob(url) || url.as_bytes().get(..5).is_some_and(|b| b.eq_ignore_ascii_case(b"data:"))
}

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
    pixels: HashMap<String, Rc<Pic>>,
    order: VecDeque<String>,
    pixel_bytes: usize,
    tab_pixels: Rc<Cell<usize>>,
    /// Addresses asked for as CORS requests (an element with `crossorigin` named them).
    pub cors_urls: HashSet<String>,
    /// The pixels of the document's live `ImageBitmap`s by id, what they hold, and what all
    /// bitmaps of the tab hold (`TabShare::bitmaps`).
    bitmaps: HashMap<u32, Rc<Pic>>,
    next_bitmap: u32,
    bitmap_bytes: usize,
    tab_bitmaps: crate::worker::BitmapShare,
    /// The element whose load made the request for an address (no one else's: not a CSS
    /// background, not a second element); a lazy element may take its own request back.
    pub(crate) asked_by: HashMap<String, NodeId>,
}

/// Pixels the `ImageBitmap`s of one tab may hold together, and how many it may have.
pub(crate) const BITMAP_BUDGET: usize = 256 << 20;
const MAX_BITMAPS: usize = 65_536;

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
        self.join_bitmaps(&share.bitmaps);
    }

    /// Count this document's (or worker's) bitmaps against the tab's budget `share`.
    pub fn join_bitmaps(&mut self, share: &crate::worker::BitmapShare) {
        self.tab_bitmaps.sub(self.bitmap_bytes);
        self.tab_bitmaps = share.clone();
        self.tab_bitmaps.add(self.bitmap_bytes);
    }

    /// Keep the pixels of a new `ImageBitmap`; `None` if the tab's bitmaps hold too much.
    pub fn add_bitmap(&mut self, pic: Pic) -> Option<u32> {
        let n = pic.px.len();
        if self.bitmaps.len() >= MAX_BITMAPS || !self.tab_bitmaps.try_add(n, BITMAP_BUDGET) {
            return None;
        }
        self.next_bitmap = self.next_bitmap.wrapping_add(1).max(1);
        while self.bitmaps.contains_key(&self.next_bitmap) {
            self.next_bitmap = self.next_bitmap.wrapping_add(1).max(1);
        }
        self.bitmap_bytes += n;
        self.bitmaps.insert(self.next_bitmap, Rc::new(pic));
        Some(self.next_bitmap)
    }

    /// Bytes of pixels a new bitmap may still have (what the tab's budget has room for).
    pub fn bitmap_room(&self) -> usize {
        BITMAP_BUDGET.saturating_sub(self.tab_bitmaps.get())
    }

    /// The pixels of a live bitmap.
    pub fn bitmap(&self, id: u32) -> Option<Rc<Pic>> {
        self.bitmaps.get(&id).cloned()
    }

    /// A bitmap was closed or collected: its pixels go.
    pub fn close_bitmap(&mut self, id: u32) {
        if let Some(p) = self.bitmaps.remove(&id) {
            self.bitmap_bytes -= p.px.len();
            self.tab_bitmaps.sub(p.px.len());
        }
    }

    /// Bytes this document's bitmaps hold (for tests).
    #[cfg(test)]
    pub fn bitmap_bytes(&self) -> usize {
        self.bitmap_bytes
    }
}

impl Drop for ImgState {
    fn drop(&mut self) {
        self.tab_pixels.set(self.tab_pixels.get().saturating_sub(self.pixel_bytes));
        self.tab_bitmaps.sub(self.bitmap_bytes);
    }
}

impl Page {
    /// An image element was found, inserted or given another address. `named`: it has a
    /// `src` or `srcset` attribute; `abs`: the address that gives, if any is usable.
    pub(crate) fn image_source(&mut self, n: NodeId, named: bool, abs: Option<String>) {
        if !named {
            self.img.loads.remove(&n);
            self.lazy_forget(n);
            // no address at all: nothing to wait for, so its alt text shows (unless the engine's
            // `data-src` help is about to load something into it)
            let helped = self.doc.attr(n, crate::atom::a::DATA_SRC).is_some_and(|s| !s.trim().is_empty());
            self.mark_broken(n, !helped);
            return;
        }
        let Some(url) = abs else {
            self.lazy_forget(n);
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
            // after it loaded): nothing new (a load still waiting to come near goes on waiting)
            if !self.lazy_waits(n) {
                self.request_image(url, n);
            }
            return;
        }
        self.new_load(n, url.clone());
        if retry {
            // script set the address of a broken image again: a new attempt, now
            self.img.failed.remove(&url);
            self.requested_images.remove(&url);
        }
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
        // `loading=lazy`: asked for once the element comes near the viewport (page_lazy.rs)
        if self.lazy_defer(n, &url) {
            return;
        }
        self.image_fetch(n, url);
    }

    /// Ask for element `n`'s image at `url` (its load has started, or a lazy one came near).
    pub(crate) fn image_fetch(&mut self, n: NodeId, url: String) {
        if !self.cfg.load_images {
            self.image_settled(n, None);
            return;
        }
        // an element with `crossorigin` asks for another origin's picture as a CORS request
        // (a new one if the address was only had without; that picture stays unreadable)
        let cors = self.image_cors_mode(n).filter(|_| !is_own_address(&url) && self.doc_origin().is_none_or(|o| origin_of(&self.join, &url) != o));
        let fresh = cors.is_some() && !self.img.cors_urls.contains(&url) && self.img.cors_urls.len() < MAX_CORS_URLS;
        if fresh {
            self.img.cors_urls.insert(url.clone());
            self.requested_images.remove(&url);
        }
        let first = !self.requested_images.contains(&url);
        self.request_image(url.clone(), n);
        if first && self.requested_images.contains(&url) {
            self.img.asked_by.insert(url.clone(), n);
        }
        if fresh {
            if let (Some(mode), Some(r)) = (cors, self.requests.iter_mut().rev().find(|r| r.url == url && r.kind == ResKind::Image)) {
                r.cors = Some(mode);
            }
        }
        // decoded before for another element (or an earlier `src`); a CORS load waits for its
        // own answer
        if let Some(img) = self.bg_images.get(&url).copied().filter(|_| !fresh) {
            self.image_settled(n, Some((img.width, img.height)));
        }
    }

    /// The CORS mode an image element's `crossorigin` asks for: 0 = `anonymous` (and any other
    /// value), 1 = `use-credentials`; `None` without the attribute.
    fn image_cors_mode(&self, n: NodeId) -> Option<u8> {
        if self.doc.tag(n) != crate::atom::a::IMG {
            return None;
        }
        let v = self.doc.attr(n, crate::atom::Atom::new("crossorigin"))?;
        Some(u8::from(v.trim().eq_ignore_ascii_case("use-credentials")))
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
        self.mark_broken(n, false);
    }

    /// Tell layout that `<img>` `n` is a failed picture (it shows its `alt` text, or an empty box
    /// of its size) or is not any more (a new load started: back to a picture's box). A change
    /// asks for a partial layout of the element.
    fn mark_broken(&mut self, n: NodeId, broken: bool) {
        if self.doc.tag(n) != crate::atom::a::IMG {
            return;
        }
        let was = self.image_sizes.get(&n) == Some(&crate::layout::BROKEN_IMAGE);
        if broken && !was {
            self.image_sizes.insert(n, crate::layout::BROKEN_IMAGE);
        } else if !broken && was {
            self.image_sizes.remove(&n);
        } else {
            return;
        }
        self.relayout_node(n);
        self.dirty_paint = true;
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
        if size.is_none() {
            self.mark_broken(n, true);
        }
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

    /// This document's origin, or `None` if it is opaque (a sandboxed frame, a `data:` or
    /// other address without a host): then no address on the network is of its origin.
    pub(crate) fn doc_origin(&self) -> Option<String> {
        let o = self.origin();
        (!self.blob.opaque && o != "null").then_some(o)
    }

    /// Do the embedder's scripts and canvases want decoded pixels at all? (Without scripting
    /// nothing can read them; the embedder need not copy them.)
    pub fn wants_image_pixels(&self) -> bool {
        self.cfg.scripting
    }

    /// The decoded pixels of an image (`width` x `height`, RGBA, top row first), for
    /// `drawImage`, patterns, textures and bitmaps, judged by its address alone: the page's
    /// own bytes (`blob:`, `data:`) and its own origin may be read, other origins may not.
    /// An embedder that knows where redirects led uses [`Page::image_pixels_from`].
    pub fn image_pixels(&mut self, url: &str, width: u32, height: u32, rgba: Vec<u8>) {
        self.image_pixels_from(url, None, false, width, height, rgba);
    }

    /// The decoded pixels of the image at `url`, and how they were had: `final_url` is the
    /// address the response came from after redirects (`None`: no redirect, or not fetched);
    /// `cors` says the request was a CORS request the network stack let through (the server
    /// allowed this document). The page may read the pixels if it made the bytes itself, if
    /// the server allowed it, or if every address was of the document's own origin; other
    /// pictures are kept too (they can be drawn), marked as not readable.
    pub fn image_pixels_from(&mut self, url: &str, final_url: Option<&str>, cors: bool, width: u32, height: u32, rgba: Vec<u8>) {
        let need = (width as u64).checked_mul(height as u64).and_then(|n| n.checked_mul(4));
        if !self.cfg.scripting || need != Some(rgba.len() as u64) || rgba.len() > PIXEL_BUDGET {
            return;
        }
        // A CORS answer counts only for a document with a real origin: the request names the
        // document's address origin, and a server allowing that did not allow an opaque one
        // (`Origin: null`), so a sandboxed or `data:` document's CORS pictures stay unreadable.
        let origin = self.doc_origin();
        let clean = is_own_address(url)
            || (cors && origin.is_some() && self.img.cors_urls.contains(url))
            || origin.is_some_and(|o| origin_of(&self.join, url) == o && final_url.is_none_or(|f| origin_of(&self.join, f) == o));
        if let Some(old) = self.img.pixels.get(url) {
            // a readable copy replaces an unreadable one (a CORS answer after a plain one)
            if old.clean || !clean {
                return;
            }
            self.forget_pixels(url);
        }
        // the budget is the tab's: this document gives up its oldest pixels to make room, and
        // keeps nothing if the other documents of the tab hold the rest
        while self.img.tab_pixels.get() + rgba.len() > PIXEL_BUDGET {
            let Some(old) = self.img.order.front().cloned() else { return };
            self.forget_pixels(&old);
        }
        let im = &mut self.img;
        im.pixel_bytes += rgba.len();
        im.tab_pixels.set(im.tab_pixels.get() + rgba.len());
        im.order.push_back(url.to_string());
        im.pixels.insert(url.to_string(), Rc::new(Pic { w: width, h: height, px: rgba, clean }));
    }

    fn forget_pixels(&mut self, url: &str) {
        let im = &mut self.img;
        if im.order.front().is_some_and(|u| u == url) {
            im.order.pop_front();
        } else {
            im.order.retain(|u| u != url);
        }
        if let Some(p) = im.pixels.remove(url) {
            im.pixel_bytes -= p.px.len();
            im.tab_pixels.set(im.tab_pixels.get().saturating_sub(p.px.len()));
        }
    }

    /// The pixels of image element `n` if it has loaded (and they are still kept), with its
    /// natural size (the pixels may be smaller: large pictures are decoded scaled down, and
    /// SVG pictures larger).
    pub(crate) fn element_pixels(&self, n: NodeId) -> Option<(Rc<Pic>, (f32, f32))> {
        let l = self.img.loads.get(&n).filter(|l| l.state == LOADED)?;
        Some((self.img.pixels.get(&l.url).cloned()?, l.size))
    }

    /// Script's view of image element `n`: (state, natural width, natural height, address);
    /// state 0 = no address, 1 = loading, 2 = loaded, 3 = broken.
    pub(crate) fn image_state(&self, n: NodeId) -> (u8, f32, f32, String) {
        match self.img.loads.get(&n) {
            Some(l) => (l.state, l.size.0, l.size.1, l.url.clone()),
            None => (0, 0.0, 0.0, String::new()),
        }
    }

    /// The number of element `n`'s current load (0 without one): a new address, or the same
    /// one tried again, is a new load.
    pub(crate) fn image_load_seq(&self, n: NodeId) -> u64 {
        self.img.loads.get(&n).map_or(0, |l| l.seq)
    }
}

#[cfg(test)]
#[path = "page_images_tests.rs"]
mod tests;
