//! Partial layout (layout speed, step 2): lay out again only what changed and what depends on it.
//!
//! The box tree is always built again (`build.rs`, cheap next to shaping and line breaking) and
//! matched against the tree of the last layout: a new box matches an old one when their parents
//! match and they have the same kind, flags and node. A box is dirty when it is new, when what
//! layout reads of it changed since the last layout (`Dirty`, recorded by the page), or when its
//! child list is not the old one. A box whose whole subtree is clean gets its old geometry, line
//! fragments and the caches `layout_box` keeps (`key_*`, intrinsic widths) back; then the
//! ordinary layout runs from the root. Every ancestor of a dirty box runs again; a clean child it
//! lays out returns at once if its inputs (containing block, mode, forced height) are the same,
//! which is exactly when its size and contents provably are, and is laid out again otherwise.
//! So a partial layout stops at a clean box whose inputs did not change.
//!
//! Not carried over (the box is laid out again whenever its parent is, its children still
//! return at once): the cache key of table cells (the table changes their height and moves
//! their content after laying them out), and of boxes laid out around floats of an enclosing
//! context or adding floats to it (`layout_box` keeps no key for them). Out-of-flow boxes get
//! their static position back (`LayoutTree::statics`), sticky boxes go back to where layout put
//! them. Box ids are those a full layout gives (the tree is built the same way), so nothing the
//! page keeps by box id changes meaning. With `INVIS_LAYOUT_CHECK=1` every partial layout is
//! compared with a full one (`relayout_check.rs`).

use super::*;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;

/// What changed since the last layout, as layout reads it (filled by the page: `page_relayout.rs`).
#[derive(Default, Debug)]
pub struct Dirty {
    /// Nodes whose own layout inputs changed: attributes layout reads, image sizes, child lists
    /// or text (the parent is recorded), a `<select>` with anything changed below it.
    pub nodes: HashSet<NodeId>,
    /// Elements whose computed style, or that of their `::before` / `::after`, changed in a
    /// field layout reads (or that got or lost a style).
    pub styled: HashSet<NodeId>,
    /// Nodes inserted into the document: their boxes are always built fresh.
    pub inserted: HashSet<NodeId>,
}

impl Dirty {
    pub fn clear(&mut self) {
        *self = Dirty::default();
    }

    /// Heap bytes held (the sets are emptied at every layout).
    pub fn memory_bytes(&self) -> usize {
        (self.nodes.capacity() + self.styled.capacity() + self.inserted.capacity()) * (std::mem::size_of::<NodeId>() + 1)
    }
}

/// Record where normal flow put out-of-flow box `id`: called by the positioned pass when it
/// reaches the box, before moving it (an out-of-flow box inside another one has its static
/// position only once the outer one's contents are laid out, inside that pass).
pub(crate) fn note_static(tree: &mut LayoutTree, id: BoxId) {
    let b = &tree.boxes[id as usize];
    let (x, y) = (b.x, b.y);
    tree.statics.push((id, x, y));
}

/// After the positioned pass: every out-of-flow box was recorded once; sorted by box for lookup.
pub(crate) fn note_statics(tree: &mut LayoutTree) {
    tree.statics.sort_unstable_by_key(|s| s.0);
    tree.statics.dedup_by_key(|s| s.0);
    tree.statics.shrink_to_fit();
}

