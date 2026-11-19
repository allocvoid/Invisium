//! The document's selection: what the user selects in page text with the pointer and the
//! keyboard, what script sees as `getSelection()`, what is painted as a highlight and what
//! Ctrl+C copies. Text in text fields is not part of it (that is `page_edit.rs`).
//!
//! The selection is a live range (`dom/live.rs`, so it moves with the DOM) and a direction.
//! Painting and copying compare positions through an order index: every node of the composed
//! tree numbered in document order (a shadow tree before the host's own children), rebuilt
//! only when the tree changed. A pointer move during a drag hit-tests, finds the character
//! under the pointer in its line's fragments and repaints; layout does not run again.

use super::Page;
use crate::atom::a;
use crate::dom::live::Point;
use crate::dom::{Document, NodeData, NodeId, DOCUMENT_NODE, NO_NODE};
use crate::script::EventInit;
use crate::style::{Display, UserSelect};
use crate::text_bounds as tb;
use std::cmp::Ordering;
use std::collections::HashMap;

#[path = "page_select_geom.rs"]
mod geom;
#[path = "page_select_input.rs"]
mod input;
#[path = "page_select_text.rs"]
pub(crate) mod text;
#[cfg(test)]
#[path = "page_select_tests.rs"]
mod tests;

const NONE: u32 = u32::MAX;

/// A position in document order: (node number * 2 + 1 inside character data, or * 2 right
/// before a node; offset). Comparing keys compares boundary points as the DOM standard does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Key(pub u64, pub u32);

#[derive(Default)]
pub(crate) struct SelState {
    /// The live range that is the selection (`None`: no range, `rangeCount` 0).
    pub slot: Option<u32>,
    /// The anchor is the range's end.
    pub backward: bool,
    /// Live ranges script holds, with how many `Range` objects hold each.
    pub script: HashMap<u32, u32>,
    /// A press that selects is going on: how (1 characters, 2 words, 3 blocks) and the unit
    /// it selected first.
    pub drag: bool,
    pub drag_mode: u8,
    pub drag_unit: (Point, Point),
    /// The selection changed and `selectionchange` has not been fired for it yet.
    pub change_due: bool,
    /// Collections the range table forced (`rangeCollect`), and the engine's collection count
    /// as script first and last saw it (`rangeGcCount`): what forcing costs, for tests.
    pub forced_gcs: u64,
    pub gc_seen: Option<(u64, u64)>,
    order: Vec<u32>,
    last: Vec<u32>,
    seq: Vec<NodeId>,
    /// (tree generation, slotting builds) the order was made for.
    order_gen: Option<(u64, u64)>,
    /// Painting keys of the current range (made by `prepare_paint`).
    paint: Option<(Key, Key, NodeId, usize, NodeId, usize)>,
}

/// What the painter needs to know of the selection.
pub(crate) struct SelPaint<'a> {
    order: &'a [u32],
    last: &'a [u32],
    s: Key,
    e: Key,
    s_node: NodeId,
    s_byte: usize,
    e_node: NodeId,
    e_byte: usize,
}

impl SelPaint<'_> {
    /// The selected bytes of a text node's data, if any.
    pub fn text_bytes(&self, node: NodeId) -> Option<(usize, usize)> {
        let pre = *self.order.get(node as usize)?;
        if pre == NONE {
            return None;
        }
        let major = pre as u64 * 2 + 1;
        let lo = match self.s.0.cmp(&major) {
            Ordering::Greater => return None,
            Ordering::Equal if self.s_node == node => self.s_byte,
            Ordering::Equal => return None,
            Ordering::Less => 0,
        };
        let hi = match self.e.0.cmp(&major) {
            Ordering::Less => return None,
            Ordering::Equal if self.e_node == node => self.e_byte,
            // the end of an element whose last node this is
            Ordering::Equal => usize::MAX,
            Ordering::Greater => usize::MAX,
        };
        (lo < hi).then_some((lo, hi))
    }

    /// Whether all of an element lies inside the selection.
    pub fn covers(&self, el: NodeId) -> bool {
        match (self.order.get(el as usize), self.last.get(el as usize)) {
            (Some(&pre), Some(&last)) if pre != NONE => self.s <= Key(pre as u64 * 2, 0) && Key(last as u64 * 2 + 1, u32::MAX) <= self.e,
            _ => false,
        }
    }
}

