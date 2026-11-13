//! The store: owns every function, memory, table, global and instance (spec 4.2.3).

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use crate::code::Code;
use crate::limits::Limits;
use crate::module::Module;
use crate::types::{FuncType, GlobalType, MemoryType, TableType, ValType};
use crate::value::{
    Extern, FuncId, GlobalId, InstanceId, MemoryId, TableId, Trap, TrapKind, Value,
};

pub(crate) const PAGE: usize = 65_536;

/// What a module calls out to. `id` is the number given to [`Store::host_func`].
pub trait Host {
    fn call(&mut self, store: &mut Store, id: u32, args: &[Value], results: &mut Vec<Value>)
        -> Result<(), Trap>;
}

/// A host with no functions: every call is a `Host` trap.
pub struct NoHost;

impl Host for NoHost {
    fn call(&mut self, _: &mut Store, id: u32, _: &[Value], _: &mut Vec<Value>) -> Result<(), Trap> {
        Err(Trap::new(TrapKind::Host, format!("no host function {id}")))
    }
}

pub(crate) enum FuncInst {
    Wasm { ty: FuncType, instance: u32, index: u32 },
    Host { ty: FuncType, id: u32 },
}

impl FuncInst {
    pub(crate) fn ty(&self) -> &FuncType {
        match self {
            FuncInst::Wasm { ty, .. } | FuncInst::Host { ty, .. } => ty,
        }
    }
}

pub(crate) struct MemInst {
    pub data: Vec<u8>,
    /// The declared type; `ty.limits.min` is the size it was created with.
    pub ty: MemoryType,
    /// Effective maximum in pages: the declared one clamped by `Limits::max_memory_pages`.
    pub max_pages: u32,
}

impl MemInst {
    pub(crate) fn pages(&self) -> u32 {
        (self.data.len() / PAGE) as u32
    }
}

pub(crate) struct TableInst {
    pub elem: ValType,
    pub data: Vec<u64>,
    pub declared_max: Option<u32>,
    /// Effective maximum: the declared one clamped by `Limits::max_table_elems`.
    pub max: u32,
}

pub(crate) struct GlobalInst {
    pub ty: GlobalType,
    pub value: u64,
}

pub(crate) struct Instance {
    pub module: Arc<Module>,
    pub code: Arc<Code>,
    pub funcs: Vec<FuncId>,
    pub tables: Vec<TableId>,
    pub memory: Option<MemoryId>,
    pub globals: Vec<GlobalId>,
    /// Element segments as resolved references; a dropped one is empty.
    pub elems: Vec<Vec<u64>>,
    pub data_dropped: Vec<bool>,
}

/// A suspended wasm caller.
#[derive(Clone, Copy)]
pub(crate) struct Frame {
    pub pc: u32,
    pub base: u32,
    pub inst: u32,
}

pub struct Store {
    pub(crate) limits: Limits,
    pub(crate) funcs: Vec<FuncInst>,
    pub(crate) memories: Vec<MemInst>,
    pub(crate) tables: Vec<TableInst>,
    pub(crate) globals: Vec<GlobalInst>,
    pub(crate) instances: Vec<Instance>,
    /// Value stack (slots) and frame stack, reused by every call.
    pub(crate) stack: Vec<u64>,
    pub(crate) frames: Vec<Frame>,
    pub(crate) interrupt: Option<Arc<AtomicBool>>,
    pub(crate) fuel: Option<u64>,
    pub(crate) max_frames: usize,
    pub(crate) max_stack_slots: usize,
    pub(crate) max_reentry: u32,
    pub(crate) reentry: u32,
    pub(crate) pool: Vec<Vec<Value>>,
    empty_type: FuncType,
}

impl Store {
    pub fn new(limits: Limits) -> Store {
        Store {
            limits,
            funcs: Vec::new(),
            memories: Vec::new(),
            tables: Vec::new(),
            globals: Vec::new(),
            instances: Vec::new(),
            stack: Vec::new(),
            frames: Vec::new(),
            interrupt: None,
            fuel: None,
            max_frames: 10_000,
            max_stack_slots: (8 << 20) / 8,
            max_reentry: 32,
            reentry: 0,
            pool: Vec::new(),
            empty_type: FuncType::default(),
        }
    }

    /// Bounds of a running call: wasm frames (default 10,000), value stack bytes
    /// (default 8 MiB) and nested host re-entry (default 32).
    pub fn set_stack_limits(&mut self, max_frames: usize, max_stack_bytes: usize, max_reentry: u32) {
        self.max_frames = max_frames;
        self.max_stack_slots = max_stack_bytes / 8;
        self.max_reentry = max_reentry;
    }

    /// Checked at every loop back-edge and call; when set, the running call ends with
    /// `TrapKind::Interrupted`.
    pub fn set_interrupt(&mut self, flag: Arc<AtomicBool>) {
        self.interrupt = Some(flag);
    }

    /// Optional budget of executed back-edges + calls; `TrapKind::OutOfFuel` when spent.
    pub fn set_fuel(&mut self, fuel: Option<u64>) {
        self.fuel = fuel;
    }

