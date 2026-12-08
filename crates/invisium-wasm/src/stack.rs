//! The value stack as the interpreter loop sees it: a slice of slots that already has room
//! for the running function's locals and highest operand height, and a stack pointer kept
//! in a local. `Stack` gives the out-of-line instructions (SIMD, bulk memory, tables,
//! floats) the small part of the `Vec` interface they use; it never grows, and like the
//! rest of the interpreter it never panics: a pop below the bottom reads 0, a push past
//! the end is dropped (validation and the frame set-up rule both out).

use std::ops::{Deref, DerefMut};

pub(crate) struct Stack<'a> {
    pub s: &'a mut [u64],
    /// Slots in use: `s[..sp]`.
    pub sp: usize,
}

impl Stack<'_> {
    #[inline(always)]
    pub(crate) fn pop(&mut self) -> Option<u64> {
        let i = self.sp.checked_sub(1)?;
        let v = self.s.get(i).copied()?;
        self.sp = i;
        Some(v)
    }

    #[inline(always)]
    pub(crate) fn push(&mut self, v: u64) {
        if let Some(slot) = self.s.get_mut(self.sp) {
            *slot = v;
            self.sp += 1;
        }
    }

    #[inline(always)]
    pub(crate) fn truncate(&mut self, n: usize) {
        self.sp = self.sp.min(n);
    }

    pub(crate) fn extend_from_slice(&mut self, v: &[u64]) {
        for x in v {
            self.push(*x);
        }
    }
}

impl Deref for Stack<'_> {
    type Target = [u64];
    #[inline(always)]
    fn deref(&self) -> &[u64] {
        self.s.get(..self.sp).unwrap_or(&[])
    }
}

impl DerefMut for Stack<'_> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut [u64] {
        let sp = self.sp.min(self.s.len());
        &mut self.s[..sp]
    }
}

/// Slot `i`, or 0 outside the slice.
#[inline(always)]
pub(crate) fn rd(s: &[u64], i: usize) -> u64 {
    s.get(i).copied().unwrap_or(0)
}

/// Writes slot `i` when it exists.
#[inline(always)]
pub(crate) fn wr(s: &mut [u64], i: usize, v: u64) {
    if let Some(x) = s.get_mut(i) {
        *x = v;
    }
}

/// Moves the top `keep` slots below `sp` down to `dst` (a branch dropping values, a
/// return); returns the new stack pointer.
#[inline(always)]
pub(crate) fn slide(s: &mut [u64], sp: usize, dst: usize, keep: usize) -> usize {
    let src = sp.saturating_sub(keep);
    if keep == 1 {
        wr(s, dst, rd(s, src));
    } else if src > dst && sp <= s.len() {
        s.copy_within(src..sp, dst);
    }
    dst + keep
}
