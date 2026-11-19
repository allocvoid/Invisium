//! Turning what changed (the document's change log, state the style pass compares itself)
//! into per-node marks for an incremental pass, using the reach map of `invalidate.rs`.
//!
//! Marks live on the FLATTENED tree: `M_BELOW` climbs from a marked node through its flat
//! parents (a slotted node's slot, a shadow tree's host), because that is the tree the walk
//! goes down. Where slot assignment or a node's place in the flattened tree may have changed
//! (a host's children, `slot` / `name` attributes, slots moving, `attachShadow`), the host's
//! whole subtree is forgotten and restyled ("re-slotting"), so nothing that left the
//! flattened tree keeps a style.

use super::invalidate::{changed_feats, Feat, InvalMap, M_BELOW, M_SELF, M_SUB, R_DESC, R_FULL, R_HAS, R_HAS_DEEP, R_HAS_SIB, R_SELF, R_SIB, R_SIB_DESC};
use super::restyle::IncState;
use super::{StyleInput, StyleStore};
use crate::atom::a;
use crate::dom::shadow::Slotting;
use crate::dom::{ChangeLog, Document, NodeId, DOCUMENT_NODE, NO_NODE};

pub(super) struct Marks<'a> {
    pub doc: &'a Document,
    pub m: Vec<u8>,
    pub map: &'a InvalMap,
    pub sl: Option<&'a Slotting>,
}

/// What an incremental pass must do: the marks, and nodes whose styles (and everything below
/// them, shadow trees included) are forgotten first.
pub(super) struct Pending {
    pub marks: Vec<u8>,
    pub clear: Vec<NodeId>,
    pub clear_below: Vec<NodeId>,
}

fn connected(doc: &Document, n: NodeId) -> bool {
    doc.is_valid(n) && doc.is_connected(n)
}

pub(super) fn focus_chain(doc: &Document, focus: NodeId) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut n = focus;
    while n != NO_NODE && doc.is_valid(n) && out.len() <= doc.nodes.len() {
        out.push(n);
        n = doc.parent(n);
    }
    out
}

impl Marks<'_> {
    /// The parent in the flattened tree (`NO_NODE`: none, or not in the flattened tree).
    fn flat_parent(&self, n: NodeId) -> NodeId {
        let doc = self.doc;
        let p = doc.parent(n);
        if p == NO_NODE {
            return doc.shadow_host(n); // a shadow root hangs below its host
        }
        if let Some(sl) = self.sl {
            if doc.shadow.root_of.contains_key(&p) {
                // a host's own children show only through the slot they are assigned to
                return sl.slot_of.get(&n).copied().unwrap_or(NO_NODE);
            }
        }
        p
    }

    pub fn set(&mut self, n: NodeId, bit: u8) {
        if n == NO_NODE || n as usize >= self.m.len() || !self.doc.is_element(n) {
            return;
        }
        self.m[n as usize] |= bit;
        let mut p = self.flat_parent(n);
        let mut steps = 0;
        while p != NO_NODE && (p as usize) < self.m.len() && self.m[p as usize] & M_BELOW == 0 && steps <= self.m.len() {
            self.m[p as usize] |= M_BELOW;
            p = self.flat_parent(p);
            steps += 1;
        }
    }

    /// Mark what a change with reach `flags` at `n` can restyle. False: restyle everything.
    pub fn apply(&mut self, n: NodeId, flags: u8) -> bool {
        if flags & R_FULL != 0 {
            return false;
        }
        let doc = self.doc;
        if flags & R_SELF != 0 {
            self.set(n, M_SELF);
        }
        if flags & R_DESC != 0 {
            self.set(n, M_SUB);
        }
        if flags & (R_SIB | R_SIB_DESC) != 0 {
            let bit = if flags & R_SIB_DESC != 0 { M_SUB } else { M_SELF };
            let mut s = doc.next_element(n);
            while s != NO_NODE {
                self.set(s, bit);
                s = doc.next_element(s);
            }
        }
        if flags & R_HAS_DEEP != 0 && !self.deep_has(n) {
            return false;
        }
        if flags & R_HAS != 0 {
            let mut p = n;
            while p != NO_NODE && doc.is_element(p) {
                self.set(p, M_SELF);
                if flags & R_HAS_SIB != 0 {
                    let mut s = doc.prev_element(p);
                    while s != NO_NODE {
                        self.set(s, M_SELF);
                        s = doc.prev_element(s);
                    }
                }
                p = doc.parent(p);
            }
        }
        true
    }

    /// Ancestors-or-self of `n` (and their earlier siblings, if needed) that may carry a
    /// `:has()` away from the subject restyle as far as that compound reaches.
    pub fn deep_has(&mut self, n: NodeId) -> bool {
        let map = self.map;
        if map.anchors.is_empty() {
            return true;
        }
        let doc = self.doc;
        let mut p = n;
        while p != NO_NODE && doc.is_element(p) {
            let mut s = p;
            while s != NO_NODE {
                if let Some(el) = doc.element(s) {
                    for an in &map.anchors {
                        if an.may_match(el) && !self.apply(s, R_SELF | an.reach) {
                            return false;
                        }
                    }
                }
                s = if map.anchors_sib { doc.prev_element(s) } else { NO_NODE };
            }
            p = doc.parent(p);
        }
        true
    }
}

