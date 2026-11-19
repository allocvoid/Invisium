//! The style walk: depth-first over the FLATTENED tree (hosts show their shadow trees, slots
//! their assigned nodes), matching and cascading elements. A full pass walks everything; an
//! incremental pass (`restyle.rs`) starts from the previous store and walks down only to the
//! elements a change can affect (`invalidate.rs`), restyling those and whatever inherits from
//! a style that changed. Both run the same per-element code below.

use super::bloom::{element_hashes, Bloom};
use super::invalidate::{M_BELOW, M_SELF, M_SUB};
use super::*;

thread_local! {
    /// Elements matched and cascaded by the current (or last) pass on this thread.
    pub(super) static PROCESSED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn fresh_store(input: &StyleInput, slotting: Option<Rc<Slotting>>) -> StyleStore {
    StyleStore {
        styles: Vec::with_capacity(256),
        of_node: vec![NO_STYLE; input.doc.nodes.len()],
        before: HashMap::new(),
        after: HashMap::new(),
        backdrop: HashMap::new(),
        base: HashMap::new(),
        root_font_size: 16.0,
        vw: input.env.width,
        vh: input.env.height,
        slotting,
        registered: HashMap::new(),
    }
}

/// Forget the styles of `n`.
pub(super) fn clear(store: &mut StyleStore, n: NodeId) {
    if let Some(s) = store.of_node.get_mut(n as usize) {
        *s = NO_STYLE;
    }
    if !store.before.is_empty() {
        store.before.remove(&n);
    }
    if !store.after.is_empty() {
        store.after.remove(&n);
    }
    if !store.backdrop.is_empty() {
        store.backdrop.remove(&n);
    }
    if !store.base.is_empty() {
        store.base.remove(&n);
    }
}

/// Forget the styles of everything below `n`, shadow trees and unslotted children included.
pub(super) fn clear_below(doc: &Document, store: &mut StyleStore, n: NodeId) {
    if doc.has_shadow_trees() {
        for d in doc.shadow_including_descendants(n) {
            clear(store, d);
        }
    } else {
        for d in doc.descendants(n) {
            clear(store, d);
        }
    }
}

struct Walker<'a, 'i> {
    ix: Ix<'a>,
    input: &'a StyleInput<'i>,
    mctx: MatchCtx<'a>,
    store: StyleStore,
    bloom: Bloom,
    /// (keys each entered element put into the bloom filter)
    path: Vec<usize>,
    keys: Vec<u32>,
    initial: Rc<ComputedStyle>,
    matched: Vec<Match>,
    before: Vec<Match>,
    after: Vec<Match>,
    backdrop: Vec<Match>,
}

impl Walker<'_, '_> {
    fn cx(&self, is_root: bool) -> Cx {
        Cx { root_fs: if is_root { 16.0 } else { self.store.root_font_size }, vw: self.input.env.width, vh: self.input.env.height }
    }

    fn enter(&mut self, el: &Element) {
        let start = self.keys.len();
        element_hashes(el, &mut self.keys);
        for &h in &self.keys[start..] {
            self.bloom.insert(h);
        }
        self.path.push(self.keys.len() - start);
    }

    fn leave_to(&mut self, depth: usize) {
        while self.path.len() > depth {
            let n = self.path.pop().unwrap_or(0);
            for _ in 0..n {
                if let Some(h) = self.keys.pop() {
                    self.bloom.remove(h);
                }
            }
        }
    }

    fn parent_style(&self, parent_sid: StyleId) -> Rc<ComputedStyle> {
        if parent_sid == NO_STYLE {
            self.initial.clone()
        } else {
            self.store.rc(parent_sid)
        }
    }
}

/// One stack entry: an element to visit, with what its parent left for it.
struct Visit {
    node: NodeId,
    depth: usize,
    parent_sid: StyleId,
    /// The parent's style changed in this pass (inheritance reaches this element).
    parent_changed: bool,
    /// Inside a subtree that is restyled whole.
    in_sub: bool,
    /// Root of the tree the element is in (`NO_NODE`: the document).
    tree: NodeId,
}

/// One pass. A full pass (`fresh`) starts from an empty store; an incremental one from the
/// previous store (with the styles of what left the flattened tree forgotten) and `marks`.
/// `cache` maps cascade inputs to style ids in `store` and is kept across incremental passes.
/// `None`: the incremental pass cannot finish (a full pass is needed: the root font size
/// changed, so `rem` values anywhere may differ).
pub(super) fn walk(
    ix: Ix,
    input: &StyleInput,
    store: StyleStore,
    fresh: bool,
    marks: &[u8],
    cache: &mut HashMap<u64, StyleId>,
) -> Option<StyleStore> {
    let doc = input.doc;
    let prev_root_fs = store.root_font_size;
    let slotting = store.slotting.clone();
    let (elem_index, elem_count) = sibling_indices(doc);
    let mctx = MatchCtx {
        doc,
        elem_index: &elem_index,
        elem_count: &elem_count,
        hover: input.hover,
        active: input.active,
        focus: input.focus,
        target: input.target,
    };
    let mut w = Walker {
        ix,
        input,
        mctx,
        store,
        bloom: Bloom::new(),
        path: Vec::new(),
        keys: Vec::new(),
        initial: ComputedStyle::initial(),
        matched: Vec::with_capacity(64),
        before: Vec::new(),
        after: Vec::new(),
        backdrop: Vec::new(),
    };
    PROCESSED.with(|p| p.set(0));
    let root = doc.document_element();
    if root == NO_NODE {
        return Some(w.store);
    }
    // shadow root -> the tree its host is in (`NO_NODE`: the document)
    let mut host_tree: HashMap<NodeId, NodeId> = HashMap::new();
    let mut kids: Vec<NodeId> = Vec::new();
    // Ids at or past this are not the previous cascade's: layout and `reanimate` pushed styles
    // after it, which the caller dropped, and this walk hands those ids out again. An old id
    // there means "no style" (else a new style at the same id would look unchanged).
    let start_len = w.store.styles.len();
    let mut stack = vec![Visit { node: root, depth: 0, parent_sid: NO_STYLE, parent_changed: false, in_sub: false, tree: NO_NODE }];
    while let Some(v) = stack.pop() {
        let Visit { node, depth, parent_sid, parent_changed, in_sub, tree } = v;
        w.leave_to(depth);
        let Some(el) = doc.element(node) else { continue };
        let mark = marks.get(node as usize).copied().unwrap_or(0);
        let old_sid = match w.store.id_of(node) {
            _ if fresh => NO_STYLE,
            s if s as usize >= start_len => NO_STYLE,
            s => s,
        };
        let process = fresh || in_sub || parent_changed || mark & (M_SELF | M_SUB) != 0 || old_sid == NO_STYLE;
        let sub = in_sub || mark & M_SUB != 0;
        let sid;
        if process {
            PROCESSED.with(|p| p.set(p.get() + 1));
            let mut matched = std::mem::take(&mut w.matched);
            let mut before = std::mem::take(&mut w.before);
            let mut after = std::mem::take(&mut w.after);
            let mut backdrop = std::mem::take(&mut w.backdrop);
            matched.clear();
            before.clear();
            after.clear();
            backdrop.clear();
            let shadow = Shadowing::of(&w.ix, doc, node, tree, slotting.as_deref(), &host_tree);
            collect(&w.ix, el, node, &shadow, &w.mctx, Some(&w.bloom), &mut matched, &mut before, &mut after, &mut backdrop);
            matched.sort_unstable();
            let hints = presentational_hints(doc, node, el);
            let inline = el.attr(a::STYLE).unwrap_or("");
            let is_root = node == root;

            let mut h = DefaultHasher::new();
            parent_sid.hash(&mut h);
            el.tag.0.hash(&mut h);
            is_root.hash(&mut h);
            for m in &matched {
                (m.scope, w.ix.rule(m).block).hash(&mut h);
            }
            hints.hash(&mut h);
            inline.hash(&mut h);
            let key = h.finish();
            let cascaded = match cache.get(&key) {
                Some(&s) => s,
                None => {
                    let parent = w.parent_style(parent_sid);
                    let mut cx = w.cx(is_root);
                    let st = cascade(&w.ix, &parent, &matched, &hints, inline, is_root, false, &mut cx, input);
                    let s = w.store.push(st);
                    cache.insert(key, s);
                    s
                }
            };
            if !fresh && !w.store.base.is_empty() {
                w.store.base.remove(&node);
            }
            // animated values go on top of the cascaded style; children inherit from the result
            sid = match input.animated.and_then(|m| m.get(&node)) {
                Some(over) if !over.is_empty() => {
                    let parent = w.parent_style(parent_sid);
                    let cx = w.cx(is_root);
                    let mut st = (*w.store.styles[cascaded as usize]).clone();
                    apply_overrides(&mut st, &parent, over, &cx);
                    w.store.base.insert(node, cascaded);
                    w.store.push(st)
                }
                _ => cascaded,
            };
            w.store.of_node[node as usize] = sid;
            if is_root {
                let fs = w.store.styles[sid as usize].font_size;
                if !fresh && fs != prev_root_fs {
                    return None; // rem units everywhere may change
                }
                w.store.root_font_size = fs;
            }
            if !fresh {
                for map in [&mut w.store.before, &mut w.store.after, &mut w.store.backdrop] {
                    if !map.is_empty() {
                        map.remove(&node);
                    }
                }
            }
            let none = w.store.styles[sid as usize].display == Display::None;
            if !none {
                pseudo_styles(&mut w, node, sid, &mut before, &mut after, &mut backdrop, cache);
            }
            w.matched = matched;
            w.before = before;
            w.after = after;
            w.backdrop = backdrop;
            if none {
                let was_none = old_sid != NO_STYLE && w.store.styles[old_sid as usize].display == Display::None;
                if !fresh && !was_none {
                    clear_below(doc, &mut w.store, node);
                }
                continue;
            }
        } else {
            sid = old_sid;
            if w.store.styles[sid as usize].display == Display::None {
                continue;
            }
        }
        let changed = process && sid != old_sid;
        let all = fresh || changed || sub;
        if !all && mark & M_BELOW == 0 {
            continue; // nothing below needs restyling
        }
        w.enter(el);
        let depth = depth + 1;
        // children in the flattened tree, and the tree each of them is in
        let child_tree = match &slotting {
            None => {
                kids.clear();
                kids.extend(doc.children(node));
                tree
            }
            Some(sl) => {
                doc.flat_children(node, sl, &mut kids);
                if let Some(&r) = doc.shadow.root_of.get(&node) {
                    host_tree.insert(r, tree);
                    r
                } else if sl.assigned.contains_key(&node) && sl.slots.contains(&node) {
                    host_tree.get(&tree).copied().unwrap_or(NO_NODE)
                } else {
                    tree
                }
            }
        };
        for &c in kids.iter().rev() {
            if doc.is_element(c) && (all || marks.get(c as usize).map_or(false, |&m| m != 0)) {
                stack.push(Visit { node: c, depth, parent_sid: sid, parent_changed: changed, in_sub: sub, tree: child_tree });
            }
        }
    }
    let registered = w.ix.doc.registered.iter().map(|(k, r)| (*k, (r.inherits, r.initial.clone()))).collect();
    let mut store = w.store;
    // Custom-property maps stay (`getComputedStyle` reads them): an element that declares
    // none shares its parent's map, so there is one map per style that declares some.
    store.registered = registered;
    store.styles.shrink_to_fit();
    Some(store)
}

/// `::backdrop` (only for an element in the top layer), `::before` and `::after` of an
/// element whose style is `sid`.
fn pseudo_styles(
    w: &mut Walker,
    node: NodeId,
    sid: StyleId,
    before: &mut [Match],
    after: &mut [Match],
    backdrop: &mut [Match],
    cache: &mut HashMap<u64, StyleId>,
) {
    let input = w.input;
    if !backdrop.is_empty() && input.doc.is_modal(node) {
        backdrop.sort_unstable();
        let parent = w.store.rc(sid);
        let mut cx = w.cx(false);
        let st = cascade(&w.ix, &parent, backdrop, "", "", false, true, &mut cx, input);
        let bsid = w.store.push(st);
        w.store.backdrop.insert(node, bsid);
    }
    for (list, is_before) in [(before, true), (after, false)] {
        // a pseudo-element without `content` is not generated: no cascade needed
        if !list.iter().any(|m| w.ix.rule(m).decls.iter().any(|d| d.prop == PropId::Content)) {
            continue;
        }
        list.sort_unstable();
        let mut h = DefaultHasher::new();
        (0xBEF0u32, is_before, sid).hash(&mut h);
        for m in list.iter() {
            (m.scope, w.ix.rule(m).block).hash(&mut h);
        }
        let key = h.finish();
        let psid = match cache.get(&key) {
            Some(&p) => p,
            None => {
                let parent = w.store.rc(sid);
                let mut cx = w.cx(false);
                let st = cascade(&w.ix, &parent, list, "", "", false, true, &mut cx, input);
                let p = w.store.push(st);
                cache.insert(key, p);
                p
            }
        };
        let ps = &w.store.styles[psid as usize];
        if ps.content.is_some() && ps.display != Display::None {
            if is_before {
                w.store.before.insert(node, psid);
            } else {
                w.store.after.insert(node, psid);
            }
        }
    }
}