    pub fn fuel(&self) -> Option<u64> {
        self.fuel
    }

    pub fn host_func(&mut self, ty: FuncType, id: u32) -> FuncId {
        let f = FuncId(self.funcs.len() as u32);
        self.funcs.push(FuncInst::Host { ty, id });
        f
    }

    pub fn func_type(&self, f: FuncId) -> &FuncType {
        self.funcs.get(f.0 as usize).map_or(&self.empty_type, FuncInst::ty)
    }

    pub fn export(&self, instance: InstanceId, name: &str) -> Option<Extern> {
        let inst = self.instances.get(instance.0 as usize)?;
        let e = inst.module.exports.iter().find(|e| e.name == name)?;
        let i = e.index as usize;
        Some(match e.kind {
            crate::types::ExternKind::Func => Extern::Func(*inst.funcs.get(i)?),
            crate::types::ExternKind::Table => Extern::Table(*inst.tables.get(i)?),
            crate::types::ExternKind::Memory => Extern::Memory(inst.memory?),
            crate::types::ExternKind::Global => Extern::Global(*inst.globals.get(i)?),
        })
    }

    pub(crate) fn trap(kind: TrapKind, m: impl Into<String>) -> Trap {
        Trap::new(kind, m)
    }

    /// A new memory of `ty.limits.min` pages; the maximum is clamped by the limits.
    pub fn new_memory(&mut self, ty: MemoryType) -> Result<MemoryId, Trap> {
        let cap = self.limits.max_memory_pages.min(65_536);
        if ty.limits.min > cap {
            return Err(Store::trap(TrapKind::MemoryOutOfBounds, format!("memory of {} pages over the limit {cap}", ty.limits.min)));
        }
        let bytes = ty.limits.min as usize * PAGE;
        let mut data = Vec::new();
        data.try_reserve_exact(bytes).map_err(|_| Store::trap(TrapKind::MemoryOutOfBounds, "out of memory"))?;
        data.resize(bytes, 0);
        let max_pages = ty.limits.max.unwrap_or(65_536).min(cap);
        let id = MemoryId(self.memories.len() as u32);
        self.memories.push(MemInst { data, ty, max_pages });
        Ok(id)
    }

    /// A new table of `ty.limits.min` elements, each `init`.
    pub fn new_table(&mut self, ty: TableType, init: Value) -> Result<TableId, Trap> {
        if init.ty() != ty.elem {
            return Err(Store::trap(TrapKind::Host, "table initial value has the wrong type"));
        }
        let cap = self.limits.max_table_elems;
        if ty.limits.min > cap {
            return Err(Store::trap(TrapKind::TableOutOfBounds, format!("table of {} elements over the limit {cap}", ty.limits.min)));
        }
        let n = ty.limits.min as usize;
        let mut data = Vec::new();
        data.try_reserve_exact(n).map_err(|_| Store::trap(TrapKind::TableOutOfBounds, "out of memory"))?;
        data.resize(n, init.to_bits());
        let max = ty.limits.max.unwrap_or(u32::MAX).min(cap);
        let id = TableId(self.tables.len() as u32);
        self.tables.push(TableInst { elem: ty.elem, data, declared_max: ty.limits.max, max });
        Ok(id)
    }

    pub fn new_global(&mut self, ty: GlobalType, value: Value) -> Result<GlobalId, Trap> {
        if value.ty() != ty.val {
            return Err(Store::trap(TrapKind::Host, "global value has the wrong type"));
        }
        self.check_ref(value)?;
        let id = GlobalId(self.globals.len() as u32);
        self.globals.push(GlobalInst { ty, value: value.to_bits() });
        Ok(id)
    }

    /// A function reference handed in by the embedder must name a function of this store.
    pub(crate) fn check_ref(&self, v: Value) -> Result<(), Trap> {
        if let Value::FuncRef(Some(f)) = v {
            if f.0 as usize >= self.funcs.len() {
                return Err(Store::trap(TrapKind::Host, "function reference from another store"));
            }
        }
        Ok(())
    }

    pub fn global_get(&self, g: GlobalId) -> Option<Value> {
        let g = self.globals.get(g.0 as usize)?;
        Some(Value::from_bits(g.value, g.ty.val))
    }

    /// Sets a mutable global; an immutable one, a wrong type or an unknown id is an error.
    pub fn global_set(&mut self, g: GlobalId, v: Value) -> Result<(), Trap> {
        self.check_ref(v)?;
        let g = self.globals.get_mut(g.0 as usize).ok_or_else(|| Store::trap(TrapKind::Host, "unknown global"))?;
        if !g.ty.mutable {
            return Err(Store::trap(TrapKind::Host, "global is immutable"));
        }
        if g.ty.val != v.ty() {
            return Err(Store::trap(TrapKind::Host, "global value has the wrong type"));
        }
        g.value = v.to_bits();
        Ok(())
    }

    pub fn global_type(&self, g: GlobalId) -> Option<GlobalType> {
        self.globals.get(g.0 as usize).map(|g| g.ty)
    }
}