/// Forget host `h`'s whole subtree and restyle it (its flattened children may have changed).
fn reslot(doc: &Document, marks: &mut Marks, pend_below: &mut Vec<NodeId>, h: NodeId) {
    if connected(doc, h) && !pend_below.contains(&h) {
        pend_below.push(h);
        marks.set(h, M_SUB);
    }
}

/// Turn a change log and state changes into marks. `None`: restyle everything.
pub(super) fn mark_changes(
    map: &InvalMap,
    inc: &IncState,
    prev: &StyleStore,
    input: &StyleInput,
    log: &ChangeLog,
    sl: Option<&Slotting>,
) -> Option<Pending> {
    let doc = input.doc;
    if log.overflow || map.unknown {
        return None;
    }
    let mut marks = Marks { doc, m: vec![0u8; doc.nodes.len()], map, sl };
    let mut clear: Vec<NodeId> = Vec::new();
    let mut below: Vec<NodeId> = Vec::new();
    let is_host = |n: NodeId| doc.shadow.root_of.contains_key(&n);
    let mut feats: Vec<Feat> = Vec::new();
    // attributes
    for (n, old) in &log.attrs {
        let n = *n;
        if !connected(doc, n) {
            continue;
        }
        let Some(el) = doc.element(n) else { continue };
        feats.clear();
        if !changed_feats(old, el, &mut feats) {
            continue;
        }
        // inline style and presentational hints
        marks.set(n, M_SELF);
        for &f in &feats {
            if !marks.apply(n, map.get(f)) {
                return None;
            }
        }
        // presentational hints of table cells come from their table
        if el.tag == a::TABLE && feats.iter().any(|f| matches!(f, Feat::Attr(x) if *x == a::CELLPADDING || *x == a::BORDER)) {
            marks.set(n, M_SUB);
        }
    }
    // the tree
    let index_flags = map.get(Feat::ChildIndex) | map.get(Feat::SiblingOrder);
    if index_flags & R_FULL != 0 && !log.children.is_empty() {
        return None;
    }
    let dir_flags = if map.dir_text { map.get(Feat::Attr(a::DIR)) } else { 0 };
    for &p in &log.children {
        if p == DOCUMENT_NODE || !connected(doc, p) {
            continue; // (the root element is compared by the caller)
        }
        if is_host(p) {
            reslot(doc, &mut marks, &mut below, p);
        }
        if !marks.apply(p, map.get(Feat::Empty)) {
            return None;
        }
        let last = doc.children(p).filter(|&c| doc.is_element(c)).last().unwrap_or(NO_NODE);
        if map.has_any {
            // `:has()` on `p`, its ancestors and (with `+` / `~`) on earlier siblings of the
            // changed place: every child of `p`, and the earlier siblings of the ancestors
            let at = if map.has_sib && last != NO_NODE { last } else { p };
            let f = R_SELF | R_HAS | if map.has_sib { R_HAS_SIB } else { 0 };
            if !marks.apply(at, f) || !marks.deep_has(at) {
                return None;
            }
        }
        if index_flags != 0 {
            let bit = if index_flags & (R_DESC | R_SIB_DESC) != 0 { M_SUB } else { M_SELF };
            for c in doc.children(p) {
                marks.set(c, bit);
            }
        }
        if dir_flags != 0 {
            // text below an element whose direction comes from its text
            let mut e = p;
            while e != NO_NODE && doc.is_element(e) {
                let auto = match doc.attr(e, a::DIR) {
                    Some(d) => d.trim().eq_ignore_ascii_case("auto"),
                    None => doc.tag(e).as_str() == "bdi",
                };
                if auto && !marks.apply(e, dir_flags) {
                    return None;
                }
                e = doc.parent(e);
            }
        }
    }
    for &n in &log.removed {
        if doc.is_valid(n) {
            clear.push(n);
            below.push(n);
        }
    }
    for &n in &log.inserted {
        if connected(doc, n) {
            clear.push(n);
            below.push(n);
            marks.set(n, M_SUB);
        }
    }
    // custom elements defined since the last pass
    let defined = map.get(Feat::Defined);
    for &n in &log.states {
        if connected(doc, n) && !marks.apply(n, defined) {
            return None;
        }
    }
    // slot assignment that changed without a change to the host's children
    let empty = Slotting::default();
    let (old_sl, new_sl) = (prev.slotting.as_deref().unwrap_or(&empty), sl.unwrap_or(&empty));
    for (&k, &s) in old_sl.slot_of.iter() {
        if new_sl.slot_of.get(&k) != Some(&s) && doc.is_valid(k) && is_host(doc.parent(k)) {
            reslot(doc, &mut marks, &mut below, doc.parent(k));
        }
    }
    for (&k, &s) in new_sl.slot_of.iter() {
        if old_sl.slot_of.get(&k) != Some(&s) && is_host(doc.parent(k)) {
            reslot(doc, &mut marks, &mut below, doc.parent(k));
        }
    }
    // the top layer (`:modal`, and `::backdrop` exists only there)
    let modal = map.get(Feat::Modal);
    for (from, to) in [(&inc.top_layer, &doc.top_layer), (&doc.top_layer, &inc.top_layer)] {
        for &n in from.iter() {
            if !to.contains(&n) && connected(doc, n) {
                marks.set(n, M_SELF);
                if !marks.apply(n, modal) {
                    return None;
                }
            }
        }
    }
    // hover, focus, target
    let state = |old: &[NodeId], new: &[NodeId], f: Feat, marks: &mut Marks| -> bool {
        let flags = map.get(f);
        if flags == 0 {
            return true;
        }
        let gone = old.iter().filter(|&&n| !new.contains(&n));
        let came = new.iter().filter(|&&n| !old.contains(&n));
        for &n in gone.chain(came) {
            if connected(doc, n) && !marks.apply(n, flags) {
                return false;
            }
        }
        true
    };
    let chain = focus_chain(doc, input.focus);
    let ok = state(&inc.hover, input.hover, Feat::Hover, &mut marks)
        && state(&inc.active, input.active, Feat::Active, &mut marks)
        && state(&[inc.focus], &[input.focus], Feat::Focus, &mut marks)
        && state(&inc.focus_chain, &chain, Feat::FocusWithin, &mut marks)
        && state(&[inc.target], &[input.target], Feat::Target, &mut marks);
    if !ok {
        return None;
    }
    // animated elements are cascaded again (their overrides may have changed)
    for &n in prev.base.keys() {
        marks.set(n, M_SELF);
    }
    if let Some(over) = input.animated {
        for (&n, v) in over {
            if !v.is_empty() && connected(doc, n) {
                marks.set(n, M_SELF);
            }
        }
    }
    Some(Pending { marks: marks.m, clear, clear_below: below })
}
