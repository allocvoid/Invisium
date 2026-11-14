//! Translation of each instruction into `Op`s, tracking the static stack height.

use crate::code::{Fix, Op, Target, Translator, R};
use crate::ops;
use crate::reader::Reader;
use crate::types::{read_reftype, read_valtype, ValType};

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
                self.label = here;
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
                self.label = here;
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
                self.branch(l, false)?;
                self.dead();
            }
            0x0D => {
                let l = e(r.u32())?;
                self.pop(1);
                self.branch(l, true)?;
            }
            0x0E => {
                let n = e(r.u32())?;
                self.pop(1);
                let start = self.add_target(Target { pc: n.saturating_add(1), drop: 0, keep: 0 })?;
                for _ in 0..=n {
                    let l = e(r.u32())?;
                    let fix = Fix::Table(self.code.targets.len() as u32);
                    let t = self.target(l, fix)?;
                    self.add_target(t)?;
                }
                self.emit(Op::BrTable(start));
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
                if table == 0 {
                    self.emit(Op::CallIndirect(ty));
                } else {
                    let i = self.add_const(u64::from(ty) | (u64::from(table) << 32))?;
                    self.emit(Op::CallIndirectX(i));
                }
            }
            0x1A => {
                if self.is_wide() {
                    self.pop(2);
                    self.emit(Op::DropV);
                } else {
                    self.pop(1);
                    self.emit(Op::Drop);
                }
            }
            0x1B | 0x1C => {
                let mut wide = op == 0x1B && self.is_wide();
                if op == 0x1C {
                    let n = e(r.u32())?;
                    for _ in 0..n {
                        wide |= e(read_valtype(r))? == ValType::V128;
                    }
                }
                if wide {
                    self.pop(3);
                    self.emit(Op::SelectV);
                } else {
                    self.pop(2);
                    self.emit(Op::Select);
                }
            }
            0x20..=0x22 => {
                let (x, wide) = self.local(e(r.u32())?);
                let w = if wide { 2 } else { 1 };
                match op {
                    0x20 => self.push(w),
                    0x21 => self.pop(w),
                    _ => {}
                }
                self.emit(match (op, wide) {
                    (0x20, false) => Op::LocalGet(x),
                    (0x21, false) => Op::LocalSet(x),
                    (_, false) => Op::LocalTee(x),
                    (0x20, true) => Op::LocalGetV(x),
                    (0x21, true) => Op::LocalSetV(x),
                    (_, true) => Op::LocalTeeV(x),
                });
            }
            0x23 | 0x24 => {
                let x = e(r.u32())?;
                let wide = self.m.globals.get(x as usize).is_some_and(|g| g.val == ValType::V128);
                let w = if wide { 2 } else { 1 };
                if op == 0x23 {
                    self.push(w);
                    self.emit(if wide { Op::GlobalGetV(x) } else { Op::GlobalGet(x) });
                } else {
                    self.pop(w);
                    self.emit(if wide { Op::GlobalSetV(x) } else { Op::GlobalSet(x) });
                }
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
                    // `local.get x; load` becomes one op when no branch lands between them.
                    let fusable = self.label != self.pc();
                    match self.code.ops.last_mut() {
                        Some(last @ Op::LocalGet(_)) if fusable => {
                            if let Op::LocalGet(x) = *last {
                                *last = match u16::try_from(x) {
                                    Ok(local) => Op::LoadL { op, local, offset },
                                    Err(_) => {
                                        self.emit(Op::Load { op, offset });
                                        return Ok(());
                                    }
                                };
                            }
                        }
                        _ => self.emit(Op::Load { op, offset }),
                    }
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
                self.konst(u64::from(x as u32))?;
            }
            0x42 => {
                let x = e(r.s64())?;
                self.konst(x as u64)?;
            }
            0x43 => {
                let x = e(r.f32_bits())?;
                self.konst(u64::from(x))?;
            }
            0x44 => {
                let x = e(r.f64_bits())?;
                self.konst(x)?;
            }
            0x45..=0xC4 => {
                let (inputs, _) = ops::numeric(op).ok_or("unknown numeric opcode")?;
                self.pop(inputs.len() as u32);
                self.push(1);
                if !(0xBC..=0xBF).contains(&op) {
                    // `i32.const k; op` becomes one op when no branch lands between them.
                    let fusable = matches!(op, 0x46..=0x4F | 0x6A..=0x6C | 0x71..=0x76) && self.label != self.pc();
                    match self.code.ops.last_mut() {
                        Some(last @ Op::Const(_)) if fusable => {
                            if let Op::Const(k) = *last {
                                *last = Op::NumK { op, k };
                            }
                        }
                        _ => self.emit(Op::Num(op)),
                    }
                }
            }
            0xD0 => {
                e(read_reftype(r))?;
                self.konst(0)?;
            }
            0xD1 => self.emit(Op::RefIsNull),
            0xD2 => {
                self.push(1);
                self.emit(Op::RefFunc(e(r.u32())?));
            }
            0xFC => self.prefixed(r)?,
            0xFD => self.simd(r)?,
            _ => return Err(format!("unexpected opcode 0x{op:02x}")),
        }
        Ok(())
    }

    fn konst(&mut self, bits: u64) -> R<()> {
        self.push(1);
        let op = if let Ok(x) = u32::try_from(bits) {
            Op::Const(x)
        } else if let Ok(x) = i32::try_from(bits as i64) {
            Op::ConstS(x)
        } else {
            Op::ConstX(self.add_const(bits)?)
        };
        self.emit(op);
        Ok(())
    }

    /// Stores a 16-byte immediate in `consts` (two entries); returns its index.
    fn v128_imm(&mut self, r: &mut Reader) -> R<u32> {
        let b = e(r.bytes(16))?;
        let mut a = [0u8; 16];
        a.copy_from_slice(b);
        let v = u128::from_le_bytes(a);
        let i = self.add_const(v as u64)?;
        self.add_const((v >> 64) as u64)?;
        Ok(i)
    }

    /// The 0xFD prefix. Stack heights in slots: a v128 is two.
    fn simd(&mut self, r: &mut Reader) -> R<()> {
        use ops::Simd::*;
        let sub = e(r.u32())?;
        let shape = ops::simd(sub).ok_or_else(|| format!("unexpected opcode 0xfd {sub}"))?;
        let op = sub as u8;
        let scalar = |t: ValType| t.slots();
        match shape {
            Load(_) | Store(_) => {
                e(r.u32())?;
                let offset = e(r.u32())?;
                if matches!(shape, Load(_)) {
                    self.pop(1);
                    self.push(2);
                } else {
                    self.pop(3);
                }
                self.emit(Op::SimdMem { op, offset });
            }
            LoadLane(..) | StoreLane(..) => {
                e(r.u32())?;
                let offset = e(r.u32())?;
                let lane = e(r.u8())?;
                self.pop(3);
                if matches!(shape, LoadLane(..)) {
                    self.push(2);
                }
                self.emit(Op::SimdMemLane { op, lane, offset });
            }
            Const => {
                let i = self.v128_imm(r)?;
                self.push(2);
                self.emit(Op::V128Const(i));
            }
            Shuffle => {
                let i = self.v128_imm(r)?;
                self.pop(4);
                self.push(2);
                self.emit(Op::Shuffle(i));
            }
            Splat(t) => {
                self.pop(scalar(t));
                self.push(2);
                self.emit(Op::Simd(op));
            }
            Extract(t, _) => {
                let lane = e(r.u8())?;
                self.pop(2);
                self.push(scalar(t));
                self.emit(Op::SimdLane { op, lane });
            }
            Replace(t, _) => {
                let lane = e(r.u8())?;
                self.pop(scalar(t));
                self.emit(Op::SimdLane { op, lane });
            }
            Unary => self.emit(Op::Simd(op)),
            Binary => {
                self.pop(2);
                self.emit(Op::Simd(op));
            }
            Ternary => {
                self.pop(4);
                self.emit(Op::Simd(op));
            }
            Test => {
                self.pop(2);
                self.push(1);
                self.emit(Op::Simd(op));
            }
            Shift => {
                self.pop(1);
                self.emit(Op::Simd(op));
            }
        }
        Ok(())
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
                let i = self.add_const(u64::from(elem) | (u64::from(table) << 32))?;
                self.emit(Op::TableInit(i));
            }
            13 => self.emit(Op::ElemDrop(e(r.u32())?)),
            14 => {
                let dst = e(r.u32())?;
                let src = e(r.u32())?;
                self.pop(3);
                let i = self.add_const(u64::from(dst) | (u64::from(src) << 32))?;
                self.emit(Op::TableCopy(i));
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
