//! Full and incremental style passes over the walk in `walk.rs`. An incremental pass
//! (`Stylist::restyle`) starts from the previous store and restyles only what the changes since
//! that pass can reach (`marks.rs`); with `INVIS_STYLE_CHECK=1` every incremental result is
//! compared with a full pass.

use super::marks::{focus_chain, mark_changes};
use super::slots::{compare_slotting, SlotState};
use super::walk::{clear, clear_below, fresh_store, walk, PROCESSED};
use super::*;
use crate::dom::ChangeLog;

/// What the last pass leaves for the next incremental one.
pub(super) struct IncState {
    /// Style sharing across passes: cascade inputs -> style id in the last store.
    cache: HashMap<u64, StyleId>,
    /// `styles` written by style passes (layout and animations append after these).
    cascade_len: usize,
    /// `styles` after the last full pass (when the store has grown far past it, the next pass
    /// is a full one, so dead styles do not pile up).
    full_len: usize,
    pub hover: Vec<NodeId>,
    pub active: Vec<NodeId>,
    pub focus: NodeId,
    pub focus_chain: Vec<NodeId>,
    pub target: NodeId,
    /// The document's top layer (`:modal`, `::backdrop`).
    pub top_layer: Vec<NodeId>,
    /// Slot assignment per shadow root (`slots.rs`).
    slots: SlotState,
    root: NodeId,
    /// What the URL resolver made of a probe (a different base address: full pass).
    probe: Option<String>,
    /// The last pass: was it a full one, and how many elements did it match and cascade.
    last_full: bool,
    last_processed: usize,
}

impl IncState {
    fn memory_bytes(&self) -> usize {
        self.cache.capacity() * 16
            + (self.hover.capacity() + self.active.capacity() + self.focus_chain.capacity() + self.top_layer.capacity()) * 4
            + self.probe.as_ref().map_or(0, |p| p.capacity())
            + self.slots.memory_bytes()
    }

    fn remember(&mut self, input: &StyleInput) {
        self.hover = input.hover.to_vec();
        self.active = input.active.to_vec();
        self.focus = input.focus;
        self.focus_chain = focus_chain(input.doc, input.focus);
        self.target = input.target;
        self.top_layer.clone_from(&input.doc.top_layer);
    }
}

fn slotting_of(doc: &Document) -> Option<Rc<Slotting>> {
    if doc.has_shadow_trees() {
        Some(Rc::new(doc.slotting()))
    } else {
        None
    }
}

impl Stylist {
    pub(super) fn full_pass(&mut self, input: &StyleInput) -> StyleStore {
        let t = std::time::Instant::now();
        self.ensure_index(input.env, input.scripting);
        let built = self.index.as_ref().unwrap();
        let ix = Ix { doc: &built.2, sc: &built.3 };
        let mut cache = HashMap::with_capacity(512);
        let mut slots = SlotState::default();
        let store = fresh_store(input, slots.full(input.doc));
        let store = walk(ix, input, store, true, &[], &mut cache).unwrap_or_else(StyleStore::empty);
        let mut inc = IncState {
            cache,
            cascade_len: store.styles.len(),
            full_len: store.styles.len(),
            hover: Vec::new(),
            active: Vec::new(),
            focus: NO_NODE,
            focus_chain: Vec::new(),
            target: NO_NODE,
            top_layer: Vec::new(),
            slots,
            root: input.doc.document_element(),
            probe: (input.resolve)("p"),
            last_full: true,
            last_processed: PROCESSED.with(|p| p.get()),
        };
        inc.remember(input);
        self.inc = Some(inc);
        count_pass(true, t);
        store
    }

