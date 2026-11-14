//! The bytecode dispatch loop (hot operations). Less frequent ops live in `interp_slow.rs`.

use crate::bytecode::Op;
use crate::ops::number_op;
use crate::runtime::*;
use crate::value::*;

impl Runtime {
    #[inline]
    pub(crate) fn pop(&mut self) -> Value {
        self.stack.pop().unwrap_or(Value::Undefined)
    }

    #[inline]
    pub(crate) fn peek(&self, n: usize) -> Value {
        let l = self.stack.len();
        if n < l { self.stack[l - 1 - n] } else { Value::Undefined }
    }

    pub(crate) fn env_at(&self, mut env: Option<EnvId>, hops: u32) -> Option<EnvId> {
        for _ in 0..hops {
            env = env.and_then(|e| self.env(e)).and_then(|e| e.parent);
        }
        env
    }

    pub(crate) fn tdz_error(&mut self) -> Exc {
        self.reference_error("Cannot access variable before initialization")
    }


    #[inline]
    fn replace2(&mut self, v: Value) {
        self.stack.pop();
        match self.stack.last_mut() {
            Some(top) => *top = v,
            None => self.stack.push(v),
        }
    }

    /// `typeof v` as a predefined atom (no interning per use).
    #[inline]
    pub(crate) fn typeof_atom(&self, v: Value) -> Atom {
        match v {
            Value::Undefined => A_UNDEFINED,
            Value::Null => A_OBJECT,
            Value::Bool(_) => A_BOOLEAN,
            Value::Number(_) => A_NUMBER,
            Value::String(_) => A_STRING,
            Value::Symbol(_) => A_SYMBOL,
            Value::BigInt(_) => A_BIGINT,
            Value::Object(o) => {
                if self.is_callable_obj(o) {
                    A_FUNCTION
                } else {
                    A_OBJECT
                }
            }
        }
    }

    /// The relational / strict-equality comparison of a `CMP_*` code, for any operands.
    fn compare_code(&mut self, c: u8, a: Value, b: Value) -> JsResult<bool> {
        use crate::bytecode::*;
        Ok(match c {
            CMP_LT => self.less_than(a, b, true)? == Some(true),
            CMP_GT => self.less_than(b, a, false)? == Some(true),
            CMP_LE => self.less_than(b, a, false)? == Some(false),
            CMP_GE => self.less_than(a, b, true)? == Some(false),
            CMP_SEQ => self.strict_equals(a, b),
            _ => !self.strict_equals(a, b),
        })
    }

