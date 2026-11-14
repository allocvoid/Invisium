//! Instantiation (spec 4.5.4): import matching, allocation, initialisers, active
//! segments in order, then the start function.

use std::sync::Arc;

use crate::mem::Held;
use crate::module::{ConstExpr, DataMode, ElemItems, ElemMode, Module};
use crate::store::{FuncInst, GlobalInst, Host, Instance, Store};
use crate::types::{ExternType, SizeLimits, TableType};
use crate::value::{Extern, FuncId, GlobalId, InstanceId, InstantiateError, MemoryId, TableId, Trap, TrapKind, Value};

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
        let mark = (self.funcs.len(), self.globals.len(), self.tables.len(), self.memories.len(), self.used);
        let inst = match self.allocate(&module, imports) {
            Ok(inst) => inst,
            Err(e) => {
                // Nothing of a failed instantiation stays before its instance exists.
                self.funcs.truncate(mark.0);
                self.globals.truncate(mark.1);
                self.tables.truncate(mark.2);
                self.memories.truncate(mark.3);
                self.used = mark.4;
                return Err(e);
            }
        };
        let inst_index = self.instances.len() as u32;
        self.instances.push(inst);
        let m: &Module = &module;
        let id = InstanceId(inst_index);
        self.init_segments(inst_index, m).map_err(InstantiateError::Trap)?;
        if let Some(start) = m.start {
            let f = self.instances.get(inst_index as usize).and_then(|i| i.funcs.get(start as usize)).copied();
            let f = f.ok_or_else(|| link("unknown start function"))?;
            self.invoke(f, &[], host).map_err(InstantiateError::Trap)?;
        }
        Ok(id)
    }

    /// Import matching, the code, and every function, global, table, memory and element
    /// segment of a new instance (spec 4.5.3); the caller undoes the pushes on error.
    fn allocate(&mut self, module: &Arc<Module>, imports: &[Extern]) -> R<Instance> {
        let m: &Module = module;
        if imports.len() != m.imports.len() {
            return Err(link(format!("{} imports expected, {} given", m.imports.len(), imports.len())));
        }
        let oom = || InstantiateError::Trap(Trap::new(TrapKind::ResourceLimit, "out of memory"));
        let elem_items: usize = m.elems.iter().map(|e| e.items.len()).sum();
        let book = (m.func_types.len() + m.globals.len() + m.tables.len() + elem_items) as u64 * 8
            + (m.bodies.len() * std::mem::size_of::<FuncInst>()) as u64
            + (m.defined_globals.len() * std::mem::size_of::<GlobalInst>()) as u64
            + (m.datas.len() + std::mem::size_of::<Instance>()) as u64;
        self.charge(book).map_err(InstantiateError::Trap)?;
        let mut funcs: Vec<FuncId> = Vec::new();
        let mut tables: Vec<TableId> = Vec::new();
        let mut memory: Option<MemoryId> = None;
        let mut globals: Vec<GlobalId> = Vec::new();
        funcs.try_reserve_exact(m.func_types.len()).map_err(|_| oom())?;
        tables.try_reserve_exact(m.tables.len()).map_err(|_| oom())?;
        globals.try_reserve_exact(m.globals.len()).map_err(|_| oom())?;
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
        self.instances.try_reserve(1).map_err(|_| oom())?;
        let inst_index = u32::try_from(self.instances.len()).map_err(|_| link("too many instances"))?;
        self.funcs.try_reserve(m.bodies.len()).map_err(|_| oom())?;
        for i in 0..m.bodies.len() {
            let ty = m.func_type(m.imported_funcs + i as u32).cloned().unwrap_or_default();
            funcs.push(FuncId(self.funcs.len() as u32));
            self.funcs.push(FuncInst::Wasm { ty, instance: inst_index, index: i as u32, ready: false });
        }
        self.globals.try_reserve(m.defined_globals.len()).map_err(|_| oom())?;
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
        let mut elems = Vec::new();
        elems.try_reserve_exact(m.elems.len()).map_err(|_| oom())?;
        for seg in &m.elems {
            let mut items: Vec<u64> = Vec::new();
            items.try_reserve_exact(seg.items.len()).map_err(|_| oom())?;
            match &seg.items {
                ElemItems::Funcs(v) => items.extend(v.iter().map(|f| funcs.get(*f as usize).map_or(0, |f| u64::from(f.0) + 1))),
                ElemItems::Exprs(v) => items.extend(v.iter().map(|c| self.eval_const(*c, &globals, &funcs) as u64)),
            }
            elems.push(items);
        }
        // Code is translated and charged per function at its first call; what is made
        // here is the store's record of which functions it has been charged for.
        let mark = self.mark_for(module).map_err(InstantiateError::Trap)?;
        Ok(Instance {
            module: Arc::clone(module),
            mark,
            funcs,
            tables,
            memory,
            globals,
            elems,
            data_dropped: vec![false; m.datas.len()],
        })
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
        let mut held = Held::default();
        let r = self.init_data(inst, m, &mut held);
        self.release(&mut held);
        r
    }

    fn init_data(&mut self, inst: u32, m: &Module, held: &mut Held) -> Result<(), crate::value::Trap> {
        for (i, seg) in m.datas.iter().enumerate() {
            if let DataMode::Active { offset } = seg.mode {
                let off = self.eval_offset(inst, offset);
                self.acquire(held, self.mem_id(inst))?;
                self.memory_init(inst, i as u32, &mut held.bytes, off, 0, seg.bytes.len() as u32)?;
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
    fn eval_const(&self, c: ConstExpr, globals: &[GlobalId], funcs: &[FuncId]) -> u128 {
        match c {
            ConstExpr::I32(x) => u128::from(x as u32),
            ConstExpr::I64(x) => u128::from(x as u64),
            ConstExpr::F32(b) => u128::from(b),
            ConstExpr::F64(b) => u128::from(b),
            ConstExpr::V128(b) => b,
            ConstExpr::RefNull(_) => 0,
            ConstExpr::RefFunc(f) => funcs.get(f as usize).map_or(0, |f| u128::from(f.0) + 1),
            ConstExpr::GlobalGet(g) => globals.get(g as usize).and_then(|g| self.globals.get(g.0 as usize)).map_or(0, |g| g.value),
        }
    }
}

