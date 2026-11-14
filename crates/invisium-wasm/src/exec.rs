//! The interpreter: one loop over translated code with explicit value and frame stacks.
//! A wasm call never uses native recursion; only host re-entry (a host function calling
//! `Store::invoke`) does, and that nesting is capped.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::code::{FuncCode, Op, Target};
use crate::module::Module;
use crate::mem::{self, Held};
use crate::num;
use crate::types::slots;
use crate::store::{Frame, FuncInst, Host, Store};
use crate::types::FuncType;
use crate::value::{FuncId, Trap, TrapKind, Value};

fn trap(kind: TrapKind, m: &str) -> Trap {
    Trap::new(kind, m)
}

fn exhausted(m: &str) -> Trap {
    trap(TrapKind::StackExhausted, m)
}

/// Drops `t.drop` values below the top `t.keep`.
#[inline(always)]
fn branch(s: &mut Vec<u64>, t: Target) {
    if t.drop != 0 {
        let len = s.len();
        let src = len.saturating_sub(t.keep as usize);
        let dst = src.saturating_sub(t.drop as usize);
        s.copy_within(src..len, dst);
        s.truncate(dst + t.keep as usize);
    }
}

#[inline(always)]
fn pop(s: &mut Vec<u64>) -> u64 {
    s.pop().unwrap_or(0)
}

impl Store {
    /// Calls `f`. Argument types are checked: wrong ones are a `Host` trap, not a panic.
    pub fn invoke(&mut self, f: FuncId, args: &[Value], host: &mut dyn Host) -> Result<Vec<Value>, Trap> {
        let ty = match self.funcs.get(f.0 as usize) {
            Some(fi) => fi.ty().clone(),
            None => return Err(trap(TrapKind::Misuse, "unknown function")),
        };
        let types_ok = args.len() == ty.params.len() && args.iter().zip(ty.params.iter()).all(|(a, t)| a.ty() == *t);
        if !types_ok {
            return Err(trap(TrapKind::Misuse, "argument types do not match the function type"));
        }
        for a in args {
            self.check_ref(*a)?;
        }
        if self.reentry >= self.max_reentry {
            return Err(exhausted("host re-entry nested too deeply"));
        }
        self.reentry += 1;
        let entry = self.stack.len();
        let frames = self.frames.len();
        let r = self.invoke_inner(f, &ty, args, host);
        self.stack.truncate(entry);
        self.frames.truncate(frames);
        self.reentry -= 1;
        r
    }

    fn invoke_inner(&mut self, f: FuncId, ty: &FuncType, args: &[Value], host: &mut dyn Host) -> Result<Vec<Value>, Trap> {
        let entry = self.stack.len();
        let n = slots(&ty.params) as usize;
        if entry + n > self.max_stack_slots {
            return Err(exhausted("value stack exhausted"));
        }
        self.stack.try_reserve(n).map_err(|_| exhausted("out of memory"))?;
        for a in args {
            a.push_slots(&mut self.stack);
        }
        match self.funcs.get(f.0 as usize) {
            Some(FuncInst::Host { .. }) => self.call_host(f, host)?,
            Some(FuncInst::Wasm { instance, index, ready, .. }) => {
                let (i, x, ready) = (*instance, *index, *ready);
                if !ready {
                    self.prepare(f)?;
                }
                self.run(i, x, host)?;
            }
            None => return Err(trap(TrapKind::Misuse, "unknown function")),
        }
        let out = self.stack.get(entry..).unwrap_or(&[]);
        let mut i = 0;
        Ok(ty.results.iter().map(|t| Value::from_slots(out, &mut i, *t)).collect())
    }

    /// Checked at loop back-edges and calls: one flag test unless an interrupt flag or
    /// fuel is set.
    #[inline(always)]
    fn tick(&mut self) -> Result<(), Trap> {
        if !self.ticking {
            return Ok(());
        }
        self.tick_slow()
    }

    #[inline(always)]
    fn tick_slow(&mut self) -> Result<(), Trap> {
        if let Some(flag) = &self.interrupt {
            if flag.load(Ordering::Relaxed) {
                return Err(trap(TrapKind::Interrupted, "interrupted"));
            }
        }
        if let Some(fuel) = &mut self.fuel {
            if *fuel == 0 {
                return Err(trap(TrapKind::OutOfFuel, "out of fuel"));
            }
            *fuel -= 1;
        }
        Ok(())
    }

