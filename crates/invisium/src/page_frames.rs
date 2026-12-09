//! Embedded frames (`<iframe>`): a document inside a document.
//!
//! Each frame is a `Page` of its own, owned by the page whose element shows it. The embedder
//! fetches a frame's document like any other resource (`take_frame_requests`, answered with
//! `frame_loaded` or `frame_failed`); everything else happens here: the frame is laid out at
//! the size of its element, its picture is spliced into this page's display list where the
//! element is painted, input over the element goes to it, and its scripts and timers run
//! with this page's. A frame's scripts run in an engine of their own, so documents can only
//! talk to each other with messages, whatever their origins.

use super::{Page, PageAction, PageConfig, PointerButton};
use crate::atom::{a, Atom};
use crate::dom::{NodeId, NO_NODE};
use crate::draw::{Affine, ImageId, Item, Rect, Rgba, NO_RADII};
use crate::layout::NO_BOX;
use crate::paint::PaintImage;
use crate::text::FontSystem;
use std::sync::atomic::{AtomicU32, Ordering};

/// Image ids from here up are not images: the painter draws a frame's element as an image
/// with id `FRAME_IMAGE_BASE + node`, and `splice_frames` replaces that item with the
/// frame's own display list.
pub(crate) const FRAME_IMAGE_BASE: ImageId = 0xF000_0000;
/// Frames one document may hold, how deep they may nest, and how many one tab may hold at
/// all depths together.
pub(crate) const MAX_FRAMES: usize = 32;
const MAX_FRAME_DEPTH: u8 = 4;
pub(crate) const MAX_TAB_FRAMES: usize = 128;
/// Blank frames (no address, or `about:blank`) have budgets of their own, so placeholders do
/// not take the places of frames that show something: a document shows at most this many, a
/// tab four times as many. One costs a `Page` with an empty document and nothing else (no
/// script engine until one of its scripts runs, no request, no pictures).
pub(crate) const MAX_BLANK_FRAMES: usize = 64;
/// The longest `data:` address a frame loads (its document can be no larger), and the bytes
/// of `data:` frame addresses a tab holds at once (asked for or shown).
pub(crate) const MAX_DATA_FRAME: usize = 2 << 20;
pub(crate) const MAX_TAB_DATA_BYTES: usize = 8 << 20;
pub(crate) const MAX_TAB_BLANK_FRAMES: usize = 256;

static NEXT_PAGE_ID: AtomicU32 = AtomicU32::new(1);

pub(crate) fn next_page_id() -> u32 {
    NEXT_PAGE_ID.fetch_add(1, Ordering::Relaxed)
}

/// A frame's document, for the embedder to fetch.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameRequest {
    /// The `<iframe>` element in the page that reported the request.
    pub node: NodeId,
    pub url: String,
    /// A form posted inside the frame: its body and content type (`None` = the default).
    pub body: Option<(Vec<u8>, Option<String>)>,
    /// The serialized origin of the document that started this navigation (`null` if it is
    /// opaque): the embedding document, or the frame's own when its content navigates it.
    pub by: String,
    /// When the frame's own content started it: that document's address (its referrer; empty
    /// for an opaque one) and whether the network stack said it came from a local address.
    /// `None`: the embedding document started it.
    pub from: Option<(String, bool)>,
    /// The referrer policy for this navigation: the `<iframe>`'s own `referrerpolicy`, or that of
    /// the frame's document (or of its link or form) when its content navigates it. `None`: the
    /// policy of the document that reported the request.
    pub referrer_policy: Option<super::ReferrerPolicy>,
}

/// A document framed in a page asked for a new tab (`PageAction::Navigate { new_tab: true }`
/// coming out of `Page::click` and the like): who it was, so the embedder can name it as the
/// navigation's asker (`Page::take_frame_opener`) instead of the tab's document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameOpener {
    /// The address it asked for.
    pub url: String,
    /// Its serialized origin (`null` if opaque).
    pub origin: String,
    /// Its address (the referrer; empty for an opaque document).
    pub address: String,
    /// The network stack said it came from a local address.
    pub local: bool,
    /// The origins of the documents above it, nearest first.
    pub above: Vec<String>,
    /// The policy of its link (or its own).
    pub policy: Option<super::ReferrerPolicy>,
}

/// A message from one document's scripts to another document (see `page_frame_msgs.rs`).
pub(crate) use super::frame_msgs::FrameMsg;
use super::frame_msgs::{is_about_blank, BLANK};

pub(crate) struct Frame {
    pub page: Box<Page>,
    /// The element's `load` event has been sent for this document.
    pub load_told: bool,
    /// The frame's place in the tab's frame count (`TabShare::frames`, or `blank_frames`).
    _slot: super::blobs::Counted,
    /// It shows a blank document (counted apart from the frames that show something).
    pub blank: bool,
}

