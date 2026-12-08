//! The internal code: each validated body is translated into a flat list of `Op`s with
//! every branch resolved to a target position and the stack adjustment it needs, so
//! running never scans for `end` or `else`. A function is translated on its first call,
//! once per `Module`, and shared by every store and thread using the module. Translation
//! trusts validation (W1) and never panics: on bytes it does not expect it returns an
//! error, in dead code it emits ops that are never reached.

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::module::Module;
use crate::reader::Reader;
use crate::types::{slots, ValType};

/// Why a function could not be translated.
#[derive(Debug)]
pub(crate) enum CodeError {
    /// The allocator refused.
    OutOfMemory,
    /// The store's interrupt flag was raised during the translation.
    Interrupted,
    /// Bytes validation should have rejected.
    Invalid(String),
}

/// Translations of different functions run in parallel; two threads asking for the same
/// cold function meet on one of these locks, and the second finds the first's result.
const STRIPES: usize = 16;

/// The translated code of a module's functions, each made on its first use. A filled
/// slot is read without a lock; `OnceLock` keeps `Module` `Send + Sync`.
#[derive(Default)]
pub(crate) struct CodeCache {
    slots: Box<[OnceLock<Box<FuncCode>>]>,
    locks: [Mutex<()>; STRIPES],
    /// Bytes of the code translated so far.
    bytes: AtomicUsize,
    /// Translations made (each slot is filled by exactly one).
    #[cfg(test)]
    pub(crate) translations: AtomicUsize,
}

impl CodeCache {
    /// Empty slots for `n` functions, or `None` when the allocator refuses.
    pub(crate) fn new(n: usize) -> Option<CodeCache> {
        let mut slots = Vec::new();
        slots.try_reserve_exact(n).ok()?;
        slots.resize_with(n, OnceLock::new);
        Some(CodeCache { slots: slots.into_boxed_slice(), ..CodeCache::default() })
    }

    /// The code of defined function `i` if it has been translated.
    #[inline(always)]
    pub(crate) fn ready(&self, i: u32) -> Option<&FuncCode> {
        self.slots.get(i as usize)?.get().map(|c| &**c)
    }

    /// The code of defined function `i` of `m` (whose cache this is), translated now if
    /// no one has done it yet. A failure is not kept: the next call tries again.
    pub(crate) fn get(&self, m: &Module, i: u32, interrupt: Option<&AtomicBool>) -> Result<&FuncCode, CodeError> {
        let slot = self.slots.get(i as usize).ok_or_else(|| CodeError::Invalid("unknown function".into()))?;
        if let Some(c) = slot.get() {
            return Ok(c);
        }
        let lock = self.locks.get(i as usize % STRIPES).ok_or(CodeError::OutOfMemory)?;
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = slot.get() {
            return Ok(c);
        }
        #[cfg(test)]
        self.translations.fetch_add(1, Ordering::Relaxed);
        let code = Box::new(translate(m, i, interrupt)?);
        let size = code.size_bytes();
        if slot.set(code).is_ok() {
            self.bytes.fetch_add(size, Ordering::Relaxed);
        }
        slot.get().map(|c| &**c).ok_or(CodeError::OutOfMemory)
    }

    /// How many functions have been translated.
    #[cfg(test)]
    pub(crate) fn translated(&self) -> usize {
        self.slots.iter().filter(|s| s.get().is_some()).count()
    }

    /// What the slots and the code translated so far occupy.
    pub(crate) fn size_bytes(&self) -> usize {
        self.slots.len() * std::mem::size_of::<OnceLock<Box<FuncCode>>>() + self.bytes.load(Ordering::Relaxed)
    }
}

impl Clone for CodeCache {
    /// A copy of a module translates again (its code is not shared with the original).
    fn clone(&self) -> CodeCache {
        CodeCache::new(self.slots.len()).unwrap_or_default()
    }
}

impl PartialEq for CodeCache {
    /// A cache does not make two modules different.
    fn eq(&self, _: &CodeCache) -> bool {
        true
    }
}

impl Eq for CodeCache {}

impl fmt::Debug for CodeCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CodeCache({} slots)", self.slots.len())
    }
}

/// Where a branch goes: drop `drop` values below the top `keep` ones, then jump to `pc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Target {
    pub pc: u32,
    pub drop: u32,
    pub keep: u32,
}