    /// Charges a bulk memory or table operation whose count `n` is on top of the stack,
    /// before it runs: one tick per 64 KiB of memory or 8,192 table elements (rounded
    /// up), and an interrupt check when it touches more than 1 MiB. Out of fuel leaves
    /// the fuel at 0 and nothing written.
    #[inline(never)]
    pub(crate) fn bulk_tick(&mut self, op: Op) -> Result<(), Trap> {
        let (per_tick, elem_bytes) = match op {
            Op::MemoryInit(_) | Op::MemoryCopy | Op::MemoryFill => (65_536u64, 1u64),
            Op::TableInit(_) | Op::TableCopy(_) | Op::TableFill(_) => (8_192, 8),
            _ => return Ok(()),
        };
        let n = u64::from(self.stack.last().copied().unwrap_or(0) as u32);
        if n * elem_bytes > 1 << 20 {
            if let Some(flag) = &self.interrupt {
                if flag.load(Ordering::Relaxed) {
                    return Err(trap(TrapKind::Interrupted, "interrupted"));
                }
            }
        }
        if let Some(fuel) = &mut self.fuel {
            let cost = n.div_ceil(per_tick);
            if *fuel < cost {
                *fuel = 0;
                return Err(trap(TrapKind::OutOfFuel, "out of fuel"));
            }
            *fuel -= cost;
        }
        Ok(())
    }

    /// Calls a host function whose arguments are on top of the stack; pushes its results.
    /// The function type is looked up again after the call (functions are never removed),
    /// so nothing is cloned or allocated per call.
    pub(crate) fn call_host(&mut self, fid: FuncId, host: &mut dyn Host) -> Result<(), Trap> {
        let mut args = self.pool.pop().unwrap_or_default();
        args.clear();
        let id = match self.funcs.get(fid.0 as usize) {
            Some(FuncInst::Host { ty, id }) => {
                let start = self.stack.len().saturating_sub(slots(&ty.params) as usize);
                let s = self.stack.get(start..).unwrap_or(&[]);
                let mut i = 0;
                args.extend(ty.params.iter().map(|t| Value::from_slots(s, &mut i, *t)));
                self.stack.truncate(start);
                *id
            }
            _ => return Err(trap(TrapKind::Misuse, "not a host function")),
        };
        let mut results = self.pool.pop().unwrap_or_default();
        results.clear();
        let mut r = host.call(self, id, &args, &mut results);
        if r.is_ok() {
            let ty = self.func_type(fid);
            let ok = results.len() == ty.results.len() && results.iter().zip(ty.results.iter()).all(|(v, t)| v.ty() == *t);
            r = if !ok {
                Err(trap(TrapKind::Misuse, "host function returned values of the wrong types"))
            } else if self.stack.len() + 2 * results.len() > self.max_stack_slots {
                Err(exhausted("value stack exhausted"))
            } else {
                results.iter().try_for_each(|v| self.check_ref(*v))
            };
        }
        if r.is_ok() {
            for v in results.iter() {
                v.push_slots(&mut self.stack);
            }
        }
        self.pool.push(args);
        self.pool.push(results);
        r
    }

    fn module_of(&self, inst: u32) -> Result<Arc<Module>, Trap> {
        self.instances.get(inst as usize).map(|i| Arc::clone(&i.module)).ok_or_else(|| trap(TrapKind::Misuse, "unknown instance"))
    }

    /// Sets up a frame for a function whose arguments are on the stack: returns (base,
    /// entry pc).
    fn enter(&mut self, f: &FuncCode) -> Result<(usize, usize), Trap> {
        let len = self.stack.len();
        let base = len.saturating_sub(f.params as usize);
        let extra = f.locals as usize + f.max_height as usize;
        if len + extra > self.max_stack_slots {
            return Err(exhausted("value stack exhausted"));
        }
        self.stack.try_reserve(extra).map_err(|_| exhausted("out of memory"))?;
        self.stack.resize(len + f.locals as usize, 0);
        Ok((base, 0))
    }

