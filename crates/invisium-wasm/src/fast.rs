//! The interpreter's inner loop: every instruction, calls of host functions, and calls
//! and returns within the running instance. It is a function of its own, apart from
//! `run_loop`, so its variables stay in registers; it leaves to `run_loop` (see `Exit`)
//! the calls and returns that change instance, translate or charge a function, grow the
//! stack, or end the run.

use crate::code::{FuncCode, Op};
use crate::fused::{bin, kval, TEE};
use crate::mem::{self, Held};
use crate::module::Module;
use crate::num;
use crate::stack::{rd, slide, wr, Stack};
use crate::store::{Frame, FuncInst, Host, Store};
use crate::value::{FuncId, Trap, TrapKind};

/// Where the running code is: the next op, the stack pointer and every slot index relative
/// to the frame, the frame's first local in the whole stack, the function's index in its
/// module.
pub(crate) struct Regs {
    pub pc: usize,
    pub sp: usize,
    pub base: usize,
    pub func: u32,
}

/// What the inner loop runs in: the running instance `inst` and its `module`, the whole
/// value stack, the host, and how many frames there were when the run began.
pub(crate) struct Env<'a> {
    pub module: &'a Module,
    pub whole: &'a mut Vec<u64>,
    pub host: &'a mut dyn Host,
    pub inst: u32,
    pub frames_entry: usize,
}

/// What the inner loop leaves to `run_loop`.
pub(crate) enum Exit {
    /// The `return` at `pc`, not executed.
    Return(u32),
    /// A call of this function: the call instruction is done (fuel charged, operands
    /// popped, `pc` past it), the callee not entered.
    Call(FuncId),
}

fn trap(kind: TrapKind, m: &str) -> Trap {
    Trap::new(kind, m)
}