/// One instruction of the internal code: 8 bytes. Wide or rare operands live out of line
/// in `FuncCode::targets` and `FuncCode::consts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    Unreachable,
    /// A branch that leaves the stack as it is (the common case), to a position.
    Br(u32),
    BrIf(u32),
    /// A branch with a stack adjustment, by index into `targets`.
    BrX(u32),
    BrIfX(u32),
    /// Pops an i32; jumps when it is zero (the `if` of an if/else).
    BrUnless(u32),
    Jump(u32),
    /// `targets[start]` holds the count `n` in its `pc`; the `n` targets follow it, the
    /// last one the default.
    BrTable(u32),
    /// Keep the top `n` values at the frame base and return to the caller.
    Return(u32),
    Call(u32),
    /// `call_indirect` through table 0, by type index.
    CallIndirect(u32),
    /// `call_indirect` through another table: (type, table) in `consts`.
    CallIndirectX(u32),
    Drop,
    Select,
    LocalGet(u32),
    LocalSet(u32),
    LocalTee(u32),
    GlobalGet(u32),
    GlobalSet(u32),
    TableGet(u32),
    TableSet(u32),
    /// A load or store by its opcode, with the static offset.
    Load { op: u8, offset: u32 },
    /// `local.get local` then a load (the address in a local).
    LoadL { op: u8, local: u16, offset: u32 },
    Store { op: u8, offset: u32 },
    MemorySize,
    MemoryGrow,
    /// A constant slot value that fits in 32 bits (zero-extended).
    Const(u32),
    /// An i64 constant that fits in an i32 (sign-extended).
    ConstS(i32),
    /// Any other 64-bit constant, by index into `consts`.
    ConstX(u32),
    Num(u8),
    /// A constant `k` then the integer operator `op` (see `fused::bin` and `fused::kval`).
    NumK { op: u8, k: u32 },
    TruncSat(u8),
    MemoryInit(u32),
    DataDrop(u32),
    MemoryCopy,
    MemoryFill,
    /// (element segment, table) in `consts`.
    TableInit(u32),
    ElemDrop(u32),
    /// (destination, source) tables in `consts`.
    TableCopy(u32),
    TableGrow(u32),
    TableSize(u32),
    TableFill(u32),
    RefIsNull,
    RefFunc(u32),
    /// Drop or select of a `v128` (two slots).
    DropV,
    SelectV,
    /// Locals and globals of type `v128`; the local index is its first slot.
    LocalGetV(u32),
    LocalSetV(u32),
    LocalTeeV(u32),
    GlobalGetV(u32),
    GlobalSetV(u32),
    /// `v128.const`, its value in `consts[i]` (low half) and `consts[i + 1]`.
    V128Const(u32),
    /// `i8x16.shuffle`, its 16 lane indices stored like a `v128.const`.
    Shuffle(u32),
    /// A SIMD instruction without immediates, by its 0xFD sub-opcode.
    Simd(u8),
    /// Lane extract or replace.
    SimdLane { op: u8, lane: u8 },
    /// A SIMD load or store, with the static offset.
    SimdMem { op: u8, offset: u32 },
    /// A SIMD lane load or store.
    SimdMemLane { op: u8, lane: u8, offset: u32 },
    // Fused ops (fused.rs): `op` is an integer operator `fused::bin` computes; locals are
    // slot indices; a destination `d` with `fused::TEE` set also pushes the value.
    /// The operator on the two values on top.
    Bin(u8),
    /// `local.get a; local.get b; op`.
    BinLL { op: u8, a: u16, b: u16 },
    /// `local.get a; local.get b; op; local.set d`.
    BinLLS { op: u8, a: u16, b: u16, d: u16 },
    /// `local.get a; const k; op` (`k` sign-extended, see `fused::kval`).
    BinLK { op: u8, a: u16, k: u32 },
    /// `local.get a; const k; op; local.set d`.
    BinLKS { op: u8, a: u16, d: u16, k: i16 },
    /// `local.get b; op`: the value on top with local `b`.
    BinSL { op: u8, b: u32 },
    /// `local.get b; op; local.set d`.
    BinSLS { op: u8, b: u16, d: u16 },
    /// `const k; op; local.set d`.
    NumKS { op: u8, d: u16, k: u32 },
    /// `op; local.set d`.
    BinS { op: u8, d: u16 },
    /// `local.get a; local.set d`.
    Copy { a: u16, d: u16 },
    /// `i32.const k; local.set d` (zero-extended like `Const`).
    SetK { d: u16, k: u32 },
    /// A comparison `op` then `br_if` to `to` (the branch leaves the stack as it is).
    BrIfCmp { op: u8, to: u32 },
}