fn is_http(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

/// `scheme://host[:port]` of an address, as the page's own address parser (`join`) reads it; a
/// `blob:` address has the origin of the address it wraps. Only network schemes have a host
/// origin: every other address (`data:`, `about:`, `file:`, ...) has an opaque one ("null"),
/// so two local files never share anything.
pub(crate) fn origin_of(join: &super::UrlJoin, url: &str) -> String {
    let u = if super::blobs::is_blob(url) { url.get(5..).unwrap_or("") } else { url };
    // the root of the address, in the parser's canonical form: whatever tricks the address
    // plays (`\`, user information, odd case), this is what a request would go to
    let Some(root) = join(u.trim(), "/") else { return "null".to_string() };
    let Some((scheme, rest)) = root.split_once("://") else { return "null".to_string() };
    let scheme = scheme.to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https" | "ws" | "wss" | "ftp") {
        return "null".to_string();
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    // user information is no part of an origin (in canonical form its own `@` are escaped)
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    if host.is_empty() {
        return "null".to_string();
    }
    format!("{scheme}://{}", host.to_ascii_lowercase())
}

fn without_fragment(url: &str) -> &str {
    url.split('#').next().unwrap_or("")
}

fn is_data(url: &str) -> bool {
    url.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("data:"))
}

/// A document's address without its fragment, as a number: what a frame remembers of the
/// documents it is framed in (a `data:` address can be megabytes long).
pub(crate) fn address_hash(url: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    without_fragment(url).hash(&mut h);
    h.finish()
}

/// What `frame_srcs` keeps of a frame's address: the address, or for a `data:` one a hash.
pub(crate) fn src_key(url: &str) -> String {
    if is_data(url) {
        format!("data:#{:x}:{}", address_hash(url), url.len())
    } else {
        url.to_string()
    }
}

/// Bytes of `data:` frame addresses held for a tab (`TabShare::data_frames`), given back when
/// the request or the document that holds them goes.
pub(crate) struct DataCharge(std::rc::Rc<std::cell::Cell<usize>>, usize);

impl DataCharge {
    /// `None` if the tab's budget (`MAX_TAB_DATA_BYTES`) has no room for `n` more bytes.
    pub(crate) fn new(cell: &std::rc::Rc<std::cell::Cell<usize>>, n: usize) -> Option<DataCharge> {
        let now = cell.get();
        if now.saturating_add(n) > MAX_TAB_DATA_BYTES {
            return None;
        }
        cell.set(now + n);
        Some(DataCharge(cell.clone(), n))
    }
}

impl Drop for DataCharge {
    fn drop(&mut self) {
        self.0.set(self.0.get().saturating_sub(self.1));
    }
}

impl Page {
    /// A number that identifies this page object among all pages of the process (frames
    /// included), for routing what the embedder fetched to the page that asked.
    pub fn id(&self) -> u32 {
        self.id
    }

    /// True for a page that is shown inside another page's `<iframe>`.
    pub fn is_frame(&self) -> bool {
        self.frame_depth > 0
    }

    /// The serialized origins of the documents above this one, nearest first (empty for the
    /// tab's own document).
    pub fn above_origins(&self) -> &[String] {
        &self.xdoc.above
    }

    /// The framed document that asked for the new tab at `url` that this page's last action
    /// returned, if a framed one did (else the tab's document asked).
    pub fn take_frame_opener(&mut self, url: &str) -> Option<FrameOpener> {
        self.xdoc.opener.take().filter(|o| o.url == url)
    }

    /// Run `f` on this page and on every page framed in it, at any depth.
    pub fn for_each_page(&mut self, f: &mut dyn FnMut(&mut Page)) {
        f(self);
        for fr in self.frames.values_mut() {
            fr.page.for_each_page(f);
        }
    }

    /// The page with this id: this one or one framed in it.
    pub fn page_by_id(&mut self, id: u32) -> Option<&mut Page> {
        if self.id == id {
            return Some(self);
        }
        self.frames.values_mut().find_map(|fr| fr.page.page_by_id(id))
    }

