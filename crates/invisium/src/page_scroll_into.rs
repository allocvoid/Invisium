//! Bringing an element into view through every scroll container around it (`scrollIntoView`,
//! `focus()`, fragment navigation), and the keys that scroll (page_scroll.rs holds the
//! positions).

use super::*;
use crate::layout::{BoxKind, F_FIXED};
use crate::style::computed::Overflow;

/// `scrollIntoView` alignments (`block` / `inline`).
pub(crate) const ALIGN_START: u8 = 0;
pub(crate) const ALIGN_NEAREST: u8 = 3;

/// Where a scrollport at `cur` (length `port`) should go so that `[at, at + len)` (in the
/// port's content coordinates) shows as asked: 0 start, 1 center, 2 end, 3 nearest.
fn align(at: f32, len: f32, port: f32, cur: f32, how: u8) -> f32 {
    match how {
        0 => at,
        1 => at + len / 2.0 - port / 2.0,
        2 => at + len - port,
        _ => {
            if at < cur || len > port {
                at
            } else if at + len > cur + port {
                at + len - port
            } else {
                cur
            }
        }
    }
}

/// The keys that scroll (arrows, Page Up / Down, Space, Home / End).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScrollKey {
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
}

/// One arrow-key step, as the window scrolls the viewport.
const LINE: f32 = 48.0;

impl Page {
    /// The border box of a box in layout coordinates (an inline box: its line fragments).
    pub(crate) fn layout_rect(&self, b: BoxId) -> (f32, f32, f32, f32) {
        let bx = &self.tree.boxes[b as usize];
        if matches!(bx.kind, BoxKind::Inline | BoxKind::Text | BoxKind::Break) {
            if let Some(r) = self.tree.inline_rect(b) {
                return r;
            }
        }
        let (x, y) = self.tree.abs_pos(b);
        (x, y, bx.w, bx.h)
    }

    /// Scroll every container around box `b`, innermost first, so that it shows aligned as
    /// asked (`behavior`: 0 the containers' `scroll-behavior`, 1 instant, 2 smooth). Returns
    /// where the viewport should go for it, or `None` inside a fixed box (the viewport's
    /// scrolling cannot move it).
    pub(crate) fn scroll_into_view(&mut self, b: BoxId, block: u8, inline: u8, behavior: u8) -> Option<(f32, f32)> {
        if b == NO_BOX || b as usize >= self.tree.boxes.len() {
            return None;
        }
        let (mut x, mut y, w, h) = self.layout_rect(b);
        let mut fixed = self.tree.boxes[b as usize].flags & F_FIXED != 0;
        let mut c = self.scroll_parent(b);
        let mut guard = 0usize;
        while c != NO_BOX && guard <= self.tree.boxes.len() {
            guard += 1;
            let node = self.scroller_node(c);
            if node != NO_NODE {
                let ((px, py, cw, ch), (mx, my)) = self.inner_port(c);
                let (sx, sy) = self.inner_goal(node);
                let tx = align(x - px, w, cw, sx, inline).clamp(0.0, mx);
                let ty = align(y - py, h, ch, sy, block).clamp(0.0, my);
                self.script_scroll(node, c, tx, ty, behavior);
                // where it will be seen from outside this container
                x -= tx;
                y -= ty;
            }
            fixed |= self.tree.boxes[c as usize].flags & F_FIXED != 0;
            c = self.scroll_parent(c);
        }
        if fixed {
            return None;
        }
        let (vw, vh) = self.viewport;
        let (mx, my) = self.max_scroll();
        Some((align(x, w, vw, self.scroll.0, inline).clamp(0.0, mx), align(y, h, vh, self.scroll.1, block).clamp(0.0, my)))
    }

