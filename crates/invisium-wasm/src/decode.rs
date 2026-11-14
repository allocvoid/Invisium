//! The module decoder: header, section order, and every section (binary format 5.5).

use crate::error::{Error, Result};
use crate::limits::Limits;
use crate::module::{Import, Module};
use crate::reader::Reader;
use crate::types::{
    self, read_global_type, read_memory_type, read_table_type, read_valtype, ExternKind,
    ExternType, FuncType, MemoryType, TableType, ValType,
};

/// Parses and validates a module.
pub fn decode(bytes: &[u8], limits: &Limits) -> std::result::Result<Module, Error> {
    if bytes.len() > limits.max_module_bytes {
        return Err(Error::limit(
            0,
            format!("module is {} bytes (limit {})", bytes.len(), limits.max_module_bytes),
        ));
    }
    let mut r = Reader::new(bytes, 0);
    if r.bytes(4).ok() != Some(b"\0asm".as_slice()) {
        return Err(Error::malformed(0, "magic header not detected"));
    }
    if r.bytes(4).ok() != Some([1u8, 0, 0, 0].as_slice()) {
        return Err(Error::malformed(4, "unknown binary version"));
    }
    let mut d = Decoder { m: Module::default(), limits, refs: Vec::new(), defined_funcs: None };
    let mut last_order = 0u8;
    while !r.is_empty() {
        let id_at = r.offset();
        let id = r.u8()?;
        let size = r.u32()? as usize;
        let mut s = r.sub(size)?;
        if id == 0 {
            // A custom section: its name must be well formed; the rest is skipped whole.
            s.name()?;
            continue;
        }
        let order = match id {
            1..=5 => id,
            6 => 7,
            7 => 8,
            8 => 9,
            9 => 10,
            12 => 11,
            10 => 12,
            11 => 13,
            13 => return Err(Error::unsupported(id_at, types::EH)),
            _ => return Err(Error::malformed(id_at, format!("malformed section id {id}"))),
        };
        if order <= last_order {
            return Err(Error::malformed(id_at, format!("unexpected section {id} (duplicate or out of order)")));
        }
        last_order = order;
        match id {
            1 => d.type_section(&mut s)?,
            2 => d.import_section(&mut s)?,
            3 => d.function_section(&mut s)?,
            4 => d.table_section(&mut s)?,
            5 => d.memory_section(&mut s)?,
            6 => d.global_section(&mut s)?,
            7 => d.export_section(&mut s)?,
            8 => d.start_section(&mut s)?,
            9 => d.element_section(&mut s)?,
            12 => d.data_count_section(&mut s)?,
            10 => d.code_section(&mut s)?,
            _ => d.data_section(&mut s)?,
        }
        if !s.is_empty() {
            return Err(Error::malformed(s.offset(), format!("section {id} size mismatch")));
        }
    }
    let end = bytes.len();
    if d.defined_funcs.unwrap_or(0) as usize != d.m.bodies.len() {
        return Err(Error::malformed(end, "function and code section have inconsistent lengths"));
    }
    if let Some(n) = d.m.data_count {
        if n as usize != d.m.datas.len() {
            return Err(Error::malformed(end, "data count and data section have inconsistent lengths"));
        }
    }
    d.m.code = crate::code::CodeCache::new(d.m.bodies.len()).ok_or_else(|| Error::limit(end, "out of memory"))?;
    Ok(d.m)
}

pub(crate) struct Decoder<'l> {
    pub(crate) m: Module,
    pub(crate) limits: &'l Limits,
    /// Functions that may be named by `ref.func` in code (spec 3.4.10, C.refs).
    pub(crate) refs: Vec<bool>,
    /// The function section's count, once seen.
    pub(crate) defined_funcs: Option<u32>,
}

