//! Scrolling, loose ends of the first round:
//! - `onwheel` written as an attribute (also on `body`, also through `setAttribute`) counts as
//!   a wheel listener that may cancel, so the window lets the page see the wheel first; it and
//!   `onscroll` attributes start the script engine on a page with no script of its own (the
//!   handlers did not run there before);
//! - an element taken out of the document loses its scroll position, also when it is put
//!   back within the same task: CSSOM View keeps the position with the element's scrolling
//!   box, and a removed element has no box (a re-inserted one gets a new one, at 0, 0), as in
//!   the engines that destroy the box on removal. Read from the style pass's change log;
//!   when the log overflowed (too many changes to track) positions are kept;
//! - `window.scrollTo` / `scrollBy` / `scrollIntoView` with `behavior: 'smooth'` (or the
//!   root's `scroll-behavior: smooth`) glide the document as they glide containers. Input
//!   that moves the document (`scroll_to`) ends such a glide.

use super::*;
use crate::dom::changes::ChangeLog;

/// The time constant of a glide (as `page_scroll.rs`).
const EASE_MS: f64 = 55.0;

impl Page {
    /// What the style pass is about to restyle, for the scroll state: removed elements forget
    /// their positions, new `onwheel` attributes are listeners.
    pub(crate) fn scroll_changes(&mut self, changes: &ChangeLog) {
        if !changes.removed.is_empty() {
            self.forget_removed(&changes.removed);
        }
        if self.cfg.scripting && !(self.inner.wheel_cancel && self.inner.attr_handlers) {
            let (wheel, scroll) = (Atom::new("onwheel"), Atom::new("onscroll"));
            // what the changed elements carry: (an `onwheel`, an `onscroll`)
            let mut seen = (false, false);
            let mut look = |doc: &crate::dom::Document, n: NodeId| {
                if let Some(e) = doc.element(n) {
                    seen.0 |= e.has_attr(wheel);
                    seen.1 |= e.has_attr(scroll);
                }
            };
            if changes.overflow {
                for n in 0..self.doc.nodes.len() as NodeId {
                    look(&self.doc, n);
                }
            } else {
                for (n, _) in changes.attrs.iter() {
                    look(&self.doc, *n);
                }
                for &r in changes.inserted.iter() {
                    look(&self.doc, r);
                    for n in self.doc.descendants(r) {
                        look(&self.doc, n);
                    }
                }
            }
            if seen.0 {
                self.inner.wheel_listened(false);
            }
            self.inner.attr_handlers |= seen.0 || seen.1;
        }
    }

    /// Event-handler attributes run in the script engine, which a page without scripts of its
    /// own has not started: start it before the events they hear are fired.
    pub(crate) fn boot_for_attrs(&mut self) {
        if self.inner.attr_handlers && self.script.is_none() && self.cfg.scripting {
            self.script(|_| ());
        }
    }

    fn forget_removed(&mut self, removed: &[NodeId]) {
        let i = &self.inner;
        if i.pos.is_empty() && i.bars.is_empty() && i.last == NO_NODE && i.drag.is_none() && !i.has_goals() {
            return;
        }
        let removed: HashSet<NodeId> = removed.iter().copied().collect();
        let doc = &self.doc;
        let gone = |n: NodeId| {
            let mut c = n;
            let mut guard = 0usize;
            while c != NO_NODE && (c as usize) < doc.nodes.len() && guard <= doc.nodes.len() {
                if removed.contains(&c) {
                    return true;
                }
                c = doc.parent(c);
                guard += 1;
            }
            false
        };
        let mut nodes: Vec<NodeId> = self.inner.pos.keys().chain(self.inner.bars.keys()).copied().collect();
        nodes.extend(self.inner.goal_nodes());
        nodes.push(self.inner.last);
        nodes.push(self.inner.hover);
        if let Some(d) = self.inner.drag {
            nodes.push(d.node());
        }
        let gone: Vec<NodeId> = nodes.into_iter().filter(|&n| n != NO_NODE && gone(n)).collect();
        for n in gone {
            self.inner.forget(n);
        }
    }

    /// The document's scroll position script asks for: at once, or gliding (`behavior`: 0 the
    /// root's `scroll-behavior`, 1 instant, 2 smooth). Returns where it is now.
    pub(crate) fn script_scroll_doc(&mut self, x: f32, y: f32, behavior: u8) -> (f32, f32) {
        let (mx, my) = self.max_scroll();
        let clean = |v: f32, cur: f32, m: f32| if v.is_finite() { v.clamp(0.0, m) } else { cur };
        let to = (clean(x, self.scroll.0, mx), clean(y, self.scroll.1, my));
        if self.smooth_for(self.tree.root, behavior) && self.laid_out {
            self.inner.doc_goal = (to != self.scroll).then_some(to);
        } else {
            self.inner.doc_goal = None;
            self.scroll = to;
        }
        self.scroll
    }

    /// Once per frame: a gliding document moves on (and hears `scroll`).
    pub(crate) fn step_doc_glide(&mut self, dt: f64) {
        let Some(goal) = self.inner.doc_goal else { return };
        // no layout (a hibernated tab): no size to glide in, the glide waits for the next
        // layout (as the containers' glides do) instead of clamping the document to the top
        if self.tree.boxes.is_empty() {
            return;
        }
        let (mx, my) = self.max_scroll();
        let goal = (goal.0.clamp(0.0, mx), goal.1.clamp(0.0, my));
        let k = (1.0 - (-dt / EASE_MS).exp()) as f32;
        let step = |from: f32, to: f32| {
            let left = to - from;
            let mut s = left * k;
            if s.abs() < 1.0 {
                s = left.signum() * left.abs().min(1.0);
            }
            if (left - s).abs() < 0.5 {
                to
            } else {
                from + s
            }
        };
        let next = (step(self.scroll.0, goal.0), step(self.scroll.1, goal.1));
        let moved = self.set_scroll(next.0, next.1);
        if next == goal || !moved {
            self.inner.doc_goal = None;
        }
        if moved {
            self.script_redraw = true;
            if self.script.is_some() {
                self.fire(DOCUMENT_NODE, "scroll", EventInit::default());
            }
        }
    }
}
