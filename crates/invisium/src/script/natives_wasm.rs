//! `WebAssembly` for pages: the document's store, the ids script sees, value encoding, and
//! the host that lets a module call script. The natives themselves are in
//! `natives_wasm_ops.rs`; the script-facing objects in `js/49_wasm.js`.
//!
//! One store per document, created on first use. Script never sees a store id: functions,
//! memories, tables and globals get small numbers from registries here (so ids from another
//! store cannot be forged). Values cross as: i32/f32/f64 as numbers, i64 as a number when
//! it is exactly representable and as decimal text otherwise, references as a registry
//! number (funcref) or an externref handle of the script side's table, -1 for null.
//!
//! The store is lent out while a call runs (`take_store`); when the module calls script,
//! the host swaps the store's contents back into the slot for the length of that call, so
//! script inside an import can use every `WebAssembly` object again (re-entry is bounded by
//! the store).

use super::natives::Cx;
use invisium_js::{JsError, RootId, Runtime, Thrown, Value};
use invisium_wasm::{FuncId, FuncType, GlobalId, Host, Limits, MemoryId, Module, Store, TableId, Trap, TrapKind, ValType};
use invisium_wasm::Value as W;
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Arc;

/// What a document's store may hold at once (memories, tables, instance bookkeeping).
pub(crate) const STORE_BYTES: u64 = 2 << 30;
/// What the code translated for the document's modules may take (functions are translated on
/// their first call; a call over it traps with `ResourceLimit`, a RangeError for script).
pub(crate) const CODE_BYTES: usize = 512 << 20;
/// The largest module source `validate`, `compile` and `new Module` accept (RangeError beyond).
pub(crate) const MAX_MODULE_INPUT: usize = 256 << 20;
/// Back-edges and calls one outermost call into the store may run (about 20 seconds of a
/// tight loop); nested calls share it.
pub(crate) const FUEL_BUDGET: u64 = 2_000_000_000;

/// How much WebAssembly state one document may build up. Nothing of it is freed before the
/// document (the store has no free operation), so each kind is counted.
#[derive(Clone, Copy)]
pub(crate) struct Caps {
    pub modules: usize,
    /// What compiled modules are charged in all: `max(Module::approx_bytes(), 4096)` each.
    pub module_bytes: usize,
    pub instances: usize,
    /// Memories, tables and globals, each.
    pub objects: usize,
    /// Function numbers (exported, put in tables, or made for script imports).
    pub funcs: usize,
    pub externs: usize,
    pub fuel: u64,
    /// The store's code budget (`CODE_BYTES`; read when the store is made).
    pub code_bytes: usize,
}

impl Default for Caps {
    fn default() -> Self {
        Caps {
            modules: 50_000,
            module_bytes: 1 << 30,
            instances: 10_000,
            objects: 100_000,
            funcs: 1_000_000,
            externs: 1_000_000,
            fuel: FUEL_BUDGET,
            code_bytes: CODE_BYTES,
        }
    }
}

/// Numbers script uses for ids of one kind, both ways.
pub(crate) struct Registry<T: Copy + Eq + Hash> {
    pub list: Vec<T>,
    index: HashMap<T, u32>,
}

impl<T: Copy + Eq + Hash> Default for Registry<T> {
    fn default() -> Self {
        Registry { list: Vec::new(), index: HashMap::new() }
    }
}

impl<T: Copy + Eq + Hash> Registry<T> {
    /// The number of `id`, given one if it has none yet; `None` when `cap` numbers are taken.
    pub fn num(&mut self, id: T, cap: usize) -> Option<u32> {
        if let Some(&n) = self.index.get(&id) {
            return Some(n);
        }
        if self.full(cap) {
            return None;
        }
        let n = self.list.len() as u32;
        self.list.push(id);
        self.index.insert(id, n);
        Some(n)
    }
    pub fn full(&self, cap: usize) -> bool {
        self.list.len() >= cap
    }
    /// True if `ids` (repeats allowed) can all have numbers without going over `cap`.
    pub fn room_for(&self, ids: impl Iterator<Item = T>, cap: usize) -> bool {
        let new: std::collections::HashSet<T> = ids.filter(|id| !self.index.contains_key(id)).collect();
        self.list.len().saturating_add(new.len()) <= cap
    }
    pub fn get(&self, n: f64) -> Option<T> {
        if n >= 0.0 && n.fract() == 0.0 && n < self.list.len() as f64 {
            Some(self.list[n as usize])
        } else {
            None
        }
    }
}

