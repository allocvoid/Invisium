//! Slot assignment kept from pass to pass. A full pass works it out for every shadow root and
//! remembers each root's part; an incremental pass works out again only the roots the change
//! log touched (a host's children, a `slot` attribute on a host's child, anything inside the
//! shadow tree: slots moving or renamed, a new root) and reuses the rest. When unsure a root
//! counts as touched.

use super::*;
use crate::dom::changes::{hash_value, OldAttrs};
use crate::dom::shadow::RootSlots;
use crate::dom::ChangeLog;
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct SlotState {
    /// Each shadow root's slots and assignment, as of the last pass.
    roots: HashMap<NodeId, Rc<RootSlots>>,
}

fn add(s: &mut Slotting, rs: &RootSlots) {
    s.slots.extend(rs.slots.iter().copied());
    for (&k, v) in &rs.assigned {
        s.assigned.insert(k, v.clone());
    }
    for (&k, &v) in &rs.slot_of {
        s.slot_of.insert(k, v);
    }
}

/// Did attribute `name` change since `old` was recorded?
fn attr_changed(old: &OldAttrs, el: &Element, name: Atom) -> bool {
    let before = old.attrs.iter().find(|(n, _)| *n == name).map(|(_, h)| *h);
    before != el.attr(name).map(hash_value)
}

impl SlotState {
    pub fn memory_bytes(&self) -> usize {
        self.roots.capacity() * 24
    }

    /// Work out every root's assignment.
    pub fn full(&mut self, doc: &Document) -> Option<Rc<Slotting>> {
        self.roots.clear();
        if !doc.has_shadow_trees() {
            return None;
        }
        let mut s = Slotting::default();
        for &root in doc.shadow.root_of.values() {
            let rs = doc.root_slots(root);
            add(&mut s, &rs);
            self.roots.insert(root, rs);
        }
        Some(Rc::new(s))
    }

    /// The assignment after the changes in `log`, from `prev` (the last pass's), and the hosts
    /// whose assignment changed (their flattened subtrees must be restyled whole).
    pub fn update(&mut self, doc: &Document, log: &ChangeLog, prev: Option<&Rc<Slotting>>) -> (Option<Rc<Slotting>>, Vec<NodeId>) {
        if !doc.has_shadow_trees() {
            self.roots.clear();
            return (None, Vec::new());
        }
        let Some(prev) = prev else {
            // the first shadow trees: everything is new
            let s = self.full(doc);
            return (s, doc.shadow.root_of.keys().copied().collect());
        };
        let host_root = |n: NodeId| if n == NO_NODE { NO_NODE } else { doc.shadow.root_of.get(&n).copied().unwrap_or(NO_NODE) };
        let mut dirty: Vec<NodeId> = Vec::new();
        let mut seen: HashSet<NodeId> = HashSet::new();
        let mut note = |r: NodeId| {
            if r != NO_NODE && doc.is_shadow_root(r) && seen.insert(r) {
                dirty.push(r);
            }
        };
        let slot_attr = Atom::new("slot");
        for (n, old) in &log.attrs {
            let Some(el) = doc.element(*n) else { continue };
            // a host's child asking for another slot; a slot taking another name
            if attr_changed(old, el, slot_attr) {
                note(host_root(doc.parent(*n)));
            }
            if el.tag == crate::dom::shadow::slot_tag() && attr_changed(old, el, a::NAME) {
                note(doc.scope_of(*n));
            }
        }
        for &p in &log.children {
            if doc.is_valid(p) {
                note(host_root(p));
                note(doc.scope_of(p));
            }
        }
        for &n in &log.inserted {
            if doc.is_valid(n) {
                note(host_root(n)); // `attachShadow`
            }
        }
        if self.roots.len() != doc.shadow.root_of.len() {
            for &r in doc.shadow.root_of.values() {
                if !self.roots.contains_key(&r) {
                    note(r);
                }
            }
        }
        if dirty.is_empty() {
            return (Some(prev.clone()), Vec::new());
        }
        let mut s = Slotting { assigned: prev.assigned.clone(), slot_of: prev.slot_of.clone(), slots: prev.slots.clone() };
        let olds: Vec<(NodeId, Option<Rc<RootSlots>>)> = dirty.iter().map(|&r| (r, self.roots.get(&r).cloned())).collect();
        for o in olds.iter().filter_map(|(_, o)| o.as_ref()) {
            for sl in &o.slots {
                s.slots.remove(sl);
                s.assigned.remove(sl);
            }
            for k in o.slot_of.keys() {
                s.slot_of.remove(k);
            }
        }
        let mut reslot = Vec::new();
        for (r, old) in olds {
            let new = doc.root_slots(r);
            add(&mut s, &new);
            if old.map_or(true, |o| o.slot_of != new.slot_of || o.assigned != new.assigned || o.slots != new.slots) {
                reslot.push(doc.shadow_host(r));
            }
            self.roots.insert(r, new);
        }
        (Some(Rc::new(s)), reslot)
    }
}

/// Panic unless two slot assignments are the same (the comparison check).
pub(super) fn compare_slotting(inc: Option<&Slotting>, full: Option<&Slotting>) {
    let empty = Slotting::default();
    let (x, y) = (inc.unwrap_or(&empty), full.unwrap_or(&empty));
    assert!(x.slot_of == y.slot_of && x.assigned == y.assigned && x.slots == y.slots, "incremental style: slot assignment differs from a full pass");
}