    /// A key that scrolls: the container of the focused element, else the one last scrolled
    /// or clicked in, takes it, passing what it cannot take outwards. Returns what is left
    /// for the viewport (dx, dy), or for Home / End the edge the viewport should go to
    /// (`Err(top)`).
    pub fn key_scroll(&mut self, key: ScrollKey) -> Result<(f32, f32), bool> {
        let start = self.key_scroller();
        let edge = matches!(key, ScrollKey::Home | ScrollKey::End);
        if start == NO_BOX {
            return self.key_leftover(key, edge);
        }
        if edge {
            // Home / End: the innermost container that can still go that way goes all the way
            let home = matches!(key, ScrollKey::Home);
            let mut c = start;
            let mut guard = 0usize;
            while c != NO_BOX && guard <= self.tree.boxes.len() {
                guard += 1;
                let node = self.scroller_node(c);
                if node != NO_NODE {
                    let uy = matches!(self.styles.style(self.tree.boxes[c as usize].style).overflow_y, Overflow::Auto | Overflow::Scroll);
                    let (_, (_, my)) = self.inner_port(c);
                    let (gx, gy) = self.inner_goal(node);
                    let to = if home { 0.0 } else { my };
                    if uy && (to - gy).abs() >= 0.5 {
                        self.script_scroll(node, c, gx, to, 2);
                        return Ok((0.0, 0.0));
                    }
                }
                c = self.scroll_parent(c);
            }
            return Err(home);
        }
        let (_, _, _, ch) = self.inner_port(start).0;
        let (dx, dy) = match key {
            ScrollKey::Up => (0.0, -LINE),
            ScrollKey::Down => (0.0, LINE),
            ScrollKey::Left => (-LINE, 0.0),
            ScrollKey::Right => (LINE, 0.0),
            ScrollKey::PageUp => (0.0, -(ch * 0.9).max(LINE)),
            ScrollKey::PageDown => (0.0, (ch * 0.9).max(LINE)),
            ScrollKey::Home | ScrollKey::End => (0.0, 0.0),
        };
        // what the containers cannot take moves the viewport as it would have anyway
        let (lx, ly) = self.scroll_chain(start, dx, dy, true);
        Ok((lx, ly))
    }

    /// What a key does to the viewport when no container takes it.
    fn key_leftover(&self, key: ScrollKey, edge: bool) -> Result<(f32, f32), bool> {
        if edge {
            return Err(matches!(key, ScrollKey::Home));
        }
        let page = self.viewport.1 * 0.9;
        Ok(match key {
            ScrollKey::Up => (0.0, -LINE),
            ScrollKey::Down => (0.0, LINE),
            ScrollKey::Left => (-LINE, 0.0),
            ScrollKey::Right => (LINE, 0.0),
            ScrollKey::PageUp => (0.0, -page),
            _ => (0.0, page),
        })
    }

    /// Whether a scrolling key would go to a container inside the page (else the window
    /// scrolls the document by itself, even while the page is busy). Cheap when nothing
    /// inside can scroll.
    pub fn keys_go_inside(&self) -> bool {
        if !self.inner.any_scrollable {
            return false;
        }
        // only while a container there can actually move: one that cannot (or has nowhere to
        // go) would hand every key back, and the window scrolls the document by itself
        let mut c = self.key_scroller();
        let mut guard = 0usize;
        while c != NO_BOX && guard <= self.tree.boxes.len() {
            guard += 1;
            if self.scroller_node(c) != NO_NODE {
                let st = self.styles.style(self.tree.boxes[c as usize].style);
                let user = |o: Overflow| matches!(o, Overflow::Auto | Overflow::Scroll);
                let (_, (mx, my)) = self.inner_port(c);
                if (user(st.overflow_x) && mx > 0.0) || (user(st.overflow_y) && my > 0.0) {
                    return true;
                }
            }
            c = self.scroll_parent(c);
        }
        false
    }

    /// The container keys scroll first: the one around the focused element, else the one
    /// last scrolled or clicked in (`NO_BOX`: the viewport).
    fn key_scroller(&self) -> BoxId {
        if !self.laid_out {
            return NO_BOX;
        }
        if self.focus != NO_NODE {
            let fb = self.tree.box_for_node(self.focus);
            if fb != NO_BOX {
                // a focused container scrolls itself
                if self.scroller_node(fb) != NO_NODE {
                    return fb;
                }
                return self.container_of(fb).1;
            }
        }
        // (the container clicked in, while it is still in the document)
        if self.inner.last != NO_NODE && self.doc.is_connected(self.inner.last) {
            return self.inner_box(self.inner.last);
        }
        NO_BOX
    }
}