/// Whether `n` holds character data (text, comments).
fn is_char_data(doc: &Document, n: NodeId) -> bool {
    matches!(doc.node(n).data, NodeData::Text(_) | NodeData::Comment(_))
}

/// The `k`th child of `n` (`NO_NODE` past the last).
fn nth_child(doc: &Document, n: NodeId, k: u32) -> NodeId {
    doc.children(n).nth(k as usize).unwrap_or(NO_NODE)
}

/// Compare two boundary points as the DOM standard does; `None` when they are in different
/// trees.
pub(crate) fn compare_points(doc: &Document, a: Point, b: Point) -> Option<Ordering> {
    if a.node == b.node {
        return Some(a.off.cmp(&b.off));
    }
    let chain = |n: NodeId| {
        let mut v = vec![n];
        let mut p = doc.parent(n);
        while p != NO_NODE {
            v.push(p);
            p = doc.parent(p);
        }
        v.reverse();
        v
    };
    let (ca, cb) = (chain(a.node), chain(b.node));
    if ca[0] != cb[0] {
        return None;
    }
    let k = ca.iter().zip(&cb).take_while(|(x, y)| x == y).count();
    if k == ca.len() {
        // a's node holds b's
        return Some(if doc.index_of(cb[k]) < a.off { Ordering::Greater } else { Ordering::Less });
    }
    if k == cb.len() {
        return Some(if doc.index_of(ca[k]) < b.off { Ordering::Less } else { Ordering::Greater });
    }
    let mut s = ca[k];
    while s != NO_NODE {
        if s == cb[k] {
            return Some(Ordering::Less);
        }
        s = doc.node(s).next;
    }
    Some(Ordering::Greater)
}

/// A walk of the composed tree in the order layout shows it (the flattened tree, as
/// `dom/shadow.rs` gives it to style and layout): a host's shadow tree, where each slot shows
/// the host's children assigned to it; then what is never shown is still numbered (the
/// host's children no slot takes, a slot's own children when it has assigned ones).
#[derive(Default)]
pub(crate) struct Flat {
    /// shadow root -> the tree its host is in
    outer: HashMap<NodeId, NodeId>,
}

impl Flat {
    /// The children of `n` (in tree `scope`: a shadow root, or `NO_NODE`) in that order, each
    /// with the tree it is in.
    pub(crate) fn kids(&mut self, doc: &Document, n: NodeId, scope: NodeId, out: &mut Vec<(NodeId, NodeId)>) {
        out.clear();
        if doc.is_element(n) && doc.has_shadow_trees() {
            let sr = doc.shadow_root(n);
            if sr != NO_NODE {
                self.outer.insert(sr, scope);
                out.push((sr, sr));
                let rs = doc.root_slots(sr);
                out.extend(doc.children(n).filter(|c| !rs.slot_of.contains_key(c)).map(|c| (c, scope)));
                return;
            }
            if scope != NO_NODE && doc.tag(n) == crate::dom::shadow::slot_tag() {
                if let Some(list) = doc.root_slots(scope).assigned.get(&n) {
                    let host_scope = self.outer.get(&scope).copied().unwrap_or(NO_NODE);
                    out.extend(list.iter().map(|&c| (c, host_scope)));
                }
            }
        }
        out.extend(doc.children(n).map(|c| (c, scope)));
    }
}

impl SelState {
    /// Number every node of the composed tree in the order it is shown (when the tree or
    /// its slotting changed).
    fn ensure_order(&mut self, doc: &Document) {
        let gen = (doc.live.tree_gen, if doc.has_shadow_trees() { doc.shadow.slot_builds.get() } else { 0 });
        if self.order_gen == Some(gen) && self.order.len() == doc.nodes.len() {
            return;
        }
        let n = doc.nodes.len();
        self.order.clear();
        self.order.resize(n, NONE);
        self.last.clear();
        self.last.resize(n, 0);
        self.seq.clear();
        let mut flat = Flat::default();
        let mut kids = Vec::new();
        let mut stack: Vec<(NodeId, bool, NodeId)> = vec![(DOCUMENT_NODE, false, NO_NODE)];
        while let Some((id, exit, scope)) = stack.pop() {
            if exit {
                self.last[id as usize] = self.seq.len() as u32 - 1;
                continue;
            }
            if self.order[id as usize] != NONE {
                continue;
            }
            self.order[id as usize] = self.seq.len() as u32;
            self.seq.push(id);
            stack.push((id, true, scope));
            flat.kids(doc, id, scope, &mut kids);
            stack.extend(kids.iter().rev().map(|&(c, s)| (c, false, s)));
        }
        // (working out the slotting may have counted a build: the order is for what it is now)
        let gen = (doc.live.tree_gen, if doc.has_shadow_trees() { doc.shadow.slot_builds.get() } else { 0 });
        self.order_gen = Some(gen);
    }

