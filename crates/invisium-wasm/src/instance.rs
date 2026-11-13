//! Instantiation (spec 4.5.4): import matching, allocation, initialisers, active
//! segments in order, then the start function.

use std::sync::Arc;

use crate::code::translate;
use crate::module::{ConstExpr, DataMode, ElemItems, ElemMode, Module};
use crate::store::{FuncInst, GlobalInst, Host, Instance, Store};
use crate::types::{ExternType, SizeLimits, TableType};
use crate::value::{Extern, FuncId, GlobalId, InstanceId, InstantiateError, MemoryId, TableId, Value};

type R<T> = Result<T, InstantiateError>;

fn link(m: impl Into<String>) -> InstantiateError {
    InstantiateError::Link(m.into())
}

/// Import matching of limits (spec 4.5.2): the actual size is at least the import's
/// minimum, and if the import has a maximum the actual one exists and is not above it.
fn limits_match(actual_min: u64, actual_max: Option<u32>, import: SizeLimits) -> bool {
    actual_min >= u64::from(import.min)
        && match import.max {
            None => true,
            Some(m) => actual_max.is_some_and(|a| a <= m),
        }
}

impl Store {
    /// Imports in the order of `module.imports()`. Checks kinds and types, runs
    /// initialisers and active segments, then the start function. After a trap in a
    /// segment or the start function, what earlier segments wrote stays (shared memories
    /// and tables see it) and the error is returned.
    pub fn instantiate(&mut self, module: Arc<Module>, imports: &[Extern], host: &mut dyn Host) -> R<InstanceId> {
        let m: &Module = &module;
        if imports.len() != m.imports.len() {
            return Err(link(format!("{} imports expected, {} given", m.imports.len(), imports.len())));
        }
        let mut funcs: Vec<FuncId> = Vec::with_capacity(m.func_types.len());
        let mut tables: Vec<TableId> = Vec::with_capacity(m.tables.len());
        let mut memory: Option<MemoryId> = None;
        let mut globals: Vec<GlobalId> = Vec::with_capacity(m.globals.len());
        for (i, (imp, ext)) in m.imports.iter().zip(imports).enumerate() {
            let what = || format!("import {i} ({:?}.{:?})", imp.module, imp.name);
            match (&imp.ty, *ext) {
                (ExternType::Func(ft), Extern::Func(f)) => {
                    let actual = self.funcs.get(f.0 as usize).ok_or_else(|| link(format!("{}: unknown function", what())))?;
                    if actual.ty() != ft {
                        return Err(link(format!("{}: function type mismatch", what())));
                    }
                    funcs.push(f);
                }
                (ExternType::Table(tt), Extern::Table(t)) => {
                    let actual = self.tables.get(t.0 as usize).ok_or_else(|| link(format!("{}: unknown table", what())))?;
                    if actual.elem != tt.elem || !limits_match(actual.data.len() as u64, actual.declared_max, tt.limits) {
                        return Err(link(format!("{}: table type mismatch", what())));
                    }
                    tables.push(t);
                }
                (ExternType::Memory(mt), Extern::Memory(id)) => {
                    let actual = self.memories.get(id.0 as usize).ok_or_else(|| link(format!("{}: unknown memory", what())))?;
                    if !limits_match(u64::from(actual.pages()), actual.ty.limits.max, mt.limits) {
                        return Err(link(format!("{}: memory type mismatch", what())));
                    }
                    memory = Some(id);
                }
                (ExternType::Global(gt), Extern::Global(g)) => {
                    let actual = self.globals.get(g.0 as usize).ok_or_else(|| link(format!("{}: unknown global", what())))?;
                    if actual.ty != *gt {
                        return Err(link(format!("{}: global type mismatch", what())));
                    }
                    globals.push(g);
                }
                _ => return Err(link(format!("{}: wrong kind of import", what()))),
            }
        }
        let code = Arc::new(translate(m).map_err(link)?);
        let inst_index = u32::try_from(self.instances.len()).map_err(|_| link("too many instances"))?;
        for i in 0..m.bodies.len() {
            let ty = m.func_type(m.imported_funcs + i as u32).cloned().unwrap_or_default();
            funcs.push(FuncId(self.funcs.len() as u32));
            self.funcs.push(FuncInst::Wasm { ty, instance: inst_index, index: i as u32 });
        }
        for g in &m.defined_globals {
            let value = self.eval_const(g.init, &globals, &funcs);
            globals.push(GlobalId(self.globals.len() as u32));
            self.globals.push(GlobalInst { ty: g.ty, value });
        }
        for t in m.tables.iter().skip(m.imported_tables as usize) {
            let t: TableType = *t;
            tables.push(self.new_table(t, Value::default_for(t.elem)).map_err(InstantiateError::Trap)?);
        }
        if !m.memory_imported {
            if let Some(mt) = m.memory {
                memory = Some(self.new_memory(mt).map_err(InstantiateError::Trap)?);
            }
        }
        let mut elems = Vec::with_capacity(m.elems.len());
        for seg in &m.elems {
            let items: Vec<u64> = match &seg.items {
                ElemItems::Funcs(v) => v.iter().map(|f| funcs.get(*f as usize).map_or(0, |f| u64::from(f.0) + 1)).collect(),
                ElemItems::Exprs(v) => v.iter().map(|c| self.eval_const(*c, &globals, &funcs)).collect(),
            };
            elems.push(items);
        }
        let n_datas = m.datas.len();
        self.instances.push(Instance {
            module: Arc::clone(&module),
            code,
            funcs,
            tables,
            memory,
            globals,
            elems,
            data_dropped: vec![false; n_datas],
        });
        let id = InstanceId(inst_index);
        self.init_segments(inst_index, m).map_err(InstantiateError::Trap)?;
        if let Some(start) = m.start {
            let f = self.instances.get(inst_index as usize).and_then(|i| i.funcs.get(start as usize)).copied();
            let f = f.ok_or_else(|| link("unknown start function"))?;
            self.invoke(f, &[], host).map_err(InstantiateError::Trap)?;
        }
        Ok(id)
    }