/// Keep only the glyphs something shows, in one order whatever the layout was: list-marker
/// glyphs and then every line fragment's, box by box. (Shaping text that is laid out twice, as
/// flex items are, leaves glyphs nothing shows; a partial layout copies reused glyphs first.)
/// Partial and full layouts of one document then give the same glyph array.
pub(crate) fn compact_glyphs(tree: &mut LayoutTree) {
    let mut glyphs: Vec<LGlyph> = Vec::with_capacity(tree.glyphs.len());
    let mut src: Vec<u32> = Vec::with_capacity(tree.glyphs.len());
    let (old, old_src) = (std::mem::take(&mut tree.glyphs), std::mem::take(&mut tree.glyph_src));
    let mut copy = |g0: u32, g1: u32| -> (u32, u32) {
        let (a, b) = ((g0 as usize).min(old.len()), (g1 as usize).min(old.len()));
        let start = glyphs.len() as u32;
        if b > a {
            glyphs.extend_from_slice(&old[a..b]);
            src.extend((a..b).map(|i| old_src.get(i).copied().unwrap_or(NO_SRC)));
        }
        (start, glyphs.len() as u32)
    };
    for i in 0..tree.boxes.len() {
        let b = &tree.boxes[i];
        if b.kind == BoxKind::Marker {
            let (a, z) = copy(b.r0, b.r1);
            let b = &mut tree.boxes[i];
            b.r0 = a;
            b.r1 = z;
        } else if b.flags & F_IFC != 0 {
            let (r0, r1) = (b.r0 as usize, (b.r1 as usize).min(tree.fragments.len()));
            for f in tree.fragments.get_mut(r0..r1).unwrap_or_default() {
                if f.g1 > f.g0 {
                    (f.g0, f.g1) = copy(f.g0, f.g1);
                }
            }
        }
    }
    glyphs.shrink_to_fit();
    src.shrink_to_fit();
    tree.glyphs = glyphs;
    tree.glyph_src = src;
}

type Key = (BoxKind, u16, NodeId);

#[inline]
fn key(t: &LayoutTree, id: BoxId) -> Key {
    let b = &t.boxes[id as usize];
    // `F_FIXED` is set by the positioned pass, after building
    (b.kind, b.flags & !F_FIXED, b.node)
}

/// How far ahead in the old child list a new child is looked for when the lists differ.
const LOOK_AHEAD: usize = 256;

struct Match {
    new2old: Vec<BoxId>,
    old2new: Vec<BoxId>,
    dirty: Vec<bool>,
}

fn glyphs_of(t: &LayoutTree, r0: u32, r1: u32) -> Option<&[LGlyph]> {
    t.glyphs.get(r0 as usize..r1 as usize)
}

fn same_glyphs(a: Option<&[LGlyph]>, b: Option<&[LGlyph]>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| p.face == q.face && p.id == q.id && p.adv.to_bits() == q.adv.to_bits()),
        _ => false,
    }
}

/// `Dirty` as one byte per node (looked up once or more per box).
const N_CHANGED: u8 = 1;
const N_STYLED: u8 = 2;
const N_INSERTED: u8 = 4;

struct Flags(Vec<u8>);

impl Flags {
    fn new(doc: &Document, d: &Dirty) -> Flags {
        let mut f = vec![0u8; doc.nodes.len()];
        for (set, bit) in [(&d.nodes, N_CHANGED), (&d.styled, N_STYLED), (&d.inserted, N_INSERTED)] {
            for &n in set {
                if let Some(x) = f.get_mut(n as usize) {
                    *x |= bit;
                }
            }
        }
        Flags(f)
    }

    #[inline]
    fn has(&self, n: NodeId, bits: u8) -> bool {
        self.0.get(n as usize).map_or(false, |&x| x & bits != 0)
    }
}

