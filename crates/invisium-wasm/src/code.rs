//! The internal code: each validated body is translated once into a flat list of `Op`s
//! with every branch resolved to a target position and the stack adjustment it needs, so
//! running never scans for `end` or `else`. Translation trusts validation (W1) and never
//! panics: on bytes it does not expect it returns an error, in dead code it emits ops
//! that are never reached.

use crate::module::Module;
use crate::reader::Reader;

/// Where a branch goes: drop `drop` values below the top `keep` ones, then jump to `pc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Target {
    pub pc: u32,
    pub drop: u32,
    pub keep: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    Unreachable,
    Br(Target),
    BrIf(Target),
    /// Pops an i32; jumps when it is zero (the `if` of an if/else).
    BrUnless(u32),
    Jump(u32),
    /// Targets `start .. start + len` in `Code::targets`, the last one the default.
    BrTable { start: u32, len: u32 },
    /// Keep the top `n` values at the frame base and return to the caller.
    Return(u32),
    Call(u32),
    CallIndirect { ty: u32, table: u32 },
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
    Store { op: u8, offset: u32 },
    MemorySize,
    MemoryGrow,
    Const(u64),
    Num(u8),
    TruncSat(u8),
    MemoryInit(u32),
    DataDrop(u32),
    MemoryCopy,
    MemoryFill,
    TableInit { elem: u32, table: u32 },
    ElemDrop(u32),
    TableCopy { dst: u32, src: u32 },
    TableGrow(u32),
    TableSize(u32),
    TableFill(u32),
    RefIsNull,
    RefFunc(u32),
}

/// A translated function.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FuncCode {
    pub entry: u32,
    pub params: u32,
    /// Declared locals (beyond the parameters), zero at entry.
    pub locals: u32,
    /// Highest operand stack height (from validation).
    pub max_height: u32,
}

/// All functions of one module.
#[derive(Debug, Default)]
pub(crate) struct Code {
    pub ops: Vec<Op>,
    pub targets: Vec<Target>,
    /// Indexed by defined-function index.
    pub funcs: Vec<FuncCode>,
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

pub(crate) fn translate(m: &Module) -> Result<Code, String> {
    let mut t = Translator { m, code: Code::default(), ctls: Vec::new(), fixups: Vec::new(), height: 0 };
    let total: usize = m.bodies.iter().map(|b| b.code.len()).sum();
    t.code.ops.try_reserve(total).map_err(|_| "out of memory translating code".to_string())?;
    for (i, body) in m.bodies.iter().enumerate() {
        let func = m.imported_funcs as usize + i;
        let ty = m.func_type(func as u32).ok_or("function without a type")?;
        let entry = u32::try_from(t.code.ops.len()).map_err(|_| "code too large")?;
        t.code.funcs.push(FuncCode {
            entry,
            params: ty.params.len() as u32,
            locals: body.local_count,
            max_height: body.max_operand_depth,
        });
        let mut r = Reader::new(&body.code, body.code_offset);
        t.function(ty.results.len() as u32, &mut r).map_err(|e| format!("translation failed at byte {}: {e}", r.offset()))?;
    }
    Ok(t.code)
}

pub(crate) struct Translator<'m> {
    pub m: &'m Module,
    pub code: Code,
    pub ctls: Vec<Ctl>,
    /// Pending forward branches of each open block, by depth.
    pub fixups: Vec<Vec<Fix>>,
    /// Static operand stack height (exact in reachable code).
    pub height: u32,
}

pub(crate) type R<T> = Result<T, String>;

fn e<T>(r: crate::error::Result<T>) -> R<T> {
    r.map_err(|e| e.message)
}

impl Translator<'_> {
    pub(crate) fn pc(&self) -> u32 {
        self.code.ops.len() as u32
    }

    pub(crate) fn emit(&mut self, op: Op) {
        self.code.ops.push(op);
    }

    pub(crate) fn push(&mut self, n: u32) {
        self.height = self.height.saturating_add(n);
    }

    pub(crate) fn pop(&mut self, n: u32) {
        self.height = self.height.saturating_sub(n);
    }

    pub(crate) fn push_ctl(&mut self, is_loop: bool, params: u32, results: u32) {
        self.pop(params);
        let depth = self.ctls.len();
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

    pub(crate) fn patch(&mut self, fix: Fix, to: u32) {
        match fix {
            Fix::Op(pc) => match self.code.ops.get_mut(pc as usize) {
                Some(Op::Br(t) | Op::BrIf(t)) => t.pc = to,
                Some(Op::BrUnless(x) | Op::Jump(x)) => *x = to,
                _ => {}
            },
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
                Ok((0, 1))
            }
            _ => {
                let x = e(r.s33())?;
                let ty = usize::try_from(x).ok().and_then(|i| self.m.types.get(i)).ok_or("bad block type")?;
                Ok((ty.params.len() as u32, ty.results.len() as u32))
            }
        }
    }

    pub(crate) fn func_arity(&self, ty: Option<&crate::types::FuncType>) -> R<(u32, u32)> {
        let ty = ty.ok_or("unknown function type")?;
        Ok((ty.params.len() as u32, ty.results.len() as u32))
    }

    fn function(&mut self, results: u32, r: &mut Reader) -> R<()> {
        self.ctls.clear();
        self.height = 0;
        self.push_ctl(false, 0, results);
        while !self.ctls.is_empty() {
            let op = e(r.u8())?;
            self.instruction(op, r, results)?;
        }
        Ok(())
    }
}
