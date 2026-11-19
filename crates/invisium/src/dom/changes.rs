//! What changed in a document since the style system last looked, so that a style pass can
//! restyle only what a change can affect. Every mutating `Document` method records here;
//! too many changes (or a fresh document) set `overflow`, and the next pass is a full one.
//! State kept outside the tree and its attributes is either recorded here too (`states`:
//! custom-element definitions) or compared by the style pass itself (the top layer, slot
//! assignment, hover / focus / target).

use super::{Document, NodeData, NodeId, NO_NODE};
use crate::atom::Atom;
use std::collections::hash_map::DefaultHasher;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};

/// The attributes of an element before the first change since the last style pass.
pub struct OldAttrs {
    pub id: Atom,
    pub classes: Box<[Atom]>,
    /// (name, hash of the value)
    pub attrs: Box<[(Atom, u64)]>,
}

/// Limits: past these the log gives up and asks for a full pass (memory stays bounded).
const MAX_ATTR_ENTRIES: usize = 4096;
const MAX_TREE_ENTRIES: usize = 65536;

pub struct ChangeLog {
    /// Elements whose attributes may have changed (each once), with their earlier attributes.
    pub attrs: Vec<(NodeId, OldAttrs)>,
    /// Parents whose child list changed, or one of whose text children changed (each once).
    pub children: Vec<NodeId>,
    /// Nodes put into a parent (or that became a shadow host).
    pub inserted: Vec<NodeId>,
    /// Nodes taken out of a parent.
    pub removed: Vec<NodeId>,
    /// Elements whose custom-element state changed (`:defined`).
    pub states: Vec<NodeId>,
    /// Too much changed to keep track, or the document is new: restyle everything.
    pub overflow: bool,
    seen_attrs: HashSet<NodeId>,
    seen_children: HashSet<NodeId>,
}

impl Default for ChangeLog {
    fn default() -> Self {
        ChangeLog {
            attrs: Vec::new(),
            children: Vec::new(),
            inserted: Vec::new(),
            removed: Vec::new(),
            states: Vec::new(),
            overflow: false,
            seen_attrs: HashSet::new(),
            seen_children: HashSet::new(),
        }
    }
}

pub fn hash_value(v: &str) -> u64 {
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

impl ChangeLog {
    /// A log that asks for a full pass (a new document).
    pub fn everything() -> ChangeLog {
        ChangeLog { overflow: true, ..ChangeLog::default() }
    }

    /// Bytes held by the log (bounded by the limits above).
    pub fn memory_bytes(&self) -> usize {
        let attrs: usize = self.attrs.iter().map(|(_, o)| 48 + o.classes.len() * 4 + o.attrs.len() * 16).sum();
        attrs
            + (self.children.capacity() + self.inserted.capacity() + self.removed.capacity() + self.states.capacity()) * 4
            + (self.seen_attrs.capacity() + self.seen_children.capacity()) * 8
    }

    fn give_up(&mut self) {
        *self = ChangeLog::everything();
    }

    fn tree_full(&self) -> bool {
        self.children.len() + self.inserted.len() + self.removed.len() + self.states.len() >= MAX_TREE_ENTRIES
    }

    pub(crate) fn note_children(&mut self, parent: NodeId) {
        if self.overflow || parent == NO_NODE {
            return;
        }
        if self.tree_full() {
            return self.give_up();
        }
        if self.seen_children.insert(parent) {
            self.children.push(parent);
        }
    }

    pub(crate) fn note_inserted(&mut self, node: NodeId) {
        if self.overflow {
            return;
        }
        if self.tree_full() {
            return self.give_up();
        }
        self.inserted.push(node);
    }

    pub(crate) fn note_removed(&mut self, node: NodeId) {
        if self.overflow {
            return;
        }
        if self.tree_full() {
            return self.give_up();
        }
        self.removed.push(node);
    }

    /// An element's state outside its attributes changed (a custom element was defined).
    pub(crate) fn note_state(&mut self, node: NodeId) {
        if self.overflow {
            return;
        }
        if self.tree_full() {
            return self.give_up();
        }
        self.states.push(node);
    }
}

impl Document {
    /// Record an element's attributes before they may be changed.
    pub(super) fn note_attrs(&mut self, id: NodeId) {
        let log = &mut self.changes;
        if log.overflow || log.seen_attrs.contains(&id) {
            return;
        }
        if log.attrs.len() >= MAX_ATTR_ENTRIES {
            return log.give_up();
        }
        let NodeData::Element(e) = &self.nodes[id as usize].data else { return };
        let old = OldAttrs {
            id: e.id,
            classes: e.classes.clone().into_boxed_slice(),
            attrs: e.attrs.iter().map(|x| (x.name, hash_value(&x.value))).collect(),
        };
        log.seen_attrs.insert(id);
        log.attrs.push((id, old));
    }

    /// Append to a text node's data (the parser merging adjacent text). Returns false, and
    /// changes nothing, if `id` is not a text node.
    pub fn append_to_text(&mut self, id: NodeId, s: &str) -> bool {
        let parent = self.nodes[id as usize].parent;
        match &mut self.nodes[id as usize].data {
            NodeData::Text(t) => t.push_str(s),
            _ => return false,
        }
        // `:empty` and `:dir()` of a `dir=auto` ancestor read text
        self.changes.note_children(parent);
        true
    }

    /// The changes since the last call (the style pass takes them).
    pub fn take_changes(&mut self) -> ChangeLog {
        std::mem::take(&mut self.changes)
    }
}