    /// An `<iframe>` was found, inserted or changed: ask for its document if it has a new one.
    pub(crate) fn discover_frame(&mut self, n: NodeId) {
        if self.frame_depth >= MAX_FRAME_DEPTH {
            return;
        }
        // frames that show something, asked of the embedder and of `blob:` addresses queued here
        // all count; blank frames are counted apart (`MAX_BLANK_FRAMES`)
        let queued = self.blob.frames.contains(n) || self.frame_requests.iter().any(|r| r.node == n);
        let room = self.frames.get(&n).is_some_and(|f| !f.blank) || queued || self.real_frames() + self.frame_requests.len() + self.blob.frames.len() < MAX_FRAMES;
        let blank_room = self.frames.contains_key(&n) || self.frames.len() - self.real_frames() < MAX_BLANK_FRAMES;
        if let Some(doc) = self.doc.attr(n, Atom::new("srcdoc")).map(|s| s.to_string()) {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            doc.hash(&mut h);
            let key = format!("srcdoc:{:x}", h.finish());
            if !room || self.frame_srcs.get(&n) == Some(&key) {
                return;
            }
            self.frame_srcs.insert(n, key);
            self.xdoc.data_held.remove(&n);
            self.blob.frames.remove(n);
            self.frame_requests.retain(|r| r.node != n);
            // an inline document belongs to the page that wrote it
            let (url, local) = (self.url.clone(), self.served_local);
            self.install_frame(n, &url, &doc, local);
            return;
        }
        // no `src`, an empty one or `about:blank`: a blank document (one that is shown already
        // stays when `src` is merely removed, as browsers do; a removed `srcdoc` goes blank)
        let src = self.doc.attr(n, a::SRC).map(|s| s.trim().to_string());
        let blank = match &src {
            None => !self.frame_srcs.get(&n).is_some_and(|k| !k.starts_with("srcdoc:")),
            Some(s) => s.is_empty() || is_about_blank(s),
        };
        if blank {
            if blank_room && self.frame_srcs.get(&n).map(String::as_str) != Some(BLANK) {
                self.frame_srcs.insert(n, BLANK.to_string());
                self.xdoc.data_held.remove(&n);
                self.blob.frames.remove(n);
                self.frame_requests.retain(|r| r.node != n);
                let local = self.served_local;
                self.install_frame(n, BLANK, "", local);
            }
            return;
        }
        let Some(src) = src else { return };
        // a `data:` document has an opaque origin of its own (and is never sent anywhere)
        let data = |u: &str| is_data(u) && u.len() <= MAX_DATA_FRAME;
        let Some(abs) = self.resolve(&src).filter(|u| is_http(u) || super::blobs::is_blob(u) || data(u)) else { return };
        // a document may not frame itself, nor a document it is framed in
        let me = address_hash(&abs);
        if me == address_hash(&self.url) || self.ancestors.contains(&me) {
            return;
        }
        let key = src_key(&abs);
        if !room || self.frame_srcs.get(&n) == Some(&key) {
            return;
        }
        // a `data:` address is held (asked for, then shown) within the tab's budget for them
        self.xdoc.data_held.remove(&n);
        if is_data(&abs) {
            match DataCharge::new(&self.blob.share.data_frames, abs.len()) {
                Some(c) => self.xdoc.data_held.insert(n, c),
                None => return,
            };
        }
        self.frame_srcs.insert(n, key);
        // (at most `MAX_FRAMES` requests are queued: the room check above)
        self.frame_requests.retain(|r| r.node != n);
        if super::blobs::is_blob(&abs) {
            // answered by the page itself (see `page_blobs.rs`), with what the address names
            // now that the load starts; a newer address for the element replaces the older
            let found = self.blob_for_load(&abs);
            self.blob.frames.push(n, abs, found);
            return;
        }
        self.blob.frames.remove(n);
        // `loading=lazy`: asked for once the element comes near the viewport (page_lazy.rs)
        if self.lazy_defer_frame(n, &abs) {
            return;
        }
        let by = self.origin();
        let referrer_policy = self.element_referrer(n);
        self.frame_requests.push(FrameRequest { node: n, url: abs, body: None, by, from: None, referrer_policy });
    }

    /// What the network stack said about this document's address (`Response::served_local`;
    /// the embedder sets it for the tab's document, also once its frames exist): the frames
    /// whose documents came from no response (blank, inline, `data:`) are in the same address
    /// space, at any depth.
    pub fn set_served_local(&mut self, local: bool) {
        self.served_local = local;
        for f in self.frames.values_mut() {
            if f.page.xdoc.inherits_space {
                f.page.set_served_local(local);
            }
        }
    }

    /// Frames that show something (not blank).
    pub(crate) fn real_frames(&self) -> usize {
        self.frames.values().filter(|f| !f.blank).count()
    }

    /// Frame documents asked for since the last call. The embedder fetches each one as a
    /// frame of this page and answers with `frame_loaded` or `frame_failed`.
    pub fn take_frame_requests(&mut self) -> Vec<FrameRequest> {
        std::mem::take(&mut self.frame_requests)
    }

    /// A frame's document arrived. `url` is its final address; `served_local` is what the
    /// network stack said about the response (it decides what the frame may reach).
    pub fn frame_loaded(&mut self, node: NodeId, url: &str, html: &str, served_local: bool) {
        self.install_frame(node, url, html, served_local);
    }

    /// `frame_loaded` with the response's `Referrer-Policy` header as the embedder parsed it
    /// (the framed document's policy until a `<meta name="referrer">` of its own replaces it).
    pub fn frame_loaded_as(&mut self, node: NodeId, url: &str, html: &str, served_local: bool, header: Option<super::ReferrerPolicy>) {
        self.install_frame_as(node, url, html, served_local, header);
    }

    /// A frame's document could not be loaded (or was refused): the frame stays empty.
    pub fn frame_failed(&mut self, node: NodeId) {
        if self.script.is_some() && self.doc.is_valid(node) {
            // pages wait for the element's load event either way
            self.script(|e| e.resource_done(node, true));
        }
    }

    pub(crate) fn install_frame(&mut self, node: NodeId, url: &str, html: &str, served_local: bool) {
        self.install_frame_as(node, url, html, served_local, None);
    }

