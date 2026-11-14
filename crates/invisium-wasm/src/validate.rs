//! Function-body validation: the specification's algorithm (appendix "Validation
//! Algorithm") with an explicit operand stack and control stack, never recursion.

use std::collections::{HashMap, HashSet};

use crate::error::{Error, Result};
use crate::module::Module;
use crate::reader::Reader;
use crate::types::{valtype_from_byte, ValType};

/// An operand: `None` is the spec's `Unknown`, produced by popping in unreachable code.
pub(crate) type Slot = Option<ValType>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Func,
    Block,
    Loop,
    If,
    Else,
}

/// A control frame. Types are ids of interned type lists.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Frame {
    pub(crate) kind: Kind,
    pub(crate) params: u32,
    pub(crate) results: u32,
    pub(crate) height: usize,
    pub(crate) unreachable: bool,
}

/// The id of the empty type list.
pub(crate) const EMPTY: u32 = 0;

/// Operand (and control) stack bound during validation. Calls with up to `max_results` results can push
/// that many values per two bytes of code, so without it a body could grow the stack far
/// beyond its own size. Real code stays orders of magnitude below.
pub(crate) const MAX_OPERANDS: usize = 1_000_000;

pub(crate) struct Validator<'m> {
    pub(crate) m: &'m Module,
    pub(crate) refs: &'m [bool],
    /// Interned type lists, so label types compare in constant time.
    lists: Vec<Vec<ValType>>,
    /// (params, results) list ids of every type in the type section.
    type_ids: Vec<(u32, u32)>,
    /// List id of `[t]` for each value type.
    singles: HashMap<ValType, u32>,
    pub(crate) ops: Vec<Slot>,
    pub(crate) ctrls: Vec<Frame>,
    /// Parameters and declared locals as (exclusive end index, type) runs.
    pub(crate) locals: Vec<(u64, ValType)>,
    scratch: Vec<Slot>,
    seen: HashSet<u32>,
    max_ops: usize,
    max_ctrls: usize,
    /// Operand pushes and pops so far in this body, and the most it may spend.
    work: u64,
    budget: u64,
    /// Offset of the instruction being validated.
    pub(crate) at: usize,
    /// Offsets (from the body's code start) of each `drop` and untyped `select` whose
    /// operand is a `v128`, which the translator cannot tell from the bytes alone.
    pub(crate) wide: Vec<u32>,
    code_start: usize,
}

