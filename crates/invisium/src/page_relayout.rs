//! Partial layout on a page (layout speed, step 2; the layout side is `layout/relayout.rs`).
//!
//! A full layout runs whenever `dirty_layout` is set: by anything that does not say what
//! changed (a web font, `invalidate`, a canvas size, a shadow root, ...), the first layout, a new
//! viewport size, layout reuse switched off. A partial layout runs only through
//! `relayout.pending`, which is set only where every change since the last layout was recorded
//! in `relayout.dirty`:
//! - the DOM change log each style pass takes (`relayout_log`): parents whose children or text
//!   changed, inserted nodes, attributes layout reads, a `<select>` with anything changed below;
//! - each style pass's old and new styles (`relayout_styled`) and each animation step that
//!   changes a field layout reads (`relayout_restyled`);
//! - image sizes that arrived or went (`relayout_node`).
//! What cannot be recorded (the change log overflowed, a shadow root, slot assignment) sets
//! `relayout.broken`, and the next layout is a full one.

use super::Page;
use crate::atom::a;
use crate::dom::{ChangeLog, Document, NodeId, NO_NODE};
use crate::layout::relayout::{self, Dirty};
use crate::layout::relayout_check::{check_partial_layout, check_unchanged_layout};
use crate::layout::reuse::{self, classify, R_EXPLICIT, R_FIRST, R_VIEWPORT};
use crate::layout::reuse_check::CheckInput;
use crate::layout::{LayoutInput, LayoutTree, NO_BOX};
use crate::style::{StyleStore, NO_STYLE};
use crate::text::FontSystem;

#[derive(Default)]
pub(crate) struct RelayoutState {
    /// A partial layout is due; everything that changed since the last layout is in `dirty`.
    pub(crate) pending: bool,
    pub(crate) dirty: Dirty,
    /// Something changed that could not be recorded: the next layout is a full one (why).
    pub(crate) broken: Option<&'static str>,
    /// The last layout read document changes no style pass had taken yet: the earlier values
    /// in the change log are not what that layout saw, so the next style pass asks for a layout
    /// of what the log names whatever the values (`reuse_dom`).
    pub(crate) ahead: bool,
}

/// Does the log hold any change?
pub(super) fn log_holds(log: &ChangeLog) -> bool {
    log.overflow || !log.children.is_empty() || !log.inserted.is_empty() || !log.removed.is_empty() || !log.attrs.is_empty() || !log.states.is_empty()
}

/// `n` or an ancestor is a `<select>`, whose width is that of its widest option's text: mark it.
fn note_select(doc: &Document, mut n: NodeId, d: &mut Dirty) {
    for _ in 0..4096 {
        if n == NO_NODE || !doc.is_valid(n) {
            return;
        }
        if doc.tag(n) == a::SELECT {
            d.nodes.insert(n);
            return;
        }
        n = doc.parent(n);
    }
}

/// Record what of a DOM change log layout reads.
fn note_log(doc: &Document, log: &ChangeLog, d: &mut Dirty) -> Result<(), &'static str> {
    if log.overflow {
        return Err("too many document changes, or a new document");
    }
    for &p in &log.children {
        d.nodes.insert(p);
        note_select(doc, p, d);
    }
    for &c in &log.inserted {
        if !doc.is_valid(c) {
            return Err("an inserted node that is not in the document");
        }
        if doc.shadow.root_of.contains_key(&c) {
            return Err("a shadow root was attached");
        }
        d.inserted.insert(c);
        d.nodes.insert(doc.parent(c));
        note_select(doc, c, d);
    }
    // Every element whose attributes were touched, whatever the values now: a layout may have
    // read a value in between (a partial layout before the style pass, `relayout_run`), that
    // differs from both the value before and the value now, or an attribute added and taken
    // away again. (Comparing with the earlier values missed an attribute set back.)
    for &(n, _) in &log.attrs {
        if doc.element(n).is_some() {
            d.nodes.insert(n);
            note_select(doc, n, d);
        }
    }
    Ok(())
}

