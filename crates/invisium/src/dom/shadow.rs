//! Shadow trees: which element hosts which shadow root, slot assignment, the flattened tree that
//! style and layout walk, and custom-element "defined" states.
//!
//! A shadow root is a document-fragment node (tag `#document-fragment`) that is not a child of its
//! host: the host -> root link lives here, so ordinary tree walks (`children`, `descendants`,
//! `contains`) stay inside one tree, as the DOM standard wants. Code that must see through shadow
//! boundaries (connectedness, style sheets, rendering) asks for it explicitly.
//!
//! Insertion refuses to put a node into its own shadow-including descendant, so host links never
//! form a cycle; the walks that follow them are bounded all the same (by the number of nodes), so
//! a mistake elsewhere cannot hang the engine.

use super::{Document, NodeData, NodeId, DOCUMENT_NODE, NO_NODE};
use crate::atom::{a, Atom};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// What a shadow root knows about itself.
#[derive(Clone, Copy, Debug)]
pub struct ShadowInfo {
    pub host: NodeId,
    pub closed: bool,
    pub delegates_focus: bool,
    /// Made by a `<template shadowrootmode>` and not yet claimed by `attachShadow`.
    pub declarative: bool,
}

/// The slots of one shadow root and what is assigned to them.
#[derive(Default)]
pub struct RootSlots {
    /// every `<slot>` in the tree, in tree order
    pub slots: Vec<NodeId>,
    /// slot -> the host's children assigned to it, in tree order
    pub assigned: HashMap<NodeId, Vec<NodeId>>,
    /// host child -> its slot
    pub slot_of: HashMap<NodeId, NodeId>,
}

#[derive(Default)]
pub struct ShadowData {
    /// host -> shadow root
    pub root_of: HashMap<NodeId, NodeId>,
    /// shadow root -> its facts
    pub info: HashMap<NodeId, ShadowInfo>,
    /// Custom elements that are defined (upgraded, or made by their constructor).
    pub defined: HashSet<NodeId>,
    /// Constructed style sheets a tree adopted (`adoptedStyleSheets`): tree root
    /// (`DOCUMENT_NODE` or a shadow root) -> detached `<style>` elements holding their text.
    pub adopted: HashMap<NodeId, Vec<NodeId>>,
    /// Slotting per shadow root, worked out on first use and dropped by any change to the tree
    /// or to an attribute (`Document::shadow_changed`).
    cache: RefCell<HashMap<NodeId, Rc<RootSlots>>>,
    /// How many times a root's slotting was worked out (tests count work with it).
    pub slot_builds: std::cell::Cell<u64>,
}

/// Slot assignment for the whole document, worked out once per style pass.
#[derive(Default)]
pub struct Slotting {
    /// slot -> the nodes assigned to it, in tree order
    pub assigned: HashMap<NodeId, Vec<NodeId>>,
    /// slotted node -> its slot
    pub slot_of: HashMap<NodeId, NodeId>,
    /// every `<slot>` that sits in a shadow tree (only these slot anything)
    pub slots: HashSet<NodeId>,
}

pub fn fragment_tag() -> Atom {
    Atom::new("#document-fragment")
}

pub fn slot_tag() -> Atom {
    Atom::new("slot")
}

/// Names with a dash that the HTML standard reserves: not custom-element names.
const RESERVED: [&str; 8] =
    ["annotation-xml", "color-profile", "font-face", "font-face-src", "font-face-uri", "font-face-format", "font-face-name", "missing-glyph"];

/// Is `tag` a valid custom-element name (enough of the standard's rule for our purposes)?
pub fn is_custom_name(tag: &str) -> bool {
    tag.contains('-') && tag.starts_with(|c: char| c.is_ascii_lowercase()) && !RESERVED.contains(&tag)
}

/// Elements that may host a shadow root (besides valid custom-element names).
fn may_host(tag: &str) -> bool {
    matches!(
        tag,
        "article" | "aside" | "blockquote" | "body" | "div" | "footer" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
            | "header" | "main" | "nav" | "p" | "section" | "span"
    ) || is_custom_name(tag)
}

impl Document {
    pub fn has_shadow_trees(&self) -> bool {
        !self.shadow.root_of.is_empty()
    }

    /// The tree or an attribute changed: cached slotting is stale.
    #[inline]
    pub(super) fn shadow_changed(&mut self) {
        let c = self.shadow.cache.get_mut();
        if !c.is_empty() {
            c.clear();
        }
    }