    fn install_frame_as(&mut self, node: NodeId, url: &str, html: &str, served_local: bool, header: Option<super::ReferrerPolicy>) {
        if !self.doc.is_valid(node) || self.doc.tag(node) != a::IFRAME {
            return;
        }
        // the caps hold here too, whatever asked for the document (a replacement of the same
        // kind is no new frame; a blank one that comes to show something is)
        let blank = url == BLANK;
        let new = !self.frames.get(&node).is_some_and(|f| f.blank == blank);
        let full = if blank {
            self.frames.len() - self.real_frames() >= MAX_BLANK_FRAMES || self.blob.share.blank_frames.get() >= MAX_TAB_BLANK_FRAMES
        } else {
            self.real_frames() >= MAX_FRAMES || self.blob.share.frames.get() >= MAX_TAB_FRAMES
        };
        if new && (full || self.frame_depth >= MAX_FRAME_DEPTH) {
            self.frame_failed(node);
            return;
        }
        // a `data:` document holds its address within the tab's budget: the bytes held for its
        // request, or new ones (it arrived some other way)
        let data_charge = if is_data(url) {
            match self.xdoc.data_held.remove(&node).filter(|c| c.1 == url.len()).or_else(|| DataCharge::new(&self.blob.share.data_frames, url.len())) {
                Some(c) => Some(c),
                None => {
                    self.frame_failed(node);
                    return;
                }
            }
        } else {
            None
        };
        // the frame's sandbox: its element's flags on top of this document's own (a sandboxed
        // document cannot make a frame with fewer restrictions); without `allow-scripts` the
        // frame's scripts are off
        let own = self.doc.attr(node, Atom::new("sandbox")).map(super::frame_msgs::parse_sandbox);
        let sandbox = super::frame_msgs::sandbox_join(self.xdoc.sandbox, own);
        let scripting = self.cfg.scripting && super::frame_msgs::sandbox_allows(sandbox, super::frame_msgs::SB_SCRIPTS);
        let cfg = PageConfig { scripting, ..self.cfg.clone() };
        // before this page has a layout, the element's attributes are the best guess
        let attr = |name, default: f32| self.doc.attr(node, name).and_then(|v| v.trim().parse::<f32>().ok()).filter(|v| *v >= 1.0).unwrap_or(default);
        let guess = (attr(a::WIDTH, 300.0), attr(a::HEIGHT, 150.0));
        let size = self.frame_rect(node).map_or(guess, |r| (r.w.max(1.0), r.h.max(1.0)));
        let doc = crate::html::parse(html, cfg.scripting);
        let mut child = Page::blank(url, self.join.clone(), size, cfg, doc);
        child.frame_depth = self.frame_depth + 1;
        // (transparent until it paints a background of its own)
        child.canvas = Rgba::TRANSPARENT;
        child.ancestors = self.ancestors.clone();
        child.ancestors.push(address_hash(&self.url));
        // a blank or inline document has the origin of the document that made it
        let inline = url == self.url && self.frame_srcs.get(&node).is_some_and(|k| k.starts_with("srcdoc:"));
        // a document no response said anything about (blank, inline, `data:`) is in the address
        // space of the document that embeds it
        child.xdoc.inherits_space = is_data(url) || url == BLANK || inline;
        child.served_local = if child.xdoc.inherits_space { self.served_local } else { served_local };
        if url == BLANK || inline {
            child.xdoc.inherited = Some(self.origin());
            child.xdoc.referrer.inherited = self.referrer_policy();
            child.xdoc.internal = self.is_internal();
        }
        // `sandbox` without `allow-same-origin` gives the frame an opaque origin: it shares
        // `blob:` addresses with no other document
        let data = is_data(url);
        child.blob.opaque = data || !super::frame_msgs::sandbox_allows(sandbox, super::frame_msgs::SB_SAME_ORIGIN);
        child.xdoc.sandbox = sandbox;
        child.xdoc.data_charge = data_charge;
        child.xdoc.above = std::iter::once(self.origin()).chain(self.xdoc.above.iter().cloned()).collect();
        child.xdoc.referrer.header = header;
        child.blob.parent = Some((self.blob.registry.clone(), self.blob_origin()));
        // the frame counts against this tab's budgets, not budgets of its own
        child.blob.join_tab(self.blob.share.clone());
        child.img.join_tab(&self.blob.share);
        let slot = super::blobs::Counted::new(if blank { &self.blob.share.blank_frames } else { &self.blob.share.frames });
        // only now that it knows where it is does the frame look at its document (an inline
        // frame or a `blob:` address in it resolves against the right documents and budgets)
        child.discover();
        if let Some(f) = &self.fonts {
            child.set_fonts(f.clone());
        }
        // every document has the tab's cookie hooks to hand down; whether it may use them is
        // its own origin's question (an opaque one may not: `n_cookie`), not its parent's
        if let Some(c) = &self.cookie_access {
            child.set_cookie_access(c.clone());
        }
        if scripting {
            child.script_stack = self.script_stack;
            child.stop.clone_from(&self.stop);
            if let Some(d) = &self.gl_device {
                child.set_gl_device(d.clone());
            }
        }
        if let Some(mut old) = self.frames.insert(node, Frame { page: Box::new(child), load_told: false, _slot: slot, blank }) {
            // what the replaced document had not sent yet goes with it
            old.page.discard_outboxes();
            // the embedder releases the pictures of the document that was replaced
            self.stale_images.extend(old.page.image_ids());
        }
        self.images.insert(node, PaintImage { id: FRAME_IMAGE_BASE + node, width: 0.0, height: 0.0 });
        if self.focus_frame == node {
            self.focus_frame = NO_NODE;
        }
        self.dirty_paint = true;
    }

    /// The content box of a frame's element, in document coordinates.
    pub(crate) fn frame_rect(&self, node: NodeId) -> Option<Rect> {
        if !self.laid_out {
            return None;
        }
        let b = self.tree.box_for_node(node);
        if b == NO_BOX {
            return None;
        }
        let (x, y) = self.tree.abs_pos(b);
        let bx = &self.tree.boxes[b as usize];
        let bw = &self.styles.style(bx.style).border_width;
        Some(Rect::new(
            x + bw[3] + bx.pad[3],
            y + bw[0] + bx.pad[0],
            (bx.w - bw[1] - bw[3] - bx.pad[1] - bx.pad[3]).max(0.0),
            (bx.h - bw[0] - bw[2] - bx.pad[0] - bx.pad[2]).max(0.0),
        ))
    }