    /// The key of a boundary point (`None` when it is not in the document).
    fn key(&self, doc: &Document, p: Point) -> Option<Key> {
        let pre = *self.order.get(p.node as usize)?;
        if pre == NONE {
            return None;
        }
        if is_char_data(doc, p.node) {
            return Some(Key(pre as u64 * 2 + 1, p.off));
        }
        match nth_child(doc, p.node, p.off) {
            NO_NODE => Some(Key(self.last[p.node as usize] as u64 * 2 + 1, u32::MAX)),
            c => self.order.get(c as usize).filter(|&&o| o != NONE).map(|&o| Key(o as u64 * 2, 0)),
        }
    }

    pub(crate) fn view(&self) -> Option<SelPaint<'_>> {
        let (s, e, s_node, s_byte, e_node, e_byte) = self.paint?;
        Some(SelPaint { order: &self.order, last: &self.last, s, e, s_node, s_byte, e_node, e_byte })
    }
}

/// Byte offset in a text node's data of a UTF-16 offset.
fn byte_of(doc: &Document, p: Point) -> usize {
    doc.text(p.node).map_or(0, |t| tb::from_utf16(t, p.off as usize))
}

impl Page {
    // ───────────── the selection's range ─────────────

    /// The selection's range, start before end.
    pub(crate) fn sel_range(&self) -> Option<(Point, Point)> {
        let s = self.doc.live.get(self.sel.slot?)?;
        Some((s.start, s.end))
    }

    /// Anchor and focus.
    pub(crate) fn sel_points(&self) -> Option<(Point, Point)> {
        let (s, e) = self.sel_range()?;
        Some(if self.sel.backward { (e, s) } else { (s, e) })
    }

    /// Whether there is a selection that is not collapsed.
    pub(crate) fn has_selection_own(&self) -> bool {
        self.sel_range().is_some_and(|(s, e)| s != e)
    }

    /// The selection changed; `shown`: it was or is drawn (not collapsed).
    fn sel_changed(&mut self, shown: bool) {
        if shown {
            self.dirty_paint = true;
        }
        self.sel.change_due = true;
    }

    /// Select from `anchor` to `focus` (in either order).
    pub(crate) fn set_sel(&mut self, anchor: Point, focus: Point) {
        let backward = compare_points(&self.doc, anchor, focus) == Some(Ordering::Greater);
        let (s, e) = if backward { (focus, anchor) } else { (anchor, focus) };
        let id = match self.sel.slot {
            Some(id) => id,
            None => match self.doc.live.alloc(DOCUMENT_NODE) {
                Some(id) => {
                    self.sel.slot = Some(id);
                    id
                }
                None => return,
            },
        };
        let before = self.sel_range();
        if before == Some((s, e)) && self.sel.backward == backward {
            return;
        }
        self.doc.live.set(id, s, e);
        self.sel.backward = backward;
        self.sel_changed(s != e || before.is_some_and(|(a, b)| a != b));
    }

    /// The selection lets go of its range (script may still hold it).
    pub(crate) fn drop_sel_slot(&mut self) {
        let shown = self.has_selection_own();
        if let Some(id) = self.sel.slot.take() {
            if !self.sel.script.contains_key(&id) {
                self.doc.live.release(id);
            }
            self.sel.backward = false;
            self.sel_changed(shown);
        }
    }

    /// `removeAllRanges` / `addRange`: the selection's range becomes script's range `id`.
    pub(crate) fn sel_use_slot(&mut self, id: Option<u32>, backward: bool) {
        if self.sel.slot != id {
            self.drop_sel_slot();
            self.sel.slot = id.filter(|&i| self.doc.live.get(i).is_some());
        }
        self.sel.backward = backward && self.sel.slot.is_some();
        self.sel_changed(true);
    }

