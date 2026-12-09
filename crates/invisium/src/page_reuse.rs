//! Layout reuse on a page: after a style pass (or an animation laying values over styles), the
//! layout tree is kept when nothing layout reads changed (`layout/reuse.rs` decides what that
//! is). Inputs of layout and where a change to each is seen:
//! - computed styles: the old and new style stores are compared (`reuse_styled`, `reuse_anim`);
//! - the DOM (tree, text, attributes): the change log the style pass takes (`reuse_dom`);
//! - the viewport size: remembered at each layout;
//! - image sizes, web fonts, canvas sizes, shadow roots, text set by script: their code sets
//!   `dirty_layout` itself, as before.
//!
//! A kept tree gets its boxes pointed at the new styles, its scrollable overflow measured again
//! when a transform moved, and is painted again (`reuse_keep`).

use super::Page;
use crate::dom::{ChangeLog, NodeId};
use crate::layout::reuse::{self, R_EXPLICIT, R_FIRST, R_STYLE, R_TREE, R_VIEWPORT};
use crate::layout::reuse_check::{check_kept, CheckInput};
use crate::layout::NO_BOX;
use crate::style::{ComputedStyle, StyleStore};
use crate::text::FontSystem;
use std::rc::Rc;

#[derive(Default)]
pub(crate) struct ReuseState {
    /// Why the next layout runs, when this module asked for it.
    pub(crate) why: Option<(usize, &'static str)>,
    /// Parents whose child lists or text changed since the last style pass.
    parents: Vec<NodeId>,
    /// Styles changed and the tree was kept: `reuse_keep` brings it up to date.
    pending: bool,
    /// Box style ids must be looked up again (a style pass, or an element got its own style).
    relink: bool,
    /// A transform changed value: the scrollable overflow moves.
    moved: bool,
    /// The viewport the tree was laid out for.
    pub(crate) vp: (f32, f32),
    /// A layout ran on this page.
    pub(crate) ever: bool,
    /// A style pass ran since the tree's style ids were set (`relink`'s `same_store`).
    restyled: bool,
}

impl Page {
    /// The layout tree is not up to date: a style pass or a layout is due, or a kept tree still
    /// has to follow styles an animation changed (`reuse_keep`). Whatever reads geometry, boxes
    /// or hits brings it up to date first.
    pub(crate) fn layout_stale(&self) -> bool {
        self.dirty_style || self.dirty_layout || self.reuse.pending || self.relayout.pending
    }

    /// Animations just laid new values over styles (`frame`): bring a kept tree up to date now,
    /// so that animation events, frame callbacks and hit tests in this frame see them.
    pub(super) fn reuse_now(&mut self) {
        if !(self.reuse.pending || self.relayout.pending) || self.dirty_style || self.dirty_layout {
            return;
        }
        if let Some(f) = self.fonts.clone() {
            if let Ok(mut f) = f.try_borrow_mut() {
                self.update_style_layout(&mut f);
            }
        }
    }

    /// The style pass is about to take `log`: note what in it layout reads.
    pub(super) fn reuse_dom(&mut self, log: &ChangeLog) {
        // (what of it a partial layout needs: page_relayout.rs)
        self.relayout_log(log);
        if self.dirty_layout || self.reuse.why.is_some() || !reuse::reuse_on() {
            return;
        }
        if let Err(w) = reuse::dom_change(&self.doc, log, &self.styles, &mut self.reuse.parents) {
            self.reuse.why = Some(w);
        }
    }

    /// A style pass turned `old` into `self.styles`: ask for a layout if layout reads anything
    /// that changed, else keep the tree (`reuse_keep` updates it).
    pub(super) fn reuse_styled(&mut self, old: &StyleStore) {
        let parents = std::mem::take(&mut self.reuse.parents);
        if self.dirty_layout {
            return;
        }
        // `partial`: a layout of only what changed may do (page_relayout.rs)
        let mut partial = true;
        let why = if !reuse::reuse_on() {
            partial = false;
            Some((R_EXPLICIT, "layout reuse switched off"))
        } else if let Some(w) = self.reuse.why.take() {
            Some(w)
        } else if !self.reuse.ever || !self.laid_out || self.tree.root == NO_BOX {
            partial = false;
            Some((R_FIRST, "no layout to keep"))
        } else if self.viewport != self.reuse.vp {
            partial = false;
            Some((R_VIEWPORT, "viewport size"))
        } else if reuse::tree_change(&self.doc, &parents, old, &self.styles) {
            Some((R_TREE, "children or text"))
        } else {
            match reuse::store_change(old, &self.styles) {
                Err(w) => Some(w),
                Ok(moved) => {
                    self.reuse.pending = true;
                    self.reuse.relink = true;
                    self.reuse.restyled = true;
                    self.reuse.moved |= moved;
                    None
                }
            }
        };
        if let Some(w) = why {
            self.reuse.why = Some(w);
            if !(partial && self.relayout_styled(old)) {
                self.dirty_layout = true;
            }
        }
    }

