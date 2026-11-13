//! Memory instructions (spec 4.4.7): little-endian loads and stores with the effective
//! address computed in 64 bits, growth bounded and fallible, bulk operations that check
//! their whole range before writing.

use crate::code::Op;
use crate::store::{Store, PAGE};
use crate::value::{MemoryId, Trap, TrapKind};

fn oob() -> Trap {
    Trap::new(TrapKind::MemoryOutOfBounds, "out of bounds memory access")
}

#[inline(always)]
fn pop(s: &mut Vec<u64>) -> u64 {
    s.pop().unwrap_or(0)
}

/// `start + len <= size`, computed without overflow.
#[inline(always)]
fn in_range(start: u64, len: u64, size: usize) -> bool {
    start.checked_add(len).is_some_and(|end| end <= size as u64)
}

impl Store {
    fn mem_of(&self, inst: u32) -> Result<usize, Trap> {
        self.instances
            .get(inst as usize)
            .and_then(|i| i.memory)
            .map(|m| m.0 as usize)
            .ok_or_else(|| Trap::new(TrapKind::MemoryOutOfBounds, "no memory"))
    }

    /// Memory and table instructions: everything the main loop does not handle itself.
    pub(crate) fn exec_data(&mut self, op: Op, inst: u32) -> Result<(), Trap> {
        match op {
            Op::Load { op, offset } => self.load(inst, op, offset),
            Op::Store { op, offset } => self.store_value(inst, op, offset),
            Op::MemorySize => {
                let m = self.mem_of(inst)?;
                let pages = self.memories.get(m).map_or(0, |m| m.pages());
                self.stack.push(u64::from(pages));
                Ok(())
            }
            Op::MemoryGrow => {
                let m = self.mem_of(inst)?;
                let delta = pop(&mut self.stack) as u32;
                let r = self.memory_grow(MemoryId(m as u32), delta).unwrap_or(u32::MAX);
                self.stack.push(u64::from(r));
                Ok(())
            }
            Op::MemoryInit(d) => {
                let n = pop(&mut self.stack) as u32;
                let s = pop(&mut self.stack) as u32;
                let dst = pop(&mut self.stack) as u32;
                let m = self.mem_of(inst)?;
                self.memory_init(inst, m, d, dst, s, n)
            }
            Op::DataDrop(d) => {
                if let Some(slot) = self.instances.get_mut(inst as usize).and_then(|i| i.data_dropped.get_mut(d as usize)) {
                    *slot = true;
                }
                Ok(())
            }
            Op::MemoryCopy => {
                let n = u64::from(pop(&mut self.stack) as u32);
                let s = u64::from(pop(&mut self.stack) as u32);
                let d = u64::from(pop(&mut self.stack) as u32);
                let m = self.mem_of(inst)?;
                let mem = self.memories.get_mut(m).ok_or_else(oob)?;
                let size = mem.data.len();
                if !in_range(s, n, size) || !in_range(d, n, size) {
                    return Err(oob());
                }
                let (s, d, n) = (s as usize, d as usize, n as usize);
                mem.data.copy_within(s..s + n, d);
                Ok(())
            }
            Op::MemoryFill => {
                let n = u64::from(pop(&mut self.stack) as u32);
                let v = pop(&mut self.stack) as u8;
                let d = u64::from(pop(&mut self.stack) as u32);
                let m = self.mem_of(inst)?;
                let mem = self.memories.get_mut(m).ok_or_else(oob)?;
                let dst = mem.data.get_mut(d as usize..(d + n) as usize).filter(|_| in_range(d, n, usize::MAX));
                dst.ok_or_else(oob)?.fill(v);
                Ok(())
            }
            other => self.exec_table(other, inst),
        }
    }