    /// A new live range for a script `Range` (`None` when too many are alive).
    pub(crate) fn script_range_new(&mut self) -> Option<u32> {
        let id = self.doc.live.alloc(DOCUMENT_NODE)?;
        self.sel.script.insert(id, 1);
        Some(id)
    }

    /// Another `Range` object stands for live range `id` (the selection's, handed to script).
    pub(crate) fn script_range_hold(&mut self, id: u32) {
        *self.sel.script.entry(id).or_insert(0) += 1;
    }

    /// A `Range` object for live range `id` was collected.
    pub(crate) fn script_range_free(&mut self, id: u32) {
        let Some(c) = self.sel.script.get_mut(&id) else { return };
        *c -= 1;
        if *c == 0 {
            self.sel.script.remove(&id);
            if self.sel.slot != Some(id) {
                self.doc.live.release(id);
            }
        }
    }

    /// Escape, or a press somewhere that cannot be selected: no selection any more. Returns
    /// true if there was one to drop.
    pub fn clear_selection(&mut self) -> bool {
        let mut changed = false;
        let n = self.focus_frame;
        if let Some(f) = self.frames.get_mut(&n) {
            changed |= f.page.clear_selection();
        }
        if self.sel_range().is_some() {
            self.drop_sel_slot();
            self.flush_selection_change();
            changed = true;
        }
        changed
    }

    /// Whether this document (or the frame that has the keyboard) has selected text.
    pub fn has_selection(&self) -> bool {
        if self.focus_frame != NO_NODE {
            if let Some(f) = self.frames.get(&self.focus_frame) {
                return f.page.has_selection();
            }
        }
        self.has_selection_own()
    }

    /// Fire the `selectionchange` that user input made due.
    pub(crate) fn flush_selection_change(&mut self) {
        if std::mem::take(&mut self.sel.change_due) && self.script.is_some() {
            self.fire(DOCUMENT_NODE, "selectionchange", EventInit::default());
        }
    }

    // ───────────── painting ─────────────

    /// Work out what the painter needs (`self.sel.view()` hands it over).
    pub(crate) fn prepare_selection_paint(&mut self) {
        self.sel.paint = None;
        let Some((s, e)) = self.sel_range().filter(|(s, e)| s != e) else { return };
        // (in shown order: see `range_keys`)
        self.sel.paint = self.range_keys(s, e);
    }


    // ───────────── what may be selected ─────────────

    /// The style that decides about `n` (a text node goes by its parent).
    fn sel_style(&self, n: NodeId) -> Option<&crate::style::ComputedStyle> {
        let e = self.element_of(n);
        if e == NO_NODE {
            return None;
        }
        self.styles.get(e)
    }

    pub(crate) fn user_select(&self, n: NodeId) -> UserSelect {
        self.sel_style(n).map_or(UserSelect::Text, |s| s.user_select)
    }

    /// The outermost element around `n` (itself included) whose `user-select` is `want`.
    fn outermost(&self, n: NodeId, want: UserSelect) -> NodeId {
        let mut out = NO_NODE;
        let mut e = self.element_of(n);
        while e != NO_NODE && e != DOCUMENT_NODE {
            match self.styles.get(e) {
                Some(s) if s.user_select == want => out = e,
                _ => break,
            }
            e = self.doc.parent(e);
        }
        out
    }

    /// Points right before and right after element `e`.
    fn around(&self, e: NodeId) -> Option<(Point, Point)> {
        let parent = self.doc.parent(e);
        if parent == NO_NODE {
            return None;
        }
        let i = self.doc.index_of(e);
        Some((Point::new(parent, i), Point::new(parent, i + 1)))
    }

    /// The block around `n`: the nearest element that is not laid out inline.
    fn block_of(&self, n: NodeId) -> NodeId {
        let mut e = self.element_of(n);
        while e != NO_NODE && e != DOCUMENT_NODE {
            match self.styles.get(e).map(|s| s.display) {
                Some(Display::Inline | Display::Contents) | None => {}
                Some(_) => return e,
            }
            e = self.doc.parent(e);
        }
        self.doc.body()
    }

    /// Whether the element is a text field or other control whose text is its own.
    fn is_field_text(&self, n: NodeId) -> bool {
        let mut e = self.element_of(n);
        while e != NO_NODE && e != DOCUMENT_NODE {
            if matches!(self.doc.tag(e), a::INPUT | a::TEXTAREA | a::SELECT) {
                return true;
            }
            e = self.doc.parent(e);
        }
        false
    }
}