impl Store {
    /// Runs from `r` in `env` until a trap or an `Exit`; `r` then says where the code is.
    /// Host functions are called from here (see `call_host_at`).
    #[inline(never)]
    pub(crate) fn run_inner(&mut self, env: &mut Env<'_>, r: &mut Regs, held: &mut Held) -> Result<Exit, Trap> {
        let module: &Module = env.module;
        let unknown = || trap(TrapKind::Misuse, "function not translated");
        let mut code: &FuncCode = module.code.ready(r.func).ok_or_else(unknown)?;
        // The code of the last caller left, so a return to it needs no lookup.
        let mut back: Option<(u32, &FuncCode)> = None;
        let mut ops: &[Op] = &code.ops;
        let (mut pc, mut sp, mut base, mut func) = (r.pc, r.sp, r.base, r.func);
        let mut s: &mut [u64] = env.whole.get_mut(base..).unwrap_or_default();
        // Leaves the loop: `?` is not used below, so `r` is always written back.
        macro_rules! leave {
            ($v:expr) => {{
                let v = $v;
                (r.pc, r.sp, r.base, r.func) = (pc, sp, base, func);
                return v;
            }};
        }
        macro_rules! tryq {
            ($e:expr) => {
                match $e {
                    Ok(v) => v,
                    Err(e) => leave!(Err(e)),
                }
            };
        }
        macro_rules! tick {
            () => {
                if self.ticking {
                    tryq!(self.tick_slow());
                }
            };
        }
        // Writes `v` to destination local `d` of a fused op, and pushes it for a tee.
        macro_rules! set {
            ($d:expr, $v:expr) => {{
                let (d, v): (u16, u64) = ($d, $v);
                wr(s, (d & !TEE) as usize, v);
                if d & TEE != 0 {
                    wr(s, sp, v);
                    sp += 1;
                }
            }};
        }
        'ops: loop {
            let Some(&op) = ops.get(pc) else {
                leave!(Err(trap(TrapKind::Unreachable, "ran past the end of the code")));
            };
            pc += 1;
            let fid: FuncId = 'call: {
            match op {
                Op::Unreachable => leave!(Err(trap(TrapKind::Unreachable, "unreachable executed"))),
                Op::Br(to) => {
                    if (to as usize) < pc {
                        tick!();
                    }
                    pc = to as usize;
                }
                Op::BrIf(to) => {
                    sp = sp.wrapping_sub(1);
                    if rd(s, sp) as u32 != 0 {
                        if (to as usize) < pc {
                            tick!();
                        }
                        pc = to as usize;
                    }
                }
                Op::BrX(i) => {
                    let t = tryq!(code.targets.get(i as usize).copied().ok_or_else(|| trap(TrapKind::Unreachable, "bad branch")));
                    if (t.pc as usize) < pc {
                        tick!();
                    }
                    let dst = sp.saturating_sub(t.keep as usize + t.drop as usize);
                    sp = slide(s, sp, dst, t.keep as usize);
                    pc = t.pc as usize;
                }
                Op::BrIfX(i) => {
                    sp = sp.wrapping_sub(1);
                    if rd(s, sp) as u32 != 0 {
                        let t = tryq!(code.targets.get(i as usize).copied().ok_or_else(|| trap(TrapKind::Unreachable, "bad branch")));
                        if (t.pc as usize) < pc {
                            tick!();
                        }
                        let dst = sp.saturating_sub(t.keep as usize + t.drop as usize);
                        sp = slide(s, sp, dst, t.keep as usize);
                        pc = t.pc as usize;
                    }
                }
                Op::BrUnless(to) => {
                    sp = sp.wrapping_sub(1);
                    if rd(s, sp) as u32 == 0 {
                        if (to as usize) < pc {
                            tick!();
                        }
                        pc = to as usize;
                    }
                }
                Op::Jump(to) => pc = to as usize,
                Op::BrTable(start) => {
                    let len = code.targets.get(start as usize).map_or(0, |h| h.pc);
                    sp = sp.wrapping_sub(1);
                    let i = (rd(s, sp) as u32).min(len.saturating_sub(1));
                    let at = start as usize + 1 + i as usize;
                    let t = tryq!(code.targets.get(at).copied().ok_or_else(|| trap(TrapKind::Unreachable, "bad branch table")));
                    if (t.pc as usize) < pc {
                        tick!();
                    }
                    let dst = sp.saturating_sub(t.keep as usize + t.drop as usize);
                    sp = slide(s, sp, dst, t.keep as usize);
                    pc = t.pc as usize;
                }
                Op::Return(keep) => {
                    // Here only back to a caller in this instance within this run.
                    let fr = match self.frames.last() {
                        Some(fr) if self.frames.len() > env.frames_entry && fr.inst == env.inst => *fr,
                        _ => {
                            pc -= 1;
                            leave!(Ok(Exit::Return(keep)));
                        }
                    };
                    let c = match back {
                        _ if fr.func == func => Some(code),
                        Some((f, c)) if f == fr.func => Some(c),
                        _ => module.code.ready(fr.func),
                    };
                    let Some(c) = c else {
                        pc -= 1;
                        leave!(Ok(Exit::Return(keep)));
                    };
                    self.frames.pop();
                    let top = base + slide(s, sp, 0, keep as usize);
                    base = fr.base as usize;
                    (sp, pc, func, code) = (top.wrapping_sub(base), fr.pc as usize, fr.func, c);
                    ops = &code.ops;
                    s = env.whole.get_mut(base..).unwrap_or_default();
                }
                Op::Call(f) => {
                    tick!();
                    let fid = self.instances.get(env.inst as usize).and_then(|i| i.funcs.get(f as usize)).copied();
                    break 'call tryq!(fid.ok_or_else(|| trap(TrapKind::Misuse, "unknown function")));
                }
                Op::CallIndirect(ty) => {
                    tick!();
                    sp = sp.wrapping_sub(1);
                    let i = rd(s, sp) as u32;
                    break 'call tryq!(self.indirect_target(env.inst, ty, 0, i));
                }
                Op::CallIndirectX(k) => {
                    tick!();
                    sp = sp.wrapping_sub(1);
                    let i = rd(s, sp) as u32;
                    let (ty, table) = code.pair(k);
                    break 'call tryq!(self.indirect_target(env.inst, ty, table, i));
                }
                Op::Drop => sp = sp.wrapping_sub(1),
                Op::Select => {
                    let c = rd(s, sp.wrapping_sub(1)) as u32;
                    let b = rd(s, sp.wrapping_sub(2));
                    sp = sp.wrapping_sub(2);
                    if c == 0 {
                        wr(s, sp.wrapping_sub(1), b);
                    }
                }
                Op::LocalGet(x) => {
                    wr(s, sp, rd(s, x as usize));
                    sp += 1;
                }
                Op::LocalSet(x) => {
                    sp = sp.wrapping_sub(1);
                    wr(s, x as usize, rd(s, sp));
                }
                Op::LocalTee(x) => wr(s, x as usize, rd(s, sp.wrapping_sub(1))),
                Op::GlobalGet(x) => {
                    let g = self.instances.get(env.inst as usize).and_then(|i| i.globals.get(x as usize));
                    let v = g.and_then(|g| self.globals.get(g.0 as usize)).map_or(0, |g| g.value as u64);
                    wr(s, sp, v);
                    sp += 1;
                }
                Op::GlobalSet(x) => {
                    sp = sp.wrapping_sub(1);
                    let v = rd(s, sp);
                    let g = self.instances.get(env.inst as usize).and_then(|i| i.globals.get(x as usize)).copied();
                    if let Some(g) = g.and_then(|g| self.globals.get_mut(g.0 as usize)) {
                        g.value = u128::from(v);
                    }
                }
                Op::Const(c) => {
                    wr(s, sp, u64::from(c));
                    sp += 1;
                }
                Op::ConstS(c) => {
                    wr(s, sp, c as i64 as u64);
                    sp += 1;
                }
                Op::ConstX(i) => {
                    wr(s, sp, code.konst(i));
                    sp += 1;
                }
                Op::Num(o) => {
                    let mut st = Stack { s: &mut *s, sp };
                    let r = num::exec(o, &mut st);
                    sp = st.sp;
                    tryq!(r);
                }
                Op::NumK { op, k } => {
                    let i = sp.wrapping_sub(1);
                    wr(s, i, bin(op, rd(s, i), kval(k)));
                }
                Op::Bin(op) => {
                    sp = sp.wrapping_sub(1);
                    let b = rd(s, sp);
                    let i = sp.wrapping_sub(1);
                    wr(s, i, bin(op, rd(s, i), b));
                }
                Op::BinLL { op, a, b } => {
                    wr(s, sp, bin(op, rd(s, a as usize), rd(s, b as usize)));
                    sp += 1;
                }
                Op::BinLLS { op, a, b, d } => set!(d, bin(op, rd(s, a as usize), rd(s, b as usize))),
                Op::BinLK { op, a, k } => {
                    wr(s, sp, bin(op, rd(s, a as usize), kval(k)));
                    sp += 1;
                }
                Op::BinLKS { op, a, d, k } => set!(d, bin(op, rd(s, a as usize), k as i64 as u64)),
                Op::BinSL { op, b } => {
                    let i = sp.wrapping_sub(1);
                    wr(s, i, bin(op, rd(s, i), rd(s, b as usize)));
                }
                Op::BinSLS { op, b, d } => {
                    sp = sp.wrapping_sub(1);
                    set!(d, bin(op, rd(s, sp), rd(s, b as usize)));
                }
                Op::NumKS { op, d, k } => {
                    sp = sp.wrapping_sub(1);
                    set!(d, bin(op, rd(s, sp), kval(k)));
                }
                Op::BinS { op, d } => {
                    sp = sp.wrapping_sub(2);
                    set!(d, bin(op, rd(s, sp), rd(s, sp.wrapping_add(1))));
                }
                Op::Copy { a, d } => wr(s, d as usize, rd(s, a as usize)),
                Op::SetK { d, k } => wr(s, d as usize, u64::from(k)),
                Op::BrIfCmp { op, to } => {
                    sp = sp.wrapping_sub(2);
                    if bin(op, rd(s, sp), rd(s, sp.wrapping_add(1))) != 0 {
                        if (to as usize) < pc {
                            tick!();
                        }
                        pc = to as usize;
                    }
                }
                Op::TruncSat(o) => num::trunc_sat(o, s.get_mut(..sp).unwrap_or_default()),
                Op::RefIsNull => {
                    let i = sp.wrapping_sub(1);
                    wr(s, i, u64::from(rd(s, i) == 0));
                }
                Op::RefFunc(f) => {
                    let fid = self.instances.get(env.inst as usize).and_then(|i| i.funcs.get(f as usize));
                    wr(s, sp, fid.map_or(0, |f| u64::from(f.0) + 1));
                    sp += 1;
                }
                Op::Load { op, offset } => {
                    let i = sp.wrapping_sub(1);
                    wr(s, i, tryq!(mem::load_at(&held.bytes, op, offset, rd(s, i))));
                }
                Op::LoadL { op, local, offset } => {
                    let v = tryq!(mem::load_at(&held.bytes, op, offset, rd(s, local as usize)));
                    wr(s, sp, v);
                    sp += 1;
                }
                Op::Store { op, offset } => {
                    sp = sp.wrapping_sub(2);
                    tryq!(mem::store_at(&mut held.bytes, op, offset, rd(s, sp), rd(s, sp.wrapping_add(1))));
                }
                other => {
                    let mut st = Stack { s: &mut *s, sp };
                    let r = self.exec_rest(other, &mut st, 0, env.inst, code, held);
                    sp = st.sp;
                    tryq!(r);
                }
            }
            continue 'ops;
            };
            // Calls a host function; enters `fid` when it is a function of this instance this
            // store has prepared and the stack has room for it; otherwise leaves the call to
            // `run_loop`.
            let callee = match self.funcs.get(fid.0 as usize) {
                Some(FuncInst::Wasm { instance, index, ready: true, .. })
                    if *instance == env.inst && self.frames.len() < self.max_frames =>
                {
                    if *index == func { Some((*index, code)) } else { module.code.ready(*index).map(|c| (*index, c)) }
                }
                Some(FuncInst::Host { .. }) => {
                    let r = self.call_host_at(fid, env.host, env.whole, base + sp, held, env.inst);
                    s = env.whole.get_mut(base..).unwrap_or_default();
                    sp = tryq!(r).wrapping_sub(base);
                    continue;
                }
                _ => None,
            };
            let Some((callee, c)) = callee else { leave!(Ok(Exit::Call(fid))) };
            let abs = base + sp;
            let top = abs + c.locals as usize;
            let need = top + c.max_height as usize;
            if need > env.whole.len() || need > self.max_stack_slots {
                leave!(Ok(Exit::Call(fid)));
            }
            self.frames.push(Frame { pc: pc as u32, base: base as u32, inst: env.inst, func });
            if top > abs {
                if let Some(locals) = env.whole.get_mut(abs..top) {
                    locals.fill(0);
                }
            }
            if callee != func {
                back = Some((func, code));
                (code, func) = (c, callee);
                ops = &code.ops;
            }
            base = abs.saturating_sub(c.params as usize);
            (sp, pc) = (top - base, 0);
            s = env.whole.get_mut(base..).unwrap_or_default();
        }
    }
}
