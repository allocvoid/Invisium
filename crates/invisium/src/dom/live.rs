//! Live ranges: boundary points that move with the tree as the DOM standard says (the
//! document's selection and every `Range` script holds). The tree's mutation primitives in
//! `dom.rs` call the hooks here; each costs nothing while no range is alive.
//!
//! A boundary point is (node, offset): for character data the offset counts UTF-16 code
//! units, for other nodes children.

use super::{Document, NodeData, NodeId, NO_NODE};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Point {
    pub node: NodeId,
    pub off: u32,
}

impl Point {
    pub const NONE: Point = Point { node: NO_NODE, off: 0 };
    pub fn new(node: NodeId, off: u32) -> Point {
        Point { node, off }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Slot {
    pub start: Point,
    pub end: Point,
    used: bool,
}

/// Most ranges alive at once (script that makes more gets an error).
pub const MAX_LIVE: usize = 4096;

#[derive(Default)]
pub struct Live {
    slots: Vec<Slot>,
    free: Vec<u32>,
    active: usize,
    /// Changes whenever a node is inserted or removed anywhere (for caches of tree order).
    pub tree_gen: u64,
    /// Per node: the stamp of the last removal that marked it as inside what goes (so a
    /// removal costs the removed subtree plus one look per point, whatever the tree's depth).
    mark: Vec<u32>,
    stamp: u32,
    /// The replacement script asked for (offset, count, length of what came) while
    /// `set_char_data_replacing` runs.
    replace: Option<(u32, u32, u32)>,
}

impl Live {
    /// A new range collapsed at (`node`, 0), or `None` when too many are alive.
    pub fn alloc(&mut self, node: NodeId) -> Option<u32> {
        let s = Slot { start: Point::new(node, 0), end: Point::new(node, 0), used: true };
        let id = match self.free.pop() {
            Some(id) => {
                self.slots[id as usize] = s;
                id
            }
            None if self.slots.len() < MAX_LIVE => {
                self.slots.push(s);
                (self.slots.len() - 1) as u32
            }
            None => return None,
        };
        self.active += 1;
        Some(id)
    }

    pub fn release(&mut self, id: u32) {
        if let Some(s) = self.slots.get_mut(id as usize).filter(|s| s.used) {
            s.used = false;
            self.active -= 1;
            self.free.push(id);
        }
    }

    pub fn get(&self, id: u32) -> Option<&Slot> {
        self.slots.get(id as usize).filter(|s| s.used)
    }

    pub fn set(&mut self, id: u32, start: Point, end: Point) {
        if let Some(s) = self.slots.get_mut(id as usize).filter(|s| s.used) {
            s.start = start;
            s.end = end;
        }
    }

    pub fn count(&self) -> usize {
        self.active
    }

    fn points(&mut self) -> impl Iterator<Item = &mut Point> {
        self.slots.iter_mut().filter(|s| s.used).flat_map(|s| [&mut s.start, &mut s.end])
    }

    fn any_point(&self, f: impl Fn(&Point) -> bool) -> bool {
        self.slots.iter().filter(|s| s.used).any(|s| f(&s.start) || f(&s.end))
    }
}

/// UTF-16 length of `s`.
fn u16len(s: &str) -> u32 {
    s.encode_utf16().count() as u32
}

impl Document {
    /// Index of `child` among its parent's children.
    pub fn index_of(&self, child: NodeId) -> u32 {
        let mut i = 0;
        let mut c = self.nodes[child as usize].prev;
        while c != NO_NODE {
            i += 1;
            c = self.nodes[c as usize].prev;
        }
        i
    }

    /// Length of a node as a boundary point sees it: UTF-16 units of character data, else
    /// children.
    pub fn node_len(&self, n: NodeId) -> u32 {
        match &self.nodes[n as usize].data {
            NodeData::Text(t) | NodeData::Comment(t) => u16len(t),
            NodeData::Doctype => 0,
            _ => self.children(n).count() as u32,
        }
    }

    /// Mark the nodes strictly below `root` (child links, as `contains` sees the tree) with a
    /// new stamp, if any point lies elsewhere than at `root` or `skip`; 0 when nothing was
    /// marked (no point can be below `root`).
    fn live_mark_below(&mut self, root: NodeId, skip: NodeId) -> u32 {
        let first = self.nodes[root as usize].first_child;
        if first == NO_NODE || !self.live.any_point(|p| p.node != root && p.node != skip && p.node != NO_NODE) {
            return 0;
        }
        let live = &mut self.live;
        live.stamp = live.stamp.wrapping_add(1);
        if live.stamp == 0 {
            live.mark.iter_mut().for_each(|m| *m = 0);
            live.stamp = 1;
        }
        if live.mark.len() < self.nodes.len() {
            live.mark.resize(self.nodes.len(), 0);
        }
        let stamp = live.stamp;
        let mut n = first;
        'walk: loop {
            live.mark[n as usize] = stamp;
            let c = self.nodes[n as usize].first_child;
            if c != NO_NODE {
                n = c;
                continue;
            }
            loop {
                let s = self.nodes[n as usize].next;
                if s != NO_NODE {
                    n = s;
                    break;
                }
                n = self.nodes[n as usize].parent;
                if n == root || n == NO_NODE {
                    break 'walk;
                }
            }
        }
        stamp
    }

    /// `child` is about to leave its parent.
    pub(super) fn live_removing(&mut self, child: NodeId) {
        if self.live.active == 0 {
            return;
        }
        let parent = self.nodes[child as usize].parent;
        let stamp = self.live_mark_below(child, parent);
        let mut idx = None;
        let mut live = std::mem::take(&mut self.live);
        let (slots, mark) = (&mut live.slots, &live.mark);
        for p in slots.iter_mut().filter(|s| s.used).flat_map(|s| [&mut s.start, &mut s.end]) {
            let inside = p.node == child || (stamp != 0 && mark.get(p.node as usize) == Some(&stamp));
            if p.node == parent || inside {
                let i = *idx.get_or_insert_with(|| self.index_of(child));
                if p.node == parent {
                    if p.off > i {
                        p.off -= 1;
                    }
                } else {
                    *p = Point::new(parent, i);
                }
            }
        }
        self.live = live;
    }

    /// `child` was just put into its parent (not as the last child: appending moves nothing).
    pub(super) fn live_inserted(&mut self, child: NodeId) {
        if self.live.active == 0 {
            return;
        }
        let parent = self.nodes[child as usize].parent;
        let mut idx = None;
        let mut live = std::mem::take(&mut self.live);
        for p in live.points() {
            if p.node == parent {
                let i = *idx.get_or_insert_with(|| self.index_of(child));
                if p.off > i {
                    p.off += 1;
                }
            }
        }
        self.live = live;
    }

    /// Every child of `parent` is about to go.
    pub(super) fn live_emptying(&mut self, parent: NodeId) {
        if self.live.active == 0 {
            return;
        }
        let stamp = self.live_mark_below(parent, parent);
        let live = &mut self.live;
        let (slots, mark) = (&mut live.slots, &live.mark);
        for p in slots.iter_mut().filter(|s| s.used).flat_map(|s| [&mut s.start, &mut s.end]) {
            if p.node == parent {
                p.off = 0;
            } else if stamp != 0 && mark.get(p.node as usize) == Some(&stamp) {
                *p = Point::new(parent, 0);
            }
        }
    }

    /// Script's "replace data" (the `CharacterData` methods and the `data`, `nodeValue`,
    /// `textContent` setters): `count` UTF-16 units at `offset` became `added` units, and the
    /// data is now `text`. Live points move as the standard says, by these numbers.
    pub fn set_char_data_replacing(&mut self, id: NodeId, text: &str, offset: u32, count: u32, added: u32) -> bool {
        self.live.replace = Some((offset, count, added));
        let r = self.set_char_data(id, text);
        self.live.replace = None;
        r
    }

    /// The character data of `node` goes from `old` to `new`: by the replacement script
    /// asked for (`set_char_data_replacing`), else (a change made by the engine itself)
    /// treated as one replacement of the part that differs.
    pub(super) fn live_replacing(&mut self, node: NodeId, old: &str, new: &str) {
        let given = self.live.replace.take();
        if self.live.active == 0 || !self.live.slots.iter().any(|s| s.used && (s.start.node == node || s.end.node == node)) {
            return;
        }
        if let Some((at, gone, came)) = given {
            for pt in self.live.points() {
                if pt.node != node {
                    continue;
                }
                if pt.off > at && pt.off <= at.saturating_add(gone) {
                    pt.off = at;
                } else if pt.off > at.saturating_add(gone) {
                    pt.off = (pt.off - gone).saturating_add(came);
                }
            }
            return;
        }
        let (o, n) = (old.as_bytes(), new.as_bytes());
        let mut p = o.iter().zip(n).take_while(|(a, b)| a == b).count();
        while !(old.is_char_boundary(p) && new.is_char_boundary(p)) {
            p -= 1;
        }
        let room = o.len().min(n.len()) - p;
        let mut q = o.iter().rev().zip(n.iter().rev()).take(room).take_while(|(a, b)| a == b).count();
        while !(old.is_char_boundary(o.len() - q) && new.is_char_boundary(n.len() - q)) {
            q -= 1;
        }
        let at = u16len(&old[..p]);
        let gone = u16len(&old[p..o.len() - q]);
        let came = u16len(&new[p..n.len() - q]);
        for pt in self.live.points() {
            if pt.node != node {
                continue;
            }
            if pt.off > at && pt.off <= at + gone {
                pt.off = at;
            } else if pt.off > at + gone {
                pt.off = pt.off - gone + came;
            }
        }
    }
}

impl Document {
    /// `splitText` (after `new` was put right after `old`, if `old` has a parent): points in
    /// `old` past `at` move into `new`, and points in the parent right after `old` move past
    /// `new`.
    pub fn live_split(&mut self, old: NodeId, new: NodeId, at: u32) {
        let parent = self.nodes[old as usize].parent;
        let after = (parent != NO_NODE && self.nodes[new as usize].parent == parent && self.live.any_point(|p| p.node == parent))
            .then(|| self.index_of(old) + 1);
        for p in self.live.points() {
            if p.node == old && p.off > at {
                *p = Point::new(new, p.off - at);
            } else if p.node == parent && Some(p.off) == after {
                p.off += 1;
            }
        }
    }
}
