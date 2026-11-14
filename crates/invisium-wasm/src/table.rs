//! Table instructions (spec 4.4.6), `call_indirect` resolution and the table API.

use crate::code::{FuncCode, Op};
use crate::store::{grow_vec, Store};
use crate::value::{FuncId, TableId, Trap, TrapKind, Value};

fn oob() -> Trap {
    Trap::new(TrapKind::TableOutOfBounds, "out of bounds table access")
}

#[inline(always)]
fn pop(s: &mut Vec<u64>) -> u64 {
    s.pop().unwrap_or(0)
}

fn in_range(start: u32, len: u32, size: usize) -> bool {
    u64::from(start) + u64::from(len) <= size as u64
}

impl Store {
    fn table_of(&self, inst: u32, x: u32) -> Result<usize, Trap> {
        self.instances
            .get(inst as usize)
            .and_then(|i| i.tables.get(x as usize))
            .map(|t| t.0 as usize)
            .ok_or_else(oob)
    }

    pub(crate) fn exec_table(&mut self, op: Op, inst: u32, code: &FuncCode) -> Result<(), Trap> {
        match op {
            Op::TableGet(x) => {
                let i = pop(&mut self.stack) as u32;
                let t = self.table_of(inst, x)?;
                let v = self.tables.get(t).and_then(|t| t.data.get(i as usize)).copied().ok_or_else(oob)?;
                self.stack.push(v);
            }
            Op::TableSet(x) => {
                let v = pop(&mut self.stack);
                let i = pop(&mut self.stack) as u32;
                let t = self.table_of(inst, x)?;
                let slot = self.tables.get_mut(t).and_then(|t| t.data.get_mut(i as usize)).ok_or_else(oob)?;
                *slot = v;
            }
            Op::TableSize(x) => {
                let t = self.table_of(inst, x)?;
                let n = self.tables.get(t).map_or(0, |t| t.data.len());
                self.stack.push(n as u64);
            }
            Op::TableGrow(x) => {
                let n = pop(&mut self.stack) as u32;
                let init = pop(&mut self.stack);
                let t = self.table_of(inst, x)?;
                let r = self.grow_table(t, n, init).unwrap_or(u32::MAX);
                self.stack.push(u64::from(r));
            }
            Op::TableFill(x) => {
                let n = pop(&mut self.stack) as u32;
                let v = pop(&mut self.stack);
                let i = pop(&mut self.stack) as u32;
                let t = self.table_of(inst, x)?;
                let data = &mut self.tables.get_mut(t).ok_or_else(oob)?.data;
                if !in_range(i, n, data.len()) {
                    return Err(oob());
                }
                data.get_mut(i as usize..(i + n) as usize).ok_or_else(oob)?.fill(v);
            }
            Op::TableCopy(k) => {
                let (dst, src) = code.pair(k);
                let n = pop(&mut self.stack) as u32;
                let s = pop(&mut self.stack) as u32;
                let d = pop(&mut self.stack) as u32;
                let (dt, st) = (self.table_of(inst, dst)?, self.table_of(inst, src)?);
                self.copy_table(dt, d, st, s, n)?;
            }
            Op::TableInit(k) => {
                let (elem, table) = code.pair(k);
                let n = pop(&mut self.stack) as u32;
                let s = pop(&mut self.stack) as u32;
                let d = pop(&mut self.stack) as u32;
                let t = self.table_of(inst, table)?;
                self.table_init(inst, t, elem, d, s, n)?;
            }
            Op::ElemDrop(e) => {
                if let Some(seg) = self.instances.get_mut(inst as usize).and_then(|i| i.elems.get_mut(e as usize)) {
                    *seg = Vec::new();
                }
            }
            _ => return Err(Trap::new(TrapKind::Unreachable, "unknown instruction")),
        }
        Ok(())
    }