/// Script functions the natives call, set once by the bootstrap (`wasmHooks`).
#[derive(Clone, Copy)]
pub(crate) struct Hooks {
    /// Returns (and forgets) the exception an import threw.
    pub take_pending: Value,
    pub fail: Value,
    pub compile_error: Value,
    pub link_error: Value,
    pub runtime_error: Value,
}

/// What a call of a host function (a script import) needs, by host id.
pub(crate) struct HostSig {
    /// A v128 in the signature: the caller throws the TypeError without being given any
    /// argument.
    pub v128: bool,
    pub results: Arc<[ValType]>,
    /// The binding's function for this import (rooted for the document's life): takes the
    /// encoded arguments, returns the encoded result(s) or `Hooks::fail`.
    pub caller: Value,
}

/// An `ArrayBuffer` script holds over a memory, made at `epoch`.
pub(crate) struct Buffer {
    pub mem: MemoryId,
    pub epoch: u64,
    pub value: Value,
    pub root: RootId,
}

#[derive(Default)]
pub(crate) struct WasmState {
    store: Option<Box<Store>>,
    created: bool,
    spare: Vec<Box<Store>>,
    pub limits: Limits,
    pub modules: Vec<Arc<Module>>,
    pub module_bytes: usize,
    /// (instance, its module's number)
    pub instances: Vec<(invisium_wasm::InstanceId, usize)>,
    /// Instantiations that got past linking (a trap in a segment or the start function
    /// still leaves its instance in the store): what the instance cap counts.
    pub instances_made: usize,
    /// The host functions made for script imports, by host id.
    pub host_types: Vec<HostSig>,
    pub funcs: Registry<FuncId>,
    pub mems: Registry<MemoryId>,
    pub tables: Registry<TableId>,
    pub globals: Registry<GlobalId>,
    pub hooks: Option<Hooks>,
    pub buffers: Vec<Buffer>,
    pub caps: Caps,
    /// A script abort the store cannot carry ended a call into it: WebAssembly ran out of
    /// fuel (`StepBudget`) or the script heap filled inside an import (`OutOfMemory`). The
    /// runtime was interrupted to end the script uncatchably, and the engine reports it as
    /// that abort, not as a stop (`ScriptEngine::take_abort`).
    pub abort: Option<invisium_js::ErrorKind>,
    /// The fuel the current host entry has left (`None`: all of it, `caps.fuel`). The
    /// engine resets it wherever the script engine resets its step count (`new_entry`), so
    /// a loop of wasm calls in one entry shares one budget.
    pub fuel_left: Option<u64>,
}

impl WasmState {
    /// The store, made on first use; `None` while a call has it (cannot happen from script).
    pub fn store(&mut self, cx_flag: impl FnOnce() -> std::sync::Arc<std::sync::atomic::AtomicBool>) -> Option<&mut Store> {
        if !self.created {
            self.created = true;
            let mut s = Store::new(self.limits.clone());
            s.set_resource_limits(STORE_BYTES, self.caps.code_bytes);
            s.set_interrupt(cx_flag());
            self.store = Some(Box::new(s));
        }
        self.store.as_deref_mut()
    }

    /// Room for one more module (checked before decoding).
    pub fn module_room(&self) -> bool {
        self.modules.len() < self.caps.modules
    }

    /// Accounts for a compiled module (what it holds in memory, at least 4 KiB); false when
    /// over a cap.
    pub fn charge_module(&mut self, m: &Module) -> bool {
        if !self.module_room() {
            return false;
        }
        let cost = m.approx_bytes().max(4096);
        match self.module_bytes.checked_add(cost) {
            Some(t) if t <= self.caps.module_bytes => {
                self.module_bytes = t;
                true
            }
            _ => false,
        }
    }
}