    /// Bring `prev` (the store of the last pass over the same document) up to date with
    /// `changes` (taken from the document since that pass) and the state in `input`,
    /// restyling only what can differ. Falls back to a full pass when it must.
    pub fn restyle(&mut self, input: &StyleInput, prev: &StyleStore, changes: ChangeLog) -> StyleStore {
        let t = std::time::Instant::now();
        self.ensure_index(input.env, input.scripting);
        let Some(mut inc) = self.inc.take() else {
            why(0);
            return self.full_pass(input);
        };
        let built = self.index.as_ref().unwrap();
        let ix = Ix { doc: &built.2, sc: &built.3 };
        let doc = input.doc;
        let usable = !prev.of_node.is_empty()
            && doc.nodes.len() >= prev.of_node.len()
            && prev.styles.len() >= inc.cascade_len
            && doc.document_element() == inc.root
            && inc.root != NO_NODE
            && (input.resolve)("p") == inc.probe
            && inc.cascade_len <= inc.full_len * 2 + 4096;
        let (slotting, reslot) = if usable { inc.slots.update(doc, &changes, prev.slotting.as_ref()) } else { (None, Vec::new()) };
        let pend = if usable { mark_changes(&ix.doc.inval, &inc, prev, input, &changes, slotting.as_deref(), &reslot) } else { None };
        let Some(pend) = pend else {
            why(if !usable {
                1
            } else if changes.overflow {
                2
            } else if ix.doc.inval.unknown {
                UNFOLLOWABLE.with(|u| u.set(ix.doc.inval.unknown_why));
                3
            } else {
                4
            });
            return self.full_pass(input);
        };
        let mut store = StyleStore {
            styles: prev.styles[..inc.cascade_len].to_vec(),
            of_node: prev.of_node.clone(),
            before: prev.before.clone(),
            after: prev.after.clone(),
            backdrop: prev.backdrop.clone(),
            base: prev.base.clone(),
            root_font_size: prev.root_font_size,
            vw: input.env.width,
            vh: input.env.height,
            slotting,
            registered: HashMap::new(),
        };
        store.of_node.resize(doc.nodes.len(), NO_STYLE);
        // what was taken out, put in or re-slotted forgets its old styles (the walk restyles
        // whatever of it is in the flattened tree now)
        for &n in &pend.clear {
            clear(&mut store, n);
        }
        for &n in &pend.clear_below {
            clear_below(doc, &mut store, n);
        }
        let Some(store) = walk(ix, input, store, false, &pend.marks, &mut inc.cache) else {
            why(5);
            return self.full_pass(input);
        };
        inc.cascade_len = store.styles.len();
        inc.last_full = false;
        inc.last_processed = PROCESSED.with(|p| p.get());
        inc.remember(input);
        self.inc = Some(inc);
        count_pass(false, t);
        if check_enabled() {
            let full = self.detached_full(input);
            compare(doc, &store, &full);
            compare_slotting(store.slotting.as_deref(), full.slotting.as_deref());
        }
        store
    }

    /// Whether the last pass was a full one, and how many elements it matched and cascaded.
    pub fn last_pass(&self) -> (bool, usize) {
        self.inc.as_ref().map_or((true, 0), |i| (i.last_full, i.last_processed))
    }

    /// Forget what the last pass left for an incremental one (memory; the next pass is full).
    pub fn drop_incremental(&mut self) {
        self.inc = None;
    }

    /// A full pass that leaves the incremental state alone (for the comparison check).
    pub(super) fn detached_full(&self, input: &StyleInput) -> StyleStore {
        let Some(built) = self.index.as_ref() else { return StyleStore::empty() };
        let ix = Ix { doc: &built.2, sc: &built.3 };
        let mut cache = HashMap::new();
        let keep = PROCESSED.with(|p| p.get());
        let store = walk(ix, input, fresh_store(input, slotting_of(input.doc)), true, &[], &mut cache).unwrap_or_else(StyleStore::empty);
        PROCESSED.with(|p| p.set(keep));
        store
    }

    /// Bytes held for incremental restyling and the rule index's invalidation map.
    pub fn incremental_memory_bytes(&self) -> usize {
        self.inc.as_ref().map_or(0, |i| i.memory_bytes())
            + self.index.as_ref().map_or(0, |i| i.2.inval.memory_bytes() + (i.2.rules.len() + i.3.list.iter().map(|s| s.rules.len()).sum::<usize>()) * 16)
    }
}