    /// `memory.init` and active data segments: copy `n` bytes of segment `seg` from `src`
    /// to `dst`, or trap without writing.
    pub(crate) fn memory_init(&mut self, inst: u32, mem: usize, seg: u32, dst: u32, src: u32, n: u32) -> Result<(), Trap> {
        let Store { instances, memories, .. } = self;
        let instance = instances.get(inst as usize).ok_or_else(oob)?;
        let dropped = instance.data_dropped.get(seg as usize).copied().unwrap_or(true);
        let bytes: &[u8] = match instance.module.datas.get(seg as usize) {
            Some(d) if !dropped => &d.bytes,
            _ => &[],
        };
        let mem = memories.get_mut(mem).ok_or_else(oob)?;
        let (dst, src, n) = (u64::from(dst), u64::from(src), u64::from(n));
        if !in_range(src, n, bytes.len()) || !in_range(dst, n, mem.data.len()) {
            return Err(oob());
        }
        let (dst, src, n) = (dst as usize, src as usize, n as usize);
        let from = bytes.get(src..src + n).ok_or_else(oob)?;
        mem.data.get_mut(dst..dst + n).ok_or_else(oob)?.copy_from_slice(from);
        Ok(())
    }

    fn load(&mut self, inst: u32, op: u8, offset: u32) -> Result<(), Trap> {
        let m = self.mem_of(inst)?;
        let addr = u64::from(pop(&mut self.stack) as u32);
        let ea = addr + u64::from(offset);
        let size: usize = match op {
            0x29 | 0x2B => 8,
            0x28 | 0x2A | 0x34 | 0x35 => 4,
            0x2E | 0x2F | 0x32 | 0x33 => 2,
            _ => 1,
        };
        let data = &self.memories.get(m).ok_or_else(oob)?.data;
        let ea = usize::try_from(ea).map_err(|_| oob())?;
        let bytes = ea.checked_add(size).and_then(|end| data.get(ea..end)).ok_or_else(oob)?;
        let mut buf = [0u8; 8];
        if let Some(b) = buf.get_mut(..size) {
            b.copy_from_slice(bytes);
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
        self.stack.push(v);
        Ok(())
    }

    fn store_value(&mut self, inst: u32, op: u8, offset: u32) -> Result<(), Trap> {
        let m = self.mem_of(inst)?;
        let v = pop(&mut self.stack);
        let addr = u64::from(pop(&mut self.stack) as u32);
        let ea = addr + u64::from(offset);
        let size: usize = match op {
            0x37 | 0x39 => 8,
            0x36 | 0x38 | 0x3E => 4,
            0x3B | 0x3D => 2,
            _ => 1,
        };
        let data = &mut self.memories.get_mut(m).ok_or_else(oob)?.data;
        let ea = usize::try_from(ea).map_err(|_| oob())?;
        let dst = ea.checked_add(size).and_then(|end| data.get_mut(ea..end)).ok_or_else(oob)?;
        let bytes = v.to_le_bytes();
        if let Some(src) = bytes.get(..size) {
            dst.copy_from_slice(src);
        }
        Ok(())
    }

    /// The bytes of a memory (empty for an unknown id).
    pub fn memory(&self, m: MemoryId) -> &[u8] {
        self.memories.get(m.0 as usize).map_or(&[], |m| &m.data)
    }

    pub fn memory_mut(&mut self, m: MemoryId) -> &mut [u8] {
        match self.memories.get_mut(m.0 as usize) {
            Some(m) => &mut m.data,
            None => &mut [],
        }
    }

    /// Grows by `pages`; returns the old size in pages, `None` if refused (over the
    /// declared maximum or `Limits::max_memory_pages`, or out of memory).
    pub fn memory_grow(&mut self, m: MemoryId, pages: u32) -> Option<u32> {
        let mem = self.memories.get_mut(m.0 as usize)?;
        let old = mem.pages();
        let new = old.checked_add(pages)?;
        if new > mem.max_pages {
            return None;
        }
        let add = (pages as usize).checked_mul(PAGE)?;
        mem.data.try_reserve_exact(add).ok()?;
        mem.data.resize(mem.data.len() + add, 0);
        Some(old)
    }
}