fn stop_flag(cx: &Cx) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
    cx.st.borrow().wasm_stop.clone()
}

/// An error to throw once every borrow is given back: 'T' TypeError, 'G' RangeError,
/// 'C' CompileError, 'L' LinkError, 'R' RuntimeError, 'M' a store misuse (a binding bug:
/// logged, then a TypeError).
pub(crate) struct Fail(pub char, pub String);

pub(crate) fn fail<T>(which: char, msg: impl Into<String>) -> Result<T, Fail> {
    Err(Fail(which, msg.into()))
}

pub(crate) fn throw(rt: &mut Runtime, cx: &Cx, f: Fail) -> Thrown {
    match f.0 {
        'T' => rt.throw_error("TypeError", &f.1),
        'M' => {
            misuse(cx, &f.1);
            rt.throw_error("TypeError", &f.1)
        }
        'G' => rt.throw_error("RangeError", &f.1),
        c => js_error(rt, cx, c, &f.1),
    }
}

/// `TrapKind::Misuse` from the store is a bug of this binding by definition: say so on the
/// console as well as throwing.
pub(crate) fn misuse(cx: &Cx, msg: &str) {
    cx.st.borrow_mut().log(super::ConsoleLevel::Error, format!("internal WebAssembly error: {msg}"));
}

/// Runs `f` on the store; `f` must not call script.
pub(crate) fn with_store<R>(
    rt: &mut Runtime,
    cx: &Cx,
    f: impl FnOnce(&mut WasmState, &mut Store, &mut Runtime) -> Result<R, Fail>,
) -> Result<R, Thrown> {
    let mut store = take_store(rt, cx)?;
    let r = {
        let mut ws = cx.wasm.borrow_mut();
        f(&mut ws, &mut store, rt)
    };
    put_store(cx, store);
    r.map_err(|e| throw(rt, cx, e))
}

/// Takes the store out for a call that may run script (see the module comment).
pub(crate) fn take_store(rt: &mut Runtime, cx: &Cx) -> Result<Box<Store>, Thrown> {
    let mut ws = cx.wasm.borrow_mut();
    // the stop flag is fetched only when the store is made
    ws.store(|| stop_flag(cx));
    match ws.store.take() {
        Some(s) => Ok(s),
        None => {
            drop(ws);
            Err(rt.throw_error("TypeError", "WebAssembly is busy"))
        }
    }
}

pub(crate) fn put_store(cx: &Cx, s: Box<Store>) {
    cx.wasm.borrow_mut().store = Some(s);
}

/// Gives an outermost call into the store (an exported function, an instantiation) what the
/// current host entry has left of its fuel; a nested call (from inside an import) finds the
/// fuel set and shares it. True if this call set it: it must then call `fuel_end`.
pub(crate) fn fuel_start(cx: &Cx, store: &mut Store) -> bool {
    if store.fuel().is_some() {
        return false;
    }
    let fuel = {
        let ws = cx.wasm.borrow();
        ws.fuel_left.unwrap_or(ws.caps.fuel)
    };
    store.set_fuel(Some(fuel));
    true
}

/// Ends an outermost call: what it did not burn stays for the rest of the host entry.
pub(crate) fn fuel_end(cx: &Cx, store: &mut Store, outer: bool) {
    if outer {
        let left = store.fuel().unwrap_or(0);
        store.set_fuel(None);
        cx.wasm.borrow_mut().fuel_left = Some(left);
    }
}

/// Detaches every `ArrayBuffer` over a memory that grew since it was made, and forgets one
/// script detached itself (the next `buffer` read makes a new one).
pub(crate) fn refresh_buffers(rt: &mut Runtime, ws: &mut WasmState, store: &Store) {
    let mut i = 0;
    while i < ws.buffers.len() {
        let b = &ws.buffers[i];
        if store.memory_epoch(b.mem) != b.epoch || rt.is_detached(b.value) {
            let b = ws.buffers.swap_remove(i);
            rt.detach_array_buffer(b.value);
            rt.unroot(b.root);
        } else {
            i += 1;
        }
    }
}