/// Record the elements whose computed style (or `::before` / `::after` style) differs between
/// two stores in a field layout reads.
fn note_styles(old: &StyleStore, new: &StyleStore, d: &mut Dirty) -> Result<(), &'static str> {
    let differs = |x: u32, y: u32| match (old.styles.get(x as usize), new.styles.get(y as usize)) {
        (Some(p), Some(q)) => !std::rc::Rc::ptr_eq(p, q) && classify(p, q).is_err(),
        _ => true,
    };
    let len = old.of_node.len().max(new.of_node.len());
    for n in 0..len as NodeId {
        let (x, y) = (old.id_of(n), new.id_of(n));
        let changed = match (x == NO_STYLE, y == NO_STYLE) {
            (true, true) => false,
            (false, false) => differs(x, y),
            _ => true,
        };
        if changed {
            d.styled.insert(n);
        }
    }
    for (om, nm) in [(&old.before, &new.before), (&old.after, &new.after)] {
        for (n, &x) in om {
            if nm.get(n).map_or(true, |&y| differs(x, y)) {
                d.styled.insert(*n);
            }
        }
        for n in nm.keys() {
            if !om.contains_key(n) {
                d.styled.insert(*n);
            }
        }
    }
    let same_slots = match (old.slotting.as_deref(), new.slotting.as_deref()) {
        (None, None) => true,
        (Some(x), Some(y)) => std::ptr::eq(x, y) || (x.assigned == y.assigned && x.slot_of == y.slot_of && x.slots == y.slots),
        (Some(x), None) | (None, Some(x)) => x.assigned.is_empty() && x.slot_of.is_empty() && x.slots.is_empty(),
    };
    if !same_slots {
        return Err("slot assignment changed");
    }
    Ok(())
}

impl Page {
    /// May the next layout be a partial one?
    fn relayout_possible(&self) -> bool {
        reuse::reuse_on()
            && relayout::partial_on()
            && !self.dirty_layout
            && self.relayout.broken.is_none()
            && self.reuse.ever
            && self.laid_out
            && self.tree.root != NO_BOX
            && self.viewport == self.reuse.vp
    }

    fn relayout_due(&mut self) {
        self.relayout.pending = true;
        self.dirty_paint = true;
    }

    /// What layout reads of element `n` changed outside styles and the DOM (its image size):
    /// lay out it and what depends on it, or everything if that is not possible.
    pub(crate) fn relayout_node(&mut self, n: NodeId) {
        if self.dirty_layout {
            return;
        }
        if !self.relayout_possible() {
            self.dirty_layout = true;
            return;
        }
        self.relayout.dirty.nodes.insert(n);
        if self.reuse.why.is_none() {
            self.reuse.why = Some((R_EXPLICIT, "image size"));
        }
        self.relayout_due();
    }

    /// An animation step changed a field layout reads of `node`'s style. Returns true if a
    /// partial layout will follow (else the caller asks for a full one).
    pub(super) fn relayout_restyled(&mut self, node: NodeId) -> bool {
        if !self.relayout_possible() {
            return false;
        }
        self.relayout.dirty.styled.insert(node);
        self.relayout_due();
        true
    }

    /// The style pass is about to take `log`: record what in it layout reads.
    pub(super) fn relayout_log(&mut self, log: &ChangeLog) {
        if std::mem::take(&mut self.relayout.ahead) && log_holds(log) && !self.dirty_layout && self.reuse.why.is_none() {
            // the tree was laid out from changes in this log: what the style pass compares
            // them with is not what that layout saw (a value set back meanwhile looks unchanged)
            self.reuse.why = Some((R_EXPLICIT, "laid out before the style pass took the changes"));
        }
        if self.dirty_layout || self.relayout.broken.is_some() || !reuse::reuse_on() || !relayout::partial_on() {
            return;
        }
        if let Err(w) = note_log(&self.doc, log, &mut self.relayout.dirty) {
            self.relayout.broken = Some(w);
        }
    }

    /// A style pass turned `old` into `self.styles` and layout reads something that changed:
    /// record the elements whose styles changed and ask for a partial layout. Returns false if
    /// that is not possible (the caller asks for a full one).
    pub(super) fn relayout_styled(&mut self, old: &StyleStore) -> bool {
        if !self.relayout_possible() {
            return false;
        }
        if let Err(w) = note_styles(old, &self.styles, &mut self.relayout.dirty) {
            self.relayout.broken = Some(w);
            return false;
        }
        self.relayout_due();
        true
    }

    /// A layout (full or partial) was done: did it read changes no style pass has taken yet?
    pub(super) fn relayout_laid_out(&mut self) {
        self.relayout.ahead = log_holds(&self.doc.changes);
    }

    /// The layout tree is up to date (laid out, or kept because nothing that changed matters).
    pub(super) fn relayout_forget(&mut self) {
        self.relayout.pending = false;
        self.relayout.broken = None;
        self.relayout.dirty.clear();
    }

