//! Which elements a change can restyle, decided from the selectors the stylesheets contain.
//!
//! Every feature a selector tests (an id, a class, an attribute name, a state such as `:hover`,
//! the child index, `:empty`, sibling order) is mapped to how far a change of that feature on
//! one element reaches: the element itself, its descendants, its later siblings (and their
//! subtrees), or, through `:has()`, its ancestors (and their earlier siblings). "Descendants"
//! is taken in the FLATTENED tree, which holds everything a selector can reach downwards: a
//! host's shadow tree (`:host(...) x`, `:host-context()`, `::part()`), a slot's assigned nodes
//! (`::slotted()`), and every composed descendant (`:dir()`, `:lang()`). Anything this map
//! cannot describe asks for a full pass. When unsure it reaches further, never less.

use crate::atom::{a, Atom};
use crate::css::selector::{Combinator, Compound, Pseudo, Selector};
use crate::dom::changes::{hash_value, OldAttrs};
use crate::dom::Element;
use std::collections::HashMap;

/// The element itself.
pub(super) const R_SELF: u8 = 1;
/// Its descendants.
pub(super) const R_DESC: u8 = 2;
/// Its later siblings.
pub(super) const R_SIB: u8 = 4;
/// Its later siblings and their descendants.
pub(super) const R_SIB_DESC: u8 = 8;
/// Its ancestors (`:has()`).
pub(super) const R_HAS: u8 = 16;
/// The earlier siblings of itself and of its ancestors (`:has()` with `+` / `~`).
pub(super) const R_HAS_SIB: u8 = 32;
/// Give up: restyle everything.
pub(super) const R_FULL: u8 = 64;
/// Inside a `:has()` that is not on the subject: the ancestors (or their earlier siblings)
/// that can carry it reach as far as that compound does (see `Anchor`).
pub(super) const R_HAS_DEEP: u8 = 128;

/// Per-node marks for one incremental pass: restyle the element...
pub(super) const M_SELF: u8 = 1;
/// ...and everything below it in the flattened tree.
pub(super) const M_SUB: u8 = 2;
/// Some descendant is marked: the walk goes down here.
pub(super) const M_BELOW: u8 = 4;

/// A compound away from the subject that has a `:has()`: an element matching its plain parts
/// may start or stop matching when something below it changes, and that reaches `reach`.
pub(super) struct Anchor {
    tag: Option<Atom>,
    id: Option<Atom>,
    classes: Vec<Atom>,
    pub reach: u8,
}