pub(crate) fn type_char(t: ValType) -> char {
    match t {
        ValType::I32 => 'i',
        ValType::I64 => 'j',
        ValType::F32 => 'f',
        ValType::F64 => 'd',
        ValType::FuncRef => 'r',
        ValType::ExternRef => 'x',
        ValType::V128 => 'v',
    }
}

/// A v128 never crosses to script (the JavaScript API makes it a TypeError).
pub(crate) const V128_JS: &str = "type incompatibility when transforming from/to JS";

/// True if a signature has a v128 parameter or result: script can neither call it nor be
/// called through it.
pub(crate) fn has_v128(t: &FuncType) -> bool {
    t.params.iter().chain(t.results.iter()).any(|&v| v == ValType::V128)
}

pub(crate) fn type_from(s: &str) -> Option<ValType> {
    Some(match s {
        "i32" | "i" => ValType::I32,
        "i64" | "j" => ValType::I64,
        "f32" | "f" => ValType::F32,
        "f64" | "d" => ValType::F64,
        "anyfunc" | "funcref" | "r" => ValType::FuncRef,
        "externref" | "x" => ValType::ExternRef,
        "v128" | "v" => ValType::V128,
        _ => return None,
    })
}

pub(crate) fn types_text(ts: &[ValType]) -> String {
    ts.iter().map(|&t| type_char(t)).collect()
}

/// ToInt32 of a number.
pub(crate) fn to_int32(n: f64) -> i32 {
    if !n.is_finite() {
        return 0;
    }
    n.trunc().rem_euclid(4_294_967_296.0) as u32 as i32
}

pub(crate) const TOO_MANY: &str = "too many WebAssembly objects for one document";

/// Why a wasm value could not be given to script.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum EncodeErr {
    /// A function needs a new number and the document has used them all.
    TooMany,
    /// A v128 (callers check signatures and global types first; this is the backstop).
    V128,
}

/// A wasm value as script sees it in transit (see the module comment).
pub(crate) fn encode(rt: &mut Runtime, ws: &mut WasmState, v: W) -> Result<Value, EncodeErr> {
    Ok(match v {
        W::I32(x) => Value::Number(x as f64),
        W::I64(x) if x.unsigned_abs() <= 1 << 53 => Value::Number(x as f64),
        W::I64(x) => rt.string(&x.to_string()),
        W::F32(x) => Value::Number(x as f64),
        W::F64(x) => Value::Number(x),
        W::FuncRef(Some(f)) => Value::Number(ws.funcs.num(f, ws.caps.funcs).ok_or(EncodeErr::TooMany)? as f64),
        W::ExternRef(Some(h)) => Value::Number(h as f64),
        W::FuncRef(None) | W::ExternRef(None) => Value::Number(-1.0),
        W::V128(_) => return Err(EncodeErr::V128),
    })
}

/// `encode` for natives: a RangeError when the document is out of function numbers, a
/// TypeError for a v128.
pub(crate) fn encode_or_fail(rt: &mut Runtime, ws: &mut WasmState, v: W) -> Result<Value, Fail> {
    encode(rt, ws, v).or_else(|e| match e {
        EncodeErr::TooMany => fail('G', TOO_MANY),
        EncodeErr::V128 => fail('T', V128_JS),
    })
}

/// The value of type `t` an encoded script value stands for (`None`: not a valid encoding;
/// always for a v128, which has no script encoding).
pub(crate) fn decode(rt: &mut Runtime, ws: &WasmState, v: Value, t: ValType) -> Option<W> {
    let num = match v {
        Value::Number(n) => Some(n),
        _ => None,
    };
    Some(match t {
        ValType::I32 => W::I32(to_int32(num?)),
        ValType::I64 => match v {
            Value::Number(n) if n.fract() == 0.0 && n.abs() <= 9.007_199_254_740_992e15 => W::I64(n as i64),
            Value::String(_) => W::I64(rt.to_string_lossy(v).parse().ok()?),
            _ => return None,
        },
        ValType::F32 => W::F32(num? as f32),
        ValType::F64 => W::F64(num?),
        ValType::FuncRef => {
            let n = num?;
            W::FuncRef(if n < 0.0 { None } else { Some(ws.funcs.get(n)?) })
        }
        ValType::ExternRef => {
            let n = num?;
            W::ExternRef(if n < 0.0 { None } else if n.fract() == 0.0 && n <= u32::MAX as f64 { Some(n as u32) } else { return None })
        }
        ValType::V128 => return None,
    })
}

