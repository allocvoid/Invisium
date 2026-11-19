//! The one-pass capture analysis of a whole tree (`analyze::analyze_tree`).
//!
//! Every function and class body gets a frame number in visiting order (pre-order), so the
//! frames inside function F are exactly the numbers after F's up to F's last descendant.
//! Each name keeps the sorted list of frames that mention it. "Is `x` mentioned inside a
//! nested function of F" is then a binary search in `x`'s list: no set per function and no
//! copying of names into every enclosing function (JS-SPEED-5; the version before built two
//! hash sets per function and re-inserted every name into every ancestor).

use crate::analyze::Refs;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// Names mentioned inside the nested functions and classes of one function.
#[derive(Default, Clone)]
pub struct Captured {
    /// The tree analysis and the frame range (lo, hi]: names mentioned in those frames.
    tree: Option<(Rc<Analysis>, u32, u32)>,
    /// Names added by hand (and every name of a standalone analysis).
    #[allow(clippy::box_collection)] // (a bare HashSet would initialise a hasher per function)
    extra: Option<Box<HashSet<String>>>,
}

impl Captured {
    pub fn contains(&self, n: &str) -> bool {
        if self.extra.as_ref().is_some_and(|e| e.contains(n)) {
            return true;
        }
        match &self.tree {
            Some((a, lo, hi)) => a.occurs(n, *lo, *hi),
            None => false,
        }
    }

    pub fn insert(&mut self, n: String) {
        self.extra.get_or_insert_with(Default::default).insert(n);
    }

    /// Every name (tests).
    #[cfg(test)]
    pub fn names(&self) -> HashSet<String> {
        let mut out = self.extra.as_deref().cloned().unwrap_or_default();
        if let Some((a, lo, hi)) = &self.tree {
            for (n, &id) in &a.ids {
                if a.occurs_id(id, *lo, *hi) {
                    out.insert(n.to_string());
                }
            }
        }
        out
    }

    /// Every name, without repeats, in no particular order (lazy-compilation records).
    pub fn for_each_name(&self, mut f: impl FnMut(&str)) {
        if let Some((a, lo, hi)) = &self.tree {
            let (starts, ids, names) = a.by_frame.get_or_init(|| a.frame_table());
            let (from, to) = (starts[*lo as usize + 1] as usize, starts[*hi as usize + 1] as usize);
            let mut list: Vec<u32> = ids[from..to].to_vec();
            list.sort_unstable();
            list.dedup();
            for id in list {
                if !self.extra.as_ref().is_some_and(|e| e.contains(&*names[id as usize])) {
                    f(&names[id as usize]);
                }
            }
        }
        for n in self.extra.iter().flat_map(|e| e.iter()) {
            f(n);
        }
    }
}

/// Per frame (rows `starts[i]..starts[i + 1]`) the ids of the names it mentions, and the
/// names by id.
type FrameTable = (Vec<u32>, Vec<u32>, Vec<Box<str>>);

#[derive(Clone, Copy, Default)]
struct FrameOut {
    /// The frame's last descendant (itself when it has none).
    end: u32,
    flags: u8,
}

const ARGS: u8 = 1;
const ARROW_THIS: u8 = 2;
const HAS_EVAL: u8 = 4;
const DIRECT_EVAL: u8 = 8;
const EVAL_ARGS: u8 = 16;

pub struct Analysis {
    ids: HashMap<Box<str>, u32>,
    /// Per name id: the frames that mention it, sorted.
    occ: Vec<Vec<u32>>,
    frames: Vec<FrameOut>,
    /// Function node address -> frame.
    keys: HashMap<usize, u32>,
    /// Built on first use (only lazy compilation lists names).
    by_frame: std::cell::OnceCell<FrameTable>,
}

impl Analysis {
    fn frame_table(&self) -> FrameTable {
        let mut starts = vec![0u32; self.frames.len() + 1];
        for list in &self.occ {
            for &f in list {
                starts[f as usize + 1] += 1;
            }
        }
        for i in 1..starts.len() {
            starts[i] += starts[i - 1];
        }
        let mut fill = starts.clone();
        let mut ids = vec![0u32; *starts.last().unwrap_or(&0) as usize];
        for (id, list) in self.occ.iter().enumerate() {
            for &f in list {
                ids[fill[f as usize] as usize] = id as u32;
                fill[f as usize] += 1;
            }
        }
        let mut names = vec![Box::<str>::from(""); self.occ.len()];
        for (n, &id) in &self.ids {
            names[id as usize] = n.clone();
        }
        (starts, ids, names)
    }

    fn occurs(&self, n: &str, lo: u32, hi: u32) -> bool {
        match self.ids.get(n) {
            Some(&id) => self.occurs_id(id, lo, hi),
            None => false,
        }
    }