/// Style passes on this thread so far: (full passes, incremental passes, ms in full passes,
/// ms in incremental passes), for diagnostics (`--dump`).
pub fn pass_stats() -> (u64, u64, f64, f64) {
    STATS.with(|s| s.get())
}

/// Why passes on this thread were full ones: no state from an earlier pass (first pass, or the
/// stylesheets / media changed), state unusable (other document, root, base address), the
/// change log overflowed, a selector the invalidation map cannot follow, a change that reaches
/// everything, the root font size changed.
pub fn full_pass_reasons() -> [u64; 6] {
    WHY.with(|w| w.get())
}

/// What the last unfollowable selector on this thread used ("" if none).
pub fn unfollowable_selector() -> &'static str {
    UNFOLLOWABLE.with(|u| u.get())
}

fn why(i: usize) {
    WHY.with(|w| {
        let mut a = w.get();
        a[i] += 1;
        w.set(a);
    });
}

fn count_pass(full: bool, t: std::time::Instant) {
    let ms = t.elapsed().as_secs_f64() * 1000.0;
    STATS.with(|s| {
        let (a, b, c, d) = s.get();
        s.set(if full { (a + 1, b, c + ms, d) } else { (a, b + 1, c, d + ms) });
    });
}

thread_local! {
    static WHY: std::cell::Cell<[u64; 6]> = const { std::cell::Cell::new([0; 6]) };
    static UNFOLLOWABLE: std::cell::Cell<&'static str> = const { std::cell::Cell::new("") };
    static STATS: std::cell::Cell<(u64, u64, f64, f64)> = const { std::cell::Cell::new((0, 0, 0.0, 0.0)) };
}

/// `INVIS_STYLE_CHECK=1`: compare every incremental pass with a full one.
pub fn check_enabled() -> bool {
    thread_local! {
        static ON: bool = std::env::var("INVIS_STYLE_CHECK").map_or(false, |v| !v.is_empty() && v != "0");
    }
    ON.with(|o| *o)
}

fn same(a: Option<&ComputedStyle>, b: Option<&ComputedStyle>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => std::ptr::eq(x, y) || format!("{:?}", x) == format!("{:?}", y),
        _ => false,
    }
}

/// Panic unless two stores give every node the same computed styles.
pub(super) fn compare(doc: &Document, inc: &StyleStore, full: &StyleStore) {
    let desc = |n: NodeId| format!("node {} <{}> class={:?}", n, doc.tag(n).as_str(), doc.attr(n, a::CLASS));
    assert_eq!(inc.root_font_size, full.root_font_size, "incremental style: root font size differs");
    for n in 0..doc.nodes.len() as NodeId {
        if !same(inc.get(n), full.get(n)) {
            let (x, y) = (format!("{:?}", inc.get(n)), format!("{:?}", full.get(n)));
            let diff: Vec<String> = x.split(", ").zip(y.split(", ")).filter(|(p, q)| p != q).map(|(p, q)| format!("{p} / {q}")).take(8).collect();
            panic!("incremental style differs from a full pass at {} (incremental / full): {:?}", desc(n), diff);
        }
        if !same(inc.base_style(n), full.base_style(n)) || inc.base.contains_key(&n) != full.base.contains_key(&n) {
            panic!("incremental style: animation base differs at {}", desc(n));
        }
        for (x, y, what) in [(&inc.before, &full.before, "::before"), (&inc.after, &full.after, "::after"), (&inc.backdrop, &full.backdrop, "::backdrop")] {
            let sx = x.get(&n).map(|&i| inc.style(i));
            let sy = y.get(&n).map(|&i| full.style(i));
            if !same(sx, sy) {
                panic!("incremental style: {} differs at {}", what, desc(n));
            }
        }
    }
}