/// A new instance of one of the script-defined error classes (or a plain Error).
pub(crate) fn js_error(rt: &mut Runtime, cx: &Cx, which: char, msg: &str) -> Thrown {
    let hooks = cx.wasm.borrow().hooks;
    let ctor = hooks.map(|h| match which {
        'C' => h.compile_error,
        'L' => h.link_error,
        _ => h.runtime_error,
    });
    let m = rt.string(msg);
    match ctor.map(|c| rt.construct(c, &[m])) {
        Some(Ok(e)) => Thrown(e),
        _ => rt.throw_error("Error", msg),
    }
}

/// What script sees when a call into wasm ends with `t`.
pub(crate) fn trap_error(rt: &mut Runtime, cx: &Cx, t: &Trap) -> Thrown {
    let text = match t.kind {
        TrapKind::Unreachable => "unreachable",
        TrapKind::MemoryOutOfBounds => "memory access out of bounds",
        TrapKind::TableOutOfBounds => "table index is out of bounds",
        TrapKind::IndirectCallNull => "indirect call to null",
        TrapKind::IndirectCallType => "indirect call signature mismatch",
        TrapKind::DivideByZero => "integer divide by zero",
        TrapKind::IntegerOverflow => "integer overflow",
        TrapKind::InvalidConversion => "invalid conversion to integer",
        TrapKind::StackExhausted => return rt.throw_error("RangeError", "Maximum call stack size exceeded"),
        TrapKind::ResourceLimit => return rt.throw_error("RangeError", &t.message),
        TrapKind::Misuse => {
            misuse(cx, &t.message);
            return rt.throw_error("TypeError", &t.message);
        }
        TrapKind::Host => {
            let hooks = cx.wasm.borrow().hooks;
            if let Some(h) = hooks {
                if let Ok(e) = rt.call(h.take_pending, Value::Undefined, &[]) {
                    return Thrown(e);
                }
            }
            "a host function failed"
        }
        TrapKind::Interrupted | TrapKind::OutOfFuel => {
            // the page is being stopped, the call ran too long, or an import aborted (heap
            // full): make it an error script cannot catch. The engine tells a stop from the
            // others by `abort` (see `ScriptEngine::take_abort`) and reports running out of
            // fuel like the script step budget.
            let stopping = stop_flag(cx).load(std::sync::atomic::Ordering::SeqCst);
            if stopping || t.kind == TrapKind::OutOfFuel {
                if !stopping {
                    let mut ws = cx.wasm.borrow_mut();
                    ws.abort.get_or_insert(invisium_js::ErrorKind::StepBudget);
                }
                rt.interrupt_handle().interrupt();
            }
            "interrupted"
        }
    };
    js_error(rt, cx, 'R', text)
}

/// A script call that ended without a value or exception (it was aborted) as a trap.
/// Running out of script heap cannot cross the store as a trap script could catch: it is
/// armed as the document's abort and the runtime interrupted (as for running out of fuel).
fn abort_trap(rt: &mut Runtime, cx: &Cx, e: &JsError) -> Trap {
    use invisium_js::ErrorKind as K;
    match e.kind {
        K::StackOverflow => Trap::new(TrapKind::StackExhausted, "Maximum call stack size exceeded"),
        K::OutOfMemory => {
            cx.wasm.borrow_mut().abort.get_or_insert(K::OutOfMemory);
            rt.interrupt_handle().interrupt();
            Trap::new(TrapKind::Interrupted, "out of memory")
        }
        K::Interrupted | K::StepBudget => Trap::new(TrapKind::Interrupted, "interrupted"),
        _ => Trap::new(TrapKind::Misuse, format!("{}: {}", e.name, e.message)),
    }
}

/// The host of a document's store: imports are script functions.
pub(crate) struct JsHost<'a> {
    pub rt: &'a mut Runtime,
    pub cx: &'a Cx,
}