    /// An upper bound on any walk through the tree (it cannot hold more nodes than this).
    #[inline]
    fn walk_limit(&self) -> usize {
        self.nodes.len() + 1
    }

    #[inline]
    pub fn shadow_root(&self, host: NodeId) -> NodeId {
        self.shadow.root_of.get(&host).copied().unwrap_or(NO_NODE)
    }

    /// The host of `root` if it is a shadow root.
    #[inline]
    pub fn shadow_host(&self, root: NodeId) -> NodeId {
        self.shadow.info.get(&root).map_or(NO_NODE, |i| i.host)
    }

    #[inline]
    pub fn is_shadow_root(&self, n: NodeId) -> bool {
        self.shadow.info.contains_key(&n)
    }

    /// Can `host` take a shadow root? `Err` carries the DOM exception name.
    pub fn can_attach_shadow(&self, host: NodeId) -> Result<(), &'static str> {
        let tag = self.tag(host);
        if !self.is_element(host) || tag == fragment_tag() || !may_host(tag.as_str()) {
            return Err("NotSupportedError");
        }
        match self.shadow.root_of.get(&host).and_then(|r| self.shadow.info.get(r)) {
            Some(i) if !i.declarative => Err("NotSupportedError"),
            _ => Ok(()),
        }
    }

    /// Give `host` a shadow root (or, if it has an unclaimed declarative one, empty and claim
    /// that). The caller checked `can_attach_shadow`.
    pub fn attach_shadow(&mut self, host: NodeId, closed: bool, delegates_focus: bool) -> NodeId {
        self.shadow_changed();
        if let Some(&root) = self.shadow.root_of.get(&host) {
            self.remove_children(root);
            if let Some(i) = self.shadow.info.get_mut(&root) {
                i.declarative = false;
                i.closed = closed;
                i.delegates_focus = delegates_focus;
            }
            return root;
        }
        let root = self.create_element(fragment_tag(), Vec::new());
        // the host's flattened children change completely (style treats it as newly inserted)
        self.changes.note_inserted(host);
        self.shadow.root_of.insert(host, root);
        self.shadow.info.insert(root, ShadowInfo { host, closed, delegates_focus, declarative: false });
        root
    }

    /// The root of the tree `n` is in (the node itself when it has no parent).
    pub fn tree_root(&self, n: NodeId) -> NodeId {
        let mut t = n;
        for _ in 0..self.walk_limit() {
            let p = self.nodes[t as usize].parent;
            if p == NO_NODE {
                return t;
            }
            t = p;
        }
        t
    }

    /// The shadow root whose tree holds `n`, or `NO_NODE` for the document tree and detached trees.
    pub fn scope_of(&self, n: NodeId) -> NodeId {
        if !self.has_shadow_trees() {
            return NO_NODE;
        }
        let r = self.tree_root(n);
        if self.is_shadow_root(r) {
            r
        } else {
            NO_NODE
        }
    }

    /// The parent in the composed tree: a shadow root's parent is its host.
    pub fn composed_parent(&self, n: NodeId) -> NodeId {
        let p = self.nodes[n as usize].parent;
        if p != NO_NODE {
            return p;
        }
        self.shadow_host(n)
    }

    /// The composed ancestors of `n` (parents, and hosts above shadow roots), nearest first;
    /// bounded by the number of nodes.
    pub fn composed_ancestors(&self, n: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let mut cur = n;
        (0..self.walk_limit()).map_while(move |_| {
            cur = self.composed_parent(cur);
            (cur != NO_NODE).then_some(cur)
        })
    }

    /// True if `ancestor` is `node` or a shadow-including ancestor of it.
    pub fn composed_contains(&self, ancestor: NodeId, node: NodeId) -> bool {
        node == ancestor || self.composed_ancestors(node).any(|a| a == ancestor)
    }

    /// True if the node is attached to the document, also through shadow roots and their hosts.
    pub(super) fn composed_connected(&self, node: NodeId) -> bool {
        let mut n = node;
        for _ in 0..self.walk_limit() {
            let top = self.tree_root(n);
            if top == DOCUMENT_NODE {
                return true;
            }
            match self.shadow.info.get(&top) {
                Some(i) => n = i.host,
                None => return false,
            }
        }
        false
    }

    /// Nodes below `root` in shadow-including tree order: an element, then its shadow root and
    /// that tree, then its children. Excludes `root`.
    pub fn shadow_including_descendants(&self, root: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut stack: Vec<NodeId> = Vec::new();
        let push_kids = |doc: &Document, n: NodeId, stack: &mut Vec<NodeId>| {
            let mut c = doc.nodes[n as usize].last_child;
            while c != NO_NODE {
                stack.push(c);
                c = doc.nodes[c as usize].prev;
            }
            if let Some(&r) = doc.shadow.root_of.get(&n) {
                stack.push(r);
            }
        };
        push_kids(self, root, &mut stack);
        let limit = self.walk_limit();
        while let Some(n) = stack.pop() {
            // every node is reached at most once in a tree without cycles
            if out.len() >= limit {
                break;
            }
            out.push(n);
            push_kids(self, n, &mut stack);
        }
        out
    }

    /// The slot name a slottable asks for: an element's `slot` attribute, "" for text.
    fn slot_name_of(&self, n: NodeId) -> Option<&str> {
        match &self.nodes[n as usize].data {
            NodeData::Element(e) => Some(e.attr(Atom::new("slot")).unwrap_or("")),
            NodeData::Text(_) => Some(""),
            _ => None,
        }
    }

    /// The slotting of one shadow root, from the cache or worked out (one walk of the shadow
    /// tree and one pass over the host's children).
    pub fn root_slots(&self, root: NodeId) -> Rc<RootSlots> {
        if let Some(r) = self.shadow.cache.borrow().get(&root) {
            return r.clone();
        }
        self.shadow.slot_builds.set(self.shadow.slot_builds.get() + 1);
        let mut rs = RootSlots::default();
        let host = self.shadow_host(root);
        if host != NO_NODE {
            let slot = slot_tag();
            // the first slot in tree order wins a name
            let mut by_name: HashMap<&str, NodeId> = HashMap::new();
            for d in self.descendants(root) {
                if self.tag(d) == slot {
                    rs.slots.push(d);
                    by_name.entry(self.attr(d, a::NAME).unwrap_or("")).or_insert(d);
                }
            }
            if !by_name.is_empty() {
                for c in self.children(host) {
                    let Some(want) = self.slot_name_of(c) else { continue };
                    if let Some(&sl) = by_name.get(want) {
                        rs.assigned.entry(sl).or_default().push(c);
                        rs.slot_of.insert(c, sl);
                    }
                }
            }
        }
        let rs = Rc::new(rs);
        self.shadow.cache.borrow_mut().insert(root, rs.clone());
        rs
    }

    /// Slot assignment of every shadow host in the document.
    pub fn slotting(&self) -> Slotting {
        let mut s = Slotting::default();
        for &root in self.shadow.root_of.values() {
            let rs = self.root_slots(root);
            s.slots.extend(rs.slots.iter().copied());
            for (&k, v) in &rs.assigned {
                s.assigned.insert(k, v.clone());
            }
            for (&k, &v) in &rs.slot_of {
                s.slot_of.insert(k, v);
            }
        }
        s
    }

    /// The slot `n` is assigned to (`NO_NODE` if none).
    pub fn assigned_slot(&self, n: NodeId) -> NodeId {
        let host = self.nodes[n as usize].parent;
        if host == NO_NODE {
            return NO_NODE;
        }
        let Some(&root) = self.shadow.root_of.get(&host) else { return NO_NODE };
        self.root_slots(root).slot_of.get(&n).copied().unwrap_or(NO_NODE)
    }

    /// The nodes assigned to `slot`.
    pub fn assigned_nodes(&self, slot: NodeId) -> Vec<NodeId> {
        let root = self.scope_of(slot);
        if root == NO_NODE || self.tag(slot) != slot_tag() {
            return Vec::new();
        }
        self.root_slots(root).assigned.get(&slot).cloned().unwrap_or_default()
    }

    /// Children in the flattened tree: a host shows its shadow root's children, a slot its
    /// assigned nodes (or, with none, its own children as fallback), anything else its children.
    pub fn flat_children(&self, n: NodeId, s: &Slotting, out: &mut Vec<NodeId>) {
        out.clear();
        if let Some(&root) = self.shadow.root_of.get(&n) {
            out.extend(self.children(root));
            return;
        }
        if s.slots.contains(&n) {
            if let Some(list) = s.assigned.get(&n) {
                out.extend_from_slice(list);
                return;
            }
        }
        out.extend(self.children(n));
    }

    /// Attach the shadow roots of `<template shadowrootmode>` elements after a parse: each
    /// template's content becomes its parent's shadow root and the template goes away.
    pub fn attach_declarative_shadow_roots(&mut self) {
        // templates inside other templates' contents count too (ids grow in document order)
        let templates: Vec<NodeId> = (0..self.nodes.len() as NodeId)
            .filter(|&n| {
                self.tag(n) == a::TEMPLATE
                    && self.attr(n, Atom::new("shadowrootmode")).map_or(false, |m| m.eq_ignore_ascii_case("open") || m.eq_ignore_ascii_case("closed"))
            })
            .collect();
        // innermost first, so nested declarative roots end up inside their outer roots' content
        for &t in templates.iter().rev() {
            let host = self.parent(t);
            if host == NO_NODE || self.can_attach_shadow(host).is_err() || self.shadow.root_of.contains_key(&host) {
                continue;
            }
            let closed = self.attr(t, Atom::new("shadowrootmode")).map_or(false, |m| m.eq_ignore_ascii_case("closed"));
            let focus = self.attr(t, Atom::new("shadowrootdelegatesfocus")).is_some();
            let root = self.attach_shadow(host, closed, focus);
            if let Some(i) = self.shadow.info.get_mut(&root) {
                i.declarative = true;
            }
            let kids: Vec<NodeId> = self.children(self.content_or_self(t)).collect();
            for k in kids {
                self.append_child(root, k);
            }
            self.detach(t);
        }
    }

    /// The tree a style sheet owned by `owner` applies to: a shadow root, or `NO_NODE` for the
    /// document.
    pub fn sheet_scope(&self, owner: NodeId) -> NodeId {
        for (&scope, list) in &self.shadow.adopted {
            if list.contains(&owner) {
                return if scope == DOCUMENT_NODE { NO_NODE } else { scope };
            }
        }
        self.scope_of(owner)
    }

    /// Is this a custom element that is not defined yet? (`:defined` is its negation.)
    pub fn is_undefined_custom(&self, n: NodeId) -> bool {
        match &self.nodes[n as usize].data {
            NodeData::Element(e) => is_custom_name(e.tag.as_str()) && !self.shadow.defined.contains(&n),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 5,000 slots with distinct names and 5,000 children: every question about the root is
    /// answered from one working-out until something changes.
    #[test]
    fn slotting_is_worked_out_once_per_change() {
        let mut d = Document::new();
        let host = d.create_element(Atom::new("x-big"), Vec::new());
        d.append_child(DOCUMENT_NODE, host);
        let root = d.attach_shadow(host, false, false);
        let mut slots = Vec::new();
        let mut kids = Vec::new();
        for i in 0..5000 {
            let s = d.create_element(slot_tag(), vec![(a::NAME, format!("s{i}"))]);
            d.append_child(root, s);
            slots.push(s);
            let c = d.create_element(a::SPAN, vec![(Atom::new("slot"), format!("s{}", 4999 - i))]);
            d.append_child(host, c);
            kids.push(c);
        }
        let before = d.shadow.slot_builds.get();
        for (i, &c) in kids.iter().enumerate() {
            assert_eq!(d.assigned_slot(c), slots[4999 - i]);
        }
        for (i, &s) in slots.iter().enumerate() {
            assert_eq!(d.assigned_nodes(s), vec![kids[4999 - i]]);
        }
        let s = d.slotting();
        assert_eq!(s.slot_of.len(), 5000);
        assert_eq!(d.shadow.slot_builds.get() - before, 1);
        // a change to a `slot` attribute drops the cache; the next question works it out again
        d.element_mut(kids[0]).unwrap().set_attr(Atom::new("slot"), "s0");
        assert_eq!(d.assigned_slot(kids[0]), slots[0]);
        assert_eq!(d.assigned_nodes(slots[0]), vec![kids[0], kids[4999]]);
        assert_eq!(d.shadow.slot_builds.get() - before, 2);
    }

    #[test]
    fn host_links_never_make_walks_endless() {
        let mut d = Document::new();
        let host = d.create_element(a::DIV, Vec::new());
        d.append_child(DOCUMENT_NODE, host);
        let root = d.attach_shadow(host, false, false);
        // force the cycle insertion refuses, to check the walks stop anyway
        d.append_child(root, host);
        assert!(!d.is_connected(host));
        assert!(d.shadow_including_descendants(root).len() <= d.nodes.len() + 1);
        assert!(d.composed_ancestors(host).count() <= d.nodes.len() + 1);
        assert!(!d.composed_contains(DOCUMENT_NODE, host));
    }

    #[test]
    fn reserved_names_are_not_custom() {
        for n in ["font-face", "missing-glyph", "annotation-xml", "color-profile", "font-face-src", "font-face-uri", "font-face-format", "font-face-name"] {
            assert!(!is_custom_name(n), "{n}");
        }
        assert!(is_custom_name("x-a"));
    }
}