    /// Active element segments, then active data segments, each applied and dropped in
    /// order; declarative element segments are dropped.
    fn init_segments(&mut self, inst: u32, m: &Module) -> Result<(), crate::value::Trap> {
        for (i, seg) in m.elems.iter().enumerate() {
            match seg.mode {
                ElemMode::Active { table, offset } => {
                    let off = self.eval_offset(inst, offset);
                    let t = self.instances.get(inst as usize).and_then(|x| x.tables.get(table as usize)).map_or(usize::MAX, |t| t.0 as usize);
                    self.table_init(inst, t, i as u32, off, 0, seg.items.len() as u32)?;
                    self.drop_elem(inst, i);
                }
                ElemMode::Declarative => self.drop_elem(inst, i),
                ElemMode::Passive => {}
            }
        }
        for (i, seg) in m.datas.iter().enumerate() {
            if let DataMode::Active { offset } = seg.mode {
                let off = self.eval_offset(inst, offset);
                let mem = self.instances.get(inst as usize).and_then(|x| x.memory).map_or(usize::MAX, |m| m.0 as usize);
                self.memory_init(inst, mem, i as u32, off, 0, seg.bytes.len() as u32)?;
                if let Some(d) = self.instances.get_mut(inst as usize).and_then(|x| x.data_dropped.get_mut(i)) {
                    *d = true;
                }
            }
        }
        Ok(())
    }

    fn drop_elem(&mut self, inst: u32, i: usize) {
        if let Some(e) = self.instances.get_mut(inst as usize).and_then(|x| x.elems.get_mut(i)) {
            *e = Vec::new();
        }
    }

    /// A segment offset: an i32 constant or an imported global.
    fn eval_offset(&self, inst: u32, c: ConstExpr) -> u32 {
        match self.instances.get(inst as usize) {
            Some(i) => self.eval_const(c, &i.globals, &i.funcs) as u32,
            None => 0,
        }
    }

    /// A validated constant expression, as slot bits.
    fn eval_const(&self, c: ConstExpr, globals: &[GlobalId], funcs: &[FuncId]) -> u64 {
        match c {
            ConstExpr::I32(x) => u64::from(x as u32),
            ConstExpr::I64(x) => x as u64,
            ConstExpr::F32(b) => u64::from(b),
            ConstExpr::F64(b) => b,
            ConstExpr::RefNull(_) => 0,
            ConstExpr::RefFunc(f) => funcs.get(f as usize).map_or(0, |f| u64::from(f.0) + 1),
            ConstExpr::GlobalGet(g) => globals.get(g as usize).and_then(|g| self.globals.get(g.0 as usize)).map_or(0, |g| g.value),
        }
    }
}

