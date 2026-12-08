//! Memory instructions (spec 4.4.7): little-endian loads and stores with the effective
//! address computed in 64 bits, growth bounded and fallible, bulk operations that check
//! their whole range before writing.
//!
//! A memory's bytes live in a [`SharedBytes`] handle the embedder may hold (the script
//! engine shows them as an `ArrayBuffer`). The interpreter takes the `Vec` out of it once
//! when it enters its loop ([`Held`]) and puts it back before every host call and when it
//! returns, so accesses cost no borrow-flag check and a host function sees the bytes.

use std::cell::RefCell;
use std::rc::Rc;

use crate::code::{FuncCode, Op};
use crate::stack::Stack;
use crate::store::{grow_vec, Store, PAGE};
use crate::value::{MemoryId, Trap, TrapKind};

/// A memory's bytes, shared with the embedder. Its length is always the memory's size in
/// pages times 65,536 (except while the interpreter holds the bytes, when it is empty);
/// an embedder that changes the length, or holds a borrow while it calls `invoke` or
/// `instantiate`, gets a `TrapKind::Misuse` trap.
pub type SharedBytes = Rc<RefCell<Vec<u8>>>;

fn oob() -> Trap {
    Trap::new(TrapKind::MemoryOutOfBounds, "out of bounds memory access")
}

fn misuse(m: &str) -> Trap {
    Trap::new(TrapKind::Misuse, m)
}

#[inline(always)]
fn pop(s: &mut Stack) -> u64 {
    s.pop().unwrap_or(0)
}

/// `start + len <= size`, computed without overflow.
#[inline(always)]
fn in_range(start: u64, len: u64, size: usize) -> bool {
    start.checked_add(len).is_some_and(|end| end <= size as u64)
}

/// The bytes of the memory the running code uses, taken out of its `SharedBytes`. They go
/// back into the cell on `release`, and in `Drop` should anything unwind past the loop.
#[derive(Default)]
pub(crate) struct Held {
    pub id: Option<usize>,
    pub cell: Option<SharedBytes>,
    pub bytes: Vec<u8>,
}

impl Held {
    /// Puts the bytes back. Should the cell be borrowed (an embedder leaking a guard),
    /// nothing changes and a later `release` or the `Drop` tries again.
    pub(crate) fn release(&mut self) -> bool {
        let Some(cell) = &self.cell else { return true };
        let Ok(mut b) = cell.try_borrow_mut() else { return false };
        *b = std::mem::take(&mut self.bytes);
        drop(b);
        self.cell = None;
        self.id = None;
        true
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.release();
    }
}

#[inline(always)]
pub(crate) fn load(bytes: &[u8], stack: &mut Stack, op: u8, offset: u32) -> Result<(), Trap> {
    let addr = pop(stack);
    let v = load_at(bytes, op, offset, addr)?;
    stack.push(v);
    Ok(())
}

/// The value a load by opcode `op` reads at the i32 address in the low bits of `addr`
/// plus `offset` (computed in 64 bits).
#[inline(always)]
pub(crate) fn load_at(bytes: &[u8], op: u8, offset: u32, addr: u64) -> Result<u64, Trap> {
    let addr = u64::from(addr as u32);
    let ea = addr + u64::from(offset);
    let size: usize = match op {
        0x29 | 0x2B => 8,
        0x28 | 0x2A | 0x34 | 0x35 => 4,
        0x2E | 0x2F | 0x32 | 0x33 => 2,
        _ => 1,
    };
    let ea = usize::try_from(ea).map_err(|_| oob())?;
    let src = ea.checked_add(size).and_then(|end| bytes.get(ea..end)).ok_or_else(oob)?;
    let mut buf = [0u8; 8];
    if let Some(b) = buf.get_mut(..size) {
        b.copy_from_slice(src);
    }
    let raw = u64::from_le_bytes(buf);
    let v = match op {
        0x2C => u64::from(raw as u8 as i8 as i32 as u32),
        0x2E => u64::from(raw as u16 as i16 as i32 as u32),
        0x30 => raw as u8 as i8 as i64 as u64,
        0x32 => raw as u16 as i16 as i64 as u64,
        0x34 => raw as u32 as i32 as i64 as u64,
        _ => raw, // zero-extending loads and full-width loads
    };
    Ok(v)
}

