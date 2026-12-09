//! The interpreter: one loop over translated code with explicit value and frame stacks.
//! A wasm call never uses native recursion; only host re-entry (a host function calling
//! `Store::invoke`) does, and that nesting is capped.
//!
//! While the loop runs, the value stack is a local `Vec` whose length is the room the
//! active frames need (each frame reserves its locals and highest operand height when it
//! is entered, and the length never shrinks during the run); the stack pointer `sp` is a
//! local. Out-of-line instructions see it through `stack::Stack`.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::code::{FuncCode, Op};
use crate::module::Module;
use crate::mem::Held;
use crate::fast::{Env, Exit, Regs};
use crate::stack::{slide, Stack};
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

impl Store {
    /// Calls `f`. Argument types are checked: wrong ones are a `Host` trap, not a panic.
    pub fn invoke(&mut self, f: FuncId, args: &[Value], host: &mut dyn Host) -> Result<Vec<Value>, Trap> {
        if let Some(top) = self.loop_top.take() {
            // Called back from a host function the loop called: only the slots below its
            // stack pointer are live, so the call is measured from there.
            self.stack.truncate(top);
        }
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

    /// Checked at loop back-edges and calls when an interrupt flag or fuel is set
    /// (`ticking`).
    #[inline(always)]
    pub(crate) fn tick_slow(&mut self) -> Result<(), Trap> {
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

    /// Charges a bulk memory or table operation whose count `top` is on top of the stack,
    /// before it runs: one tick per 64 KiB of memory or 8,192 table elements (rounded
    /// up), and an interrupt check when it touches more than 1 MiB. Out of fuel leaves
    /// the fuel at 0 and nothing written.
    #[inline(never)]
    pub(crate) fn bulk_tick(&mut self, op: Op, top: u64) -> Result<(), Trap> {
        let (per_tick, elem_bytes) = match op {
            Op::MemoryInit(_) | Op::MemoryCopy | Op::MemoryFill => (65_536u64, 1u64),
            Op::TableInit(_) | Op::TableCopy(_) | Op::TableFill(_) => (8_192, 8),
            _ => return Ok(()),
        };
        let n = u64::from(top as u32);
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
            r = self.check_host_results(fid, &results, self.stack.len());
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

    /// The checks of a host function's results, to be pushed at stack height `height`.
    fn check_host_results(&self, fid: FuncId, results: &[Value], height: usize) -> Result<(), Trap> {
        let ty = self.func_type(fid);
        let ok = results.len() == ty.results.len() && results.iter().zip(ty.results.iter()).all(|(v, t)| v.ty() == *t);
        if !ok {
            Err(trap(TrapKind::Misuse, "host function returned values of the wrong types"))
        } else if height + 2 * results.len() > self.max_stack_slots {
            Err(exhausted("value stack exhausted"))
        } else {
            results.iter().try_for_each(|v| self.check_ref(*v))
        }
    }

    /// `call_host` from the loop: the arguments are the slots below `sp` in `stack`, the
    /// loop's local stack; returns the stack pointer after the results. The memory bytes
    /// `held` for instance `inst` are given back during the call. The stack is the
    /// store's own while the host function runs, so a call back in goes above it.
    #[inline(never)]
    pub(crate) fn call_host_at(&mut self, fid: FuncId, host: &mut dyn Host, stack: &mut Vec<u64>, sp: usize, held: &mut Held, inst: u32) -> Result<usize, Trap> {
        self.release(held);
        let top = self.call_host_on(fid, host, stack, sp)?;
        self.acquire(held, self.mem_id(inst))?;
        Ok(top)
    }

    fn call_host_on(&mut self, fid: FuncId, host: &mut dyn Host, stack: &mut Vec<u64>, sp: usize) -> Result<usize, Trap> {
        let mut args = self.pool.pop().unwrap_or_default();
        args.clear();
        let (id, start) = match self.funcs.get(fid.0 as usize) {
            Some(FuncInst::Host { ty, id }) => {
                let start = sp.saturating_sub(slots(&ty.params) as usize);
                let s = stack.get(start..sp).unwrap_or(&[]);
                let mut i = 0;
                args.extend(ty.params.iter().map(|t| Value::from_slots(s, &mut i, *t)));
                (*id, start)
            }
            _ => return Err(trap(TrapKind::Misuse, "not a host function")),
        };
        let mut results = self.pool.pop().unwrap_or_default();
        results.clear();
        // A call back in measures the stack from the real stack pointer (the arguments
        // popped), not from the room the running frames keep (`invoke` cuts it there);
        // that room is restored afterwards.
        let room = stack.len();
        self.stack = std::mem::take(stack);
        self.loop_top = Some(start);
        let mut r = host.call(self, id, &args, &mut results);
        self.loop_top = None;
        *stack = std::mem::take(&mut self.stack);
        if r.is_ok() {
            r = self.check_host_results(fid, &results, start);
        }
        let need = room.max(start + 2 * results.len());
        if r.is_ok() && need > stack.len() {
            r = grow_stack(stack, need);
        }
        let mut st = Stack { s: stack.as_mut_slice(), sp: start };
        if r.is_ok() {
            for v in results.iter() {
                match *v {
                    Value::V128(x) => {
                        st.push(x as u64);
                        st.push((x >> 64) as u64);
                    }
                    other => st.push(other.to_bits()),
                }
            }
        }
        let sp = st.sp;
        self.pool.push(args);
        self.pool.push(results);
        r.map(|_| sp)
    }

    fn module_of(&self, inst: u32) -> Result<Arc<Module>, Trap> {
        self.instances.get(inst as usize).map(|i| Arc::clone(&i.module)).ok_or_else(|| trap(TrapKind::Misuse, "unknown instance"))
    }

    /// Sets up a frame for a function whose arguments are the slots below `sp`: zeroes its
    /// locals and makes room for its operands; returns (base, stack pointer).
    #[inline(always)]
    fn enter(&self, stack: &mut Vec<u64>, sp: usize, f: &FuncCode) -> Result<(usize, usize), Trap> {
        let base = sp.saturating_sub(f.params as usize);
        let top = sp + f.locals as usize;
        let need = top + f.max_height as usize;
        if need > self.max_stack_slots {
            return Err(exhausted("value stack exhausted"));
        }
        if need > stack.len() {
            grow_stack(stack, need)?;
        }
        if top > sp {
            if let Some(locals) = stack.get_mut(sp..top) {
                locals.fill(0);
            }
        }
        Ok((base, top))
    }

    /// Runs defined function `index` of instance `inst` (prepared), arguments on the
    /// stack, until it returns; its results are left where the arguments were.
    fn run(&mut self, inst: u32, index: u32, host: &mut dyn Host) -> Result<(), Trap> {
        let mut stack = std::mem::take(&mut self.stack);
        let sp = stack.len();
        let r = self.run_loop(&mut stack, sp, inst, index, host);
        if let Ok(sp) = r {
            stack.truncate(sp);
        }
        self.stack = stack;
        r.map(|_| ())
    }
}

/// Lengthens the loop's stack to `need` slots (zeroed), or fails like a full stack.
#[inline(never)]
fn grow_stack(stack: &mut Vec<u64>, need: usize) -> Result<(), Trap> {
    let more = need.saturating_sub(stack.len());
    stack.try_reserve(more).map_err(|_| exhausted("out of memory"))?;
    stack.resize(need, 0);
    Ok(())
}

/// The slots of the frame whose first local is at `base`.
#[inline(always)]
fn frame(stack: &mut [u64], base: usize) -> &mut [u64] {
    stack.get_mut(base..).unwrap_or_default()
}

impl Store {
    /// The loop of `run`, on the local `stack` with `sp0` slots in use; returns the stack
    /// pointer after the results. `run_inner` runs the code; this does what it leaves:
    /// calls and returns across instances, host calls, first calls, stack growth, the end.
    fn run_loop(&mut self, stack: &mut Vec<u64>, sp0: usize, mut inst: u32, index: u32, host: &mut dyn Host) -> Result<usize, Trap> {
        // The current instance's memory bytes, a local so the loop keeps their pointer and
        // length at hand; given back around host calls, and by `Drop` on every exit.
        let mut held = Held::default();
        let held = &mut held;
        let frames_entry = self.frames.len();
        let unknown = || trap(TrapKind::Misuse, "function not translated");
        // The current module (the running code is borrowed from it).
        let mut module = self.module_of(inst)?;
        self.acquire(held, self.mem_id(inst))?;
        let code = module.code.ready(index).ok_or_else(unknown)?;
        let (base, top) = self.enter(stack, sp0, code)?;
        let mut r = Regs { pc: 0, sp: top - base, base, func: index };
        loop {
            let mut env = Env { module: &module, whole: &mut *stack, host: &mut *host, inst, frames_entry };
            let fid = match self.run_inner(&mut env, &mut r, held)? {
                Exit::Call(fid) => fid,
                Exit::Return(keep) => {
                    let top = r.base + slide(frame(stack, r.base), r.sp, 0, keep as usize);
                    if self.frames.len() <= frames_entry {
                        return Ok(top);
                    }
                    let Some(fr) = self.frames.pop() else { return Ok(top) };
                    (r.pc, r.base, r.func) = (fr.pc as usize, fr.base as usize, fr.func);
                    r.sp = top.wrapping_sub(r.base);
                    if fr.inst != inst {
                        inst = fr.inst;
                        module = self.module_of(inst)?;
                        self.acquire(held, self.mem_id(inst))?;
                    }
                    continue;
                }
            };
            match self.funcs.get(fid.0 as usize) {
                Some(FuncInst::Wasm { instance, index, ready, .. }) => {
                    let (callee_inst, callee, ready) = (*instance, *index, *ready);
                    if self.frames.len() >= self.max_frames {
                        return Err(exhausted("call stack exhausted"));
                    }
                    if !ready {
                        self.prepare(fid)?;
                    }
                    self.frames.push(Frame { pc: r.pc as u32, base: r.base as u32, inst, func: r.func });
                    if callee_inst != inst {
                        inst = callee_inst;
                        module = self.module_of(inst)?;
                        self.acquire(held, self.mem_id(inst))?;
                    }
                    let code = module.code.ready(callee).ok_or_else(unknown)?;
                    let (base, top) = self.enter(stack, r.base + r.sp, code)?;
                    r = Regs { pc: 0, sp: top - base, base, func: callee };
                }
                Some(FuncInst::Host { .. }) => {
                    let top = self.call_host_at(fid, host, stack, r.base + r.sp, held, inst)?;
                    r.sp = top.wrapping_sub(r.base);
                }
                None => return Err(trap(TrapKind::Misuse, "unknown function")),
            }
        }
    }
}