impl Anchor {
    pub fn may_match(&self, el: &Element) -> bool {
        self.tag.map_or(true, |t| t == el.tag) && self.id.map_or(true, |i| i == el.id) && self.classes.iter().all(|c| el.classes.contains(c))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Feat {
    Id(Atom),
    Class(Atom),
    Attr(Atom),
    Hover,
    Active,
    Focus,
    FocusWithin,
    Target,
    /// `:empty` (the element's children changed)
    Empty,
    /// `:first-child`, `:nth-*`, `*-of-type`, ... (the element's siblings changed)
    ChildIndex,
    /// `+` / `~` (the element's earlier siblings changed)
    SiblingOrder,
    /// `:defined` (a custom element was defined)
    Defined,
    /// `:modal` (the element entered or left the top layer)
    Modal,
}

#[derive(Default)]
pub(super) struct InvalMap {
    feats: HashMap<Feat, u8>,
    /// Some selector uses `:has()`.
    pub has_any: bool,
    /// Some `:has()` argument involves sibling order.
    pub has_sib: bool,
    /// Some selector uses `:dir()`: text below a `dir=auto` element (or a `<bdi>`) can change
    /// its directionality, which reaches as far as a change of its `dir` attribute.
    pub dir_text: bool,
    /// A selector uses something this map cannot follow: every pass is a full one.
    pub unknown: bool,
    /// What that was (diagnostics).
    pub unknown_why: &'static str,
    /// Compounds away from the subject that carry a `:has()`.
    pub anchors: Vec<Anchor>,
    /// Some such `:has()` involves sibling order.
    pub anchors_sib: bool,
}

fn sibling(c: Combinator) -> bool {
    matches!(c, Combinator::NextSibling | Combinator::SubsequentSibling)
}

/// Reach of a feature in compound `k` (k >= 1) of `sel`, relative to the subject. A slot
/// (`::slotted()`) or a host (`::part()`) has the subject below it in the flattened tree.
fn classify(sel: &Selector, k: usize) -> u8 {
    if !sibling(sel.combs[k - 1]) {
        R_DESC
    } else if k == 1 {
        R_SIB
    } else {
        R_SIB_DESC
    }
}

/// Reach of a feature `inner` away from an element that is itself `outer` away from the subject.
fn combine(outer: u8, inner: u8) -> u8 {
    if outer == 0 {
        inner
    } else if inner == 0 {
        outer
    } else if (outer | inner) & (R_SIB | R_SIB_DESC) != 0 {
        R_DESC | R_SIB_DESC
    } else {
        R_DESC
    }
}

impl InvalMap {
    pub fn get(&self, f: Feat) -> u8 {
        self.feats.get(&f).copied().unwrap_or(0)
    }

    pub fn memory_bytes(&self) -> usize {
        self.feats.capacity() * 16 + self.anchors.capacity() * 48 + self.anchors.iter().map(|x| x.classes.capacity() * 4).sum::<usize>()
    }

    fn add(&mut self, f: Feat, flags: u8) {
        *self.feats.entry(f).or_insert(0) |= flags;
    }

    /// Take in the map of another index (a shadow tree's rules).
    pub fn merge(&mut self, other: InvalMap) {
        for (f, flags) in other.feats {
            self.add(f, flags);
        }
        self.has_any |= other.has_any;
        self.has_sib |= other.has_sib;
        self.dir_text |= other.dir_text;
        self.unknown |= other.unknown;
        if self.unknown_why.is_empty() {
            self.unknown_why = other.unknown_why;
        }
        self.anchors.extend(other.anchors);
        self.anchors_sib |= other.anchors_sib;
    }

    /// Record a top-level selector.
    pub fn add_selector(&mut self, sel: &Selector) {
        self.scan(sel, 0, None);
    }

    /// `outer`: reach of this selector's subject from the real subject. `has`: inside a
    /// `:has()` argument, every feature gets these flags.
    fn scan(&mut self, sel: &Selector, outer: u8, has: Option<u8>) {
        for (k, c) in sel.compounds.iter().enumerate() {
            let reach = if k == 0 { outer } else { combine(outer, classify(sel, k)) };
            let flags = has.unwrap_or(R_SELF | reach);
            if k < sel.combs.len() && sibling(sel.combs[k]) {
                // compound k depends on its earlier siblings
                self.add(Feat::SiblingOrder, flags);
            }
            if let Some(id) = c.id {
                self.add(Feat::Id(id), flags);
            }
            for &cl in &c.classes {
                self.add(Feat::Class(cl), flags);
            }
            for at in &c.attrs {
                self.add(Feat::Attr(at.name), flags);
            }
            for p in &c.pseudos {
                self.pseudo(c, p, reach, flags, has);
            }
        }
    }

    /// A state read from the element or any composed ancestor (`:dir()`, `:lang()`): a change
    /// on an ancestor reaches the element, then as far as the element's own compound does.
    fn inherited_attr(&mut self, name: Atom, reach: u8, has: Option<u8>) {
        match has {
            // Inside a `:has()` argument: a change at E reaches the argument's elements in E's
            // subtree; the `:has()` subjects above them are in E's subtree too, or ancestors of
            // E or their earlier siblings (anchors away from the subject likewise).
            Some(hf) => {
                if hf & R_HAS_DEEP != 0 {
                    self.anchors_sib = true;
                }
                let sib = if hf & R_HAS != 0 { R_HAS_SIB } else { 0 };
                self.add(Feat::Attr(name), hf | R_SELF | R_DESC | sib);
            }
            None => self.add(Feat::Attr(name), R_SELF | reach | combine(R_DESC, reach)),
        }
    }

    fn give_up(&mut self, why: &'static str) {
        self.unknown = true;
        if self.unknown_why.is_empty() {
            self.unknown_why = why;
        }
    }

    #[allow(unreachable_patterns)]
    fn pseudo(&mut self, c: &Compound, p: &Pseudo, reach: u8, flags: u8, has: Option<u8>) {
        match p {
            Pseudo::Hover => self.add(Feat::Hover, flags),
            Pseudo::Active => self.add(Feat::Active, flags),
            Pseudo::Focus => self.add(Feat::Focus, flags),
            Pseudo::FocusWithin => self.add(Feat::FocusWithin, flags),
            Pseudo::Target => self.add(Feat::Target, flags),
            Pseudo::Checked => {
                self.add(Feat::Attr(a::CHECKED), flags);
                self.add(Feat::Attr(a::SELECTED), flags);
            }
            Pseudo::Disabled | Pseudo::Enabled => self.add(Feat::Attr(a::DISABLED), flags),
            Pseudo::Link => self.add(Feat::Attr(a::HREF), flags),
            Pseudo::Empty => self.add(Feat::Empty, flags),
            Pseudo::FirstChild
            | Pseudo::LastChild
            | Pseudo::OnlyChild
            | Pseudo::FirstOfType
            | Pseudo::LastOfType
            | Pseudo::OnlyOfType
            | Pseudo::NthChild(..)
            | Pseudo::NthLastChild(..)
            | Pseudo::NthOfType(..)
            | Pseudo::NthLastOfType(..) => self.add(Feat::ChildIndex, flags),
            Pseudo::Defined => self.add(Feat::Defined, flags),
            Pseudo::Modal => self.add(Feat::Modal, flags),
            // a change of the root element makes the pass a full one anyway; an element becomes
            // a host only through `attachShadow`, which the change log treats as an insertion
            Pseudo::Root | Pseudo::Always | Pseudo::Never | Pseudo::Host(None) => {}
            Pseudo::Not(list) | Pseudo::Is(list) | Pseudo::Where(list) | Pseudo::Host(Some(list)) => {
                for s in list {
                    self.scan(s, reach, has);
                }
            }
            // the host or any composed ancestor of it: what changes there reaches the host
            // (a descendant in the flattened tree) and then as far as the compound does
            Pseudo::HostContext(list) => {
                if has.is_some() {
                    return self.give_up(":host-context() inside :has()");
                }
                for s in list {
                    self.scan(s, combine(R_DESC, reach), None);
                }
            }
            Pseudo::Dir(_) => {
                self.inherited_attr(a::DIR, reach, has);
                self.dir_text = true;
            }
            Pseudo::Lang(_) => self.inherited_attr(a::LANG, reach, has),
            Pseudo::Has(list) => {
                self.has_any = true;
                let sib = list.iter().any(|(c, s)| sibling(*c) || s.combs.iter().any(|&c| sibling(c)));
                self.has_sib |= sib;
                let hf = if let Some(outer) = has {
                    // `:has()` inside `:has()`: the inner argument is matched below the outer
                    // subject, so the outer subjects a change at E can flip are ancestors of E
                    // or their earlier siblings, as for the inner one (anchors likewise)
                    self.has_sib = true;
                    if outer & R_HAS_DEEP != 0 {
                        self.anchors_sib = true;
                    }
                    (outer & R_HAS_DEEP) | R_SELF | R_HAS | R_HAS_SIB
                } else if reach != 0 {
                    self.anchors.push(Anchor { tag: c.tag, id: c.id, classes: c.classes.clone(), reach });
                    self.anchors_sib |= sib;
                    R_HAS_DEEP
                } else {
                    R_SELF | R_HAS | if sib { R_HAS_SIB } else { 0 }
                };
                for (_, s) in list {
                    self.scan(s, 0, Some(hf));
                }
            }
            // a selector feature added later that this map does not know: be safe
            _ => self.give_up("a pseudo-class the invalidation map does not know"),
        }
    }
}

/// Features that differ between an element's earlier attributes and its current ones; also
/// whether anything at all differs.
pub(super) fn changed_feats(old: &OldAttrs, el: &Element, out: &mut Vec<Feat>) -> bool {
    let mut any = false;
    if old.id != el.id {
        any = true;
        for id in [old.id, el.id] {
            if !id.is_none() {
                out.push(Feat::Id(id));
            }
        }
    }
    for &c in old.classes.iter() {
        if !el.classes.contains(&c) {
            out.push(Feat::Class(c));
            any = true;
        }
    }
    for &c in &el.classes {
        if !old.classes.contains(&c) {
            out.push(Feat::Class(c));
            any = true;
        }
    }
    for &(name, h) in old.attrs.iter() {
        let same = el.attr(name).map_or(false, |v| hash_value(v) == h);
        if !same {
            out.push(Feat::Attr(name));
            any = true;
        }
    }
    for at in &el.attrs {
        if !old.attrs.iter().any(|(n, _)| *n == at.name) {
            out.push(Feat::Attr(at.name));
            any = true;
        }
    }
    any
}