#[inline(always)]
pub(crate) fn store(bytes: &mut [u8], stack: &mut Stack, op: u8, offset: u32) -> Result<(), Trap> {
    let v = pop(stack);
    let addr = pop(stack);
    store_at(bytes, op, offset, addr, v)
}

/// A store by opcode `op` of `v` at the i32 address in the low bits of `addr` plus
/// `offset` (computed in 64 bits).
#[inline(always)]
pub(crate) fn store_at(bytes: &mut [u8], op: u8, offset: u32, addr: u64, v: u64) -> Result<(), Trap> {
    let addr = u64::from(addr as u32);
    let ea = addr + u64::from(offset);
    let size: usize = match op {
        0x37 | 0x39 => 8,
        0x36 | 0x38 | 0x3E => 4,
        0x3B | 0x3D => 2,
        _ => 1,
    };
    let ea = usize::try_from(ea).map_err(|_| oob())?;
    let dst = ea.checked_add(size).and_then(|end| bytes.get_mut(ea..end)).ok_or_else(oob)?;
    let le = v.to_le_bytes();
    if let Some(src) = le.get(..size) {
        dst.copy_from_slice(src);
    }
    Ok(())
}

impl Store {
    /// The memory of instance `inst`, if it has one.
    #[inline]
    pub(crate) fn mem_id(&self, inst: u32) -> Option<usize> {
        self.instances.get(inst as usize).and_then(|i| i.memory).map(|m| m.0 as usize)
    }

    /// Makes `held` hold memory `id` (nothing for `None`), giving back what it held.
    /// A borrow the embedder holds, or a length that is not the memory's size, is misuse.
    #[inline(never)]
    pub(crate) fn acquire(&mut self, held: &mut Held, id: Option<usize>) -> Result<(), Trap> {
        if held.id == id {
            return Ok(());
        }
        if !held.release() {
            return Err(misuse("memory bytes are borrowed by the embedder"));
        }
        let Some(id) = id else { return Ok(()) };
        let mem = self.memories.get(id).ok_or_else(|| misuse("unknown memory"))?;
        let cell = Rc::clone(&mem.data);
        let mut b = cell.try_borrow_mut().map_err(|_| misuse("memory bytes are borrowed by the embedder"))?;
        if b.len() != mem.pages as usize * PAGE {
            return Err(misuse("memory bytes were resized behind the store's back"));
        }
        held.bytes = std::mem::take(&mut *b);
        drop(b);
        held.cell = Some(cell);
        held.id = Some(id);
        Ok(())
    }

    /// Puts the held bytes back into their `SharedBytes` (see [`Held::release`]).
    #[inline(never)]
    pub(crate) fn release(&mut self, held: &mut Held) {
        held.release();
    }