    /// True if a frame has work for `update`.
    pub(crate) fn frames_need_update(&self) -> bool {
        self.frames.values().any(|f| f.page.needs_update())
    }

    /// Give every frame the size of its element and bring it up to date. Returns true if a
    /// frame's picture changed.
    pub(crate) fn update_frames(&mut self, fonts: &mut FontSystem) -> bool {
        let mut changed = false;
        let nodes: Vec<NodeId> = self.frames.keys().copied().collect();
        for n in nodes {
            let size = self.frame_rect(n).map(|r| (r.w, r.h));
            let Some(f) = self.frames.get_mut(&n) else { continue };
            if let Some((w, h)) = size.filter(|s| s.0 >= 1.0 && s.1 >= 1.0) {
                if f.page.viewport() != (w, h) {
                    f.page.set_viewport(w, h);
                }
            }
            changed |= f.page.update(fonts);
        }
        changed
    }

    /// Replace each frame's placeholder in the display list with the frame's own picture,
    /// clipped to the element and moved to where it is (minus the frame's own scrolling).
    pub(crate) fn splice_frames(&mut self) {
        self.glyph_buf.clear();
        self.glyph_buf.extend_from_slice(&self.tree.glyphs);
        let old = std::mem::take(&mut self.list.items);
        let mut items = Vec::with_capacity(old.len() + 64);
        for it in old {
            let (rect, radii, node) = match it {
                Item::Image { rect, image, radii, .. } if image >= FRAME_IMAGE_BASE => (rect, radii, image - FRAME_IMAGE_BASE),
                other => {
                    items.push(other);
                    continue;
                }
            };
            let Some(f) = self.frames.get(&node) else { continue };
            let child = &f.page;
            let (sx, sy) = child.scroll();
            let g0 = self.glyph_buf.len() as u32;
            self.glyph_buf.extend_from_slice(child.glyphs());
            let s0 = self.list.stops.len() as u32;
            self.list.stops.extend_from_slice(&child.list.stops);
            items.push(Item::PushClip { rect, radii });
            let canvas = child.canvas_color();
            if canvas.a != 0 {
                items.push(Item::Rect { rect, color: canvas, radii: NO_RADII });
            }
            // what scrolls with the frame's document, and what is fixed to the frame's viewport
            let scrolled: Affine = [1.0, 0.0, 0.0, 1.0, rect.x - sx, rect.y - sy];
            let fixed: Affine = [1.0, 0.0, 0.0, 1.0, rect.x, rect.y];
            items.push(Item::PushTransform { m: scrolled });
            for ci in &child.list.items {
                match ci {
                    Item::PushFixed => {
                        items.push(Item::PopTransform);
                        items.push(Item::PushTransform { m: fixed });
                    }
                    Item::PopFixed => {
                        items.push(Item::PopTransform);
                        items.push(Item::PushTransform { m: scrolled });
                    }
                    Item::Glyphs { x, baseline, w, size, color, glyphs } => {
                        items.push(Item::Glyphs { x: *x, baseline: *baseline, w: *w, size: *size, color: *color, glyphs: (glyphs.0 + g0, glyphs.1 + g0) });
                    }
                    Item::LinearGradient { rect, radii, angle, stops, repeating } => {
                        items.push(Item::LinearGradient { rect: *rect, radii: *radii, angle: *angle, stops: (stops.0 + s0, stops.1 + s0), repeating: *repeating });
                    }
                    Item::RadialGradient { rect, radii, center, radius, stops, repeating } => {
                        items.push(Item::RadialGradient { rect: *rect, radii: *radii, center: *center, radius: *radius, stops: (stops.0 + s0, stops.1 + s0), repeating: *repeating });
                    }
                    other => items.push(other.clone()),
                }
            }
            items.push(Item::PopTransform);
            items.push(Item::PopClip);
        }
        self.list.items = items;
    }

    /// The frame under a point of the viewport, with the point in the frame's own viewport.
    pub(crate) fn frame_at(&self, x: f32, y: f32) -> Option<(NodeId, f32, f32)> {
        if self.frames.is_empty() {
            return None;
        }
        let b = self.hit(x, y);
        if b == NO_BOX {
            return None;
        }
        let node = self.tree.boxes[b as usize].node;
        if !self.frames.contains_key(&node) {
            return None;
        }
        let r = self.frame_rect(node)?;
        // (drawn moved by the scroll containers it is in, page_scroll.rs)
        let (sx, sy) = self.scroll_shift(b);
        let (px, py) = (x + self.scroll.0 + sx - r.x, y + self.scroll.1 + sy - r.y);
        (px >= 0.0 && py >= 0.0 && px < r.w && py < r.h).then_some((node, px, py))
    }