impl Decoder<'_> {
    pub(crate) fn func_count(&self) -> usize {
        self.m.func_types.len()
    }

    fn type_section(&mut self, s: &mut Reader) -> Result<()> {
        let n = s.count(3, self.limits.max_types, "types")?;
        let mut types = Vec::with_capacity(n as usize);
        for _ in 0..n {
            let at = s.offset();
            match s.u8()? {
                0x60 => {}
                0x5E | 0x5F | 0x4E | 0x4F | 0x50 => return Err(Error::unsupported(at, types::GC)),
                b => return Err(Error::malformed(at, format!("malformed type form 0x{b:02x}"))),
            }
            let params = self.valtypes(s, self.limits.max_params, "parameters")?;
            let results = self.valtypes(s, self.limits.max_results, "results")?;
            types.push(FuncType { params: params.into(), results: results.into() });
        }
        self.m.types = types;
        Ok(())
    }

    fn valtypes(&self, s: &mut Reader, limit: u32, what: &str) -> Result<Vec<ValType>> {
        let n = s.count(1, limit, what)?;
        let mut v = Vec::with_capacity(n as usize);
        for _ in 0..n {
            v.push(read_valtype(s)?);
        }
        Ok(v)
    }

    pub(crate) fn type_index(&self, s: &mut Reader) -> Result<u32> {
        let at = s.offset();
        let t = s.u32()?;
        if (t as usize) < self.m.types.len() {
            Ok(t)
        } else {
            Err(Error::invalid(at, format!("unknown type {t}")))
        }
    }

    fn check_table(&self, at: usize, t: &TableType) -> Result<()> {
        if self.m.tables.len() >= self.limits.max_tables as usize {
            return Err(Error::limit(at, format!("too many tables (limit {})", self.limits.max_tables)));
        }
        if t.limits.min > self.limits.max_table_elems {
            return Err(Error::limit(at, format!("table of {} elements (limit {})", t.limits.min, self.limits.max_table_elems)));
        }
        Ok(())
    }

    fn check_memory(&self, at: usize, t: &MemoryType) -> Result<()> {
        if self.m.memory.is_some() {
            return Err(Error::unsupported(at, types::MULTI_MEMORY));
        }
        if t.limits.min > self.limits.max_memory_pages {
            return Err(Error::limit(at, format!("memory of {} pages (limit {})", t.limits.min, self.limits.max_memory_pages)));
        }
        Ok(())
    }

    fn import_section(&mut self, s: &mut Reader) -> Result<()> {
        let n = s.count(4, self.limits.max_imports, "imports")?;
        let mut imports = Vec::with_capacity(n as usize);
        for _ in 0..n {
            let module = s.name()?;
            let name = s.name()?;
            let at = s.offset();
            let (kind, ty, type_index) = match s.u8()? {
                0x00 => {
                    let t = self.type_index(s)?;
                    if self.func_count() >= self.limits.max_functions as usize {
                        return Err(Error::limit(at, "too many functions"));
                    }
                    self.m.func_types.push(t);
                    self.m.imported_funcs += 1;
                    let ft = self.m.types.get(t as usize).cloned().unwrap_or_default();
                    (ExternKind::Func, ExternType::Func(ft), Some(t))
                }
                0x01 => {
                    let t = read_table_type(s)?;
                    self.check_table(at, &t)?;
                    self.m.tables.push(t);
                    self.m.imported_tables += 1;
                    (ExternKind::Table, ExternType::Table(t), None)
                }
                0x02 => {
                    let t = read_memory_type(s)?;
                    self.check_memory(at, &t)?;
                    self.m.memory = Some(t);
                    self.m.memory_imported = true;
                    (ExternKind::Memory, ExternType::Memory(t), None)
                }
                0x03 => {
                    let t = read_global_type(s)?;
                    if self.m.globals.len() >= self.limits.max_globals as usize {
                        return Err(Error::limit(at, "too many globals"));
                    }
                    self.m.globals.push(t);
                    self.m.imported_globals += 1;
                    (ExternKind::Global, ExternType::Global(t), None)
                }
                0x04 => return Err(Error::unsupported(at, types::EH)),
                b => return Err(Error::malformed(at, format!("malformed import kind 0x{b:02x}"))),
            };
            imports.push(Import { module, name, kind, ty, type_index });
        }
        self.m.imports = imports;
        Ok(())
    }

    fn function_section(&mut self, s: &mut Reader) -> Result<()> {
        let room = (self.limits.max_functions as usize).saturating_sub(self.func_count());
        let n = s.count(1, u32::try_from(room).unwrap_or(u32::MAX), "functions")?;
        self.m.func_types.reserve(n as usize);
        for _ in 0..n {
            let t = self.type_index(s)?;
            self.m.func_types.push(t);
        }
        self.defined_funcs = Some(n);
        Ok(())
    }

    fn table_section(&mut self, s: &mut Reader) -> Result<()> {
        let n = s.count(3, self.limits.max_tables, "tables")?;
        for _ in 0..n {
            let at = s.offset();
            if s.peek() == Some(0x40) {
                // A table with an initialiser expression.
                return Err(Error::unsupported(at, types::TYPED_REFS));
            }
            let t = read_table_type(s)?;
            self.check_table(at, &t)?;
            self.m.tables.push(t);
        }
        Ok(())
    }

    fn memory_section(&mut self, s: &mut Reader) -> Result<()> {
        let n = s.count(2, u32::MAX, "memories")?;
        for _ in 0..n {
            let at = s.offset();
            let t = read_memory_type(s)?;
            self.check_memory(at, &t)?;
            self.m.memory = Some(t);
        }
        Ok(())
    }
}