    /// An animation laid values over `node`'s style (`before` is what it was; `fresh`: the
    /// element got a style of its own, the boxes still point at the shared one). Returns true
    /// if that needs a layout.
    pub(super) fn reuse_anim(&mut self, node: NodeId, before: Option<Rc<ComputedStyle>>, fresh: bool) -> bool {
        let after = self.styles.get(node);
        if !reuse::reuse_on() {
            // as before layout reuse: a new style, or a transform set or removed, lays out
            let had = before.as_ref().map_or(false, |s| s.has_transform());
            return fresh || had != after.map_or(false, |s| s.has_transform());
        }
        let (Some(b), Some(a)) = (before, after) else { return true };
        match reuse::classify(&b, a) {
            Err(w) => {
                if self.reuse.ever && !self.dirty_layout && self.reuse.why.is_none() {
                    self.reuse.why = Some((R_STYLE, w));
                }
                // a layout of this element and what depends on it, if possible (page_relayout.rs)
                !self.relayout_restyled(node)
            }
            Ok(moved) => {
                self.reuse.pending = true;
                self.reuse.relink |= fresh;
                self.reuse.moved |= moved;
                false
            }
        }
    }

    /// No layout is due: bring a kept tree up to date with the styles changed since.
    pub(super) fn reuse_keep(&mut self, fonts: &mut FontSystem) {
        if self.relayout.pending {
            // a partial layout is due (page_relayout.rs); if it cannot be done, a full one
            if !self.relayout_run(fonts) {
                self.dirty_layout = true;
            }
            return;
        }
        if !std::mem::take(&mut self.reuse.pending) {
            return;
        }
        // nothing that changed since the last layout matters to it
        self.relayout_forget();
        let relinked = std::mem::take(&mut self.reuse.relink);
        let same_store = !std::mem::take(&mut self.reuse.restyled);
        if relinked && !reuse::relink(&mut self.tree, &mut self.styles, same_store) {
            self.reuse.why = Some((reuse::R_PSEUDO, "a box without a style"));
            self.reuse.moved = false;
            self.dirty_layout = true;
            return;
        }
        let moved = std::mem::take(&mut self.reuse.moved);
        if moved {
            reuse::refresh_overflow(&mut self.tree, &self.styles, &self.doc, self.viewport.0);
            self.clamp_scroll();
            self.geom_changed = true;
            self.lazy.animated = true;
        }
        if relinked || moved {
            // scroll containers' scrollbars and sticky boxes follow scroll sizes and styles
            self.sync_inner();
            self.tree.place_sticky(&self.styles, self.scroll, self.viewport);
        }
        self.hits_valid.set(false);
        self.dirty_paint = true;
        if relinked {
            // what find in page searches may depend on styles (page_find.rs)
            self.find.relaid = true;
        }
        reuse::count_skip();
        if reuse::check_enabled() {
            // what `sync_inner` makes of the kept tree is what it makes of a fresh one (the
            // trees are compared below): it must already be in place
            let (bars, any) = (self.tree.inner_scroll.clone(), self.inner.any_scrollable);
            self.sync_inner();
            assert!(
                bars == self.tree.inner_scroll && any == self.inner.any_scrollable,
                "layout reuse (INVIS_LAYOUT_CHECK): inner scroll state of the kept layout is stale: {bars:?} / {:?}",
                self.tree.inner_scroll
            );
            check_kept(
                &self.tree,
                &self.styles,
                CheckInput { doc: &self.doc, fonts, viewport: self.viewport, image_sizes: &self.image_sizes, scroll: self.scroll },
            );
        }
    }

    /// A full layout just ran.
    pub(super) fn reuse_laid_out(&mut self) {
        self.relayout_count_full();
        self.reuse_done();
    }

    /// A full or partial layout just ran.
    pub(super) fn reuse_done(&mut self) {
        self.relayout_forget();
        self.relayout_laid_out();
        let (why, what) = self.reuse.why.take().unwrap_or(if self.reuse.ever { (R_EXPLICIT, "") } else { (R_FIRST, "") });
        let r = &mut self.reuse;
        r.ever = true;
        r.vp = self.viewport;
        r.pending = false;
        r.relink = false;
        r.moved = false;
        r.restyled = false;
        r.parents.clear();
        reuse::count_run(why, what, self.pass_ms[1] as f64);
    }
}

#[cfg(test)]
#[path = "page_reuse_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "page_reuse_bench.rs"]
mod bench;

#[cfg(test)]
#[path = "page_reuse_tests2.rs"]
mod tests2;