    /// Runs defined function `index` of instance `inst` (prepared), arguments on the
    /// stack, until it returns; its results are left where the arguments were.
    fn run(&mut self, mut inst: u32, index: u32, host: &mut dyn Host) -> Result<(), Trap> {
        // The current instance's memory bytes, a local so the loop keeps their pointer and
        // length at hand; given back around host calls, and by `Drop` on every exit.
        let mut held = Held::default();
        let held = &mut held;
        let frames_entry = self.frames.len();
        let unknown = || trap(TrapKind::Misuse, "function not translated");
        // The current module (the current function's code is borrowed from it) and the
        // current function's index in it.
        let mut module = self.module_of(inst)?;
        let mut func = index;
        // The code of the function to run next when it is already known (no lookup), and
        // the code of the last caller left within the module, so a return to it (a loop
        // calling a helper) needs no lookup either. Both borrow from `module` and are
        // cleared before it changes.
        let mut next: Option<&FuncCode> = None;
        let mut back: Option<(u32, &FuncCode)> = None;
        self.acquire(held, self.mem_id(inst))?;
        let (mut base, mut pc) = (0, 0);
        // Set when `func` was just called: its frame is made at the top of `'func`.
        let mut entering = true;
        macro_rules! call {
            ($fid:expr, $code:expr, $next:lifetime) => {{
                let fid: FuncId = $fid;
                match self.funcs.get(fid.0 as usize) {
                    Some(FuncInst::Wasm { instance, index, ready, .. }) => {
                        let (callee_inst, callee, ready) = (*instance, *index, *ready);
                        if self.frames.len() >= self.max_frames {
                            return Err(exhausted("call stack exhausted"));
                        }
                        if !ready {
                            self.prepare(fid)?;
                        }
                        self.frames.push(Frame { pc: pc as u32, base: base as u32, inst, func });
                        if callee == func && callee_inst == inst {
                            // Recursion: the same code.
                            (base, pc) = self.enter($code)?;
                            continue;
                        }
                        if callee_inst != inst {
                            back = None;
                            next = None;
                            inst = callee_inst;
                            module = self.module_of(inst)?;
                            self.acquire(held, self.mem_id(inst))?;
                        } else {
                            back = Some((func, $code));
                        }
                        func = callee;
                        entering = true;
                        continue $next;
                    }
                    Some(FuncInst::Host { .. }) => {
                        self.release(held);
                        self.call_host(fid, host)?;
                        self.acquire(held, self.mem_id(inst))?;
                    }
                    None => return Err(trap(TrapKind::Misuse, "unknown function")),
                }
            }};
        }
        'func: loop {
            let code: &FuncCode = match next.take() {
                Some(c) => c,
                None => module.code.ready(func).ok_or_else(unknown)?,
            };
            if entering {
                (base, pc) = self.enter(code)?;
                entering = false;
            }
            loop {
                let Some(&op) = code.ops.get(pc) else {
                    return Err(trap(TrapKind::Unreachable, "ran past the end of the code"));
                };
                pc += 1;
                match op {
                    Op::Unreachable => return Err(trap(TrapKind::Unreachable, "unreachable executed")),
                    Op::Br(to) => {
                        if (to as usize) < pc {
                            self.tick()?;
                        }
                        pc = to as usize;
                    }
                    Op::BrIf(to) => {
                        if pop(&mut self.stack) as u32 != 0 {
                            if (to as usize) < pc {
                                self.tick()?;
                            }
                            pc = to as usize;
                        }
                    }
                    Op::BrX(i) => {
                        let t = *code.targets.get(i as usize).ok_or_else(|| trap(TrapKind::Unreachable, "bad branch"))?;
                        if (t.pc as usize) < pc {
                            self.tick()?;
                        }
                        branch(&mut self.stack, t);
                        pc = t.pc as usize;
                    }
                    Op::BrIfX(i) => {
                        if pop(&mut self.stack) as u32 != 0 {
                            let t = *code.targets.get(i as usize).ok_or_else(|| trap(TrapKind::Unreachable, "bad branch"))?;
                            if (t.pc as usize) < pc {
                                self.tick()?;
                            }
                            branch(&mut self.stack, t);
                            pc = t.pc as usize;
                        }
                    }
                    Op::BrUnless(to) => {
                        if pop(&mut self.stack) as u32 == 0 {
                            pc = to as usize;
                        }
                    }
                    Op::Jump(to) => pc = to as usize,
                    Op::BrTable(start) => {
                        let len = code.targets.get(start as usize).map_or(0, |h| h.pc);
                        let i = (pop(&mut self.stack) as u32).min(len.saturating_sub(1));
                        let at = start as usize + 1 + i as usize;
                        let t = *code.targets.get(at).ok_or_else(|| trap(TrapKind::Unreachable, "bad branch table"))?;
                        if (t.pc as usize) < pc {
                            self.tick()?;
                        }
                        branch(&mut self.stack, t);
                        pc = t.pc as usize;
                    }
                    Op::Return(keep) => {
                        let len = self.stack.len();
                        let src = len.saturating_sub(keep as usize);
                        if src > base {
                            self.stack.copy_within(src..len, base);
                            self.stack.truncate(base + keep as usize);
                        }
                        if self.frames.len() <= frames_entry {
                            return Ok(());
                        }
                        let Some(fr) = self.frames.pop() else { return Ok(()) };
                        pc = fr.pc as usize;
                        base = fr.base as usize;
                        if fr.func == func && fr.inst == inst {
                            continue;
                        }
                        if fr.inst != inst {
                            back = None;
                            next = None;
                            inst = fr.inst;
                            module = self.module_of(inst)?;
                            self.acquire(held, self.mem_id(inst))?;
                        } else if let Some((f, c)) = back {
                            if f == fr.func {
                                next = Some(c);
                            }
                        }
                        func = fr.func;
                        continue 'func;
                    }
                    Op::Call(f) => {
                        self.tick()?;
                        let fid = self.instances.get(inst as usize).and_then(|i| i.funcs.get(f as usize)).copied();
                        call!(fid.ok_or_else(|| trap(TrapKind::Misuse, "unknown function"))?, code, 'func);
                    }
                    Op::CallIndirect(ty) => {
                        self.tick()?;
                        let i = pop(&mut self.stack) as u32;
                        let fid = self.indirect_target(inst, ty, 0, i)?;
                        call!(fid, code, 'func);
                    }
                    Op::CallIndirectX(k) => {
                        self.tick()?;
                        let i = pop(&mut self.stack) as u32;
                        let (ty, table) = code.pair(k);
                        let fid = self.indirect_target(inst, ty, table, i)?;
                        call!(fid, code, 'func);
                    }
                    Op::Drop => {
                        self.stack.pop();
                    }
                    Op::Select => {
                        let c = pop(&mut self.stack) as u32;
                        let b = pop(&mut self.stack);
                        if c == 0 {
                            if let Some(a) = self.stack.last_mut() {
                                *a = b;
                            }
                        }
                    }
                    Op::LocalGet(x) => {
                        let v = self.stack.get(base + x as usize).copied().unwrap_or(0);
                        self.stack.push(v);
                    }
                    Op::LocalSet(x) => {
                        let v = pop(&mut self.stack);
                        if let Some(slot) = self.stack.get_mut(base + x as usize) {
                            *slot = v;
                        }
                    }
                    Op::LocalTee(x) => {
                        let v = self.stack.last().copied().unwrap_or(0);
                        if let Some(slot) = self.stack.get_mut(base + x as usize) {
                            *slot = v;
                        }
                    }
                    Op::GlobalGet(x) => {
                        let g = self.instances.get(inst as usize).and_then(|i| i.globals.get(x as usize));
                        let v = g.and_then(|g| self.globals.get(g.0 as usize)).map_or(0, |g| g.value as u64);
                        self.stack.push(v);
                    }
                    Op::GlobalSet(x) => {
                        let v = pop(&mut self.stack);
                        let g = self.instances.get(inst as usize).and_then(|i| i.globals.get(x as usize)).copied();
                        if let Some(g) = g.and_then(|g| self.globals.get_mut(g.0 as usize)) {
                            g.value = u128::from(v);
                        }
                    }
                    Op::Const(c) => self.stack.push(u64::from(c)),
                    Op::ConstS(c) => self.stack.push(c as i64 as u64),
                    Op::ConstX(i) => self.stack.push(code.konst(i)),
                    Op::Num(o) => num::exec(o, &mut self.stack)?,
                    Op::NumK { op, k } => {
                        if let Some(a) = self.stack.last_mut() {
                            *a = u64::from(num::with_k(op, *a as u32, k));
                        }
                    }
                    Op::TruncSat(s) => num::trunc_sat(s, &mut self.stack),
                    Op::RefIsNull => {
                        if let Some(a) = self.stack.last_mut() {
                            *a = u64::from(*a == 0);
                        }
                    }
                    Op::RefFunc(f) => {
                        let fid = self.instances.get(inst as usize).and_then(|i| i.funcs.get(f as usize));
                        self.stack.push(fid.map_or(0, |f| u64::from(f.0) + 1));
                    }
                    Op::Load { op, offset } => mem::load(&held.bytes, &mut self.stack, op, offset)?,
                    Op::LoadL { op, local, offset } => {
                        let addr = self.stack.get(base + local as usize).copied().unwrap_or(0);
                        let v = mem::load_at(&held.bytes, op, offset, addr)?;
                        self.stack.push(v);
                    }
                    Op::Store { op, offset } => mem::store(&mut held.bytes, &mut self.stack, op, offset)?,
                    other => self.exec_rest(other, base, inst, code, held)?,
                }
            }
        }
    }
}
