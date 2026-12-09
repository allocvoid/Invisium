//! The store: owns every function, memory, table, global and instance (spec 4.2.3).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use crate::code::CodeError;
use crate::limits::Limits;
use crate::mem::SharedBytes;
use crate::module::Module;
use crate::types::{FuncType, GlobalType, MemoryType, TableType, ValType};
use crate::value::{
    Extern, FuncId, GlobalId, InstanceId, MemoryId, TableId, Trap, TrapKind, Value,
};

pub(crate) const PAGE: usize = 65_536;

fn limit(m: impl Into<String>) -> Trap {
    Trap::new(TrapKind::ResourceLimit, m)
}

/// A zeroed buffer of `n` bytes, or `None` when the allocator refuses. A zeroed
/// allocation (`vec![0; n]`) leaves fresh pages untouched until used; the fallible
/// reservation before it turns a refusal into an error instead of an abort.
pub(crate) fn zeroed(n: usize) -> Option<Vec<u8>> {
    let mut probe: Vec<u8> = Vec::new();
    probe.try_reserve_exact(n).ok()?;
    drop(probe);
    Some(vec![0; n])
}

/// Grows `v` to `new_len` elements of `fill` (`new_len >= v.len()`), reserving amortised
/// capacity (doubling, capped at `cap` elements) so growing one step at a time is not
/// quadratic. `None`, with `v` unchanged, when the allocator refuses.
pub(crate) fn grow_vec<T: Copy>(v: &mut Vec<T>, new_len: usize, cap: usize, fill: T) -> Option<()> {
    let new_len = new_len.max(v.len());
    if new_len > v.capacity() {
        let want = v.capacity().saturating_mul(2).clamp(new_len, cap.max(new_len));
        if v.try_reserve_exact(want - v.len()).is_err() {
            v.try_reserve_exact(new_len - v.len()).ok()?;
        }
    }
    v.resize(new_len, fill);
    Some(())
}

/// What a module calls out to. `id` is the number given to [`Store::host_func`].
///
/// The memory bytes are not borrowed by the interpreter while a host function runs, so it
/// may read and write them ([`Store::with_memory_mut`], or the [`Store::memory_shared`]
/// handle) and grow the memory.
///
/// A host function that panics unwinds through the interpreter: the store's re-entry
/// counter, value stack and frame stack are left as they were at the panic (the counter
/// stays raised, so after enough panics every `invoke` is `StackExhausted`). Memory
/// safety is not affected, but such a store should be dropped, not reused.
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
    /// `ready`: translated and charged to this store (the call path tests only this).
    Wasm { ty: FuncType, instance: u32, index: u32, ready: bool },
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
    /// `pages * PAGE` bytes, except while the interpreter holds them.
    pub data: SharedBytes,
    pub pages: u32,
    /// Raised on every successful grow.
    pub epoch: u64,
    /// The declared type; `ty.limits.min` is the size it was created with.
    pub ty: MemoryType,
    /// Effective maximum in pages: the declared one clamped by `Limits::max_memory_pages`.
    pub max_pages: u32,
}