    /// What an action taken inside a frame means for this page: following a link there loads
    /// another document into the frame; only a new tab is the embedder's business.
    pub(crate) fn frame_action(&mut self, node: NodeId, action: PageAction) -> PageAction {
        // what the frame's effective sandbox does not allow does not happen
        // (only what navigates the frame itself; a new tab's choice stays with the frame's page)
        let target = match &action {
            PageAction::Navigate { url, new_tab: false } | PageAction::Submit { url, .. } => Some(url.clone()),
            _ => None,
        };
        let (flags, by, from, policy, opener) = match self.frames.get_mut(&node) {
            Some(f) => {
                let by = f.page.origin();
                // (an opaque document sends no referrer: its address is not needed)
                let addr = if by == "null" { String::new() } else { f.page.url.clone() };
                // the frame's document's referrer policy (or its link's or form's)
                let policy = target.and_then(|t| f.page.take_nav_referrer(&t).policy);
                // a new tab: the deepest document that asked for it is named
                let opener = match &action {
                    PageAction::Navigate { url, new_tab: true } => Some(f.page.take_frame_opener(url).unwrap_or_else(|| FrameOpener {
                        url: url.clone(),
                        origin: by.clone(),
                        address: addr.clone(),
                        local: f.page.served_local,
                        above: f.page.xdoc.above.clone(),
                        policy: f.page.take_nav_referrer(url).policy,
                    })),
                    _ => None,
                };
                (f.page.xdoc.sandbox, by, Some((addr, f.page.served_local)), policy, opener)
            }
            None => (None, "null".to_string(), None, None, None),
        };
        let allows = |bit| super::frame_msgs::sandbox_allows(flags, bit);
        match action {
            PageAction::Navigate { url, new_tab: false } => {
                // the frame's own content navigates it: the frame's document starts it
                self.navigate_frame(node, url, None, by, from, policy);
                PageAction::Redraw
            }
            PageAction::Submit { .. } if !allows(super::frame_msgs::SB_FORMS) => PageAction::None,
            PageAction::Submit { url, body, content_type } => {
                self.navigate_frame(node, url, body.map(|b| (b, content_type)), by, from, policy);
                PageAction::Redraw
            }
            PageAction::Navigate { new_tab: true, .. } if !allows(super::frame_msgs::SB_POPUPS) => PageAction::None,
            // (named only once the new tab is asked for)
            PageAction::Navigate { url, new_tab: true } => {
                if opener.is_some() {
                    self.xdoc.opener = opener;
                }
                PageAction::Navigate { url, new_tab: true }
            }
            PageAction::Download { .. } if !allows(super::frame_msgs::SB_DOWNLOADS) => PageAction::None,
            // the embedder cannot address a control inside a frame yet
            PageAction::PickFiles { .. } => PageAction::None,
            other => other,
        }
    }

    /// Load `url` into frame `node`, a navigation started by a document of origin `by` (the
    /// frame's own document, `from`, or this one). Only a frame that is shown (within the caps)
    /// is navigated, one navigation at a time (a newer one replaces the older), and one that
    /// shows nothing yet takes a place among the frames that show something. True if it goes.
    pub(crate) fn navigate_frame(&mut self, node: NodeId, url: String, body: Option<(Vec<u8>, Option<String>)>, by: String, from: Option<(String, bool)>, referrer_policy: Option<super::ReferrerPolicy>) -> bool {
        if !is_http(&url) || !self.doc.is_connected(node) {
            return false;
        }
        let Some(f) = self.frames.get(&node) else { return false };
        let pending = self.frame_requests.iter().any(|r| r.node == node) || self.blob.frames.contains(node);
        if f.blank && !pending && self.real_frames() + self.frame_requests.len() + self.blob.frames.len() >= MAX_FRAMES {
            return false;
        }
        self.frame_srcs.insert(node, url.clone());
        self.xdoc.data_held.remove(&node);
        self.blob.frames.remove(node);
        self.frame_requests.retain(|r| r.node != node);
        self.frame_requests.push(FrameRequest { node, url, body, by, from, referrer_policy });
        true
    }

    pub(crate) fn focused_frame(&mut self) -> Option<&mut Page> {
        if self.focus_frame == NO_NODE {
            return None;
        }
        let n = self.focus_frame;
        self.frames.get_mut(&n).map(|f| &mut *f.page)
    }

    // ───────────── input: a frame under the pointer or with the focus gets it ─────────────

    /// Pointer moved to viewport coordinates `(x, y)`.
    pub fn mouse_move(&mut self, x: f32, y: f32) -> super::Hover {
        let over = self.frame_at(x, y);
        let mut left = false;
        if self.hover_frame != NO_NODE && over.map(|o| o.0) != Some(self.hover_frame) {
            let n = self.hover_frame;
            left = self.frames.get_mut(&n).map_or(false, |f| f.page.mouse_leave());
        }
        self.hover_frame = over.map_or(NO_NODE, |o| o.0);
        let mut out = self.mouse_move_own(x, y);
        out.changed |= left;
        if let Some((n, fx, fy)) = over {
            if let Some(f) = self.frames.get_mut(&n) {
                let h = f.page.mouse_move(fx, fy);
                out.link = h.link;
                out.pointer = h.pointer;
                out.changed |= h.changed;
            }
        }
        out
    }

    /// A primary-button click at viewport coordinates: the button goes down and comes up
    /// again. `new_tab` = ctrl was held.
    pub fn click(&mut self, x: f32, y: f32, new_tab: bool) -> PageAction {
        self.press(x, y, PointerButton::Primary);
        self.release(x, y, PointerButton::Primary, new_tab)
    }