    fn occurs_id(&self, id: u32, lo: u32, hi: u32) -> bool {
        let list = &self.occ[id as usize];
        let i = list.partition_point(|&f| f <= lo);
        list.get(i).is_some_and(|&f| f <= hi)
    }

    fn refs(self: &Rc<Self>, id: u32) -> Refs {
        let f = self.frames[id as usize];
        Refs {
            inner: Captured { tree: Some((self.clone(), id, f.end)), extra: None },
            uses_arguments: f.flags & ARGS != 0,
            arrow_uses_this: f.flags & ARROW_THIS != 0,
            has_eval: f.flags & HAS_EVAL != 0,
            direct_eval: f.flags & DIRECT_EVAL != 0,
            eval_uses_args: f.flags & EVAL_ARGS != 0,
        }
    }
}

/// The analysis of every function of a tree, by the address of its `Function` node.
#[derive(Default)]
pub struct Memo(Option<Rc<Analysis>>);

impl Memo {
    pub fn get(&self, addr: usize) -> Option<Refs> {
        let a = self.0.as_ref()?;
        let &id = a.keys.get(&addr)?;
        Some(a.refs(id))
    }
}

/// An open frame while walking.
#[derive(Default)]
struct Open {
    id: u32,
    arrow: bool,
    args_open: bool,
    this_open: bool,
    eval_open: bool,
    arrow_uses_this: bool,
    has_eval: bool,
    direct_eval: bool,
}

pub(crate) struct TreeBuild<'a> {
    stack: Vec<Open>,
    frames: Vec<FrameOut>,
    ids: HashMap<Cow<'a, str>, u32>,
    occ: Vec<Vec<u32>>,
    keys: HashMap<usize, u32>,
}

impl<'a> TreeBuild<'a> {
    pub fn new() -> Self {
        let mut t = TreeBuild { stack: Vec::new(), frames: Vec::new(), ids: HashMap::new(), occ: Vec::new(), keys: HashMap::new() };
        t.open(0, false);
        t
    }

    fn top(&mut self) -> &mut Open {
        self.stack.last_mut().expect("analysis frame")
    }

    pub fn name(&mut self, n: Cow<'a, str>) {
        if n == "arguments" {
            self.top().args_open = true;
        }
        self.mention(n);
    }

    /// Records the name without its meaning as a reference (a function's own name).
    pub fn mention(&mut self, n: Cow<'a, str>) {
        let frame = self.top().id;
        let id = match self.ids.get(n.as_ref()) {
            Some(&id) => id,
            None => {
                let id = self.occ.len() as u32;
                self.ids.insert(n, id);
                self.occ.push(Vec::new());
                id
            }
        };
        let list = &mut self.occ[id as usize];
        if list.last() != Some(&frame) {
            list.push(frame);
        }
    }

    pub fn uses_this(&mut self) {
        self.top().this_open = true;
    }

    pub fn direct_eval(&mut self) {
        let f = self.top();
        f.has_eval = true;
        f.direct_eval = true;
        f.eval_open = true;
    }

    /// Opens the frame of a function (`key` = its node's address) or class body (`key` 0).
    pub fn open(&mut self, key: usize, arrow: bool) {
        let id = self.frames.len() as u32;
        self.frames.push(FrameOut { end: id, flags: 0 });
        if key != 0 {
            self.keys.insert(key, id);
        }
        self.stack.push(Open { id, arrow, ..Default::default() });
    }

    fn seal(&mut self, c: &Open) {
        let mut flags = 0;
        for (on, bit) in [(c.args_open, ARGS), (c.arrow_uses_this, ARROW_THIS), (c.has_eval, HAS_EVAL), (c.direct_eval, DIRECT_EVAL), (c.eval_open, EVAL_ARGS)] {
            if on {
                flags |= bit;
            }
        }
        let end = self.frames.len() as u32 - 1;
        self.frames[c.id as usize] = FrameOut { end, flags };
    }

    pub fn close(&mut self) {
        let c = self.stack.pop().expect("analysis frame");
        self.seal(&c);
        let p = self.top();
        p.has_eval |= c.has_eval;
        if c.arrow {
            p.args_open |= c.args_open;
            p.eval_open |= c.eval_open;
            p.arrow_uses_this |= c.this_open;
            p.this_open |= c.this_open;
        }
    }

    pub fn finish(mut self) -> (Refs, Memo) {
        let root = self.stack.pop().expect("root frame");
        self.seal(&root);
        for list in &mut self.occ {
            if !list.windows(2).all(|w| w[0] < w[1]) {
                list.sort_unstable();
                list.dedup();
            }
        }
        let ids = self.ids.into_iter().map(|(k, v)| (Box::<str>::from(k.as_ref()), v)).collect();
        let a = Rc::new(Analysis { ids, occ: self.occ, frames: self.frames, keys: self.keys, by_frame: Default::default() });
        (a.refs(0), Memo(Some(a)))
    }
}