    /// Memory instructions other than loads and stores, then table instructions.
    #[inline(never)]
    pub(crate) fn exec_data(&mut self, op: Op, st: &mut Stack, inst: u32, held: &mut Held, code: &FuncCode) -> Result<(), Trap> {
        if self.ticking {
            self.bulk_tick(op, st.last().copied().unwrap_or(0))?;
        }
        match op {
            Op::Load { op, offset } => load(&held.bytes, st, op, offset),
            Op::Store { op, offset } => store(&mut held.bytes, st, op, offset),
            Op::MemorySize => {
                st.push((held.bytes.len() / PAGE) as u64);
                Ok(())
            }
            Op::MemoryGrow => {
                let delta = pop(st) as u32;
                let r = match held.id {
                    Some(id) => self.grow_memory(id, &mut held.bytes, delta).unwrap_or(u32::MAX),
                    None => u32::MAX,
                };
                st.push(u64::from(r));
                Ok(())
            }
            Op::MemoryInit(d) => {
                let n = pop(st) as u32;
                let s = pop(st) as u32;
                let dst = pop(st) as u32;
                self.memory_init(inst, d, &mut held.bytes, dst, s, n)
            }
            Op::DataDrop(d) => {
                if let Some(slot) = self.instances.get_mut(inst as usize).and_then(|i| i.data_dropped.get_mut(d as usize)) {
                    *slot = true;
                }
                Ok(())
            }
            Op::MemoryCopy => {
                let n = u64::from(pop(st) as u32);
                let s = u64::from(pop(st) as u32);
                let d = u64::from(pop(st) as u32);
                let size = held.bytes.len();
                if !in_range(s, n, size) || !in_range(d, n, size) {
                    return Err(oob());
                }
                let (s, d, n) = (s as usize, d as usize, n as usize);
                held.bytes.copy_within(s..s + n, d);
                Ok(())
            }
            Op::MemoryFill => {
                let n = u64::from(pop(st) as u32);
                let v = pop(st) as u8;
                let d = u64::from(pop(st) as u32);
                if !in_range(d, n, held.bytes.len()) {
                    return Err(oob());
                }
                held.bytes.get_mut(d as usize..(d + n) as usize).ok_or_else(oob)?.fill(v);
                Ok(())
            }
            other => self.exec_table(other, st, inst, code),
        }
    }

    /// `memory.init` and active data segments: copy `n` bytes of segment `seg` from `src`
    /// to `dst` in `mem`, or trap without writing.
    pub(crate) fn memory_init(&self, inst: u32, seg: u32, mem: &mut [u8], dst: u32, src: u32, n: u32) -> Result<(), Trap> {
        let instance = self.instances.get(inst as usize).ok_or_else(oob)?;
        let dropped = instance.data_dropped.get(seg as usize).copied().unwrap_or(true);
        let bytes: &[u8] = match instance.module.datas.get(seg as usize) {
            Some(d) if !dropped => &d.bytes,
            _ => &[],
        };
        let (dst, src, n) = (u64::from(dst), u64::from(src), u64::from(n));
        if !in_range(src, n, bytes.len()) || !in_range(dst, n, mem.len()) {
            return Err(oob());
        }
        let (dst, src, n) = (dst as usize, src as usize, n as usize);
        let from = bytes.get(src..src + n).ok_or_else(oob)?;
        mem.get_mut(dst..dst + n).ok_or_else(oob)?.copy_from_slice(from);
        Ok(())
    }

    /// Grows memory `id`, whose bytes are `bytes`, by `pages`: the old size in pages, or
    /// `None` if refused (declared maximum, `Limits::max_memory_pages`, the store budget,
    /// or the allocator). Every success, even of 0 pages, raises the memory's epoch.
    pub(crate) fn grow_memory(&mut self, id: usize, bytes: &mut Vec<u8>, pages: u32) -> Option<u32> {
        let mem = self.memories.get(id)?;
        let old = mem.pages;
        let new = old.checked_add(pages)?;
        if new > mem.max_pages {
            return None;
        }
        let cap = mem.max_pages as usize * PAGE;
        let add = (pages as usize).checked_mul(PAGE)?;
        self.charge(add as u64).ok()?;
        if grow_vec(bytes, new as usize * PAGE, cap, 0).is_none() {
            self.used -= add as u64;
            return None;
        }
        let mem = self.memories.get_mut(id)?;
        mem.pages = new;
        mem.epoch += 1;
        Some(old)
    }

