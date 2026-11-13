//! The interpreter: one loop over translated code with explicit value and frame stacks.
//! A wasm call never uses native recursion; only host re-entry (a host function calling
//! `Store::invoke`) does, and that nesting is capped.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::code::{Code, Op, Target};
use crate::num;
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
            None => return Err(trap(TrapKind::Host, "unknown function")),
        };
        let types_ok = args.len() == ty.params.len() && args.iter().zip(ty.params.iter()).all(|(a, t)| a.ty() == *t);
        if !types_ok {
            return Err(trap(TrapKind::Host, "argument types do not match the function type"));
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
        if entry + args.len() > self.max_stack_slots {
            return Err(exhausted("value stack exhausted"));
        }
        self.stack.try_reserve(args.len()).map_err(|_| exhausted("out of memory"))?;
        self.stack.extend(args.iter().map(|a| a.to_bits()));
        match self.funcs.get(f.0 as usize) {
            Some(FuncInst::Host { ty, id }) => {
                let (ty, id) = (ty.clone(), *id);
                self.call_host(&ty, id, host)?;
            }
            Some(FuncInst::Wasm { instance, index, .. }) => {
                let (i, x) = (*instance, *index);
                self.run(i, x, host)?;
            }
            None => return Err(trap(TrapKind::Host, "unknown function")),
        }
        let out = ty.results.iter().enumerate();
        Ok(out.map(|(i, t)| Value::from_bits(self.stack.get(entry + i).copied().unwrap_or(0), *t)).collect())
    }

    /// Checked at loop back-edges and calls.
    #[inline]
    fn tick(&mut self) -> Result<(), Trap> {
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

    /// Calls a host function whose arguments are on top of the stack; pushes its results.
    pub(crate) fn call_host(&mut self, ty: &FuncType, id: u32, host: &mut dyn Host) -> Result<(), Trap> {
        let start = self.stack.len().saturating_sub(ty.params.len());
        let mut args = self.pool.pop().unwrap_or_default();
        args.clear();
        for (i, t) in ty.params.iter().enumerate() {
            args.push(Value::from_bits(self.stack.get(start + i).copied().unwrap_or(0), *t));
        }
        self.stack.truncate(start);
        let mut results = self.pool.pop().unwrap_or_default();
        results.clear();
        let mut r = host.call(self, id, &args, &mut results);
        if r.is_ok() {
            let ok = results.len() == ty.results.len() && results.iter().zip(ty.results.iter()).all(|(v, t)| v.ty() == *t);
            r = if !ok {
                Err(trap(TrapKind::Host, "host function returned values of the wrong types"))
            } else if self.stack.len() + results.len() > self.max_stack_slots {
                Err(exhausted("value stack exhausted"))
            } else {
                results.iter().try_for_each(|v| self.check_ref(*v))
            };
        }
        if r.is_ok() {
            self.stack.extend(results.iter().map(|v| v.to_bits()));
        }
        self.pool.push(args);
        self.pool.push(results);
        r
    }

    fn code_of(&self, inst: u32) -> Result<Arc<Code>, Trap> {
        self.instances.get(inst as usize).map(|i| Arc::clone(&i.code)).ok_or_else(|| trap(TrapKind::Host, "unknown instance"))
    }

    /// Sets up a frame for defined function `index` whose arguments are on the stack:
    /// returns (base, entry pc).
    fn enter(&mut self, code: &Code, index: u32) -> Result<(usize, usize), Trap> {
        let f = code.funcs.get(index as usize).copied().ok_or_else(|| trap(TrapKind::Host, "unknown function"))?;
        let len = self.stack.len();
        let base = len.saturating_sub(f.params as usize);
        let extra = f.locals as usize + f.max_height as usize;
        if len + extra > self.max_stack_slots {
            return Err(exhausted("value stack exhausted"));
        }
        self.stack.try_reserve(extra).map_err(|_| exhausted("out of memory"))?;
        self.stack.resize(len + f.locals as usize, 0);
        Ok((base, f.entry as usize))
    }

    /// Runs defined function `index` of instance `inst`, arguments on the stack, until it
    /// returns; its results are left where the arguments were.
    fn run(&mut self, mut inst: u32, index: u32, host: &mut dyn Host) -> Result<(), Trap> {
        let frames_entry = self.frames.len();
        let mut code = self.code_of(inst)?;
        let (mut base, mut pc) = self.enter(&code, index)?;
        macro_rules! call {
            ($fid:expr) => {{
                let fid: FuncId = $fid;
                match self.funcs.get(fid.0 as usize) {
                    Some(FuncInst::Wasm { instance, index, .. }) => {
                        let (callee_inst, callee) = (*instance, *index);
                        if self.frames.len() >= self.max_frames {
                            return Err(exhausted("call stack exhausted"));
                        }
                        self.frames.push(Frame { pc: pc as u32, base: base as u32, inst });
                        if callee_inst != inst {
                            inst = callee_inst;
                            code = self.code_of(inst)?;
                        }
                        (base, pc) = self.enter(&code, callee)?;
                    }
                    Some(FuncInst::Host { ty, id }) => {
                        let (ty, id) = (ty.clone(), *id);
                        self.call_host(&ty, id, host)?;
                    }
                    None => return Err(trap(TrapKind::Host, "unknown function")),
                }
            }};
        }
        loop {
            let Some(&op) = code.ops.get(pc) else {
                return Err(trap(TrapKind::Unreachable, "ran past the end of the code"));
            };
            pc += 1;
            match op {
                Op::Unreachable => return Err(trap(TrapKind::Unreachable, "unreachable executed")),
                Op::Br(t) => {
                    if (t.pc as usize) < pc {
                        self.tick()?;
                    }
                    branch(&mut self.stack, t);
                    pc = t.pc as usize;
                }
                Op::BrIf(t) => {
                    if pop(&mut self.stack) as u32 != 0 {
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
                Op::BrTable { start, len } => {
                    let i = (pop(&mut self.stack) as u32).min(len.saturating_sub(1));
                    let t = *code.targets.get(start as usize + i as usize).ok_or_else(|| trap(TrapKind::Unreachable, "bad branch table"))?;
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
                    if fr.inst != inst {
                        inst = fr.inst;
                        code = self.code_of(inst)?;
                    }
                }
                Op::Call(f) => {
                    self.tick()?;
                    let fid = self.instances.get(inst as usize).and_then(|i| i.funcs.get(f as usize)).copied();
                    call!(fid.ok_or_else(|| trap(TrapKind::Host, "unknown function"))?);
                }
                Op::CallIndirect { ty, table } => {
                    self.tick()?;
                    let i = pop(&mut self.stack) as u32;
                    let fid = self.indirect_target(inst, ty, table, i)?;
                    call!(fid);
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
                    let v = g.and_then(|g| self.globals.get(g.0 as usize)).map_or(0, |g| g.value);
                    self.stack.push(v);
                }
                Op::GlobalSet(x) => {
                    let v = pop(&mut self.stack);
                    let g = self.instances.get(inst as usize).and_then(|i| i.globals.get(x as usize)).copied();
                    if let Some(g) = g.and_then(|g| self.globals.get_mut(g.0 as usize)) {
                        g.value = v;
                    }
                }
                Op::Const(c) => self.stack.push(c),
                Op::Num(o) => num::exec(o, &mut self.stack)?,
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
                other => self.exec_data(other, inst)?,
            }
        }
    }
}