/// Did what layout reads of matched box `n` (old `o`) change? (Its child list is checked by the
/// caller.)
fn self_dirty(old: &LayoutTree, new: &LayoutTree, o: BoxId, n: BoxId, doc: &Document, f: &Flags) -> bool {
    let (ob, nb) = (&old.boxes[o as usize], &new.boxes[n as usize]);
    let node = nb.node;
    if f.has(node, N_CHANGED | N_STYLED) {
        return true;
    }
    // the parent's element changed its style: children read its `text-align` (centring),
    // anonymous boxes derive their style from it
    if nb.parent != NO_BOX && f.has(new.boxes[nb.parent as usize].node, N_STYLED) {
        return true;
    }
    match nb.kind {
        BoxKind::Text if nb.flags & F_GEN_TEXT != 0 => old.gen_text.get(ob.aux as usize) != new.gen_text.get(nb.aux as usize),
        BoxKind::Text => {
            // `aux`: the element whose style the text has
            let parent = if doc.is_valid(node) { doc.parent(node) } else { crate::dom::NO_NODE };
            ob.aux != nb.aux || f.has(nb.aux, N_CHANGED | N_STYLED) || f.has(parent, N_CHANGED)
        }
        BoxKind::Marker => ob.w.to_bits() != nb.w.to_bits() || !same_glyphs(glyphs_of(old, ob.r0, ob.r1), glyphs_of(new, nb.r0, nb.r1)),
        BoxKind::TableCell => ob.aux != nb.aux,
        _ => false,
    }
}

/// Match the freshly built tree `new` against `old`, parents first.
fn match_trees(old: &LayoutTree, new: &LayoutTree, doc: &Document, d: &Dirty) -> Result<Match, &'static str> {
    let d = &Flags::new(doc, d);
    let mut m = Match { new2old: vec![NO_BOX; new.boxes.len()], old2new: vec![NO_BOX; old.boxes.len()], dirty: vec![true; new.boxes.len()] };
    let (or, nr) = (old.root, new.root);
    if or == NO_BOX || nr == NO_BOX || (or as usize) >= old.boxes.len() {
        return Err("no box tree to compare with");
    }
    if key(old, or) != key(new, nr) || d.has(new.boxes[nr as usize].node, N_INSERTED) {
        return Err("the root box changed");
    }
    m.new2old[nr as usize] = or;
    m.old2new[or as usize] = nr;
    let mut stack = vec![(or, nr)];
    let (mut oc, mut nc): (Vec<BoxId>, Vec<BoxId>) = (Vec::new(), Vec::new());
    while let Some((o, n)) = stack.pop() {
        oc.clear();
        oc.extend(old.children(o));
        nc.clear();
        nc.extend(new.children(n));
        let fresh = |c: BoxId| d.has(new.boxes[c as usize].node, N_INSERTED);
        let mut same = oc.len() == nc.len() && oc.iter().zip(&nc).all(|(&a, &b)| key(old, a) == key(new, b));
        let link = |m: &mut Match, a: BoxId, b: BoxId, stack: &mut Vec<(BoxId, BoxId)>| {
            m.new2old[b as usize] = a;
            m.old2new[a as usize] = b;
            stack.push((a, b));
        };
        if same {
            for (&a, &b) in oc.iter().zip(&nc) {
                if fresh(b) {
                    same = false;
                } else {
                    link(&mut m, a, b, &mut stack);
                }
            }
        } else {
            // in order: each new child takes the first old child at or after the last one taken
            // that has the same key (an insert or removal keeps the siblings after it)
            let mut j = 0;
            for &b in &nc {
                if fresh(b) || j >= oc.len() {
                    continue;
                }
                let k = key(new, b);
                let end = (j + LOOK_AHEAD).min(oc.len());
                if let Some(off) = oc[j..end].iter().position(|&a| key(old, a) == k) {
                    link(&mut m, oc[j + off], b, &mut stack);
                    j += off + 1;
                }
            }
        }
        m.dirty[n as usize] = !same || self_dirty(old, new, o, n, doc, d);
    }
    Ok(m)
}

/// Clean: the box and everything below it are not dirty (computed children first).
fn clean_subtrees(t: &LayoutTree, dirty: &[bool]) -> Vec<bool> {
    let mut clean = vec![false; t.boxes.len()];
    let mut stack = vec![(t.root, false)];
    while let Some((b, done)) = stack.pop() {
        if done {
            clean[b as usize] = !dirty[b as usize] && t.children(b).all(|c| clean[c as usize]);
        } else {
            stack.push((b, true));
            stack.extend(t.children(b).map(|c| (c, false)));
        }
    }
    clean
}