    /// Executes the top frame until it returns or a call switches frames.
    /// Ok(Some(v)) = the entry frame returned `v`; Ok(None) = continue with the new top frame.
    pub(crate) fn exec(&mut self, entry: usize) -> JsResult<Option<Value>> {
        // calls and returns between script frames switch frames here, without leaving
        'frame: loop {
            let fi = self.frames.len() - 1;
            let code = self.frames[fi].code.clone();
            let atoms = &code.atoms;
            let lb = self.frames[fi].locals_base as usize;
            let strict = code.strict;
            let ops: &[Op] = &code.ops;
            let ics = code.ics();
            let atom = |n: u32| atoms.get(n as usize).copied().unwrap_or(A_EMPTY);
            // The program counter lives in a local; the frame's copy is written back (`sync!`)
            // before anything that can observe it: errors, calls, safepoints, the rarer ops.
            let mut pc = self.frames[fi].pc as usize;
            macro_rules! sync {
                () => {
                    self.frames[fi].pc = pc as u32
                };
            }
            loop {
                let Some(&op) = ops.get(pc) else {
                    sync!();
                    return self.coro_return(Value::Undefined, entry);
                };
                pc += 1;
                match op {
                    Op::Debugger => {}
                    Op::Undef => self.stack.push(Value::Undefined),
                    Op::Null => self.stack.push(Value::Null),
                    Op::True => self.stack.push(Value::Bool(true)),
                    Op::False => self.stack.push(Value::Bool(false)),
                    Op::Num(n) => self.stack.push(Value::Number(n)),
                    Op::Str(n) => self.stack.push(Value::String(StrId::from_atom(atom(n)))),
                    Op::Pop => {
                        self.stack.pop();
                    }
                    Op::Dup => {
                        let v = self.peek(0);
                        self.stack.push(v);
                    }
                    Op::Dup2 => {
                        let (a, b) = (self.peek(1), self.peek(0));
                        self.stack.push(a);
                        self.stack.push(b);
                    }
                    Op::Swap => {
                        let l = self.stack.len();
                        if l >= 2 {
                            self.stack.swap(l - 1, l - 2);
                        }
                    }
                    Op::Rot(n) => {
                        let l = self.stack.len();
                        let n = n as usize;
                        if n >= 1 && l >= n {
                            let v = self.pop();
                            self.stack.insert(l - n, v);
                        }
                    }
                    Op::GetLocal(i) => match self.locals.get(lb + i as usize).copied().flatten() {
                        Some(v) => self.stack.push(v),
                        None => {
                            sync!();
                            return Err(self.tdz_error());
                        }
                    },
                    Op::PutLocal(i) => {
                        let v = self.pop();
                        match self.locals.get_mut(lb + i as usize) {
                            Some(slot @ Some(_)) => *slot = Some(v),
                            _ => {
                                sync!();
                                return Err(self.tdz_error());
                            }
                        }
                    }
                    Op::InitLocal(i) => {
                        let v = self.pop();
                        if let Some(slot) = self.locals.get_mut(lb + i as usize) {
                            *slot = Some(v);
                        }
                    }
                    Op::ClearLocal(i) => {
                        if let Some(slot) = self.locals.get_mut(lb + i as usize) {
                            *slot = None;
                        }
                    }
                    Op::GetEnv(h, s) => {
                        let e = self.env_at(self.frames[fi].env, h);
                        match e.and_then(|e| self.env(e)).and_then(|e| e.slots.get(s as usize).copied().flatten()) {
                            Some(v) => self.stack.push(v),
                            None => {
                                sync!();
                                return Err(self.tdz_error());
                            }
                        }
                    }
                    Op::PutEnv(h, s) | Op::InitEnv(h, s) => {
                        let v = self.pop();
                        let init = matches!(op, Op::InitEnv(..));
                        let e = self.env_at(self.frames[fi].env, h);
                        let mut ok = false;
                        if let Some(env) = e.and_then(|e| self.env_mut(e)) {
                            if let Some(slot) = env.slots.get_mut(s as usize) {
                                if init || slot.is_some() {
                                    *slot = Some(v);
                                    ok = true;
                                }
                            }
                        }
                        if !ok {
                            sync!();
                            return Err(self.tdz_error());
                        }
                    }
                    Op::PushEnv(n) => {
                        let parent = self.frames[fi].env;
                        let e = self.alloc_env(parent, n);
                        self.frames[fi].env = Some(e);
                    }
                    Op::PopEnv => {
                        let cur = self.frames[fi].env;
                        self.frames[fi].env = cur.and_then(|e| self.env(e)).and_then(|e| e.parent);
                    }
                    Op::CopyEnv => {
                        if let Some(cur) = self.frames[fi].env {
                            let (parent, slots) = match self.env(cur) {
                                Some(e) => (e.parent, e.slots.clone()),
                                None => (None, Vec::new()),
                            };
                            let e = self.alloc_env(parent, 0);
                            if let Some(env) = self.env_mut(e) {
                                env.slots = slots;
                            }
                            self.frames[fi].env = Some(e);
                        }
                    }
                    Op::GetProp(n) | Op::GetPropKeep(n) => {
                        let o = self.peek(0);
                        let k = PropKey::Str(atom(n));
                        let slot = ics.get(pc - 1);
                        let base = self.lookup_base(o);
                        let hit = match (base, slot) {
                            (Some(b), Some(c)) => self.ic_get2(b, k, c.get()),
                            _ => None,
                        };
                        let hit = if hit.is_none() && n_is_length(k) { self.length_fast(o) } else { hit };
                        let v = match hit {
                            Some(v) => v,
                            None => {
                                sync!();
                                let v = self.get_prop(o, k)?;
                                if let (Some(b), Some(c)) = (base, slot) {
                                    if c.get() != crate::ic::MEGA {
                                        c.set(Runtime::ic_refill2(c.get(), self.ic_find(b, k)));
                                    }
                                }
                                v
                            }
                        };
                        if matches!(op, Op::GetProp(_)) {
                            if let Some(top) = self.stack.last_mut() {
                                *top = v;
                            }
                        } else {
                            self.stack.push(v);
                        }
                    }
                    Op::PutProp(n) => {
                        let (o, v) = (self.peek(1), self.peek(0));
                        let k = PropKey::Str(atom(n));
                        let slot = ics.get(pc - 1);
                        let done = match (o, slot) {
                            (Value::Object(oid), Some(c)) => self.ic_put2(oid, k, v, c.get()),
                            _ => false,
                        };
                        let done = done || matches!(o, Value::Object(oid) if self.try_add_own(oid, k, v));
                        if !done {
                            sync!();
                            let ok = self.set_prop(o, k, v, o)?;
                            if let (Value::Object(oid), Some(c)) = (o, slot) {
                                if c.get() != crate::ic::MEGA {
                                    c.set(Runtime::ic_refill2(c.get(), self.ic_find_own(oid, k)));
                                }
                            }
                            if !ok && strict {
                                let name = self.key_rust(k);
                                return Err(self.type_error(&format!("Cannot assign to read only property '{}' of object", name)));
                            }
                        }
                        self.replace2(v);
                    }
                    Op::GetElem | Op::GetElemKeep => {
                        let (o, k) = (self.peek(1), self.peek(0));
                        let hit = match (o, k) {
                            (Value::Object(oid), Value::Number(n)) => self.elem_get_fast(oid, n),
                            _ => None,
                        };
                        let v = match hit {
                            Some(v) => v,
                            None => {
                                sync!();
                                self.get_elem(o, k)?
                            }
                        };
                        if op == Op::GetElem {
                            self.replace2(v);
                        } else if let Some(top) = self.stack.last_mut() {
                            *top = v;
                        }
                    }
                    Op::PutElem => {
                        let (o, k, v) = (self.peek(2), self.peek(1), self.peek(0));
                        let done = match (o, k) {
                            (Value::Object(oid), Value::Number(n)) => self.elem_put_fast(oid, n, v),
                            _ => false,
                        };
                        if !done {
                            sync!();
                            let ok = self.put_elem(o, k, v)?;
                            if !ok && strict {
                                return Err(self.type_error("Cannot assign to read only property of object"));
                            }
                        }
                        let l = self.stack.len().saturating_sub(3);
                        // an assignment statement: `PutElem Pop` leaves nothing
                        if matches!(ops.get(pc), Some(Op::Pop)) {
                            pc += 1;
                            self.stack.truncate(l);
                        } else {
                            self.stack.truncate(l);
                            self.stack.push(v);
                        }
                    }
                    Op::ToPropertyKey => {
                        if !key_ready(self.peek(0)) {
                            sync!();
                            if self.exec_slow(op, fi, atoms, strict)? {
                                continue 'frame;
                            }
                            pc = self.frames[fi].pc as usize;
                        }
                    }
                    Op::Add => {
                        let v = match (self.peek(1), self.peek(0)) {
                            (Value::Number(x), Value::Number(y)) => Value::Number(x + y),
                            (a, b) => {
                                sync!();
                                self.add(a, b)?
                            }
                        };
                        self.replace2(v);
                    }
                    Op::Sub | Op::Mul | Op::Div | Op::Mod | Op::Exp | Op::Shl | Op::Shr | Op::UShr | Op::BitAnd | Op::BitOr | Op::BitXor => {
                        let v = match (self.peek(1), self.peek(0)) {
                            (Value::Number(x), Value::Number(y)) => Value::Number(match op {
                                Op::Sub => x - y,
                                Op::Mul => x * y,
                                Op::Div => x / y,
                                Op::Mod => number_op(Op::Mod, x, y),
                                Op::BitAnd => number_op(Op::BitAnd, x, y),
                                Op::BitOr => number_op(Op::BitOr, x, y),
                                _ => number_op(op, x, y),
                            }),
                            // conversions, and BigInt arithmetic
                            (a, b) => {
                                sync!();
                                self.numeric_binary(op, a, b)?
                            }
                        };
                        self.replace2(v);
                    }
                    Op::Lt | Op::Gt | Op::Le | Op::Ge => {
                        let (a, b) = (self.peek(1), self.peek(0));
                        let r = if let (Value::Number(x), Value::Number(y)) = (a, b) {
                            match op {
                                Op::Lt => x < y,
                                Op::Gt => x > y,
                                Op::Le => x <= y,
                                _ => x >= y,
                            }
                        } else {
                            sync!();
                            match op {
                                Op::Lt => self.less_than(a, b, true)? == Some(true),
                                Op::Gt => self.less_than(b, a, false)? == Some(true),
                                Op::Le => self.less_than(b, a, false)? == Some(false),
                                _ => self.less_than(a, b, true)? == Some(false),
                            }
                        };
                        self.replace2(Value::Bool(r));
                    }
                    Op::StrictEq | Op::StrictNe => {
                        let r = self.strict_equals(self.peek(1), self.peek(0));
                        self.replace2(Value::Bool(r == (op == Op::StrictEq)));
                    }
                    Op::Eq | Op::Ne => {
                        sync!();
                        let r = self.loose_equals(self.peek(1), self.peek(0))?;
                        self.replace2(Value::Bool(r == (op == Op::Eq)));
                    }
                    Op::ToStr => {
                        match self.to_str_quick(self.peek(0)) {
                            Some(s) => {
                                if let Some(t) = self.stack.last_mut() {
                                    *t = Value::String(s);
                                }
                            }
                            None => {
                                sync!();
                                if self.exec_slow(op, fi, atoms, strict)? {
                                    continue 'frame;
                                }
                                pc = self.frames[fi].pc as usize;
                            }
                        }
                    }
                    Op::IterNext(t) => match self.array_iter_fast(self.peek(0)) {
                        Some(Some(v)) => self.stack.push(v),
                        Some(None) => pc = t as usize,
                        None => {
                            sync!();
                            if self.exec_slow(op, fi, atoms, strict)? {
                                continue 'frame;
                            }
                            pc = self.frames[fi].pc as usize;
                        }
                    },
                    Op::IterNextOrUndef => match self.array_iter_fast(self.peek(0)) {
                        Some(v) => self.stack.push(v.unwrap_or(Value::Undefined)),
                        None => {
                            sync!();
                            if self.exec_slow(op, fi, atoms, strict)? {
                                continue 'frame;
                            }
                            pc = self.frames[fi].pc as usize;
                        }
                    },
                    Op::TypeOf => {
                        let a = self.typeof_atom(self.peek(0));
                        if let Some(top) = self.stack.last_mut() {
                            *top = Value::String(StrId::from_atom(a));
                        }
                    }
                    Op::Not => {
                        let v = self.pop();
                        let t = self.truthy(v);
                        self.stack.push(Value::Bool(!t));
                    }
                    Op::Inc | Op::Dec => {
                        let d = if op == Op::Inc { 1.0 } else { -1.0 };
                        let v = match self.peek(0) {
                            Value::Number(n) => Value::Number(n + d),
                            other => {
                                sync!();
                                self.numeric_unary(op, other)?
                            }
                        };
                        if let Some(top) = self.stack.last_mut() {
                            *top = v;
                        }
                    }
                    Op::ToNumeric => {
                        if !matches!(self.peek(0), Value::Number(_)) {
                            sync!();
                            let n = self.to_numeric(self.peek(0))?;
                            if let Some(top) = self.stack.last_mut() {
                                *top = n;
                            }
                        }
                    }
                    Op::Jump(t) => {
                        if (t as usize) < pc {
                            sync!();
                            self.safepoint()?;
                        }
                        pc = t as usize;
                    }
                    Op::JumpIfFalse(t) | Op::JumpIfTrue(t) => {
                        let v = self.pop();
                        let b = match v {
                            Value::Bool(b) => b,
                            v => self.truthy(v),
                        };
                        if b == matches!(op, Op::JumpIfTrue(_)) {
                            if (t as usize) < pc {
                                sync!();
                                self.safepoint()?;
                            }
                            pc = t as usize;
                        }
                    }
                    Op::AndJump(t) | Op::OrJump(t) => {
                        let jump = self.truthy(self.peek(0)) == matches!(op, Op::OrJump(_));
                        if jump {
                            pc = t as usize;
                        } else {
                            self.stack.pop();
                        }
                    }
                    Op::NullishJump(t) => {
                        if self.peek(0).is_nullish() {
                            self.stack.pop();
                        } else {
                            pc = t as usize;
                        }
                    }
                    Op::OptJump(t, n) => {
                        if self.peek(0).is_nullish() {
                            let l = self.stack.len();
                            self.stack.truncate(l.saturating_sub(n as usize));
                            pc = t as usize;
                        }
                    }
                    Op::Call(n) | Op::CallMethod(n) => {
                        sync!();
                        let method = matches!(op, Op::CallMethod(_));
                        let len = self.stack.len();
                        let fpos = len.saturating_sub(n as usize + 1);
                        let f = self.stack.get(fpos).copied().unwrap_or(Value::Undefined);
                        let (this, ret_sp) = if method { (self.stack.get(fpos.saturating_sub(1)).copied().unwrap_or(Value::Undefined), fpos.saturating_sub(1)) } else { (Value::Undefined, fpos) };
                        if self.invoke(f, this, fpos + 1, ret_sp)? {
                            continue 'frame;
                        }
                        pc = self.frames[fi].pc as usize;
                    }
                    Op::New(n) => {
                        sync!();
                        let fpos = self.stack.len().saturating_sub(n as usize + 1);
                        if self.op_new(fpos)? {
                            continue 'frame;
                        }
                        pc = self.frames[fi].pc as usize;
                    }
                    Op::Return => {
                        let v = self.pop();
                        if self.frames[fi].coro.is_some() {
                            sync!();
                            return self.coro_return(v, entry);
                        }
                        match self.pop_frame(v, entry) {
                            Some(v) => return Ok(Some(v)),
                            None => continue 'frame,
                        }
                    }
                    Op::GenStart => {
                        sync!();
                        let g = self.make_generator_from_top()?;
                        return Ok(self.after_pop(g, entry));
                    }
                    Op::Yield | Op::YieldDelegate | Op::Await => {
                        sync!();
                        if let Some(r) = self.op_suspend(op, fi, entry)? {
                            return Ok(r);
                        }
                        pc = self.frames[fi].pc as usize;
                    }
                    Op::Closure(i) => {
                        let Some(child) = code.child(i as usize) else {
                            sync!();
                            return Err(self.type_error("invalid closure"));
                        };
                        let f = self.make_closure(child);
                        self.stack.push(Value::Object(f));
                    }
                    Op::GetArg(i) => {
                        let f = &self.frames[fi];
                        let v = if i < f.argc { self.stack.get(f.args_base as usize + i as usize).copied().unwrap_or(Value::Undefined) } else { Value::Undefined };
                        self.stack.push(v);
                    }
                    Op::GetGlobal(n) => {
                        let a = atom(n);
                        let slot = ics.get(pc - 1);
                        let v = match slot.and_then(|c| self.global_ic_get(a, c.get())) {
                            Some(v) => v,
                            None => {
                                sync!();
                                let (v, h) = self.get_global_hint(a, false)?;
                                if let Some(c) = slot {
                                    c.set(h);
                                }
                                v
                            }
                        };
                        self.stack.push(v);
                    }
                    Op::PutGlobal(n) => {
                        let a = atom(n);
                        let v = self.pop();
                        let slot = ics.get(pc - 1);
                        if !slot.is_some_and(|c| self.global_ic_put(a, v, c.get())) {
                            sync!();
                            self.put_global(a, v, strict)?;
                            if let Some(c) = slot {
                                c.set(self.global_ic_find(a, true));
                            }
                        }
                    }
                    Op::LoadThis => {
                        let t = self.frames[fi].this;
                        self.stack.push(t);
                    }
                    Op::NewObject => {
                        let o = self.plain_object();
                        self.stack.push(Value::Object(o));
                    }
                    Op::DefineProp(n) => {
                        let v = self.pop();
                        if let Value::Object(o) = self.peek(0) {
                            let k = PropKey::Str(atom(n));
                            if !self.try_define_new(o, k, v) {
                                self.define_value(o, k, v, DEFAULT_FLAGS);
                            }
                        }
                    }
                    Op::SetLocalPop(i) => {
                        // `Dup PutLocal(i) Pop`
                        let idx = lb + i as usize;
                        if !self.stack.is_empty() && matches!(self.locals.get(idx), Some(Some(_))) {
                            let v = self.pop();
                            self.locals[idx] = Some(v);
                            pc += 2;
                        } else {
                            let v = self.peek(0);
                            self.stack.push(v);
                        }
                    }
                    Op::IncLocalStmt(i, inc) => {
                        // `GetLocal(i) ToNumeric Dup Inc|Dec PutLocal(i) Pop`
                        let idx = lb + i as usize;
                        match self.locals.get(idx).copied().flatten() {
                            Some(Value::Number(n)) => {
                                self.locals[idx] = Some(Value::Number(if inc { n + 1.0 } else { n - 1.0 }));
                                pc += 5;
                            }
                            Some(v) => self.stack.push(v),
                            None => {
                                sync!();
                                return Err(self.tdz_error());
                            }
                        }
                    }
                    Op::CmpJumpFalse(c, t) => {
                        // `<comparison> JumpIfFalse(t)`
                        use crate::bytecode::*;
                        let (a, b) = (self.peek(1), self.peek(0));
                        let fast = match (a, b) {
                            _ if c >= CMP_SEQ => Some(self.strict_equals(a, b) == (c == CMP_SEQ)),
                            (Value::Number(x), Value::Number(y)) => Some(match c {
                                CMP_LT => x < y,
                                CMP_GT => x > y,
                                CMP_LE => x <= y,
                                _ => x >= y,
                            }),
                            _ => None,
                        };
                        match fast {
                            Some(r) => {
                                self.stack.pop();
                                self.stack.pop();
                                pc += 1;
                                if !r {
                                    if (t as usize) < pc {
                                        sync!();
                                        self.safepoint()?;
                                    }
                                    pc = t as usize;
                                }
                            }
                            None => {
                                sync!();
                                let r = self.compare_code(c, a, b)?;
                                self.replace2(Value::Bool(r));
                            }
                        }
                    }
                    Op::LocLocBin(a, _) | Op::LocNumBin(a) | Op::LocLocCmpJump(_, a, _, _) | Op::LocNumCmpJump(_, a, _) => {
                        // GetLocal(a) followed by a second operand (a local or a constant) and
                        // a Number operator or a compare-and-branch
                        let Some(x) = self.locals.get(lb + a as usize).copied().flatten() else {
                            sync!();
                            return Err(self.tdz_error());
                        };
                        let y = match op {
                            Op::LocLocBin(_, b) | Op::LocLocCmpJump(_, _, b, _) => self.locals.get(lb + b as usize).copied().flatten(),
                            _ => match ops.get(pc) {
                                Some(&Op::Num(k) | &Op::NumBin(k)) => Some(Value::Number(k)),
                                _ => None,
                            },
                        };
                        match (x, y) {
                            (Value::Number(x), Some(Value::Number(y))) => match op {
                                Op::LocLocCmpJump(c, _, _, t) | Op::LocNumCmpJump(c, _, t) => {
                                    if num_cmp(c, x, y) {
                                        pc += 3;
                                    } else {
                                        if (t as usize) < pc {
                                            sync!();
                                            self.safepoint()?;
                                        }
                                        pc = t as usize;
                                    }
                                }
                                _ => {
                                    let bop = bin_at(ops, pc + 1);
                                    self.stack.push(Value::Number(number_op(bop, x, y)));
                                    pc += 2;
                                }
                            },
                            _ => self.stack.push(x),
                        }
                    }
                    Op::LocGetProp(_, n, keep) | Op::ThisGetProp(n, keep) => {
                        // the receiver, then (on an inline-cache hit) the property read of the
                        // `GetProp`/`GetPropKeep` that follows, through that op's own slot
                        let o = match op {
                            Op::LocGetProp(a, ..) => match self.locals.get(lb + a as usize).copied().flatten() {
                                Some(v) => v,
                                None => {
                                    sync!();
                                    return Err(self.tdz_error());
                                }
                            },
                            _ => self.frames[fi].this,
                        };
                        let hit = match (self.lookup_base(o), ics.get(pc)) {
                            (Some(b), Some(c)) => self.ic_get2(b, PropKey::Str(atom(n)), c.get()),
                            _ => None,
                        };
                        let hit = if hit.is_none() && atom(n) == A_LENGTH { self.length_fast(o) } else { hit };
                        match hit {
                            Some(v) if keep => {
                                self.stack.push(o);
                                self.stack.push(v);
                                pc += 1;
                            }
                            Some(v) => {
                                self.stack.push(v);
                                pc += 1;
                            }
                            None => self.stack.push(o),
                        }
                    }
                    Op::ArgInit(l, a) => {
                        // a run of `GetArg InitLocal` pairs (a function's parameter prologue)
                        let (args_base, argc) = (self.frames[fi].args_base as usize, self.frames[fi].argc);
                        let (mut l, mut a) = (l, a);
                        loop {
                            let v = if a < argc { self.stack.get(args_base + a as usize).copied().unwrap_or(Value::Undefined) } else { Value::Undefined };
                            if let Some(slot) = self.locals.get_mut(lb + l as usize) {
                                *slot = Some(v);
                            }
                            pc += 1;
                            match ops.get(pc) {
                                Some(&Op::ArgInit(l2, a2)) => {
                                    pc += 1;
                                    (l, a) = (l2, a2);
                                }
                                _ => break,
                            }
                        }
                    }
                    Op::LocLocElem(a, b) => {
                        let Some(x) = self.locals.get(lb + a as usize).copied().flatten() else {
                            sync!();
                            return Err(self.tdz_error());
                        };
                        let hit = match (x, self.locals.get(lb + b as usize).copied().flatten()) {
                            (Value::Object(oid), Some(Value::Number(n))) => self.elem_get_fast(oid, n),
                            _ => None,
                        };
                        match hit {
                            Some(v) => {
                                self.stack.push(v);
                                pc += 2;
                            }
                            None => self.stack.push(x),
                        }
                    }
                    Op::BinSetLocal(c, l) => {
                        let bop = crate::peephole::BIN_OPS.get(c as usize).copied().unwrap_or(Op::Add);
                        let (a, b) = (self.peek(1), self.peek(0));
                        let idx = lb + l as usize;
                        match (a, b) {
                            (Value::Number(x), Value::Number(y)) if self.stack.len() >= 2 && matches!(self.locals.get(idx), Some(Some(_))) => {
                                self.locals[idx] = Some(Value::Number(number_op(bop, x, y)));
                                let l2 = self.stack.len() - 2;
                                self.stack.truncate(l2);
                                pc += 3;
                            }
                            (Value::Number(x), Value::Number(y)) => self.replace2(Value::Number(number_op(bop, x, y))),
                            _ => {
                                sync!();
                                let v = if bop == Op::Add { self.add(a, b)? } else { self.numeric_binary(bop, a, b)? };
                                self.replace2(v);
                            }
                        }
                    }
                    Op::LocBin(b) => {
                        // GetLocal(b) BIN with the left operand on the stack
                        let Some(y) = self.locals.get(lb + b as usize).copied().flatten() else {
                            sync!();
                            return Err(self.tdz_error());
                        };
                        match (self.peek(0), y) {
                            (Value::Number(x), Value::Number(y)) => {
                                let bop = bin_at(ops, pc);
                                if let Some(top) = self.stack.last_mut() {
                                    *top = Value::Number(number_op(bop, x, y));
                                }
                                pc += 1;
                            }
                            _ => self.stack.push(y),
                        }
                    }
                    Op::NumBin(y) => match self.peek(0) {
                        Value::Number(x) => {
                            let bop = bin_at(ops, pc);
                            if let Some(top) = self.stack.last_mut() {
                                *top = Value::Number(number_op(bop, x, y));
                            }
                            pc += 1;
                        }
                        _ => self.stack.push(Value::Number(y)),
                    },
                    other => {
                        sync!();
                        if self.exec_slow(other, fi, atoms, strict)? {
                            continue 'frame;
                        }
                        pc = self.frames[fi].pc as usize;
                    }
                }
            }
        }
    }

    /// `o[n]` answered from the element storage alone: a present element of a dense array, or
    /// any Number key of a non-BigInt typed array (an integer index inside the window reads the
    /// element, every other Number key is no element: undefined). None = take `get_elem`.
    #[inline(always)]
    pub(crate) fn elem_get_fast(&self, oid: ObjId, n: f64) -> Option<Value> {
        // `n as usize` saturates (negatives and NaN give 0), so the round trip holds exactly
        // for the integer indices, -0 included
        let i = n as usize;
        let index = i as f64 == n;
        match &self.obj(oid).kind {
            ObjKind::Array(items) => match items.get(if index { i } else { usize::MAX }) {
                Some(Some(v)) => Some(*v),
                _ => None,
            },
            ObjKind::TypedArray(vd) if !vd.kind.is_big() => {
                let r = if index { self.view_elem_get(*vd, i) } else { None };
                Some(r.map_or(Value::Undefined, Value::Number))
            }
            _ => None,
        }
    }

    /// `o[n] = v` into the element storage alone: an existing element of a dense array with no
    /// integrity level, or a Number into a non-BigInt typed array (a key that is not an index
    /// inside the window drops the write). False = nothing done, take `put_elem`.
    #[inline(always)]
    pub(crate) fn elem_put_fast(&mut self, oid: ObjId, n: f64, v: Value) -> bool {
        let i = n as usize;
        let index = i as f64 == n;
        let obj = self.obj_mut(oid);
        let open = obj.integrity == 0;
        match &mut obj.kind {
            ObjKind::Array(items) if open && index => match items.get_mut(i) {
                Some(slot @ Some(_)) => {
                    *slot = Some(v);
                    true
                }
                _ => false,
            },
            ObjKind::TypedArray(vd) if !vd.kind.is_big() => {
                let Value::Number(x) = v else { return false };
                let vd = *vd;
                if index {
                    self.view_elem_put(vd, i, x);
                }
                true
            }
            _ => false,
        }
    }

    pub(crate) fn get_elem(&mut self, o: Value, k: Value) -> JsResult<Value> {
        if let (Value::Object(oid), Value::Number(n)) = (o, k) {
            if let Some(v) = self.elem_get_fast(oid, n) {
                return Ok(v);
            }
            if let ObjKind::TypedArray(vd) = self.obj(oid).kind {
                // every numeric key is an element or nothing: no property key is built
                let index = n >= 0.0 && n.fract() == 0.0 && n < 9007199254740992.0;
                if vd.kind.is_big() {
                    let hit = if index { self.typed_value(oid, n as usize) } else { None };
                    return Ok(hit.unwrap_or(Value::Undefined));
                }
                let hit = if index { self.typed_get(oid, n as usize) } else { None };
                return Ok(hit.map(Value::Number).unwrap_or(Value::Undefined));
            }
        }
        if let (Value::String(s), Value::Number(n)) = (o, k) {
            if n >= 0.0 && n.fract() == 0.0 {
                return Ok(match self.str_units(s).get(n as usize).copied() {
                    Some(u) => self.new_str16(vec![u]),
                    None => Value::Undefined,
                });
            }
        }
        if o.is_nullish() {
            let ks = match k {
                Value::Symbol(_) => "symbol".to_string(),
                _ => self.to_rust_string(k).unwrap_or_default(),
            };
            let what = if o == Value::Undefined { "undefined" } else { "null" };
            return Err(self.type_error(&format!("Cannot read properties of {} (reading '{}')", what, ks)));
        }
        let key = self.to_property_key(k)?;
        self.get_prop(o, key)
    }

    pub(crate) fn put_elem(&mut self, o: Value, k: Value, v: Value) -> JsResult<bool> {
        if let (Value::Object(oid), Value::Number(n)) = (o, k) {
            if self.elem_put_fast(oid, n, v) {
                return Ok(true);
            }
            if let ObjKind::TypedArray(_) = self.obj(oid).kind {
                // an index outside the array (or not an integer) drops the write
                let i = if n >= 0.0 && n.fract() == 0.0 && n < 9007199254740992.0 { n as usize } else { usize::MAX };
                self.typed_store(oid, i, v)?;
                return Ok(true);
            }
        }
        if let (Value::Object(oid), Value::Number(n)) = (o, k) {
            let obj = self.obj_mut(oid);
            if obj.integrity == 0 {
                if let ObjKind::Array(items) = &mut obj.kind {
                    if n >= 0.0 && n.fract() == 0.0 && (n as usize) < items.len() {
                        if let Some(slot @ Some(_)) = items.get_mut(n as usize) {
                            *slot = Some(v);
                            return Ok(true);
                        }
                    }
                }
            }
        }
        let key = self.to_property_key(k)?;
        self.set_prop(o, key, v, o)
    }

    /// A copy of the operand stack from `args_base` up, in a vector reused across native
    /// calls (the values stay rooted on the stack while the native runs).
    #[inline]
    fn take_args(&mut self, args_base: usize) -> Vec<Value> {
        let mut v = self.arg_pool.pop().unwrap_or_default();
        if let Some(s) = self.stack.get(args_base..) {
            v.extend_from_slice(s);
        }
        v
    }

    #[inline]
    fn give_args(&mut self, mut v: Vec<Value>) {
        if self.arg_pool.len() < 16 && v.capacity() <= 64 {
            v.clear();
            self.arg_pool.push(v);
        }
    }

    /// Calls `f` with args at `stack[args_base..]`; returns true when a frame was pushed.
    pub(crate) fn invoke(&mut self, f: Value, this: Value, args_base: usize, ret_sp: usize) -> JsResult<bool> {
        let Value::Object(fo) = f else {
            let s = self.site_or_describe(f);
            return Err(self.type_error(&format!("{} is not a function", s)));
        };
        enum K { Closure(bool), Native(NativeFn), Builtin(BuiltinFn), Bound(ObjId, Value, Vec<Value>), Intern(InternFn, Vec<Value>), Gen(u8), Proxy(ProxyData), None }
        let k = match &self.obj(fo).kind {
            ObjKind::Function(d) => match &**d {
                FuncData::Closure(c) => K::Closure(matches!(c.code.kind, crate::ast::FuncKind::BaseCtor | crate::ast::FuncKind::DerivedCtor)),
                FuncData::Native { f, .. } => K::Native(f.clone()),
                FuncData::Builtin { f, .. } => K::Builtin(*f),
                FuncData::Bound { target, this, args } => K::Bound(*target, *this, args.clone()),
                FuncData::Intern { f, slots } => K::Intern(*f, slots.clone()),
                FuncData::GenMethod(m) => K::Gen(*m),
            },
            ObjKind::Proxy(p) if p.callable => K::Proxy(*p),
            _ => K::None,
        };
        match k {
            K::Proxy(p) => {
                self.safepoint()?;
                let args: Vec<Value> = self.stack.get(args_base..).map(|s| s.to_vec()).unwrap_or_default();
                let r = self.proxy_call(p, this, &args)?;
                self.stack.truncate(ret_sp);
                self.stack.push(r);
                Ok(false)
            }
            K::Closure(false) => {
                // (a generator function's frame runs its prologue, then suspends at `GenStart`)
                self.push_frame(fo, this, Value::Undefined, args_base, ret_sp, false)?;
                Ok(true)
            }
            K::Gen(mode) => {
                // resume the generator's frame on the VM frame stack: no native recursion
                let a0 = self.stack.get(args_base).copied().unwrap_or(Value::Undefined);
                let r = if mode < 3 { self.gen_resume(this, mode, a0, ret_sp)? } else { self.asyncgen_request(this, mode - 3, a0, ret_sp)? };
                match r {
                    crate::coroutine::Resume::Done(v) => {
                        self.stack.truncate(ret_sp);
                        self.stack.push(v);
                        Ok(false)
                    }
                    crate::coroutine::Resume::Pushed => Ok(true),
                    crate::coroutine::Resume::PushedThrow(e) => Err(Exc::Throw(e)),
                }
            }
            K::Intern(nf, slots) => {
                self.safepoint()?;
                let args = self.take_args(args_base);
                let r = self.call_intern(nf, &slots, this, &args);
                self.give_args(args);
                let r = r?;
                self.stack.truncate(ret_sp);
                self.stack.push(r);
                Ok(false)
            }
            K::Closure(true) => Err(self.type_error("Class constructor cannot be invoked without 'new'")),
            K::Builtin(bf) => {
                self.safepoint()?;
                let mut buf = [Value::Undefined; 6];
                let r = match self.stack.get(args_base..) {
                    Some(s) if s.len() <= buf.len() => {
                        let n = s.len();
                        buf[..n].copy_from_slice(s);
                        self.call_builtin(bf, this, &buf[..n], Value::Undefined)
                    }
                    _ => {
                        let args = self.take_args(args_base);
                        let r = self.call_builtin(bf, this, &args, Value::Undefined);
                        self.give_args(args);
                        r
                    }
                };
                let r = r?;
                self.stack.truncate(ret_sp);
                self.stack.push(r);
                Ok(false)
            }
            K::Native(nf) => {
                self.safepoint()?;
                // up to 6 arguments are copied to a Rust array (they stay rooted on the stack)
                let mut buf = [Value::Undefined; 6];
                let r = match self.stack.get(args_base..) {
                    Some(s) if s.len() <= buf.len() => {
                        let n = s.len();
                        buf[..n].copy_from_slice(s);
                        self.call_native(&nf, this, &buf[..n], Value::Undefined)
                    }
                    _ => {
                        let args = self.take_args(args_base);
                        let r = self.call_native(&nf, this, &args, Value::Undefined);
                        self.give_args(args);
                        r
                    }
                };
                let r = r?;
                self.stack.truncate(ret_sp);
                self.stack.push(r);
                Ok(false)
            }
            K::Bound(t, bt, bargs) => {
                let rest: Vec<Value> = self.stack.get(args_base..).map(|s| s.to_vec()).unwrap_or_default();
                self.stack.truncate(args_base);
                self.stack.extend(bargs);
                self.stack.extend(rest);
                self.invoke(Value::Object(t), bt, args_base, ret_sp)
            }
            K::None => {
                let s = self.site_or_describe(f);
                Err(self.type_error(&format!("{} is not a function", s)))
            }
        }
    }

    pub(crate) fn op_new(&mut self, fpos: usize) -> JsResult<bool> {
        let f = self.stack.get(fpos).copied().unwrap_or(Value::Undefined);
        if !self.is_constructor(f) {
            let s = self.site_or_describe(f);
            return Err(self.type_error(&format!("{} is not a constructor", s)));
        }
        let Value::Object(fo) = f else { return Err(self.type_error("not a constructor")) };
        let derived = match self.closure_data(fo) {
            Some(c) => Some(c.code.kind == crate::ast::FuncKind::DerivedCtor),
            None => None,
        };
        match derived {
            Some(derived) => {
                let this = if derived { Value::Undefined } else { Value::Object(self.create_from_ctor(f, self.intr.object_proto)?) };
                self.push_frame(fo, this, f, fpos + 1, fpos, true)?;
                Ok(true)
            }
            None => {
                let args: Vec<Value> = self.stack.get(fpos + 1..).map(|s| s.to_vec()).unwrap_or_default();
                let r = self.construct_value(f, &args, f)?;
                self.stack.truncate(fpos);
                self.stack.push(r);
                Ok(false)
            }
        }
    }

    /// The source text recorded for the op the top frame is executing (a call, `new` or
    /// iteration site), if any.
    pub(crate) fn site_desc(&self) -> Option<String> {
        let f = self.frames.last()?;
        f.code.desc_at((f.pc as usize).checked_sub(1)?).map(|s| s.to_string())
    }

    pub(crate) fn site_or_describe(&mut self, v: Value) -> String {
        match self.site_desc() {
            Some(s) => s,
            None => self.describe(v),
        }
    }

    /// Short description of a value for error messages.
    pub(crate) fn describe(&mut self, v: Value) -> String {
        match v {
            Value::String(s) => format!("\"{}\"", self.rust_string(s)),
            Value::Object(o) => {
                if self.is_callable_obj(o) {
                    "function".into()
                } else if matches!(self.obj(o).kind, ObjKind::Array(_)) {
                    "array".into()
                } else {
                    "object".into()
                }
            }
            Value::Symbol(_) => "Symbol()".into(),
            Value::BigInt(_) => format!("{}n", self.to_rust_string(v).unwrap_or_default()),
            other => self.to_rust_string(other).unwrap_or_default(),
        }
    }
}