    /// A full layout ran: count why it was not a partial one (`--dump`).
    pub(super) fn relayout_count_full(&self) {
        let why = match (self.relayout.broken, self.reuse.why) {
            (Some(b), _) => b,
            _ if !relayout::partial_on() => "partial layout switched off",
            (_, Some((R_FIRST, _))) | (_, None) if !self.reuse.ever => "first layout",
            (_, Some((R_FIRST, _))) => "no layout to start from",
            (_, Some((R_VIEWPORT, _))) => "viewport size",
            (_, Some((R_EXPLICIT, "layout reuse switched off"))) => "layout reuse switched off",
            _ => "asked for without saying what changed (web font, invalidate, canvas size, shadow root, ...)",
        };
        relayout::count_full(why);
    }

    /// Lay out only what changed (`relayout.dirty`). Returns false if a full layout is needed
    /// instead (`relayout.broken` says why).
    pub(super) fn relayout_run(&mut self, fonts: &mut FontSystem) -> bool {
        self.relayout.pending = false;
        if !self.relayout_possible() {
            self.relayout.broken.get_or_insert("the viewport or the tree changed meanwhile");
            return false;
        }
        // Changes no style pass has taken yet (made without asking for one): layout reads the
        // document as it is now, with the styles it has, so they are recorded here the way the
        // next style pass records them (that pass then asks for another layout). Changes to
        // nodes outside the document match no box.
        if let Err(w) = note_log(&self.doc, &self.doc.changes, &mut self.relayout.dirty) {
            self.relayout.broken = Some(w);
            return false;
        }
        let d = &self.relayout.dirty;
        if (d.styled.len() + d.nodes.len() + d.inserted.len()) * 2 > self.doc.nodes.len() {
            // (would reuse little and cost more than a full layout)
            self.relayout.broken = Some("most of the document changed");
            return false;
        }
        let t0 = std::time::Instant::now();
        let dirty = std::mem::take(&mut self.relayout.dirty);
        let old = std::mem::replace(&mut self.tree, LayoutTree::empty());
        let input = LayoutInput {
            doc: &self.doc,
            styles: &mut self.styles,
            fonts,
            viewport_w: self.viewport.0,
            viewport_h: self.viewport.1,
            image_sizes: &self.image_sizes,
        };
        match relayout::relayout(old, input, &dirty) {
            Ok(tree) => self.tree = tree,
            Err(why) => {
                self.relayout.broken = Some(why);
                return false;
            }
        }
        // as after a full layout (page.rs `update_style_layout`)
        self.hits_valid.set(false);
        self.dirty_paint = true;
        self.edit.drop_line_caches();
        self.clamp_scroll();
        self.sync_inner();
        self.tree.place_sticky(&self.styles, self.scroll, self.viewport);
        self.geom_changed = true;
        self.find.relaid = true;
        self.lazy.relaid();
        self.pass_ms[1] = t0.elapsed().as_secs_f32() * 1000.0;
        self.reuse_done();
        if relayout::check_partial() {
            check_partial_layout(
                &self.tree,
                &self.styles,
                CheckInput { doc: &self.doc, fonts, viewport: self.viewport, image_sizes: &self.image_sizes, scroll: self.scroll },
            );
        }
        true
    }

    /// Check mode: the layouts run so far, at the start of `update`.
    pub(super) fn relayout_idle_start(&self) -> Option<u64> {
        relayout::check_partial().then(|| reuse::layout_stats().0)
    }

    /// Check mode, at the end of `update`: if no layout ran in it (nothing asked for one, or a
    /// style pass found nothing layout reads), the tree must still be what a full layout gives.
    /// Costs one full layout per such update, in check mode only.
    pub(super) fn relayout_idle_check(&mut self, fonts: &mut FontSystem, runs: Option<u64>) {
        let Some(r) = runs else { return };
        if reuse::layout_stats().0 != r || !self.laid_out || self.tree.root == NO_BOX || self.layout_stale() || !reuse::reuse_on() {
            return;
        }
        // with this page's fonts: `update` with nothing to do returns before it chooses them, and
        // a frame's page is updated while its parent's are chosen (a web font of the parent named
        // like a family the frame asks for would be taken)
        let before = fonts.scope();
        fonts.set_scope(self.font_scope);
        check_unchanged_layout(
            &self.tree,
            &self.styles,
            CheckInput { doc: &self.doc, fonts, viewport: self.viewport, image_sizes: &self.image_sizes, scroll: self.scroll },
        );
        fonts.set_scope(before);
    }
}

#[cfg(test)]
#[path = "page_relayout_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "page_relayout_bench.rs"]
mod bench;

#[cfg(test)]
#[path = "page_relayout_mix.rs"]
mod mix;