impl MemInst {
    pub(crate) fn pages(&self) -> u32 {
        self.pages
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
    /// Slot bits; a `v128` uses all 128.
    pub value: u128,
}

pub(crate) struct Instance {
    pub module: Arc<Module>,
    /// Index in `Store::marks` of the module's charged-code bits.
    pub mark: u32,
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
    /// The caller's defined-function index in its module.
    pub func: u32,
}

/// Owns every function, memory, table, global and instance.
///
/// Budget (`set_resource_limits`): memory and table sizes, instance bookkeeping and the
/// translated code of each function this store has called are counted. Growth reserves amortised capacity, so what is
/// actually allocated can be up to twice the counted bytes for memories and tables.
///
/// Memory bytes are shared with the embedder ([`SharedBytes`]). An embedder that holds a
/// borrow of them while calling `invoke` or `instantiate`, or that resized them, gets a
/// `TrapKind::Misuse` trap at that entry; one that leaks a `RefMut` keeps getting it at
/// every later entry that uses the memory.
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
    /// `interrupt.is_some() || fuel.is_some()`: whether `tick` has work.
    pub(crate) ticking: bool,
    pub(crate) max_frames: usize,
    pub(crate) max_stack_slots: usize,
    pub(crate) max_reentry: u32,
    pub(crate) reentry: u32,
    pub(crate) pool: Vec<Vec<Value>>,
    /// Bytes counted against `max_store_bytes`.
    pub(crate) used: u64,
    pub(crate) max_store_bytes: u64,
    pub(crate) max_code_bytes: usize,
    /// Translated code charged to this store (bounded by `max_code_bytes`).
    pub(crate) code_used: usize,
    /// For each module instantiated here: one bit per defined function, set once its
    /// code has been charged to this store; found by the module's address.
    pub(crate) marks: Vec<(Arc<Module>, Vec<u64>)>,
    pub(crate) mark_of: HashMap<usize, u32>,
    empty_type: FuncType,
    /// While the loop calls a host function: the real stack pointer, below the room the
    /// running frames keep; a call back in cuts the stack there first.
    pub(crate) loop_top: Option<usize>,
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
            ticking: false,
            max_frames: 10_000,
            max_stack_slots: (8 << 20) / 8,
            max_reentry: 32,
            reentry: 0,
            pool: Vec::new(),
            used: 0,
            max_store_bytes: 4 << 30,
            max_code_bytes: 1 << 30,
            code_used: 0,
            marks: Vec::new(),
            mark_of: HashMap::new(),
            empty_type: FuncType::default(),
            loop_top: None,
        }
    }

    /// Bounds of a running call: wasm frames (default 10,000), value stack bytes
    /// (default 8 MiB) and nested host re-entry (default 32).
    pub fn set_stack_limits(&mut self, max_frames: usize, max_stack_bytes: usize, max_reentry: u32) {
        self.max_frames = max_frames;
        self.max_stack_slots = max_stack_bytes / 8;
        self.max_reentry = max_reentry;
    }

    /// Store-wide bounds. `max_store_bytes` (default 4 GiB) bounds what the store holds
    /// at once: memory bytes, table slots (8 bytes each) and the bookkeeping of
    /// instantiated functions, globals and segments; nothing in a store is freed before
    /// the store, so this is what a page instantiating in a loop runs into
    /// (`TrapKind::ResourceLimit`, or a refused grow). `max_code_bytes` (default 1 GiB)
    /// bounds the translated code this store has used: a function is translated on its
    /// first call (once per module, shared by every store) and its code is charged to a
    /// store, against both limits, when that store first calls it. A call that would go
    /// over either limit traps with `TrapKind::ResourceLimit` and charges nothing.
    pub fn set_resource_limits(&mut self, max_store_bytes: u64, max_code_bytes: usize) {
        self.max_store_bytes = max_store_bytes;
        self.max_code_bytes = max_code_bytes;
    }

    /// Checked at every loop back-edge and call; when set, the running call ends with
    /// `TrapKind::Interrupted`.
    pub fn set_interrupt(&mut self, flag: Arc<AtomicBool>) {
        self.interrupt = Some(flag);
        self.ticking = true;
    }

    /// Optional budget of executed back-edges + calls; `TrapKind::OutOfFuel` when spent.
    pub fn set_fuel(&mut self, fuel: Option<u64>) {
        self.fuel = fuel;
        self.ticking = self.interrupt.is_some() || self.fuel.is_some();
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
            return Err(limit(format!("memory of {} pages over the limit {cap}", ty.limits.min)));
        }
        let bytes = ty.limits.min as usize * PAGE;
        self.memories.try_reserve(1).map_err(|_| limit("out of memory"))?;
        self.charge(bytes as u64)?;
        let Some(data) = zeroed(bytes) else {
            self.used -= bytes as u64;
            return Err(limit("out of memory"));
        };
        let max_pages = ty.limits.max.unwrap_or(65_536).min(cap);
        let id = MemoryId(self.memories.len() as u32);
        let data = Rc::new(RefCell::new(data));
        self.memories.push(MemInst { data, pages: ty.limits.min, epoch: 0, ty, max_pages });
        Ok(id)
    }

    /// A new table of `ty.limits.min` elements, each `init`.
    pub fn new_table(&mut self, ty: TableType, init: Value) -> Result<TableId, Trap> {
        if init.ty() != ty.elem {
            return Err(Store::trap(TrapKind::Misuse, "table initial value has the wrong type"));
        }
        self.check_ref(init)?;
        let cap = self.limits.max_table_elems;
        if ty.limits.min > cap {
            return Err(limit(format!("table of {} elements over the limit {cap}", ty.limits.min)));
        }
        let n = ty.limits.min as usize;
        self.tables.try_reserve(1).map_err(|_| limit("out of memory"))?;
        self.charge(n as u64 * 8)?;
        let mut data = Vec::new();
        if data.try_reserve_exact(n).is_err() {
            self.used -= n as u64 * 8;
            return Err(limit("out of memory"));
        }
        data.resize(n, init.to_bits());
        let max = ty.limits.max.unwrap_or(u32::MAX).min(cap);
        let id = TableId(self.tables.len() as u32);
        self.tables.push(TableInst { elem: ty.elem, data, declared_max: ty.limits.max, max });
        Ok(id)
    }

    /// Adds `bytes` to the store's total, or refuses over `max_store_bytes`.
    pub(crate) fn charge(&mut self, bytes: u64) -> Result<(), Trap> {
        match self.used.checked_add(bytes) {
            Some(total) if total <= self.max_store_bytes => {
                self.used = total;
                Ok(())
            }
            _ => Err(limit(format!("store budget of {} bytes exhausted", self.max_store_bytes))),
        }
    }

    /// What the store holds, as counted against `max_store_bytes`.
    pub fn store_bytes_used(&self) -> u64 {
        self.used
    }

    /// The index of `module`'s charged-code bits, made (and its bytes charged) the first
    /// time the module is instantiated in this store.
    pub(crate) fn mark_for(&mut self, module: &Arc<Module>) -> Result<u32, Trap> {
        let key = Arc::as_ptr(module) as usize;
        if let Some(&k) = self.mark_of.get(&key) {
            return Ok(k);
        }
        let words = module.bodies.len().div_ceil(64);
        let k = u32::try_from(self.marks.len()).map_err(|_| limit("too many modules"))?;
        let mut bits: Vec<u64> = Vec::new();
        bits.try_reserve_exact(words).map_err(|_| limit("out of memory"))?;
        self.marks.try_reserve(1).map_err(|_| limit("out of memory"))?;
        self.mark_of.try_reserve(1).map_err(|_| limit("out of memory"))?;
        self.charge(words as u64 * 8 + 64)?;
        bits.resize(words, 0);
        self.marks.push((Arc::clone(module), bits));
        self.mark_of.insert(key, k);
        Ok(k)
    }

    /// Makes sure wasm function `fid` is translated (on its first call anywhere) and its
    /// code charged to this store (on its first call here), then marks it ready. Out of
    /// line: the call path only tests the ready flag.
    #[inline(never)]
    pub(crate) fn prepare(&mut self, fid: FuncId) -> Result<(), Trap> {
        let Some(FuncInst::Wasm { instance, index, .. }) = self.funcs.get(fid.0 as usize) else {
            return Ok(());
        };
        let (inst, index) = (*instance, *index);
        let i = self.instances.get(inst as usize).ok_or_else(|| Store::trap(TrapKind::Misuse, "unknown instance"))?;
        let (module, mark) = (Arc::clone(&i.module), i.mark as usize);
        let code = module.code.get(&module, index, self.interrupt.as_deref()).map_err(|e| match e {
            CodeError::OutOfMemory => limit("out of memory translating a function"),
            CodeError::Interrupted => Store::trap(TrapKind::Interrupted, "interrupted"),
            CodeError::Invalid(m) => Store::trap(TrapKind::Unreachable, m),
        })?;
        let size = code.size_bytes();
        let (word, bit) = (index as usize / 64, 1u64 << (index % 64));
        let charged = self.marks.get(mark).and_then(|m| m.1.get(word)).is_some_and(|w| w & bit != 0);
        if !charged {
            let total = self.code_used.saturating_add(size);
            if total > self.max_code_bytes {
                return Err(limit(format!("translated code of {total} bytes is over the limit {}", self.max_code_bytes)));
            }
            self.charge(size as u64)?;
            self.code_used = total;
            if let Some(w) = self.marks.get_mut(mark).and_then(|m| m.1.get_mut(word)) {
                *w |= bit;
            }
        }
        if let Some(FuncInst::Wasm { ready, .. }) = self.funcs.get_mut(fid.0 as usize) {
            *ready = true;
        }
        Ok(())
    }

    pub fn new_global(&mut self, ty: GlobalType, value: Value) -> Result<GlobalId, Trap> {
        if value.ty() != ty.val {
            return Err(Store::trap(TrapKind::Misuse, "global value has the wrong type"));
        }
        self.check_ref(value)?;
        let id = GlobalId(self.globals.len() as u32);
        self.globals.push(GlobalInst { ty, value: value.to_u128() });
        Ok(id)
    }

    /// A function reference handed in by the embedder must name a function of this store.
    pub(crate) fn check_ref(&self, v: Value) -> Result<(), Trap> {
        if let Value::FuncRef(Some(f)) = v {
            if f.0 as usize >= self.funcs.len() {
                return Err(Store::trap(TrapKind::Misuse, "function reference from another store"));
            }
        }
        Ok(())
    }

    pub fn global_get(&self, g: GlobalId) -> Option<Value> {
        let g = self.globals.get(g.0 as usize)?;
        Some(Value::from_u128(g.value, g.ty.val))
    }

    /// Sets a mutable global; an immutable one, a wrong type or an unknown id is an error.
    pub fn global_set(&mut self, g: GlobalId, v: Value) -> Result<(), Trap> {
        self.check_ref(v)?;
        let g = self.globals.get_mut(g.0 as usize).ok_or_else(|| Store::trap(TrapKind::Misuse, "unknown global"))?;
        if !g.ty.mutable {
            return Err(Store::trap(TrapKind::Misuse, "global is immutable"));
        }
        if g.ty.val != v.ty() {
            return Err(Store::trap(TrapKind::Misuse, "global value has the wrong type"));
        }
        g.value = v.to_u128();
        Ok(())
    }

    pub fn global_type(&self, g: GlobalId) -> Option<GlobalType> {
        self.globals.get(g.0 as usize).map(|g| g.ty)
    }
}