    /// A button of the pointer went down at viewport coordinates.
    pub fn press(&mut self, x: f32, y: f32, button: PointerButton) {
        // focus goes to the document that takes the press
        match self.frame_at(x, y) {
            Some((n, fx, fy)) => {
                self.blur_own();
                if self.focus_frame != n {
                    if let Some(f) = self.focused_frame() {
                        f.blur();
                    }
                }
                self.focus_frame = n;
                self.press_frame = n;
                // keys no longer go to a container of this page clicked in earlier
                self.inner.last = NO_NODE;
                if let Some(f) = self.frames.get_mut(&n) {
                    f.page.press(fx, fy, button);
                }
            }
            None => {
                if let Some(f) = self.focused_frame() {
                    f.blur();
                }
                self.focus_frame = NO_NODE;
                self.press_frame = NO_NODE;
                self.press_own(x, y, button);
            }
        }
    }

    /// The button came up again at viewport coordinates. The document the press went to hears
    /// about it wherever the pointer is by now; it is a click only if both happened over the
    /// same document (see `release_own`).
    pub fn release(&mut self, x: f32, y: f32, button: PointerButton, new_tab: bool) -> PageAction {
        let over = self.frame_at(x, y);
        let pressed_in = std::mem::replace(&mut self.press_frame, NO_NODE);
        let redraw = |changed: bool| if changed { PageAction::Redraw } else { PageAction::None };
        if pressed_in != NO_NODE {
            return match over {
                Some((n, fx, fy)) if n == pressed_in => {
                    let action = self.frames.get_mut(&n).map_or(PageAction::None, |f| f.page.release(fx, fy, button, new_tab));
                    self.frame_action(n, action)
                }
                _ => redraw(self.frames.get_mut(&pressed_in).map_or(false, |f| f.page.release_outside(button))),
            };
        }
        if over.is_some() {
            return redraw(self.release_outside_own(button));
        }
        self.release_own(x, y, button, new_tab)
    }

    /// The button came up outside the page: the press ends without a click. Returns true if
    /// the page has to be drawn again.
    pub fn release_outside(&mut self, button: PointerButton) -> bool {
        match std::mem::replace(&mut self.press_frame, NO_NODE) {
            NO_NODE => self.release_outside_own(button),
            n => self.frames.get_mut(&n).map_or(false, |f| f.page.release_outside(button)),
        }
    }

    /// Scroll the frame under a point of the viewport, if there is one and it can still move
    /// that way. Returns true if a frame scrolled (the page itself then stays put).
    pub fn scroll_frame_at(&mut self, x: f32, y: f32, dx: f32, dy: f32) -> bool {
        self.wheel_frame_at(x, y, dx, dy).is_some_and(|(left, _)| left != (dx, dy))
    }

    /// The wheel over a frame at a point of the viewport: inside it its own frames and scroll
    /// containers, then its document take what they can. Returns what is left and the frame
    /// element's box (whose scroll containers in this page get it next), or `None` if there
    /// is no frame there.
    pub(crate) fn wheel_frame_at(&mut self, x: f32, y: f32, dx: f32, dy: f32) -> Option<((f32, f32), crate::layout::BoxId)> {
        let (n, fx, fy) = self.frame_at(x, y)?;
        let f = self.frames.get_mut(&n)?;
        let (lx, ly) = f.page.wheel_at(fx, fy, dx, dy);
        let before = f.page.scroll();
        f.page.scroll_by(lx, ly);
        let after = f.page.scroll();
        let crumb = |v: f32| if v.abs() < 0.01 || !v.is_finite() { 0.0 } else { v };
        let left = (crumb(lx - (after.0 - before.0)), crumb(ly - (after.1 - before.1)));
        if left != (dx, dy) {
            self.dirty_paint = true;
        }
        Some((left, self.tree.box_for_node(n)))
    }

    pub fn has_text_focus(&self) -> bool {
        if self.focus_frame != NO_NODE {
            return self.frames.get(&self.focus_frame).map_or(false, |f| f.page.has_text_focus());
        }
        self.has_text_focus_own()
    }

    pub fn set_caret(&mut self, on: bool) {
        match self.focused_frame() {
            Some(f) => f.set_caret(on),
            None => self.set_caret_own(on),
        }
    }

    pub fn text_input(&mut self, text: &str) -> PageAction {
        let n = self.focus_frame;
        match self.focused_frame() {
            Some(f) => {
                let a = f.text_input(text);
                self.frame_action(n, a)
            }
            None => self.text_input_own(text),
        }
    }

    pub fn backspace(&mut self) -> PageAction {
        let n = self.focus_frame;
        match self.focused_frame() {
            Some(f) => {
                let a = f.backspace();
                self.frame_action(n, a)
            }
            None => self.backspace_own(),
        }
    }

    pub fn enter(&mut self) -> PageAction {
        let n = self.focus_frame;
        match self.focused_frame() {
            Some(f) => {
                let a = f.enter();
                self.frame_action(n, a)
            }
            None => self.enter_own(),
        }
    }

    pub fn blur(&mut self) {
        if let Some(f) = self.focused_frame() {
            f.blur();
        }
        self.focus_frame = NO_NODE;
        self.blur_own();
    }