// The interpreter's dispatch reads one `Op` per instruction: keep it one word.
const _: () = assert!(std::mem::size_of::<Op>() == 8);
/// A translated function. Branch targets are positions in its own `ops`.
#[derive(Debug)]
pub(crate) struct FuncCode {
    pub ops: Box<[Op]>,
    pub targets: Box<[Target]>,
    /// 64-bit constants, `v128` values (two entries, low half first) and operand pairs.
    pub consts: Box<[u64]>,
    pub params: u32,
    /// Declared locals (beyond the parameters), zero at entry.
    pub locals: u32,
    /// Highest operand stack height (from validation).
    pub max_height: u32,
}

impl FuncCode {
    /// What the code occupies, as charged to each store that uses it.
    pub(crate) fn size_bytes(&self) -> usize {
        std::mem::size_of::<FuncCode>()
            + self.ops.len() * std::mem::size_of::<Op>()
            + self.targets.len() * std::mem::size_of::<Target>()
            + self.consts.len() * 8
    }

    #[inline(always)]
    pub(crate) fn konst(&self, i: u32) -> u64 {
        self.consts.get(i as usize).copied().unwrap_or(0)
    }

    /// A pair of 32-bit operands stored as one constant.
    pub(crate) fn pair(&self, i: u32) -> (u32, u32) {
        let x = self.konst(i);
        (x as u32, (x >> 32) as u32)
    }

    pub(crate) fn v128(&self, i: u32) -> u128 {
        u128::from(self.konst(i)) | (u128::from(self.konst(i.saturating_add(1))) << 64)
    }
}

/// The translator's growing output for one function.
#[derive(Debug, Default)]
pub(crate) struct Code {
    pub ops: Vec<Op>,
    pub targets: Vec<Target>,
    pub consts: Vec<u64>,
}

/// An exact-size copy, fallibly allocated.
fn boxed<T: Copy>(v: &[T]) -> Result<Box<[T]>, CodeError> {
    let mut b = Vec::new();
    b.try_reserve_exact(v.len()).map_err(|_| CodeError::OutOfMemory)?;
    b.extend_from_slice(v);
    Ok(b.into_boxed_slice())
}

#[derive(Clone, Copy)]
pub(crate) enum Fix {
    Op(u32),
    Table(u32),
}

#[derive(Clone, Copy)]
pub(crate) struct Ctl {
    pub is_loop: bool,
    pub height: u32,
    pub params: u32,
    pub results: u32,
    pub start: u32,
    pub else_fix: Option<u32>,
}

/// Translates defined function `i`. The interrupt flag is looked at every 65,536
/// instructions, so a long translation can be stopped like a long run.
pub(crate) fn translate(m: &Module, i: u32, interrupt: Option<&AtomicBool>) -> Result<FuncCode, CodeError> {
    let invalid = |e: String| CodeError::Invalid(e);
    let body = m.bodies.get(i as usize).ok_or_else(|| invalid("unknown function".into()))?;
    let ty = m.imported_funcs.checked_add(i).and_then(|f| m.func_type(f));
    let ty = ty.ok_or_else(|| invalid("function without a type".into()))?;
    let mut t = Translator {
        m,
        code: Code::default(),
        ctls: Vec::new(),
        fixups: Vec::new(),
        height: 0,
        max_height: 0,
        oom: false,
        wide: &body.wide,
        code_start: body.code_offset,
        at: 0,
        runs: Vec::new(),
        interrupt,
        interrupted: false,
        label: 0,
    };
    let (params, locals) = t.layout(&ty.params, &body.locals);
    let mut r = Reader::new(&body.code, body.code_offset);
    let done = t.function(slots(&ty.results), &mut r);
    if t.interrupted {
        return Err(CodeError::Interrupted);
    }
    if t.oom {
        return Err(CodeError::OutOfMemory);
    }
    done.map_err(|e| invalid(format!("translation failed at byte {}: {e}", r.offset())))?;
    Ok(FuncCode {
        ops: boxed(&t.code.ops)?,
        targets: boxed(&t.code.targets)?,
        consts: boxed(&t.code.consts)?,
        params,
        locals,
        max_height: t.max_height.max(body.max_operand_depth),
    })
}


/// A run of locals of one width: indices `first..end`, the first at slot `slot`.
#[derive(Clone, Copy)]
pub(crate) struct Run {
    pub first: u64,
    pub end: u64,
    pub slot: u64,
    pub width: u32,
}

