//! The later sections: globals, exports, start, elements, data count, code and data.

use std::collections::HashSet;

use crate::decode::Decoder;
use crate::error::{Error, Result};
use crate::module::{
    ConstExpr, DataMode, DataSegment, ElemItems, ElemMode, ElemSegment, Export, FuncBody, Global,
};
use crate::reader::Reader;
use crate::types::{self, read_global_type, read_reftype, read_valtype, ExternKind, ExternType, ValType};
use crate::validate::Validator;

impl Decoder<'_> {
    pub(crate) fn mark_ref(&mut self, func: u32) {
        let n = self.func_count();
        if self.refs.len() < n {
            self.refs.resize(n, false);
        }
        if let Some(slot) = self.refs.get_mut(func as usize) {
            *slot = true;
        }
    }

    fn func_index(&self, s: &mut Reader) -> Result<u32> {
        let at = s.offset();
        let f = s.u32()?;
        if (f as usize) < self.func_count() {
            Ok(f)
        } else {
            Err(Error::invalid(at, format!("unknown function {f}")))
        }
    }

    /// A constant expression of type `expected` (spec 3.3.10, 1.0 + reference types rules).
    pub(crate) fn const_expr(&mut self, s: &mut Reader, expected: ValType) -> Result<ConstExpr> {
        let at = s.offset();
        let (e, t) = match s.u8()? {
            0x41 => (ConstExpr::I32(s.s32()?), ValType::I32),
            0x42 => (ConstExpr::I64(s.s64()?), ValType::I64),
            0x43 => (ConstExpr::F32(s.f32_bits()?), ValType::F32),
            0x44 => (ConstExpr::F64(s.f64_bits()?), ValType::F64),
            0xD0 => {
                let t = read_reftype(s)?;
                (ConstExpr::RefNull(t), t)
            }
            0xD2 => {
                let f = self.func_index(s)?;
                self.mark_ref(f);
                (ConstExpr::RefFunc(f), ValType::FuncRef)
            }
            0x23 => {
                let g_at = s.offset();
                let g = s.u32()?;
                if g >= self.m.imported_globals {
                    return Err(Error::invalid(g_at, format!("unknown global {g} (constant expressions may only read imported globals)")));
                }
                let gt = self.m.globals.get(g as usize).copied().ok_or_else(|| Error::invalid(g_at, "unknown global"))?;
                if gt.mutable {
                    return Err(Error::invalid(g_at, "constant expression required (global is mutable)"));
                }
                (ConstExpr::GlobalGet(g), gt.val)
            }
            0xFD => {
                let sub_at = s.offset();
                if s.u32()? != 0x0C {
                    return Err(Error::invalid(sub_at, "constant expression required"));
                }
                let b = s.bytes(16)?;
                let mut a = [0u8; 16];
                a.copy_from_slice(b);
                (ConstExpr::V128(u128::from_le_bytes(a)), ValType::V128)
            }
            0x0B => return Err(Error::invalid(at, "type mismatch: empty constant expression")),
            _ => return Err(Error::invalid(at, "constant expression required")),
        };
        let end_at = s.offset();
        if s.u8()? != 0x0B {
            return Err(Error::invalid(end_at, "constant expression required"));
        }
        if t != expected {
            return Err(Error::invalid(at, format!("type mismatch in constant expression: expected {expected:?}, found {t:?}")));
        }
        Ok(e)
    }

    pub(crate) fn global_section(&mut self, s: &mut Reader) -> Result<()> {
        let room = (self.limits.max_globals as usize).saturating_sub(self.m.globals.len());
        let n = s.count(4, u32::try_from(room).unwrap_or(u32::MAX), "globals")?;
        self.m.defined_globals.reserve(n as usize);
        for _ in 0..n {
            let ty = read_global_type(s)?;
            let init = self.const_expr(s, ty.val)?;
            self.m.globals.push(ty);
            self.m.defined_globals.push(Global { ty, init });
        }
        Ok(())
    }

    pub(crate) fn export_section(&mut self, s: &mut Reader) -> Result<()> {
        let n = s.count(3, self.limits.max_exports, "exports")?;
        let mut names: HashSet<String> = HashSet::with_capacity(n as usize);
        let mut exports = Vec::with_capacity(n as usize);
        for _ in 0..n {
            let name_at = s.offset();
            let name = s.name()?;
            let at = s.offset();
            let kind_byte = s.u8()?;
            let idx_at = s.offset();
            let index = s.u32()?;
            let i = index as usize;
            let unknown = |what: &str| Error::invalid(idx_at, format!("unknown {what} {index}"));
            let (kind, ty) = match kind_byte {
                0x00 => {
                    let ft = self.m.func_types.get(i).and_then(|t| self.m.types.get(*t as usize));
                    let ft = ft.cloned().ok_or_else(|| unknown("function"))?;
                    self.mark_ref(index);
                    (ExternKind::Func, ExternType::Func(ft))
                }
                0x01 => {
                    let t = self.m.tables.get(i).copied().ok_or_else(|| unknown("table"))?;
                    (ExternKind::Table, ExternType::Table(t))
                }
                0x02 => {
                    let t = self.m.memory.filter(|_| index == 0).ok_or_else(|| unknown("memory"))?;
                    (ExternKind::Memory, ExternType::Memory(t))
                }
                0x03 => {
                    let t = self.m.globals.get(i).copied().ok_or_else(|| unknown("global"))?;
                    (ExternKind::Global, ExternType::Global(t))
                }
                0x04 => return Err(Error::unsupported(at, types::EH)),
                b => return Err(Error::malformed(at, format!("malformed export kind 0x{b:02x}"))),
            };
            if !names.insert(name.clone()) {
                return Err(Error::invalid(name_at, format!("duplicate export name {name:?}")));
            }
            exports.push(Export { name, kind, index, ty });
        }
        self.m.exports = exports;
        Ok(())
    }

    pub(crate) fn start_section(&mut self, s: &mut Reader) -> Result<()> {
        let at = s.offset();
        let f = self.func_index(s)?;
        let ok = self.m.func_type(f).is_some_and(|t| t.params.is_empty() && t.results.is_empty());
        if !ok {
            return Err(Error::invalid(at, "start function must have type [] -> []"));
        }
        self.m.start = Some(f);
        Ok(())
    }

    /// Element segments, all eight encodings (binary format 5.5.12).
    pub(crate) fn element_section(&mut self, s: &mut Reader) -> Result<()> {
        let n = s.count(2, self.limits.max_elem_segments, "element segments")?;
        let mut elems = Vec::with_capacity(n as usize);
        for _ in 0..n {
            let at = s.offset();
            let flags = s.u32()?;
            if flags > 7 {
                return Err(Error::malformed(at, format!("malformed element segment flags {flags}")));
            }
            let passive_or_declarative = flags & 1 != 0;
            let explicit_table = flags & 2 != 0;
            let uses_exprs = flags & 4 != 0;
            let mut table = 0u32;
            let mut offset = None;
            if !passive_or_declarative {
                if explicit_table {
                    table = s.u32()?;
                }
                offset = Some(self.const_expr(s, ValType::I32)?);
            }
            let elem_type = if flags & 3 == 0 {
                ValType::FuncRef
            } else if uses_exprs {
                read_reftype(s)?
            } else {
                let k_at = s.offset();
                if s.u8()? != 0x00 {
                    return Err(Error::malformed(k_at, "malformed element kind"));
                }
                ValType::FuncRef
            };
            let count = s.count(1, self.limits.max_table_elems, "segment elements")?;
            let items = if uses_exprs {
                let mut items = Vec::with_capacity(count as usize);
                for _ in 0..count {
                    items.push(self.const_expr(s, elem_type)?);
                }
                ElemItems::Exprs(items)
            } else {
                let mut items = Vec::with_capacity(count as usize);
                for _ in 0..count {
                    let f = self.func_index(s)?;
                    self.mark_ref(f);
                    items.push(f);
                }
                ElemItems::Funcs(items)
            };
            let mode = match offset {
                Some(offset) => {
                    let t = self.m.tables.get(table as usize).ok_or_else(|| Error::invalid(at, format!("unknown table {table}")))?;
                    if t.elem != elem_type {
                        return Err(Error::invalid(at, "type mismatch between element segment and table"));
                    }
                    ElemMode::Active { table, offset }
                }
                None if flags & 2 != 0 => ElemMode::Declarative,
                None => ElemMode::Passive,
            };
            elems.push(ElemSegment { mode, elem_type, items });
        }
        self.m.elems = elems;
        Ok(())
    }

    pub(crate) fn data_count_section(&mut self, s: &mut Reader) -> Result<()> {
        let at = s.offset();
        let n = s.u32()?;
        if n > self.limits.max_data_segments {
            return Err(Error::limit(at, format!("too many data segments: {n}")));
        }
        self.m.data_count = Some(n);
        Ok(())
    }

    pub(crate) fn code_section(&mut self, s: &mut Reader) -> Result<()> {
        let at = s.offset();
        let n = s.u32()?;
        if Some(n) != self.defined_funcs.or(Some(0)) {
            return Err(Error::malformed(at, "function and code section have inconsistent lengths"));
        }
        if (n as usize).saturating_mul(2) > s.remaining() {
            return Err(Error::malformed(at, "code count exceeds the bytes left"));
        }
        let n_funcs = self.func_count();
        if self.refs.len() < n_funcs {
            self.refs.resize(n_funcs, false);
        }
        let mut bodies = Vec::with_capacity(n as usize);
        let mut v = Validator::new(&self.m, &self.refs);
        for i in 0..n {
            let size_at = s.offset();
            let size = s.u32()? as usize;
            if size > self.limits.max_function_body_bytes {
                return Err(Error::limit(size_at, format!("function body of {size} bytes (limit {})", self.limits.max_function_body_bytes)));
            }
            let mut b = s.sub(size)?;
            let (locals, local_count) = read_locals(&mut b, self.limits.max_locals)?;
            let func = self.m.imported_funcs.saturating_add(i);
            let code_offset = b.offset();
            let start = b.pos();
            let (max_operand_depth, max_control_depth) = v.validate(func, &locals, &mut b)?;
            if !b.is_empty() {
                return Err(Error::malformed(b.offset(), "section size mismatch: bytes after the function's end"));
            }
            let code = b.slice_from(start).to_vec();
            let wide = std::mem::take(&mut v.wide);
            bodies.push(FuncBody {
                wide,
                locals,
                local_count,
                code,
                code_offset,
                max_operand_depth,
                max_control_depth,
            });
        }
        self.m.bodies = bodies;
        Ok(())
    }

    pub(crate) fn data_section(&mut self, s: &mut Reader) -> Result<()> {
        let n = s.count(2, self.limits.max_data_segments, "data segments")?;
        let mut datas = Vec::with_capacity(n as usize);
        for _ in 0..n {
            let at = s.offset();
            let flags = s.u32()?;
            let mode = match flags {
                0 | 2 => {
                    if flags == 2 {
                        let m_at = s.offset();
                        if s.u32()? != 0 {
                            return Err(Error::unsupported(m_at, types::MULTI_MEMORY));
                        }
                    }
                    if self.m.memory.is_none() {
                        return Err(Error::invalid(at, "unknown memory 0"));
                    }
                    DataMode::Active { offset: self.const_expr(s, ValType::I32)? }
                }
                1 => DataMode::Passive,
                _ => return Err(Error::malformed(at, format!("malformed data segment flags {flags}"))),
            };
            let len = s.u32()? as usize;
            let bytes = s.bytes(len)?.to_vec();
            datas.push(DataSegment { mode, bytes });
        }
        self.m.datas = datas;
        Ok(())
    }
}

/// Local declarations as `(count, type)` groups; the total is checked against the limit.
fn read_locals(b: &mut Reader, max_locals: u32) -> Result<(Vec<(u32, ValType)>, u32)> {
    let groups = b.count(2, u32::MAX, "local declarations")?;
    let mut locals = Vec::with_capacity(groups as usize);
    let mut total: u32 = 0;
    for _ in 0..groups {
        let at = b.offset();
        let k = b.u32()?;
        total = match total.checked_add(k) {
            Some(t) if t <= max_locals => t,
            _ => return Err(Error::limit(at, format!("too many locals (limit {max_locals})"))),
        };
        locals.push((k, read_valtype(b)?));
    }
    Ok((locals, total))
}