    /// An editing key for the text field that has the keyboard (see `EditKey`).
    pub fn edit_key(&mut self, key: super::EditKey, ctrl: bool, shift: bool) -> PageAction {
        let n = self.focus_frame;
        match self.focused_frame() {
            Some(f) => {
                let a = f.edit_key(key, ctrl, shift);
                self.frame_action(n, a)
            }
            None => self.edit_key_own(key, ctrl, shift),
        }
    }

    /// Clipboard text the user pasted (only ever the direct result of the paste key).
    pub fn paste(&mut self, text: &str) -> PageAction {
        let n = self.focus_frame;
        match self.focused_frame() {
            Some(f) => {
                let a = f.paste(text);
                self.frame_action(n, a)
            }
            None => self.paste_own(text),
        }
    }

    /// Text the user copied or cut, for the embedder to put on the clipboard.
    /// Every document's is drained, so nothing copied earlier can go out later; the focused
    /// frame's wins.
    pub fn take_copied(&mut self) -> Option<String> {
        let own = self.take_copied_own();
        let focused = self.focus_frame;
        let mut from_focus = None;
        for (&n, f) in self.frames.iter_mut() {
            let t = f.page.take_copied();
            if n == focused {
                from_focus = t;
            }
        }
        from_focus.or(own)
    }

    // ───────────── scripts and time ─────────────

    /// This document's origin, serialized (`scheme://host[:port]`): that of its address, that
    /// of the document that made it for a blank or inline one, `null` for an opaque one (a
    /// frame sandboxed without `allow-same-origin`, an address without a host).
    pub fn origin(&self) -> String {
        if self.blob.opaque {
            return "null".to_string();
        }
        if let Some(o) = &self.xdoc.inherited {
            return o.clone();
        }
        origin_of(&self.join, &self.url)
    }

    /// Run the frames' script work that is due, follow what they asked for, carry messages
    /// between the documents, and tell this page's scripts about frames that finished
    /// loading. Returns true if anything ran.
    pub(crate) fn pump_frames(&mut self, now: f64) -> bool {
        let mut ran = false;
        // a frame whose element left the document goes, with its document (whose workers and
        // MessagePorts are released) and the messages to and from it; put back, the element
        // loads again
        let removed: Vec<NodeId> = self.frames.keys().copied().filter(|n| !self.doc.is_connected(*n)).collect();
        for n in removed {
            if let Some(mut f) = self.frames.remove(&n) {
                f.page.discard_outboxes();
                self.stale_images.extend(f.page.image_ids());
                self.frame_srcs.remove(&n);
                self.xdoc.data_held.remove(&n);
                ran = true;
            }
        }
        // (and the `data:` addresses held for elements that left the document)
        let doc = &self.doc;
        self.xdoc.data_held.retain(|n, _| doc.is_connected(*n));
        // messages from this document, or passing through it, to the documents below it
        ran |= self.route_down();
        if self.frames.is_empty() {
            return ran;
        }
        let nodes: Vec<NodeId> = self.frames.keys().copied().collect();
        for n in nodes {
            // messages from the frame's document to this one, or on their way further up
            ran |= self.take_from_frame(n);
            let (action, loaded) = {
                let Some(f) = self.frames.get_mut(&n) else { continue };
                for _ in 0..4 {
                    if !f.page.pump(now) {
                        break;
                    }
                    ran = true;
                }
                let quiet = f.page.lifecycle == 2 || (f.page.script.is_none() && f.page.pending_scripts() == 0);
                let loaded = quiet && !f.load_told && f.page.pending_stylesheets() == 0;
                if loaded {
                    f.load_told = true;
                }
                (f.page.take_action(), loaded)
            };
            if let Some(a) = action {
                let a = self.frame_action(n, a);
                if matches!(a, PageAction::Download { .. }) {
                    self.pending_downloads.push(a);
                } else if !matches!(a, PageAction::None | PageAction::Redraw) && self.pending_action.is_none() {
                    self.pending_action = Some(a);
                }
                ran = true;
            }
            if loaded && self.script.is_some() && self.doc.is_valid(n) {
                self.script(|e| e.resource_done(n, true));
                ran = true;
            }
        }
        ran
    }

    /// A frame of animation for every frame's document. Returns true if any of them ran.
    pub(crate) fn frame_frames(&mut self, now: f64) -> bool {
        let mut ran = false;
        for f in self.frames.values_mut() {
            if f.page.wants_frame() {
                ran |= f.page.frame(now);
            }
        }
        if ran {
            self.dirty_paint = true;
        }
        ran
    }

    pub(crate) fn frames_want_frame(&self) -> bool {
        self.frames.values().any(|f| f.page.wants_frame())
    }

    /// The earliest timer of any frame's scripts.
    pub(crate) fn frames_next_timer(&self) -> Option<f64> {
        // messages waiting here are carried on by the next pump
        if self.messages_waiting() {
            return Some(self.clock_ms);
        }
        self.frames.values().filter_map(|f| f.page.next_timer_ms()).fold(None, |m, t| Some(m.map_or(t, |m: f64| m.min(t))))
    }

    /// Frames whose document is still on its way.
    pub fn frames_loading(&self) -> usize {
        // `blob:` loads, script requests and frames the page answers itself count too
        self.frame_requests.len() + self.blob.loading() + self.frames.values().map(|f| f.page.frames_loading()).sum::<usize>()
    }
}