/// Give every box of a clean subtree its old geometry, caches and fragments. Returns how many
/// boxes were reused.
fn transplant(old: &LayoutTree, l: &mut Layout, m: &Match, clean: &[bool]) -> Result<usize, &'static str> {
    let mut reused = 0;
    for n in 0..l.tree.boxes.len() {
        if !clean[n] {
            continue;
        }
        let o = m.new2old[n];
        let Some(ob) = old.boxes.get(o as usize) else { return Err("a clean box without an old one") };
        let nb = &mut l.tree.boxes[n];
        let (x, y) = if ob.flags & F_OUT_OF_FLOW != 0 {
            // the positioned pass starts from the static position
            match old.statics.binary_search_by_key(&o, |s| s.0) {
                Ok(i) => (old.statics[i].1, old.statics[i].2),
                Err(_) => return Err("an out-of-flow box without its static position"),
            }
        } else {
            (ob.x, ob.y)
        };
        nb.x = x;
        nb.y = y;
        nb.h = ob.h;
        nb.baseline = ob.baseline;
        if nb.kind != BoxKind::Marker {
            // (a marker's width and glyph range come from building)
            nb.w = ob.w;
            nb.margin = ob.margin;
            nb.pad = ob.pad;
            nb.iw_min = ob.iw_min;
            nb.iw_max = ob.iw_max;
            if nb.kind != BoxKind::TableCell {
                nb.key_w = ob.key_w;
                nb.key_h = ob.key_h;
                nb.key_fh = ob.key_fh;
                nb.key_mode = ob.key_mode;
            }
        }
        if ob.flags & F_IFC != 0 {
            let (r0, r1) = (ob.r0 as usize, ob.r1 as usize);
            let Some(frags) = old.fragments.get(r0..r1) else { return Err("fragment range out of bounds") };
            let start = l.tree.fragments.len() as u32;
            for f in frags {
                let mut f = *f;
                f.box_id = match m.old2new.get(f.box_id as usize) {
                    Some(&b) if b != NO_BOX && clean.get(b as usize) == Some(&true) => b,
                    _ => return Err("a fragment of a reused box shows a box that is not reused"),
                };
                if f.g1 > f.g0 {
                    let Some(g) = old.glyphs.get(f.g0 as usize..f.g1 as usize) else { return Err("glyph range out of bounds") };
                    let t = &mut l.tree;
                    t.glyph_src.resize(t.glyphs.len(), NO_SRC);
                    let g0 = t.glyphs.len() as u32;
                    t.glyphs.extend_from_slice(g);
                    t.glyph_src.extend((f.g0..f.g1).map(|i| old.glyph_src.get(i as usize).copied().unwrap_or(NO_SRC)));
                    f.g1 = t.glyphs.len() as u32;
                    f.g0 = g0;
                }
                l.tree.fragments.push(f);
            }
            let end = l.tree.fragments.len() as u32;
            let nb = &mut l.tree.boxes[n];
            nb.r0 = start;
            nb.r1 = end;
        }
        reused += 1;
    }
    Ok(reused)
}

