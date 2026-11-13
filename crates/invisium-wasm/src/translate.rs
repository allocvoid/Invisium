//! Translation of each instruction into `Op`s, tracking the static stack height.

use crate::code::{Fix, Op, Translator, R};
use crate::ops;
use crate::reader::Reader;
use crate::types::{read_reftype, read_valtype};

fn e<T>(r: crate::error::Result<T>) -> R<T> {
    r.map_err(|e| e.message)
}

impl Translator<'_> {
    pub(crate) fn instruction(&mut self, op: u8, r: &mut Reader, func_results: u32) -> R<()> {
        match op {
            0x00 => {
                self.emit(Op::Unreachable);
                self.dead();
            }
            0x01 => {}
            0x02 | 0x03 => {
                let (p, res) = self.block_type(r)?;
                self.push_ctl(op == 0x03, p, res);
            }
            0x04 => {
                let (p, res) = self.block_type(r)?;
                self.pop(1);
                self.push_ctl(false, p, res);
                let pc = self.pc();
                self.emit(Op::BrUnless(0));
                if let Some(c) = self.ctls.last_mut() {
                    c.else_fix = Some(pc);
                }
            }
            0x05 => {
                let pc = self.pc();
                self.emit(Op::Jump(0));
                let depth = self.ctls.len().saturating_sub(1);
                if let Some(f) = self.fixups.get_mut(depth) {
                    f.push(Fix::Op(pc));
                }
                let here = self.pc();
                let c = self.ctls.last_mut().ok_or("else without if")?;
                let else_fix = c.else_fix.take();
                self.height = c.height.saturating_add(c.params);
                if let Some(at) = else_fix {
                    self.patch(Fix::Op(at), here);
                }
            }
            0x0B => {
                let c = self.ctls.pop().ok_or("end without block")?;
                let depth = self.ctls.len();
                let here = self.pc();
                if let Some(at) = c.else_fix {
                    self.patch(Fix::Op(at), here);
                }
                let fixes = std::mem::take(self.fixups.get_mut(depth).ok_or("fixups")?);
                for f in &fixes {
                    self.patch(*f, here);
                }
                if let Some(slot) = self.fixups.get_mut(depth) {
                    *slot = fixes; // keep the allocation for the next block at this depth
                }
                self.height = c.height.saturating_add(c.results);
                if self.ctls.is_empty() {
                    self.emit(Op::Return(func_results));
                }
            }
            0x0C => {
                let l = e(r.u32())?;
                let fix = Fix::Op(self.pc());
                let t = self.target(l, fix)?;
                self.emit(Op::Br(t));
                self.dead();
            }
            0x0D => {
                let l = e(r.u32())?;
                self.pop(1);
                let fix = Fix::Op(self.pc());
                let t = self.target(l, fix)?;
                self.emit(Op::BrIf(t));
            }
            0x0E => {
                let n = e(r.u32())?;
                self.pop(1);
                let start = u32::try_from(self.code.targets.len()).map_err(|_| "too many targets")?;
                for _ in 0..=n {
                    let l = e(r.u32())?;
                    let fix = Fix::Table(self.code.targets.len() as u32);
                    let t = self.target(l, fix)?;
                    self.code.targets.push(t);
                }
                self.emit(Op::BrTable { start, len: n.saturating_add(1) });
                self.dead();
            }
            0x0F => {
                self.emit(Op::Return(func_results));
                self.dead();
            }
            0x10 => {
                let f = e(r.u32())?;
                let (p, res) = self.func_arity(self.m.func_type(f))?;
                self.pop(p);
                self.push(res);
                self.emit(Op::Call(f));
            }
            0x11 => {
                let ty = e(r.u32())?;
                let table = e(r.u32())?;
                let (p, res) = self.func_arity(self.m.types.get(ty as usize))?;
                self.pop(1 + p);
                self.push(res);
                self.emit(Op::CallIndirect { ty, table });
            }
            0x1A => {
                self.pop(1);
                self.emit(Op::Drop);
            }
            0x1B | 0x1C => {
                if op == 0x1C {
                    let n = e(r.u32())?;
                    for _ in 0..n {
                        e(read_valtype(r))?;
                    }
                }
                self.pop(2);
                self.emit(Op::Select);
            }
            0x20 => {
                let x = e(r.u32())?;
                self.push(1);
                self.emit(Op::LocalGet(x));
            }
            0x21 => {
                let x = e(r.u32())?;
                self.pop(1);
                self.emit(Op::LocalSet(x));
            }
            0x22 => self.emit(Op::LocalTee(e(r.u32())?)),
            0x23 => {
                self.push(1);
                self.emit(Op::GlobalGet(e(r.u32())?));
            }
            0x24 => {
                self.pop(1);
                self.emit(Op::GlobalSet(e(r.u32())?));
            }
            0x25 => self.emit(Op::TableGet(e(r.u32())?)),
            0x26 => {
                self.pop(2);
                self.emit(Op::TableSet(e(r.u32())?));
            }
            0x28..=0x3E => {
                e(r.u32())?; // alignment: a hint only
                let offset = e(r.u32())?;
                let store = ops::memory_access(op).is_some_and(|(_, _, s)| s);
                if store {
                    self.pop(2);
                    self.emit(Op::Store { op, offset });
                } else {
                    self.emit(Op::Load { op, offset });
                }
            }
            0x3F => {
                e(r.u8())?;
                self.push(1);
                self.emit(Op::MemorySize);
            }
            0x40 => {
                e(r.u8())?;
                self.emit(Op::MemoryGrow);
            }
            0x41 => {
                let x = e(r.s32())?;
                self.konst(u64::from(x as u32));
            }
            0x42 => {
                let x = e(r.s64())?;
                self.konst(x as u64);
            }
            0x43 => {
                let x = e(r.f32_bits())?;
                self.konst(u64::from(x));
            }
            0x44 => {
                let x = e(r.f64_bits())?;
                self.konst(x);
            }
            0x45..=0xC4 => {
                let (inputs, _) = ops::numeric(op).ok_or("unknown numeric opcode")?;
                self.pop(inputs.len() as u32);
                self.push(1);
                if !(0xBC..=0xBF).contains(&op) {
                    self.emit(Op::Num(op));
                }
            }
            0xD0 => {
                e(read_reftype(r))?;
                self.konst(0);
            }
            0xD1 => self.emit(Op::RefIsNull),
            0xD2 => {
                self.push(1);
                self.emit(Op::RefFunc(e(r.u32())?));
            }
            0xFC => self.prefixed(r)?,
            _ => return Err(format!("unexpected opcode 0x{op:02x}")),
        }
        Ok(())
    }

    fn konst(&mut self, bits: u64) {
        self.push(1);
        self.emit(Op::Const(bits));
    }

    fn prefixed(&mut self, r: &mut Reader) -> R<()> {
        let sub = e(r.u32())?;
        match sub {
            0..=7 => self.emit(Op::TruncSat(sub as u8)),
            8 => {
                let d = e(r.u32())?;
                e(r.u8())?;
                self.pop(3);
                self.emit(Op::MemoryInit(d));
            }
            9 => self.emit(Op::DataDrop(e(r.u32())?)),
            10 => {
                e(r.u8())?;
                e(r.u8())?;
                self.pop(3);
                self.emit(Op::MemoryCopy);
            }
            11 => {
                e(r.u8())?;
                self.pop(3);
                self.emit(Op::MemoryFill);
            }
            12 => {
                let elem = e(r.u32())?;
                let table = e(r.u32())?;
                self.pop(3);
                self.emit(Op::TableInit { elem, table });
            }
            13 => self.emit(Op::ElemDrop(e(r.u32())?)),
            14 => {
                let dst = e(r.u32())?;
                let src = e(r.u32())?;
                self.pop(3);
                self.emit(Op::TableCopy { dst, src });
            }
            15 => {
                self.pop(1);
                self.emit(Op::TableGrow(e(r.u32())?));
            }
            16 => {
                self.push(1);
                self.emit(Op::TableSize(e(r.u32())?));
            }
            17 => {
                self.pop(3);
                self.emit(Op::TableFill(e(r.u32())?));
            }
            _ => return Err(format!("unexpected opcode 0xfc {sub}")),
        }
        Ok(())
    }
}