pub(crate) struct Translator<'m> {
    pub m: &'m Module,
    /// The current body's `FuncBody::wide` and the offset its code starts at.
    pub wide: &'m [u32],
    pub code_start: usize,
    /// Offset of the instruction being translated.
    pub at: usize,
    /// Local layout of the current function (empty when every local is one slot).
    pub runs: Vec<Run>,
    /// Highest static height in the current function (slots).
    pub max_height: u32,
    pub code: Code,
    pub ctls: Vec<Ctl>,
    /// Pending forward branches of each open block, by depth.
    pub fixups: Vec<Vec<Fix>>,
    /// Static operand stack height (exact in reachable code).
    pub height: u32,
    /// Set when an op could not be stored (the allocator refused).
    pub oom: bool,
    /// The calling store's interrupt flag, and whether it stopped the translation.
    pub interrupt: Option<&'m AtomicBool>,
    pub interrupted: bool,
    /// The last position a branch may target: an op emitted there must not be fused
    /// with the one before it.
    pub label: u32,
}

pub(crate) type R<T> = Result<T, String>;

fn e<T>(r: crate::error::Result<T>) -> R<T> {
    r.map_err(|e| e.message)
}

impl Translator<'_> {
    pub(crate) fn pc(&self) -> u32 {
        self.code.ops.len() as u32
    }

    /// Growing the op list stays fallible (amortised, so not one reservation per op).
    pub(crate) fn emit(&mut self, op: Op) {
        if self.code.ops.len() == self.code.ops.capacity() && self.code.ops.try_reserve(1).is_err() {
            self.oom = true;
            return;
        }
        self.code.ops.push(op);
    }

    pub(crate) fn push(&mut self, n: u32) {
        self.height = self.height.saturating_add(n);
        self.max_height = self.max_height.max(self.height);
    }

    /// Lays out the locals in slots; returns (parameter slots, declared local slots).
    fn layout(&mut self, params: &[ValType], declared: &[(u32, ValType)]) -> (u32, u32) {
        let mut runs = std::mem::take(&mut self.runs);
        runs.clear();
        let (mut index, mut slot, mut any_wide) = (0u64, 0u64, false);
        let mut param_slots = 0;
        let all = params.iter().map(|t| (1u32, *t)).chain(declared.iter().copied());
        for (i, (n, t)) in all.enumerate() {
            if i == params.len() {
                param_slots = slot;
            }
            let n = u64::from(n);
            let width = t.slots();
            any_wide |= width != 1;
            match runs.last_mut() {
                Some(r) if r.width == width => r.end += n,
                _ => runs.push(Run { first: index, end: index + n, slot, width }),
            }
            index += n;
            slot += n * u64::from(width);
        }
        if declared.is_empty() {
            param_slots = slot;
        }
        if !any_wide {
            runs.clear();
        }
        self.runs = runs;
        let p = u32::try_from(param_slots).unwrap_or(u32::MAX);
        let l = u32::try_from(slot - param_slots).unwrap_or(u32::MAX);
        (p, l)
    }

    /// The first slot of local `x` and whether it is a `v128`.
    pub(crate) fn local(&self, x: u32) -> (u32, bool) {
        if self.runs.is_empty() {
            return (x, false);
        }
        let i = self.runs.partition_point(|r| r.end <= u64::from(x));
        match self.runs.get(i) {
            Some(r) => {
                let s = r.slot + (u64::from(x) - r.first) * u64::from(r.width);
                (u32::try_from(s).unwrap_or(u32::MAX), r.width == 2)
            }
            None => (x, false),
        }
    }

    /// Whether the `drop` or `select` being translated is on a `v128` (from validation).
    pub(crate) fn is_wide(&self) -> bool {
        let rel = self.at.saturating_sub(self.code_start);
        u32::try_from(rel).is_ok_and(|rel| self.wide.binary_search(&rel).is_ok())
    }

    pub(crate) fn pop(&mut self, n: u32) {
        self.height = self.height.saturating_sub(n);
    }

    pub(crate) fn push_ctl(&mut self, is_loop: bool, params: u32, results: u32) {
        self.pop(params);
        let depth = self.ctls.len();
        self.label = self.pc();
        self.ctls.push(Ctl { is_loop, height: self.height, params, results, start: self.pc(), else_fix: None });
        if self.fixups.len() <= depth {
            self.fixups.push(Vec::new());
        }
        if let Some(f) = self.fixups.get_mut(depth) {
            f.clear();
        }
        self.push(params);
    }

    /// After `br`, `return`, `unreachable`: the rest of the block is dead.
    pub(crate) fn dead(&mut self) {
        if let Some(c) = self.ctls.last() {
            self.height = c.height;
        }
    }

    /// The target of a branch to label `l` from the current height; registers a fixup
    /// for forward branches (`fix` says where the target will be stored).
    pub(crate) fn target(&mut self, l: u32, fix: Fix) -> R<Target> {
        let depth = self.ctls.len().checked_sub(1 + l as usize).ok_or("unknown label")?;
        let c = *self.ctls.get(depth).ok_or("unknown label")?;
        let keep = if c.is_loop { c.params } else { c.results };
        let drop = self.height.saturating_sub(keep).saturating_sub(c.height);
        if c.is_loop {
            return Ok(Target { pc: c.start, drop, keep });
        }
        if let Some(f) = self.fixups.get_mut(depth) {
            f.push(fix);
        }
        Ok(Target { pc: 0, drop, keep })
    }

    /// Emits `br` (or `br_if` when `cond`) to label `l`: a plain jump when the branch
    /// leaves the stack as it is, else one through `targets`.
    pub(crate) fn branch(&mut self, l: u32, cond: bool) -> R<()> {
        let depth = self.ctls.len().checked_sub(1 + l as usize).ok_or("unknown label")?;
        let c = *self.ctls.get(depth).ok_or("unknown label")?;
        let keep = if c.is_loop { c.params } else { c.results };
        let drop = self.height.saturating_sub(keep).saturating_sub(c.height);
        let pc = if c.is_loop { c.start } else { 0 };
        let fix = if drop == 0 {
            let at = match cond.then(|| self.fuse_br_if(pc)).flatten() {
                Some(at) => at,
                None => {
                    let at = self.pc();
                    self.emit(if cond { Op::BrIf(pc) } else { Op::Br(pc) });
                    at
                }
            };
            Fix::Op(at)
        } else {
            let i = self.add_target(Target { pc, drop, keep })?;
            self.emit(if cond { Op::BrIfX(i) } else { Op::BrX(i) });
            Fix::Table(i)
        };
        if !c.is_loop {
            if let Some(f) = self.fixups.get_mut(depth) {
                f.push(fix);
            }
        }
        Ok(())
    }

    /// Appends to `targets`; returns the index.
    pub(crate) fn add_target(&mut self, t: Target) -> R<u32> {
        let i = u32::try_from(self.code.targets.len()).map_err(|_| "too many targets")?;
        self.code.targets.try_reserve(1).map_err(|_| "out of memory")?;
        self.code.targets.push(t);
        Ok(i)
    }

    /// Appends to `consts`; returns the index.
    pub(crate) fn add_const(&mut self, x: u64) -> R<u32> {
        let i = u32::try_from(self.code.consts.len()).map_err(|_| "too many constants")?;
        self.code.consts.try_reserve(1).map_err(|_| "out of memory")?;
        self.code.consts.push(x);
        Ok(i)
    }

    pub(crate) fn patch(&mut self, fix: Fix, to: u32) {
        match fix {
            Fix::Op(pc) => {
                if let Some(Op::Br(x) | Op::BrIf(x) | Op::BrUnless(x) | Op::Jump(x) | Op::BrIfCmp { to: x, .. }) =
                    self.code.ops.get_mut(pc as usize)
                {
                    *x = to;
                }
            }
            Fix::Table(i) => {
                if let Some(t) = self.code.targets.get_mut(i as usize) {
                    t.pc = to;
                }
            }
        }
    }

    pub(crate) fn block_type(&self, r: &mut Reader) -> R<(u32, u32)> {
        match r.peek() {
            Some(0x40) => {
                e(r.u8())?;
                Ok((0, 0))
            }
            Some(b) if b & 0xC0 == 0x40 => {
                e(r.u8())?;
                Ok((0, if b == 0x7B { 2 } else { 1 }))
            }
            _ => {
                let x = e(r.s33())?;
                let ty = usize::try_from(x).ok().and_then(|i| self.m.types.get(i)).ok_or("bad block type")?;
                Ok((slots(&ty.params), slots(&ty.results)))
            }
        }
    }

    /// (parameter slots, result slots) of a function type.
    pub(crate) fn func_arity(&self, ty: Option<&crate::types::FuncType>) -> R<(u32, u32)> {
        let ty = ty.ok_or("unknown function type")?;
        Ok((slots(&ty.params), slots(&ty.results)))
    }

    fn function(&mut self, results: u32, r: &mut Reader) -> R<()> {
        self.ctls.clear();
        self.height = 0;
        self.max_height = 0;
        self.push_ctl(false, 0, results);
        let mut count = 0u32;
        while !self.ctls.is_empty() {
            count = count.wrapping_add(1);
            if count.is_multiple_of(65_536) && self.interrupt.is_some_and(|f| f.load(Ordering::Relaxed)) {
                self.interrupted = true;
                return Err("interrupted".into());
            }
            self.at = r.offset();
            let op = e(r.u8())?;
            self.instruction(op, r, results)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::{decode, Extern, Limits, NoHost, Store};

    /// (func) exported as "f": header, type [] -> [], one function, body `end`.
    const ONE: [u8; 30] = [
        0, b'a', b's', b'm', 1, 0, 0, 0, 1, 4, 1, 0x60, 0, 0, 3, 2, 1, 0, 7, 5, 1, 1, b'f', 0, 0, 10, 4, 1, 2, 0,
    ];

    fn one() -> Vec<u8> {
        let mut v = ONE.to_vec();
        v.push(0x0B);
        v
    }

    #[test]
    fn functions_are_translated_on_first_call_and_shared() {
        let module = Arc::new(decode(&one(), &Limits::default()).unwrap());
        let mut a = Store::new(Limits::default());
        let mut b = Store::new(Limits::default());
        let i = a.instantiate(module.clone(), &[], &mut NoHost).unwrap();
        let j = a.instantiate(module.clone(), &[], &mut NoHost).unwrap();
        let k = b.instantiate(module.clone(), &[], &mut NoHost).unwrap();
        assert_eq!(module.code.translated(), 0, "instantiation translates nothing");
        let f = |s: &Store, i| match s.export(i, "f") {
            Some(Extern::Func(f)) => f,
            _ => panic!(),
        };
        let (fi, fj, fk) = (f(&a, i), f(&a, j), f(&b, k));
        a.invoke(fi, &[], &mut NoHost).unwrap();
        let first = module.code.ready(0).map(|c| c as *const _);
        assert!(first.is_some());
        a.invoke(fj, &[], &mut NoHost).unwrap();
        b.invoke(fk, &[], &mut NoHost).unwrap();
        assert_eq!(module.code.ready(0).map(|c| c as *const _), first, "one translation, shared");
        assert_eq!(module.code.translated(), 1);
    }

    #[test]
    fn module_is_send_and_sync() {
        fn check<T: Send + Sync>() {}
        check::<crate::Module>();
    }

    #[test]
    fn threads_racing_for_a_cold_function_translate_it_once() {
        // [] -> [i32]: 30,000 x (i32.const 1; drop), then i32.const 42.
        let mut body = vec![0u8];
        for _ in 0..30_000 {
            body.extend([0x41, 1, 0x1A]);
        }
        body.extend([0x41, 42, 0x0B]);
        let leb = |mut v: usize| {
            let mut out = Vec::new();
            loop {
                let b = (v & 0x7F) as u8;
                v >>= 7;
                if v == 0 {
                    out.push(b);
                    return out;
                }
                out.push(b | 0x80);
            }
        };
        let mut func = leb(body.len());
        func.extend(&body);
        let mut code = vec![1u8];
        code.extend(func);
        let mut bytes = vec![0, b'a', b's', b'm', 1, 0, 0, 0, 1, 5, 1, 0x60, 0, 1, 0x7F, 3, 2, 1, 0, 7, 5, 1, 1, b'f', 0, 0, 10];
        bytes.extend(leb(code.len()));
        bytes.extend(code);
        let module = Arc::new(decode(&bytes, &Limits::default()).unwrap());
        let barrier = Arc::new(std::sync::Barrier::new(8));
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let (module, barrier) = (Arc::clone(&module), Arc::clone(&barrier));
                std::thread::spawn(move || {
                    let mut s = Store::new(Limits::default());
                    let i = s.instantiate(module, &[], &mut NoHost).unwrap();
                    let Some(Extern::Func(f)) = s.export(i, "f") else { panic!() };
                    barrier.wait();
                    s.invoke(f, &[], &mut NoHost).unwrap()
                })
            })
            .collect();
        for t in threads {
            assert_eq!(t.join().unwrap(), vec![crate::Value::I32(42)]);
        }
        assert_eq!(module.code.translations.load(std::sync::atomic::Ordering::Relaxed), 1);
    }
}