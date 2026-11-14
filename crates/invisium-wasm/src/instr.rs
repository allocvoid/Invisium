//! Typing of each instruction (spec 3.3), driven by the stacks in `validate.rs`.

use crate::error::{Error, Result};
use crate::ops;
use crate::reader::Reader;
use crate::types::{self, read_reftype, read_valtype, TableType, ValType};
use crate::validate::{Kind, Validator};

use ValType::{FuncRef, I32, I64};

impl Validator<'_> {
    fn local(&self, r: &mut Reader) -> Result<ValType> {
        let at = r.offset();
        let x = r.u32()?;
        let run = self.locals.partition_point(|&(end, _)| end <= u64::from(x));
        self.locals.get(run).map(|&(_, t)| t).ok_or_else(|| Error::invalid(at, format!("unknown local {x}")))
    }

    fn table(&self, r: &mut Reader) -> Result<TableType> {
        let at = r.offset();
        let x = r.u32()?;
        self.m.tables.get(x as usize).copied().ok_or_else(|| Error::invalid(at, format!("unknown table {x}")))
    }

    fn need_memory(&self) -> Result<()> {
        if self.m.memory.is_some() {
            Ok(())
        } else {
            Err(Error::invalid(self.at, "unknown memory 0"))
        }
    }

    /// The `0x00` memory index byte of memory.size/grow/init/copy/fill.
    fn memory_zero(&self, r: &mut Reader) -> Result<()> {
        let at = r.offset();
        if r.u8()? != 0 {
            return Err(Error::unsupported(at, types::MULTI_MEMORY));
        }
        self.need_memory()
    }

    /// A memarg; alignment may not exceed the natural alignment (spec 3.3.7).
    fn memarg(&self, r: &mut Reader, natural: u32) -> Result<()> {
        let at = r.offset();
        let align = r.u32()?;
        if align & 0x40 != 0 {
            return Err(Error::unsupported(at, types::MULTI_MEMORY));
        }
        r.u32()?;
        self.need_memory()?;
        if align > natural {
            return Err(Error::invalid(at, "alignment must not be larger than natural"));
        }
        Ok(())
    }

    fn data_index(&self, r: &mut Reader) -> Result<()> {
        let at = r.offset();
        let x = r.u32()?;
        let Some(count) = self.m.data_count else {
            return Err(Error::malformed(at, "data count section required"));
        };
        if x >= count {
            return Err(Error::invalid(at, format!("unknown data segment {x}")));
        }
        Ok(())
    }

    fn elem_type(&self, r: &mut Reader) -> Result<ValType> {
        let at = r.offset();
        let x = r.u32()?;
        self.m.elems.get(x as usize).map(|e| e.elem_type).ok_or_else(|| Error::invalid(at, format!("unknown elem segment {x}")))
    }

    fn pop_n_i32(&mut self, n: usize) -> Result<()> {
        for _ in 0..n {
            self.pop_expect(I32)?;
        }
        Ok(())
    }

    fn call(&mut self, type_index: u32) -> Result<()> {
        let (params, results) = self.type_sig(type_index)?;
        self.pop_list(params)?;
        self.push_list(results);
        Ok(())
    }

    pub(crate) fn instruction(&mut self, op: u8, r: &mut Reader) -> Result<()> {
        match op {
            0x00 => self.set_unreachable(),
            0x01 => {}
            0x02 | 0x03 => {
                let (p, res) = self.block_type(r)?;
                self.pop_list(p)?;
                self.push_ctrl(if op == 0x02 { Kind::Block } else { Kind::Loop }, p, res);
            }
            0x04 => {
                let (p, res) = self.block_type(r)?;
                self.pop_expect(I32)?;
                self.pop_list(p)?;
                self.push_ctrl(Kind::If, p, res);
            }
            0x05 => {
                if self.ctrls.last().map(|f| f.kind) != Some(Kind::If) {
                    return Err(Error::malformed(self.at, "else without a matching if"));
                }
                let f = self.pop_ctrl()?;
                self.push_ctrl(Kind::Else, f.params, f.results);
            }
            0x0B => {
                let f = self.pop_ctrl()?;
                if f.kind == Kind::If && f.params != f.results {
                    return Err(self.mismatch("if without else must not change the stack type"));
                }
                if !self.ctrls.is_empty() {
                    self.push_list(f.results);
                }
            }
            0x0C => {
                let l = r.u32()?;
                let lt = self.label(l)?;
                self.pop_list(lt)?;
                self.set_unreachable();
            }
            0x0D => {
                let l = r.u32()?;
                let lt = self.label(l)?;
                self.pop_expect(I32)?;
                self.pop_list(lt)?;
                self.push_list(lt);
            }
            0x0E => self.br_table(r)?,
            0x0F => {
                let results = self.ctrls.first().map_or(0, |f| f.results);
                self.pop_list(results)?;
                self.set_unreachable();
            }
            0x10 => {
                let at = r.offset();
                let f = r.u32()?;
                let t = self.m.func_types.get(f as usize).copied().ok_or_else(|| Error::invalid(at, format!("unknown function {f}")))?;
                self.call(t)?;
            }
            0x11 => {
                let t_at = r.offset();
                let t = r.u32()?;
                let table = self.table(r)?;
                if table.elem != FuncRef {
                    return Err(self.mismatch("call_indirect needs a funcref table"));
                }
                self.at = t_at;
                self.pop_expect(I32)?;
                self.call(t)?;
            }
            0x1A => {
                if self.pop()? == Some(ValType::V128) {
                    self.mark_wide();
                }
            }
            0x1B => {
                self.pop_expect(I32)?;
                let t1 = self.pop()?;
                let t2 = self.pop()?;
                if t1.is_some_and(ValType::is_ref) || t2.is_some_and(ValType::is_ref) {
                    return Err(self.mismatch("select of references needs a type annotation"));
                }
                if let (Some(a), Some(b)) = (t1, t2) {
                    if a != b {
                        return Err(self.mismatch("select operands differ"));
                    }
                }
                if t1.or(t2) == Some(ValType::V128) {
                    self.mark_wide();
                }
                self.push(t1.or(t2));
            }
            0x1C => {
                if r.u32()? != 1 {
                    return Err(Error::invalid(self.at, "invalid result arity of typed select"));
                }
                let t = read_valtype(r)?;
                self.pop_expect(I32)?;
                self.pop_expect(t)?;
                self.pop_expect(t)?;
                self.push(Some(t));
            }
            0x20 => {
                let t = self.local(r)?;
                self.push(Some(t));
            }
            0x21 => {
                let t = self.local(r)?;
                self.pop_expect(t)?;
            }
            0x22 => {
                let t = self.local(r)?;
                self.pop_expect(t)?;
                self.push(Some(t));
            }
            0x23 | 0x24 => {
                let at = r.offset();
                let g = r.u32()?;
                let gt = self.m.globals.get(g as usize).copied().ok_or_else(|| Error::invalid(at, format!("unknown global {g}")))?;
                if op == 0x23 {
                    self.push(Some(gt.val));
                } else {
                    if !gt.mutable {
                        return Err(Error::invalid(at, "global is immutable"));
                    }
                    self.pop_expect(gt.val)?;
                }
            }
            0x25 => {
                let t = self.table(r)?;
                self.pop_expect(I32)?;
                self.push(Some(t.elem));
            }
            0x26 => {
                let t = self.table(r)?;
                self.pop_expect(t.elem)?;
                self.pop_expect(I32)?;
            }
            0x28..=0x3E => {
                let (t, natural, store) = ops::memory_access(op).unwrap_or((I32, 0, false));
                self.memarg(r, natural)?;
                if store {
                    self.pop_expect(t)?;
                    self.pop_expect(I32)?;
                } else {
                    self.pop_expect(I32)?;
                    self.push(Some(t));
                }
            }
            0x3F => {
                self.memory_zero(r)?;
                self.push(Some(I32));
            }
            0x40 => {
                self.memory_zero(r)?;
                self.pop_expect(I32)?;
                self.push(Some(I32));
            }
            0x41 => {
                r.s32()?;
                self.push(Some(I32));
            }
            0x42 => {
                r.s64()?;
                self.push(Some(I64));
            }
            0x43 => {
                r.f32_bits()?;
                self.push(Some(ValType::F32));
            }
            0x44 => {
                r.f64_bits()?;
                self.push(Some(ValType::F64));
            }
            0x45..=0xC4 => {
                let Some((inputs, output)) = ops::numeric(op) else {
                    return Err(Error::malformed(self.at, format!("illegal opcode 0x{op:02x}")));
                };
                for t in inputs.iter().rev() {
                    self.pop_expect(*t)?;
                }
                self.push(Some(output));
            }
            0xD0 => {
                let t = read_reftype(r)?;
                self.push(Some(t));
            }
            0xD1 => {
                if let Some(t) = self.pop()? {
                    if !t.is_ref() {
                        return Err(self.mismatch("ref.is_null needs a reference"));
                    }
                }
                self.push(Some(I32));
            }
            0xD2 => {
                let at = r.offset();
                let f = r.u32()?;
                if (f as usize) >= self.m.func_types.len() {
                    return Err(Error::invalid(at, format!("unknown function {f}")));
                }
                if !self.refs.get(f as usize).copied().unwrap_or(false) {
                    return Err(Error::invalid(at, format!("undeclared function reference {f}")));
                }
                self.push(Some(FuncRef));
            }
            0xFC => self.prefixed(r)?,
            0xFD => self.simd(r)?,
            _ => {
                if let Some(proposal) = ops::unsupported(op) {
                    return Err(Error::unsupported(self.at, proposal));
                }
                return Err(Error::malformed(self.at, format!("illegal opcode 0x{op:02x}")));
            }
        }
        Ok(())
    }

    /// A lane index immediate (one byte) below `lanes`.
    fn lane(&self, r: &mut Reader, lanes: u8) -> Result<()> {
        let at = r.offset();
        let l = r.u8()?;
        if l >= lanes {
            return Err(Error::invalid(at, format!("invalid lane index {l}")));
        }
        Ok(())
    }

    /// The 0xFD prefix: fixed-width SIMD (spec 3.3.3 and 5.4.8 of the SIMD proposal).
    fn simd(&mut self, r: &mut Reader) -> Result<()> {
        use ops::Simd::*;
        use ValType::V128;
        let sub = r.u32()?;
        let Some(shape) = ops::simd(sub) else {
            if ops::relaxed_simd(sub) {
                return Err(Error::unsupported(self.at, types::RELAXED_SIMD));
            }
            return Err(Error::malformed(self.at, format!("illegal opcode 0xfd {sub}")));
        };
        match shape {
            Load(natural) => {
                self.memarg(r, natural)?;
                self.pop_expect(I32)?;
                self.push(Some(V128));
            }
            Store(natural) => {
                self.memarg(r, natural)?;
                self.pop_expect(V128)?;
                self.pop_expect(I32)?;
            }
            LoadLane(natural, lanes) | StoreLane(natural, lanes) => {
                self.memarg(r, natural)?;
                self.lane(r, lanes)?;
                self.pop_expect(V128)?;
                self.pop_expect(I32)?;
                if matches!(shape, LoadLane(..)) {
                    self.push(Some(V128));
                }
            }
            Const => {
                r.bytes(16)?;
                self.push(Some(V128));
            }
            Shuffle => {
                for _ in 0..16 {
                    self.lane(r, 32)?;
                }
                self.pop_expect(V128)?;
                self.pop_expect(V128)?;
                self.push(Some(V128));
            }
            Splat(t) => {
                self.pop_expect(t)?;
                self.push(Some(V128));
            }
            Extract(t, lanes) => {
                self.lane(r, lanes)?;
                self.pop_expect(V128)?;
                self.push(Some(t));
            }
            Replace(t, lanes) => {
                self.lane(r, lanes)?;
                self.pop_expect(t)?;
                self.pop_expect(V128)?;
                self.push(Some(V128));
            }
            Unary => {
                self.pop_expect(V128)?;
                self.push(Some(V128));
            }
            Binary => {
                self.pop_expect(V128)?;
                self.pop_expect(V128)?;
                self.push(Some(V128));
            }
            Ternary => {
                for _ in 0..3 {
                    self.pop_expect(V128)?;
                }
                self.push(Some(V128));
            }
            Test => {
                self.pop_expect(V128)?;
                self.push(Some(I32));
            }
            Shift => {
                self.pop_expect(I32)?;
                self.pop_expect(V128)?;
                self.push(Some(V128));
            }
        }
        Ok(())
    }

    /// The 0xFC prefix: saturating truncation, bulk memory and table instructions.
    fn prefixed(&mut self, r: &mut Reader) -> Result<()> {
        let sub = r.u32()?;
        match sub {
            0..=7 => {
                let (input, output) = ops::trunc_sat(sub).unwrap_or((ValType::F32, I32));
                self.pop_expect(input)?;
                self.push(Some(output));
            }
            8 => {
                self.data_index(r)?;
                self.memory_zero(r)?;
                self.pop_n_i32(3)?;
            }
            9 => self.data_index(r)?,
            10 => {
                self.memory_zero(r)?;
                self.memory_zero(r)?;
                self.pop_n_i32(3)?;
            }
            11 => {
                self.memory_zero(r)?;
                self.pop_n_i32(3)?;
            }
            12 => {
                let et = self.elem_type(r)?;
                let t = self.table(r)?;
                if t.elem != et {
                    return Err(self.mismatch("table.init element type differs from the table's"));
                }
                self.pop_n_i32(3)?;
            }
            13 => {
                self.elem_type(r)?;
            }
            14 => {
                let dst = self.table(r)?;
                let src = self.table(r)?;
                if dst.elem != src.elem {
                    return Err(self.mismatch("table.copy between tables of different types"));
                }
                self.pop_n_i32(3)?;
            }
            15 => {
                let t = self.table(r)?;
                self.pop_expect(I32)?;
                self.pop_expect(t.elem)?;
                self.push(Some(I32));
            }
            16 => {
                self.table(r)?;
                self.push(Some(I32));
            }
            17 => {
                let t = self.table(r)?;
                self.pop_expect(I32)?;
                self.pop_expect(t.elem)?;
                self.pop_expect(I32)?;
            }
            _ => return Err(Error::malformed(self.at, format!("illegal opcode 0xfc {sub}"))),
        }
        Ok(())
    }
}