/// Lay the document out again, reusing what did not change in `old` (the tree of the last
/// layout, laid out for the same viewport). `Err` says why it could not: lay out fully then.
pub(crate) fn relayout(mut old: LayoutTree, input: LayoutInput, d: &Dirty) -> Result<LayoutTree, &'static str> {
    let t0 = std::time::Instant::now();
    // sticky boxes back where layout put them
    for i in 0..old.sticky.len() {
        let s = old.sticky[i];
        if let Some(b) = old.boxes.get_mut(s.id as usize) {
            b.x = s.base_x;
            b.y = s.base_y;
        }
    }
    let mut l = Layout {
        doc: input.doc,
        styles: input.styles,
        fonts: input.fonts,
        vw: input.viewport_w,
        vh: input.viewport_h,
        image_sizes: input.image_sizes,
        tree: LayoutTree::empty(),
        ifc_items: HashMap::new(),
        anon_styles: HashMap::new(),
        depth: 0,
    };
    build::build_tree(&mut l);
    if l.tree.root == NO_BOX {
        return Err("no root box");
    }
    let t1 = std::time::Instant::now();
    let m = match_trees(&old, &l.tree, l.doc, d)?;
    let clean = clean_subtrees(&l.tree, &m.dirty);
    let t2 = std::time::Instant::now();
    let reused = transplant(&old, &mut l, &m, &clean)?;
    drop(m);
    drop(clean);
    drop(old);
    let t3 = std::time::Instant::now();
    lay_out_built(&mut l);
    let t4 = std::time::Instant::now();
    let ms = |a: std::time::Instant, b: std::time::Instant| (b - a).as_secs_f64() * 1000.0;
    PHASES.with(|p| {
        let mut x = p.get();
        for (i, v) in [ms(t0, t1), ms(t1, t2), ms(t2, t3), ms(t3, t4)].into_iter().enumerate() {
            x[i] += v;
        }
        p.set(x);
    });
    count_partial(l.tree.boxes.len(), reused, ms(t0, t4));
    Ok(l.tree)
}

// ───────────── switches and counters ─────────────

thread_local! {
    static ON: Cell<bool> = const { Cell::new(true) };
    static CHECK: Cell<bool> = const { Cell::new(false) };
    /// (partial layouts, ms in them, boxes in them, boxes reused)
    static PARTIAL: Cell<(u64, f64, u64, u64)> = const { Cell::new((0, 0.0, 0, 0)) };
    /// ms in partial layouts: building (and putting sticky boxes back), matching, reusing, laying out
    static PHASES: Cell<[f64; 4]> = const { Cell::new([0.0; 4]) };
    /// Why full layouts ran when a partial one was asked for or not possible.
    static FULL_WHY: RefCell<Vec<(&'static str, u64)>> = const { RefCell::new(Vec::new()) };
}

/// Switch partial layout on or off for pages on this thread (measurements and tests: off, every
/// layout is a full one).
pub fn set_partial(on: bool) {
    ON.with(|o| o.set(on));
}

pub fn partial_on() -> bool {
    ON.with(|o| o.get())
}

/// Compare every partial layout on this thread with a full one, as `INVIS_LAYOUT_CHECK=1` does
/// (tests).
pub fn set_check(on: bool) {
    CHECK.with(|c| c.set(on));
}

pub fn check_partial() -> bool {
    CHECK.with(|c| c.get()) || super::reuse::check_enabled()
}

fn count_partial(boxes: usize, reused: usize, ms: f64) {
    PARTIAL.with(|p| {
        let (a, b, c, d) = p.get();
        p.set((a + 1, b + ms, c + boxes as u64, d + reused as u64));
    });
}

/// Partial layouts on this thread: (count, ms in them, boxes laid out, boxes reused).
pub fn partial_stats() -> (u64, f64, u64, u64) {
    PARTIAL.with(|p| p.get())
}

/// ms spent in partial layouts on this thread: building the box tree, matching it with the old
/// one, carrying reused geometry over, laying out (with measuring and the positioned pass).
pub fn partial_phases() -> [f64; 4] {
    PHASES.with(|p| p.get())
}

pub(crate) fn count_full(why: &'static str) {
    FULL_WHY.with(|w| {
        let mut w = w.borrow_mut();
        match w.iter_mut().find(|(k, _)| *k == why) {
            Some(e) => e.1 += 1,
            None => w.push((why, 1)),
        }
    });
}

/// Why full layouts ran on this thread (reason, count), in the order first seen.
pub fn full_reasons() -> Vec<(&'static str, u64)> {
    FULL_WHY.with(|w| w.borrow().clone())
}

/// Is box `b`'s layout kept for a later call with the same inputs (tests)?
#[cfg(test)]
pub(crate) fn keyed(b: &LBox) -> bool {
    !b.key_w.is_nan()
}