    /// Grows by `pages`; returns the old size in pages, `None` if refused (over the
    /// declared maximum or `Limits::max_memory_pages`, the store budget, out of memory,
    /// or the bytes borrowed or resized by the embedder).
    pub fn memory_grow(&mut self, m: MemoryId, pages: u32) -> Option<u32> {
        let mut held = Held::default();
        self.acquire(&mut held, Some(m.0 as usize)).ok()?;
        let r = self.grow_memory(m.0 as usize, &mut held.bytes, pages);
        self.release(&mut held);
        r
    }

    /// The handle to a memory's bytes, for an `ArrayBuffer` over them.
    pub fn memory_shared(&self, m: MemoryId) -> Option<SharedBytes> {
        self.memories.get(m.0 as usize).map(|m| Rc::clone(&m.data))
    }

    /// Raised by one on every successful grow of the memory (0 for an unknown id): an
    /// `ArrayBuffer` made at an older epoch must be detached.
    pub fn memory_epoch(&self, m: MemoryId) -> u64 {
        self.memories.get(m.0 as usize).map_or(0, |m| m.epoch)
    }

    /// The size of a memory in pages.
    pub fn memory_pages(&self, m: MemoryId) -> Option<u32> {
        self.memories.get(m.0 as usize).map(|m| m.pages)
    }

    /// Calls `f` with the bytes of a memory. An unknown id, bytes the embedder has
    /// borrowed mutably, or resized, are `Misuse`.
    pub fn with_memory<R>(&self, m: MemoryId, f: impl FnOnce(&[u8]) -> R) -> Result<R, Trap> {
        let mem = self.memories.get(m.0 as usize).ok_or_else(|| misuse("unknown memory"))?;
        let b = mem.data.try_borrow().map_err(|_| misuse("memory bytes are borrowed by the embedder"))?;
        if b.len() != mem.pages as usize * PAGE {
            return Err(misuse("memory bytes were resized behind the store's back"));
        }
        Ok(f(&b))
    }

    /// Calls `f` with the bytes of a memory to write them (their length cannot change).
    pub fn with_memory_mut<R>(&mut self, m: MemoryId, f: impl FnOnce(&mut [u8]) -> R) -> Result<R, Trap> {
        let mem = self.memories.get(m.0 as usize).ok_or_else(|| misuse("unknown memory"))?;
        let mut b = mem.data.try_borrow_mut().map_err(|_| misuse("memory bytes are borrowed by the embedder"))?;
        if b.len() != mem.pages as usize * PAGE {
            return Err(misuse("memory bytes were resized behind the store's back"));
        }
        Ok(f(&mut b))
    }
}

#[cfg(test)]
mod tests {
    use super::Held;
    use crate::{Limits, MemoryType, SizeLimits, Store};

    #[test]
    fn held_bytes_survive_a_failed_release_and_go_back_on_drop() {
        let mut s = Store::new(Limits::default());
        let m = s.new_memory(MemoryType { limits: SizeLimits { min: 1, max: None } }).unwrap();
        s.with_memory_mut(m, |b| b[7] = 42).unwrap();
        let cell = s.memory_shared(m).unwrap();
        let mut held = Held::default();
        s.acquire(&mut held, Some(m.0 as usize)).unwrap();
        assert_eq!(held.bytes[7], 42);
        held.bytes[8] = 43;
        {
            let _leak = cell.borrow();
            assert!(!held.release(), "the cell is borrowed");
            assert_eq!((held.id, held.bytes.len()), (Some(m.0 as usize), 65_536), "nothing lost");
            assert!(s.acquire(&mut held, None).is_err(), "cannot switch while the bytes are out");
        }
        assert!(held.release());
        assert_eq!((cell.borrow()[7], cell.borrow()[8]), (42, 43));
        // Dropped while holding (as when a panic unwinds the loop): the bytes go back.
        let mut held = Held::default();
        s.acquire(&mut held, Some(m.0 as usize)).unwrap();
        assert!(cell.borrow().is_empty());
        drop(held);
        assert_eq!((cell.borrow().len(), cell.borrow()[8]), (65_536, 43));
    }
}