impl Host for JsHost<'_> {
    fn call(&mut self, store: &mut Store, id: u32, args: &[W], results: &mut Vec<W>) -> Result<(), Trap> {
        // the encoded arguments: on the stack for the usual few, in a Vec beyond
        let mut small = [Value::Undefined; 8];
        let mut big = Vec::new();
        let (hooks, caller, v128) = {
            let mut ws = self.cx.wasm.borrow_mut();
            refresh_buffers(self.rt, &mut ws, store);
            let hooks = ws.hooks.ok_or_else(|| Trap::new(TrapKind::Misuse, "no script host"))?;
            let (caller, v128) = match ws.host_types.get(id as usize) {
                Some(h) => (h.caller, h.v128),
                None => return Err(Trap::new(TrapKind::Misuse, "unknown import")),
            };
            // with a v128 in the signature the script side throws the TypeError before it
            // looks at any argument: none is encoded
            if !v128 {
                for (i, &a) in args.iter().enumerate() {
                    let v = encode(self.rt, &mut ws, a).map_err(|e| match e {
                        EncodeErr::TooMany => Trap::new(TrapKind::ResourceLimit, TOO_MANY),
                        EncodeErr::V128 => Trap::new(TrapKind::Misuse, V128_JS),
                    })?;
                    match small.get_mut(i) {
                        Some(s) if args.len() <= 8 => *s = v,
                        _ => big.push(v),
                    }
                }
            }
            (hooks, caller, v128)
        };
        let argv: &[Value] = if v128 {
            &[]
        } else if args.len() <= 8 {
            &small[..args.len()]
        } else {
            &big
        };
        // lend the store back to script for the length of the call
        let mut lent = self.cx.wasm.borrow_mut().spare.pop().unwrap_or_else(|| Box::new(Store::new(Limits::default())));
        std::mem::swap(store, &mut lent);
        put_store(self.cx, lent);
        let in_import = self.cx.activity.as_ref().map(|a| a.import_enter());
        let r = self.rt.call(caller, Value::Undefined, argv);
        drop(in_import);
        let back = self.cx.wasm.borrow_mut().store.take();
        match back {
            Some(mut b) => {
                std::mem::swap(store, &mut b);
                self.cx.wasm.borrow_mut().spare.push(b);
            }
            None => return Err(Trap::new(TrapKind::Misuse, "store lost")),
        }
        let v = r.map_err(|e| abort_trap(self.rt, self.cx, &e))?;
        if v == hooks.fail {
            return Err(Trap::new(TrapKind::Host, "exception"));
        }
        if v128 {
            // the script side always fails such a call; anything else is a binding bug
            return Err(Trap::new(TrapKind::Misuse, V128_JS));
        }
        let wrong = || Trap::new(TrapKind::Misuse, "an import returned a value of the wrong type");
        let one = {
            let ws = self.cx.wasm.borrow();
            let types = ws.host_types.get(id as usize).map_or(&[][..], |h| &h.results[..]);
            match types {
                [] => return Ok(()),
                [t] => Some(decode(self.rt, &ws, v, *t).ok_or_else(wrong)?),
                _ => None,
            }
        };
        if let Some(w) = one {
            results.push(w);
            return Ok(());
        }
        // several results: an array the caller made
        let types = match self.cx.wasm.borrow().host_types.get(id as usize) {
            Some(h) => h.results.clone(),
            None => return Err(wrong()),
        };
        let mut vals = Vec::with_capacity(types.len());
        for i in 0..types.len() {
            let x = self.rt.get_index(v, i as u32);
            vals.push(x.map_err(|e| abort_trap(self.rt, self.cx, &e))?);
        }
        let ws = self.cx.wasm.borrow();
        for (x, &t) in vals.into_iter().zip(types.iter()) {
            let w = decode(self.rt, &ws, x, t).ok_or_else(wrong)?;
            results.push(w);
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "tests_wasm_bench.rs"]
mod bench;
#[cfg(test)]
#[path = "tests_wasm9.rs"]
mod tests_w6;
#[cfg(test)]
#[path = "tests_wasm10.rs"]
mod tests_w6b;