    fn copy_table(&mut self, dt: usize, d: u32, st: usize, s: u32, n: u32) -> Result<(), Trap> {
        let dst_len = self.tables.get(dt).ok_or_else(oob)?.data.len();
        let src_len = self.tables.get(st).ok_or_else(oob)?.data.len();
        if !in_range(s, n, src_len) || !in_range(d, n, dst_len) {
            return Err(oob());
        }
        let (d, s, n) = (d as usize, s as usize, n as usize);
        if dt == st {
            if let Some(t) = self.tables.get_mut(dt) {
                t.data.copy_within(s..s + n, d);
            }
            return Ok(());
        }
        let (lo, hi) = self.tables.split_at_mut(dt.max(st));
        let (a, b) = (lo.get_mut(dt.min(st)).ok_or_else(oob)?, hi.first_mut().ok_or_else(oob)?);
        let (dst, src) = if dt < st { (a, b) } else { (b, a) };
        let from = src.data.get(s..s + n).ok_or_else(oob)?;
        dst.data.get_mut(d..d + n).ok_or_else(oob)?.copy_from_slice(from);
        Ok(())
    }

    /// `table.init` and active element segments; traps without writing when out of range.
    pub(crate) fn table_init(&mut self, inst: u32, table: usize, seg: u32, d: u32, s: u32, n: u32) -> Result<(), Trap> {
        let Store { instances, tables, .. } = self;
        let items: &[u64] = instances.get(inst as usize).and_then(|i| i.elems.get(seg as usize)).map_or(&[], |v| v);
        let t = tables.get_mut(table).ok_or_else(oob)?;
        if !in_range(s, n, items.len()) || !in_range(d, n, t.data.len()) {
            return Err(oob());
        }
        let (d, s, n) = (d as usize, s as usize, n as usize);
        let from = items.get(s..s + n).ok_or_else(oob)?;
        t.data.get_mut(d..d + n).ok_or_else(oob)?.copy_from_slice(from);
        Ok(())
    }

    fn grow_table(&mut self, t: usize, n: u32, init: u64) -> Option<u32> {
        let tab = self.tables.get(t)?;
        let old = u32::try_from(tab.data.len()).ok()?;
        let new = old.checked_add(n)?;
        if new > tab.max {
            return None;
        }
        self.charge(u64::from(n) * 8).ok()?;
        let tab = self.tables.get_mut(t)?;
        if grow_vec(&mut tab.data, new as usize, tab.max as usize, init).is_none() {
            self.used -= u64::from(n) * 8;
            return None;
        }
        Some(old)
    }

    /// The function `call_indirect` calls: element `i` of the table, non-null, and of a
    /// type structurally equal to type `ty` of the calling module.
    pub(crate) fn indirect_target(&self, inst: u32, ty: u32, table: u32, i: u32) -> Result<FuncId, Trap> {
        let t = self.table_of(inst, table)?;
        let r = self.tables.get(t).and_then(|t| t.data.get(i as usize)).copied();
        let r = r.ok_or_else(|| Trap::new(TrapKind::TableOutOfBounds, "undefined element"))?;
        if r == 0 {
            return Err(Trap::new(TrapKind::IndirectCallNull, "uninitialized element"));
        }
        let f = FuncId((r - 1) as u32);
        let expected = self.instances.get(inst as usize).and_then(|i| i.module.types.get(ty as usize));
        let actual = self.funcs.get(f.0 as usize).map(|f| f.ty());
        if expected.is_none() || expected != actual {
            return Err(Trap::new(TrapKind::IndirectCallType, "indirect call type mismatch"));
        }
        Ok(f)
    }

    pub fn table_size(&self, t: TableId) -> Option<u32> {
        self.tables.get(t.0 as usize).map(|t| t.data.len() as u32)
    }

    pub fn table_get(&self, t: TableId, i: u32) -> Option<Value> {
        let t = self.tables.get(t.0 as usize)?;
        t.data.get(i as usize).map(|v| Value::from_bits(*v, t.elem))
    }

    pub fn table_set(&mut self, t: TableId, i: u32, v: Value) -> Result<(), Trap> {
        self.check_ref(v)?;
        let t = self.tables.get_mut(t.0 as usize).ok_or_else(oob)?;
        if v.ty() != t.elem {
            return Err(Trap::new(TrapKind::Misuse, "table value has the wrong type"));
        }
        *t.data.get_mut(i as usize).ok_or_else(oob)? = v.to_bits();
        Ok(())
    }

    /// Grows by `n` elements set to `init`; the old size, `None` if refused.
    pub fn table_grow(&mut self, t: TableId, n: u32, init: Value) -> Option<u32> {
        self.check_ref(init).ok()?;
        if self.tables.get(t.0 as usize)?.elem != init.ty() {
            return None;
        }
        self.grow_table(t.0 as usize, n, init.to_bits())
    }
}
