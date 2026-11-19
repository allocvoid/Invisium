//! A counting Bloom filter of the ids, classes and tags of the ancestors of the element being
//! matched. A rule whose selector needs an ancestor feature the filter has never seen cannot
//! match, and is rejected before `selector::matches` walks the ancestors. The filter only ever
//! answers "maybe" for something it holds, so a filter holding MORE than the true ancestors is
//! still correct. That is what the style walk gives it: the ancestors in the FLATTENED tree,
//! which include every ancestor a selector can test (the element's own tree, then a host and
//! the host's ancestors for `:host`, `::part()`; a slot and its ancestors for `::slotted()`).

use crate::atom::Atom;
use crate::css::selector::{Combinator, Selector};
use crate::dom::Element;

const BITS: u32 = 12;
const SIZE: usize = 1 << BITS;
const MASK: u32 = (SIZE as u32) - 1;

/// 4 KiB of 8-bit counters (two counters per key).
pub(super) struct Bloom {
    c: Box<[u8]>,
}

const K_TAG: u32 = 0x9E37_79B9;
const K_ID: u32 = 0x85EB_CA6B;
const K_CLASS: u32 = 0xC2B2_AE35;

fn mix(kind: u32, a: Atom) -> u32 {
    let mut x = a.0 ^ kind;
    x = (x ^ (x >> 16)).wrapping_mul(0x7FEB_352D);
    x = (x ^ (x >> 15)).wrapping_mul(0x846C_A68B);
    let x = x ^ (x >> 16);
    // 0 marks an empty slot in `ancestor_hashes`
    if x == 0 {
        1
    } else {
        x
    }
}

impl Bloom {
    pub fn new() -> Bloom {
        Bloom { c: vec![0u8; SIZE].into_boxed_slice() }
    }

    fn slots(h: u32) -> (usize, usize) {
        ((h & MASK) as usize, ((h >> BITS) & MASK) as usize)
    }

    pub fn insert(&mut self, h: u32) {
        let (a, b) = Self::slots(h);
        self.c[a] = self.c[a].saturating_add(1);
        self.c[b] = self.c[b].saturating_add(1);
    }

    pub fn remove(&mut self, h: u32) {
        let (a, b) = Self::slots(h);
        // a saturated counter stays: it no longer knows how many keys it holds
        if self.c[a] != u8::MAX {
            self.c[a] -= 1;
        }
        if self.c[b] != u8::MAX {
            self.c[b] -= 1;
        }
    }

    pub fn may_contain(&self, h: u32) -> bool {
        let (a, b) = Self::slots(h);
        self.c[a] != 0 && self.c[b] != 0
    }

    /// False if some required hash is certainly absent.
    pub fn may_match(&self, hashes: &[u32; 4]) -> bool {
        hashes.iter().all(|&h| h == 0 || self.may_contain(h))
    }
}

/// The keys an element adds to the filter for its descendants.
pub(super) fn element_hashes(el: &Element, out: &mut Vec<u32>) {
    out.push(mix(K_TAG, el.tag));
    if !el.id.is_none() {
        out.push(mix(K_ID, el.id));
    }
    for &c in &el.classes {
        out.push(mix(K_CLASS, c));
    }
}

/// Up to four keys that the ancestors of any element matching `sel` must have: the plain
/// tag, id and classes of compounds that are ancestors of the subject (those to the left of a
/// child or descendant combinator). Unused slots are 0.
pub(super) fn ancestor_hashes(sel: &Selector) -> [u32; 4] {
    let mut out = [0u32; 4];
    let mut n = 0;
    for k in 1..sel.compounds.len() {
        if !matches!(sel.combs[k - 1], Combinator::Child | Combinator::Descendant) {
            continue;
        }
        let c = &sel.compounds[k];
        let keys = c.id.map(|i| mix(K_ID, i)).into_iter().chain(c.classes.iter().map(|&x| mix(K_CLASS, x))).chain(c.tag.map(|t| mix(K_TAG, t)));
        for h in keys {
            if n == 4 {
                return out;
            }
            out[n] = h;
            n += 1;
        }
    }
    out
}