impl<'m> Validator<'m> {
    pub(crate) fn new(m: &'m Module, refs: &'m [bool]) -> Validator<'m> {
        let mut index: HashMap<Vec<ValType>, u32> = HashMap::new();
        let mut lists: Vec<Vec<ValType>> = Vec::new();
        let mut intern = |l: &[ValType]| -> u32 {
            if let Some(id) = index.get(l) {
                return *id;
            }
            let id = u32::try_from(lists.len()).unwrap_or(u32::MAX);
            lists.push(l.to_vec());
            index.insert(l.to_vec(), id);
            id
        };
        intern(&[]);
        let mut singles = HashMap::new();
        for t in [ValType::I32, ValType::I64, ValType::F32, ValType::F64, ValType::FuncRef, ValType::ExternRef, ValType::V128] {
            singles.insert(t, intern(&[t]));
        }
        let type_ids = m.types.iter().map(|t| (intern(&t.params), intern(&t.results))).collect();
        Validator {
            m,
            refs,
            lists,
            type_ids,
            singles,
            ops: Vec::new(),
            ctrls: Vec::new(),
            locals: Vec::new(),
            scratch: Vec::new(),
            seen: HashSet::new(),
            max_ops: 0,
            max_ctrls: 0,
            work: 0,
            budget: 0,
            at: 0,
            wide: Vec::new(),
            code_start: 0,
        }
    }

    /// Notes that the instruction being validated works on a `v128` operand.
    pub(crate) fn mark_wide(&mut self) {
        let rel = self.at.saturating_sub(self.code_start);
        self.wide.push(u32::try_from(rel).unwrap_or(u32::MAX));
    }

    pub(crate) fn mismatch(&self, what: &str) -> Error {
        Error::invalid(self.at, format!("type mismatch: {what}"))
    }

    pub(crate) fn single(&self, t: ValType) -> u32 {
        self.singles.get(&t).copied().unwrap_or(EMPTY)
    }

    fn list_len(&self, id: u32) -> usize {
        self.lists.get(id as usize).map_or(0, Vec::len)
    }

    fn list_at(&self, id: u32, i: usize) -> Option<ValType> {
        self.lists.get(id as usize).and_then(|l| l.get(i)).copied()
    }

    /// (params, results) ids of type `idx`.
    pub(crate) fn type_sig(&self, idx: u32) -> Result<(u32, u32)> {
        self.type_ids
            .get(idx as usize)
            .copied()
            .ok_or_else(|| Error::invalid(self.at, format!("unknown type {idx}")))
    }

    pub(crate) fn push(&mut self, t: Slot) {
        self.work += 1;
        self.ops.push(t);
        self.max_ops = self.max_ops.max(self.ops.len());
    }

    pub(crate) fn pop(&mut self) -> Result<Slot> {
        self.work += 1;
        let Some(frame) = self.ctrls.last() else {
            return Err(Error::malformed(self.at, "instruction after the function's end"));
        };
        if self.ops.len() <= frame.height {
            if frame.unreachable {
                return Ok(None);
            }
            return Err(self.mismatch("not enough operands"));
        }
        Ok(self.ops.pop().flatten())
    }

    pub(crate) fn pop_expect(&mut self, expect: ValType) -> Result<Slot> {
        let actual = self.pop()?;
        match actual {
            Some(t) if t != expect => Err(self.mismatch(&format!("expected {expect:?}, found {t:?}"))),
            _ => Ok(actual),
        }
    }

    pub(crate) fn pop_list(&mut self, id: u32) -> Result<()> {
        for i in (0..self.list_len(id)).rev() {
            // Below the frame in unreachable code every remaining pop yields Unknown.
            if self.ctrls.last().is_some_and(|f| f.unreachable && self.ops.len() <= f.height) {
                return Ok(());
            }
            if let Some(t) = self.list_at(id, i) {
                self.pop_expect(t)?;
            }
        }
        Ok(())
    }

    pub(crate) fn push_list(&mut self, id: u32) {
        for i in 0..self.list_len(id) {
            let t = self.list_at(id, i);
            self.push(t);
        }
    }

    /// The spec's `push_vals(pop_vals(types))`: checks without changing what is on the stack.
    fn check_list_keep(&mut self, id: u32) -> Result<()> {
        let mut scratch = std::mem::take(&mut self.scratch);
        scratch.clear();
        let mut result = Ok(());
        for i in (0..self.list_len(id)).rev() {
            if let Some(t) = self.list_at(id, i) {
                match self.pop_expect(t) {
                    Ok(v) => scratch.push(v),
                    Err(e) => {
                        result = Err(e);
                        break;
                    }
                }
            }
        }
        if result.is_ok() {
            for v in scratch.iter().rev() {
                self.push(*v);
            }
        }
        self.scratch = scratch;
        result
    }

    pub(crate) fn push_ctrl(&mut self, kind: Kind, params: u32, results: u32) {
        self.ctrls.push(Frame { kind, params, results, height: self.ops.len(), unreachable: false });
        self.max_ctrls = self.max_ctrls.max(self.ctrls.len());
        self.push_list(params);
    }

    pub(crate) fn pop_ctrl(&mut self) -> Result<Frame> {
        let frame = *self
            .ctrls
            .last()
            .ok_or_else(|| Error::malformed(self.at, "end without a block"))?;
        self.pop_list(frame.results)?;
        if self.ops.len() != frame.height {
            return Err(self.mismatch("values remain on the stack at the end of a block"));
        }
        self.ctrls.pop();
        Ok(frame)
    }

    pub(crate) fn set_unreachable(&mut self) {
        if let Some(frame) = self.ctrls.last_mut() {
            self.ops.truncate(frame.height);
            frame.unreachable = true;
        }
    }

    /// The types a branch to label `l` carries (spec: `label_types`).
    pub(crate) fn label(&self, l: u32) -> Result<u32> {
        let depth = self.ctrls.len();
        let frame = (l as usize)
            .checked_add(1)
            .and_then(|k| depth.checked_sub(k))
            .and_then(|i| self.ctrls.get(i))
            .ok_or_else(|| Error::invalid(self.at, format!("unknown label {l}")))?;
        Ok(if frame.kind == Kind::Loop { frame.params } else { frame.results })
    }

    /// A block type: (params, results) list ids (binary format 5.4.1).
    pub(crate) fn block_type(&mut self, r: &mut Reader) -> Result<(u32, u32)> {
        let at = r.offset();
        match r.peek() {
            Some(0x40) => {
                r.u8()?;
                Ok((EMPTY, EMPTY))
            }
            Some(b) if b & 0xC0 == 0x40 => {
                r.u8()?;
                let t = valtype_from_byte(b, at)?;
                Ok((EMPTY, self.single(t)))
            }
            _ => {
                let x = r.s33()?;
                let idx = u32::try_from(x).map_err(|_| Error::malformed(at, "malformed block type"))?;
                self.type_ids
                    .get(idx as usize)
                    .copied()
                    .ok_or_else(|| Error::invalid(at, format!("unknown type {idx}")))
            }
        }
    }

    /// `br_table`: every label has the default's arity and accepts the operands (spec
    /// appendix). Each distinct label type list is checked once, which is the same result
    /// because checking restores the stack.
    pub(crate) fn br_table(&mut self, r: &mut Reader) -> Result<()> {
        self.pop_expect(ValType::I32)?;
        let n = r.count(1, u32::MAX, "br_table labels")?;
        let mut probe = r.clone();
        for _ in 0..n {
            probe.u32()?;
        }
        let default = self.label(probe.u32()?)?;
        let arity = self.list_len(default);
        let mut seen = std::mem::take(&mut self.seen);
        seen.clear();
        let mut result = Ok(());
        for _ in 0..n {
            let l = match r.u32().and_then(|l| self.label(l)) {
                Ok(l) => l,
                Err(e) => {
                    result = Err(e);
                    break;
                }
            };
            if self.list_len(l) != arity {
                result = Err(self.mismatch("br_table labels have different arities"));
                break;
            }
            if seen.insert(l) {
                if let Err(e) = self.check_list_keep(l) {
                    result = Err(e);
                    break;
                }
            }
        }
        self.seen = seen;
        result?;
        r.u32()?;
        self.pop_list(default)?;
        self.set_unreachable();
        Ok(())
    }

    /// Validates one body; `r` starts after the local declarations. Returns the highest
    /// operand stack height and control depth seen.
    pub(crate) fn validate(&mut self, func: u32, declared: &[(u32, ValType)], r: &mut Reader) -> Result<(u32, u32)> {
        self.at = r.offset();
        self.code_start = r.offset();
        self.wide.clear();
        let ty = self.m.func_types.get(func as usize).copied().unwrap_or(0);
        let (params, results) = self.type_sig(ty)?;
        self.locals.clear();
        let mut end: u64 = 0;
        for i in 0..self.list_len(params) {
            if let Some(t) = self.list_at(params, i) {
                end += 1;
                self.locals.push((end, t));
            }
        }
        for &(k, t) in declared {
            end = end.saturating_add(u64::from(k));
            self.locals.push((end, t));
        }
        self.ops.clear();
        self.ctrls.clear();
        self.max_ops = 0;
        self.max_ctrls = 0;
        self.work = 0;
        // Block types with many values make each branch cost many stack steps for two
        // bytes of code; this budget keeps validation time linear in the body size.
        self.budget = 64u64.saturating_mul(r.remaining() as u64).saturating_add(1_000_000);
        self.push_ctrl(Kind::Func, EMPTY, results);
        while !self.ctrls.is_empty() {
            self.at = r.offset();
            let op = r.u8()?;
            self.instruction(op, r)?;
            if self.ops.len() > MAX_OPERANDS || self.ctrls.len() > MAX_OPERANDS {
                return Err(Error::limit(self.at, format!("operand or control stack deeper than {MAX_OPERANDS}")));
            }
            if self.work > self.budget {
                return Err(Error::limit(self.at, "validation work over 64 steps per body byte"));
            }
        }
        let ops = u32::try_from(self.max_ops).unwrap_or(u32::MAX);
        let ctrls = u32::try_from(self.max_ctrls).unwrap_or(u32::MAX);
        Ok((ops, ctrls))
    }
}
