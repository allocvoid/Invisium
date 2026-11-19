//! What a right click hit, for the browser's own context menu: the link and the image under
//! the point, whether the point is on the selection (and its text), whether it is in a text
//! field, and whether the page cancelled its `contextmenu` event. One bounded answer per
//! click; the embedder trusts none of it (it comes from the page).
//!
//! The point is found by the same hit test as clicks and hovering (`Page::hit`, through
//! scroll containers and transforms) and goes into frames as pointer input does: the answer
//! is for the innermost document under the point (`in_frame` says so). CSS background images
//! and canvases are not reported as images (not in this milestone).

use super::Page;
use crate::atom::a;
use crate::dom::{NodeId, NO_NODE};
use crate::script::EventInit;

#[cfg(test)]
#[path = "page_context_tests.rs"]
mod tests;

/// Longest link or image address an answer carries (bytes); a longer one is left out, never
/// cut (a cut address would name something else).
pub const MAX_CONTEXT_URL: usize = 8 << 10;
/// Longest selected text an answer carries (bytes, cut at a character): as much as a copy.
pub const MAX_CONTEXT_TEXT: usize = super::MAX_PASTE;

/// What was under a right click.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ContextInfo {
    /// The link's address, resolved (as hovering reports it).
    pub link: Option<String>,
    /// The address of the `<img>` (also inside `<picture>`) as it is displayed.
    pub image: Option<String>,
    /// The point is on the document's selection; `selection` is then its text.
    pub in_selection: bool,
    pub selection: Option<String>,
    /// The point is in a text field (`<input>` of a text type, `<textarea>`), which now has
    /// the keyboard; whether text is selected in it, it is a password field, it is read-only.
    pub editable: bool,
    pub field_selection: bool,
    pub password: bool,
    pub read_only: bool,
    /// The page cancelled its `contextmenu` event.
    pub cancelled: bool,
    /// The answer is for a document in a frame.
    pub in_frame: bool,
    /// The image was fetched and decoded for this element (only then may it be saved).
    pub image_loaded: bool,
    /// An opaque name of the text field (and its document), 0 for none: an edit the menu asks
    /// for later acts only while this field has the keyboard (`Page::focused_field`).
    pub field: u64,
}

/// The opaque name of field `node` of the page with id `page`.
fn field_key(page: u32, node: NodeId) -> u64 {
    ((page as u64) << 32) | node as u64
}

/// `s` if it is within `max` bytes.
fn bounded_url(s: String) -> Option<String> {
    (!s.is_empty() && s.len() <= MAX_CONTEXT_URL).then_some(s)
}

impl Page {
    /// What is under viewport point (x, y) for the context menu. `fire`: fire the page's
    /// `contextmenu` event there first (the menu key; a right click fired it on release).
    /// Takes the "cancelled" word of the right click, so each one is told once.
    pub fn context_at(&mut self, x: f32, y: f32, fire: bool) -> ContextInfo {
        let cancelled = std::mem::take(&mut self.pointer.ctx_cancelled);
        if let Some((n, fx, fy)) = self.frame_at(x, y) {
            if let Some(f) = self.frames.get_mut(&n) {
                let mut info = f.page.context_at(fx, fy, fire);
                info.cancelled |= cancelled;
                info.in_frame = true;
                if info.editable && !info.cancelled && self.focus_frame != n {
                    // the frame's field took the keyboard: so does the frame (as a press
                    // there does; the menu key presses nothing)
                    self.blur_own();
                    let old = std::mem::replace(&mut self.focus_frame, n);
                    if let Some(f) = self.frames.get_mut(&old) {
                        f.page.blur();
                    }
                    self.inner.last = NO_NODE;
                }
                return info;
            }
        }
        let mut info = ContextInfo { cancelled, ..ContextInfo::default() };
        if fire {
            let init = EventInit { x, y, button: 2, ..EventInit::default() };
            let target = self.pointer_target(self.node_at(x, y));
            info.cancelled |= !self.fire(target, "contextmenu", init);
        }
        // (after the event: a listener may have changed what is under the point)
        self.context_info(x, y, info)
    }

    fn context_info(&mut self, x: f32, y: f32, mut info: ContextInfo) -> ContextInfo {
        let node = self.node_at(x, y);
        if node == NO_NODE || !self.doc.is_valid(node) {
            return info;
        }
        info.link = self.link_at(node).and_then(|l| bounded_url(l.1));
        if self.doc.tag(node) == a::IMG {
            info.image = self.shown_image(node).and_then(bounded_url);
            info.image_loaded = info.image.is_some() && self.images.contains_key(&node);
        }
        let control = self.control_at(node);
        if control != NO_NODE && self.is_text_control(control) && self.doc.attr(control, a::DISABLED).is_none() {
            info.editable = true;
            info.password = self.is_password(control);
            info.read_only = !self.field_editable(control);
            let (s, e) = self.field_mut(control).sel();
            info.field_selection = s != e;
            info.field = field_key(self.id, control);
            // the field gets the keyboard, so Cut / Copy / Paste act on it (as a press does)
            if !info.cancelled {
                let old = std::mem::replace(&mut self.focus_frame, NO_NODE);
                if let Some(f) = self.frames.get_mut(&old) {
                    f.page.blur();
                }
                self.set_focus(control);
            }
        } else if self.has_selection_own() {
            if let Some((s, e)) = self.sel_range() {
                info.in_selection = self.range_rects(s, e).iter().any(|r| x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3]);
            }
            if info.in_selection {
                let text = self.selection_text();
                info.selection = Some(super::edit::cut_text(&text, MAX_CONTEXT_TEXT).to_string()).filter(|t| !t.is_empty());
                info.in_selection = info.selection.is_some();
            }
        }
        info
    }

    /// The opaque name (`ContextInfo::field`) of the text field that has the keyboard, in this
    /// document or the frame that has it; 0 when none has.
    pub fn focused_field(&self) -> u64 {
        if self.focus_frame != NO_NODE {
            return self.frames.get(&self.focus_frame).map_or(0, |f| f.page.focused_field());
        }
        if self.has_text_focus_own() {
            field_key(self.id, self.focus)
        } else {
            0
        }
    }

    /// The address an image element shows: the one it loads (`src`, else the `srcset`
    /// candidate the engine picked; `<picture>` sources are not chosen by the engine yet, so
    /// the `<img>`'s own), else the one it was painted from (`data-src`), else `src` resolved.
    fn shown_image(&self, img: NodeId) -> Option<String> {
        if let Some(l) = self.img.loads.get(&img).filter(|l| !l.url.is_empty()) {
            return Some(l.url.clone());
        }
        if let Some((url, _)) = self.image_nodes.iter().find(|(_, nodes)| nodes.contains(&img)) {
            return Some(url.clone());
        }
        self.doc.attr(img, a::SRC).and_then(|s| self.resolve(s))
    }
}