/// A `CMP_*` comparison of two Numbers.
#[inline(always)]
fn num_cmp(c: u8, x: f64, y: f64) -> bool {
    use crate::bytecode::*;
    match c {
        CMP_LT => x < y,
        CMP_GT => x > y,
        CMP_LE => x <= y,
        CMP_GE => x >= y,
        CMP_SEQ => x == y,
        _ => x != y,
    }
}

/// The Number operator at `i` of a fused op sequence (a `BIN` may itself carry a fusion).
#[inline(always)]
fn bin_at(ops: &[Op], i: usize) -> Op {
    match ops.get(i) {
        Some(&Op::BinSetLocal(c, _)) => crate::peephole::BIN_OPS.get(c as usize).copied().unwrap_or(Op::Add),
        Some(&op) => op,
        None => Op::Add,
    }
}

/// `ToPropertyKey` leaves the value as it is (the element ops take Number keys directly).
#[inline(always)]
pub(crate) fn key_ready(v: Value) -> bool {
    matches!(v, Value::Number(_) | Value::String(_) | Value::Symbol(_))
}

#[inline(always)]
fn n_is_length(k: PropKey) -> bool {
    k == PropKey::Str(A_LENGTH)
}

impl Runtime {
    /// `length` of a string primitive or an array, which nothing can redefine.
    #[inline]
    pub(crate) fn length_fast(&self, o: Value) -> Option<Value> {
        match o {
            Value::String(s) => Some(Value::Number(self.str_len(s) as f64)),
            Value::Object(oid) => match &self.obj(oid).kind {
                ObjKind::Array(items) => Some(Value::Number(items.len() as f64)),
                _ => None,
            },
            _ => None,
        }
    }
}
