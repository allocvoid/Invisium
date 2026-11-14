//! Structured clone, the writing half: a value graph read out of a runtime into `CloneData`,
//! which owns everything, points into no engine and can cross threads. No native recursion:
//! objects still being filled sit on an explicit task stack (depth-first, as the HTML
//! algorithm reads them).

use crate::runtime::*;
use crate::value::*;
use crate::JsError;
use std::collections::HashMap;

/// A value in a form that owns everything, points into no engine and is `Send`.
pub struct CloneData {
    pub(crate) nodes: Vec<Node>,
    pub(crate) root: CVal,
    pub(crate) size: usize,
}

const _: fn() = || {
    fn send<T: Send>() {}
    send::<CloneData>();
};

impl CloneData {
    /// Approximate bytes the data holds (buffers included).
    pub fn byte_size(&self) -> usize {
        self.size
    }
}

impl std::fmt::Debug for CloneData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "CloneData({} objects, {} bytes)", self.nodes.len(), self.size)
    }
}

/// Why `clone_out` failed.
#[derive(Debug)]
pub enum CloneFailure {
    /// The embedder throws `DataCloneError` with this text.
    NotClonable(String),
    /// A getter or proxy threw while the value was read (or the call was aborted: step
    /// budget, heap limit, interrupt, nesting too deep for the stack).
    Thrown(JsError),
}

/// For objects only the embedder understands (Blob, File, ports, images ...).
pub trait CloneHost {
    /// Bytes standing for the host object `obj` with a tag of the embedder's choice,
    /// or `None`: it cannot be cloned.
    fn write_host(&mut self, rt: &mut Runtime, obj: Value) -> Option<(u32, Vec<u8>)>;
    fn read_host(&mut self, rt: &mut Runtime, tag: u32, data: &[u8]) -> Result<Value, JsError>;
}

/// A host that understands no host object.
pub(crate) struct NoHost;

impl CloneHost for NoHost {
    fn write_host(&mut self, _: &mut Runtime, _: Value) -> Option<(u32, Vec<u8>)> {
        None
    }
    fn read_host(&mut self, _: &mut Runtime, _: u32, _: &[u8]) -> Result<Value, JsError> {
        Ok(Value::Undefined)
    }
}

pub(crate) type Units = Box<[u16]>;

pub(crate) enum CVal {
    Undef,
    Null,
    Bool(bool),
    Num(f64),
    Str(Units),
    Big(bool, Box<[u32]>),
    /// An object: index into `CloneData::nodes`.
    Ref(u32),
}

pub(crate) enum Node {
    Plain(Vec<(Units, CVal)>),
    Array { len: usize, items: Vec<(u32, CVal)>, extra: Vec<(Units, CVal)> },
    Bool(bool),
    Num(f64),
    Str(Units),
    Big(bool, Box<[u32]>),
    Date(f64),
    RegExp(Units, String),
    Buffer(Vec<u8>),
    /// `kind` None = DataView (`length` in bytes), else a typed array (`length` in elements).
    View { buffer: u32, offset: usize, length: usize, kind: Option<TypedKind> },
    Map(Vec<(CVal, CVal)>),
    Set(Vec<CVal>),
    Error { name: &'static str, message: Option<Units>, stack: Option<Units>, cause: Option<CVal> },
    Host(u32, Vec<u8>),
}

pub(crate) const ERROR_NAMES: [&str; 7] = ["Error", "EvalError", "RangeError", "ReferenceError", "SyntaxError", "TypeError", "URIError"];

/// Objects nested deeper than this fail like a native stack overflow.
pub(crate) const MAX_DEPTH: usize = 20_000;
pub(crate) const DEFAULT_MAX_CLONE_BYTES: usize = 512 << 20;

pub(crate) enum Fail {
    Not(String),
    Exc(Exc),
}

impl From<Exc> for Fail {
    fn from(e: Exc) -> Fail {
        Fail::Exc(e)
    }
}

#[derive(Clone, Copy)]
enum Key {
    Idx(u32),
    Name(PropKey),
}

enum Task {
    Props { node: u32, src: ObjId, keys: Vec<Key>, pos: usize },
    /// Map / Set entries; `pos` counts half-steps (key, then value).
    Entries { node: u32, entries: Vec<(Value, Value)>, pos: usize, set: bool },
    Cause { node: u32, src: ObjId },
}

pub(crate) struct Ser<'h> {
    memory: HashMap<u32, u32>,
    nodes: Vec<Node>,
    tasks: Vec<Task>,
    size: usize,
    limit: usize,
    transfer: Vec<(u32, ObjId)>,
    host: &'h mut dyn CloneHost,
    count: u64,
    /// Property / entry steps taken: a safepoint every 1,024 (arrays of primitives).
    steps: u64,
}

fn units(s: &[u16]) -> Units {
    s.into()
}

impl<'h> Ser<'h> {
    pub(crate) fn new(host: &'h mut dyn CloneHost, limit: usize) -> Ser<'h> {
        Ser { memory: HashMap::new(), nodes: Vec::new(), tasks: Vec::new(), size: 0, limit, transfer: Vec::new(), host, count: 0, steps: 0 }
    }

    /// Serializes `v`; on success detaches the transferred buffers and moves their bytes in.
    pub(crate) fn run(mut self, rt: &mut Runtime, v: Value, transfer: &[Value]) -> Result<CloneData, Fail> {
        for &t in transfer {
            let o = match t {
                Value::Object(o) if matches!(rt.obj(o).kind, ObjKind::ArrayBuffer(_)) => o,
                _ => return Err(Fail::Not("A value in the transfer list is not an ArrayBuffer and could not be transferred.".into())),
            };
            if self.memory.contains_key(&o.0) {
                return Err(Fail::Not("An ArrayBuffer is listed twice in the transfer list.".into()));
            }
            self.check_transferable(rt, o)?;
            let n = self.push(Node::Buffer(Vec::new()), 32)?;
            self.memory.insert(o.0, n);
            self.transfer.push((n, o));
        }
        let root = self.value(rt, v)?;
        self.drain(rt)?;
        for &(_, o) in &self.transfer {
            self.check_transferable(rt, o)?;
        }
        for (n, o) in std::mem::take(&mut self.transfer) {
            let bytes = rt.detach_array_buffer(Value::Object(o)).unwrap_or_default();
            self.size += bytes.len();
            self.nodes[n as usize] = Node::Buffer(bytes);
        }
        Ok(CloneData { nodes: self.nodes, root, size: self.size })
    }

    fn check_transferable(&self, rt: &Runtime, o: ObjId) -> Result<(), Fail> {
        match &rt.obj(o).kind {
            ObjKind::ArrayBuffer(BufStore::Own(_)) => Ok(()),
            ObjKind::ArrayBuffer(BufStore::Detached) => Err(Fail::Not("An ArrayBuffer is detached and could not be transferred.".into())),
            _ => Err(Fail::Not("An ArrayBuffer whose memory the embedder shares could not be transferred.".into())),
        }
    }

    fn push(&mut self, n: Node, bytes: usize) -> Result<u32, Fail> {
        self.grow(bytes)?;
        self.nodes.push(n);
        Ok(self.nodes.len() as u32 - 1)
    }

    fn grow(&mut self, bytes: usize) -> Result<(), Fail> {
        self.size = self.size.saturating_add(bytes);
        if self.size > self.limit {
            return Err(Fail::Not(format!("The value is too large to clone (over {} bytes).", self.limit)));
        }
        Ok(())
    }

    fn task(&mut self, rt: &mut Runtime, t: Task) -> Result<(), Fail> {
        if self.tasks.len() >= MAX_DEPTH {
            return Err(Fail::Exc(rt.stack_overflow()));
        }
        self.tasks.push(t);
        Ok(())
    }

    fn value(&mut self, rt: &mut Runtime, v: Value) -> Result<CVal, Fail> {
        Ok(match v {
            Value::Undefined => CVal::Undef,
            Value::Null => CVal::Null,
            Value::Bool(b) => CVal::Bool(b),
            Value::Number(n) => CVal::Num(n),
            Value::String(s) => {
                let u = units(rt.str_units(s));
                self.grow(16 + u.len() * 2)?;
                CVal::Str(u)
            }
            Value::BigInt(b) => {
                let big = rt.big(b);
                self.grow(16 + big.mag.len() * 4)?;
                CVal::Big(big.neg, big.mag.as_slice().into())
            }
            Value::Symbol(_) => return Err(Fail::Not("A Symbol could not be cloned.".into())),
            Value::Object(o) => CVal::Ref(self.object(rt, o)?),
        })
    }

    fn object(&mut self, rt: &mut Runtime, o: ObjId) -> Result<u32, Fail> {
        if let Some(&n) = self.memory.get(&o.0) {
            return Ok(n);
        }
        self.count += 1;
        if self.count.is_multiple_of(64) {
            rt.steps = rt.steps.saturating_add(63);
            rt.safepoint_counted()?;
        }
        // a getter run later may unlink it from everything else: keep the source alive
        rt.scratch.push(Value::Object(o));
        let refused = |what: &str| Err(Fail::Not(format!("{} could not be cloned.", what)));
        let node = match &rt.obj(o).kind {
            ObjKind::Ordinary | ObjKind::Arguments(_) => {
                let keys = rt.own_enum_keys_ex(o)?.into_iter().map(Key::Name).collect();
                let n = self.push(Node::Plain(Vec::new()), 64)?;
                self.memory.insert(o.0, n);
                self.task(rt, Task::Props { node: n, src: o, keys, pos: 0 })?;
                return Ok(n);
            }
            ObjKind::Array(items) => {
                let len = items.len();
                let present = items.iter().filter(|x| x.is_some()).count();
                self.grow(present.saturating_add(rt.obj(o).props.len()).saturating_mul(16))?;
                let mut keys: Vec<Key> = items.iter().enumerate().filter(|(_, x)| x.is_some()).map(|(i, _)| Key::Idx(i as u32)).collect();
                let named = rt.obj(o).props.iter().filter(|(k, p)| matches!(k, PropKey::Str(_)) && p.flags & ENUMERABLE != 0).map(|(k, _)| Key::Name(k));
                keys.extend(named);
                let n = self.push(Node::Array { len, items: Vec::new(), extra: Vec::new() }, 64 + keys.len() * 32)?;
                self.memory.insert(o.0, n);
                self.task(rt, Task::Props { node: n, src: o, keys, pos: 0 })?;
                return Ok(n);
            }
            ObjKind::Map(d) | ObjKind::Set(d) => {
                let set = matches!(rt.obj(o).kind, ObjKind::Set(_));
                let entries: Vec<(Value, Value)> = d.entries.iter().flatten().copied().collect();
                rt.scratch.extend(entries.iter().flat_map(|(k, v)| [*k, *v]));
                let n = self.push(if set { Node::Set(Vec::new()) } else { Node::Map(Vec::new()) }, 64 + entries.len() * 48)?;
                self.memory.insert(o.0, n);
                self.task(rt, Task::Entries { node: n, entries, pos: 0, set })?;
                return Ok(n);
            }
            ObjKind::Boolean(b) => Node::Bool(*b),
            ObjKind::Number(x) => Node::Num(*x),
            ObjKind::String(s) => Node::Str(units(rt.str_units(*s))),
            ObjKind::BigInt(b) => {
                let big = rt.big(*b);
                Node::Big(big.neg, big.mag.as_slice().into())
            }
            ObjKind::Date(t) => Node::Date(*t),
            ObjKind::RegExp(p) => Node::RegExp(units(&p.source), p.regex.flags().to_string()),
            ObjKind::ArrayBuffer(BufStore::Detached) => return refused("A detached ArrayBuffer"),
            ObjKind::ArrayBuffer(store) => {
                let len = match store {
                    BufStore::Shared { bytes, len } if bytes.try_borrow().is_err() => {
                        let _ = len;
                        return Err(Fail::Not("An ArrayBuffer could not be cloned: its memory is in use.".into()));
                    }
                    BufStore::Shared { len, .. } => *len,
                    _ => rt.buf_len(o).unwrap_or(0),
                };
                self.grow(len)?;
                let Some(mut bytes) = rt.with_buf(o, |b| b.to_vec()) else {
                    return Err(Fail::Not("An ArrayBuffer could not be cloned: its memory is in use.".into()));
                };
                // a shortened embedder Vec: the missing tail reads as zeros
                bytes.resize(len, 0);
                Node::Buffer(bytes)
            }
            ObjKind::TypedArray(vd) | ObjKind::DataView(vd) => {
                let (vd, data_view) = (*vd, matches!(rt.obj(o).kind, ObjKind::DataView(_)));
                if rt.buf_detached(vd.buffer) {
                    return refused("A view of a detached ArrayBuffer");
                }
                let buffer = self.object(rt, vd.buffer)?;
                Node::View { buffer, offset: vd.offset, length: vd.length, kind: (!data_view).then_some(vd.kind) }
            }
            ObjKind::Error => return self.error(rt, o),
            ObjKind::Host(class, _) => {
                let name = rt.host_classes.get(*class as usize).map(|c| c.0).unwrap_or("host");
                match self.host.write_host(rt, Value::Object(o)) {
                    Some((tag, data)) => {
                        self.grow(data.len())?;
                        Node::Host(tag, data)
                    }
                    None => return refused(&format!("A host object ({})", name)),
                }
            }
            ObjKind::Function(_) => return refused("A function"),
            ObjKind::Proxy(_) => return refused("A Proxy"),
            ObjKind::Promise(_) => return refused("A Promise"),
            ObjKind::WeakMap(_) => return refused("A WeakMap"),
            ObjKind::WeakSet(_) => return refused("A WeakSet"),
            ObjKind::WeakRef(_) => return refused("A WeakRef"),
            ObjKind::FinReg(_) => return refused("A FinalizationRegistry"),
            ObjKind::Generator(_) => return refused("A generator"),
            ObjKind::Symbol(_) => return refused("A Symbol object"),
            _ => return refused("This object"),
        };
        let n = self.push(node, 64)?;
        self.memory.insert(o.0, n);
        Ok(n)
    }

    fn error(&mut self, rt: &mut Runtime, o: ObjId) -> Result<u32, Fail> {
        let src = Value::Object(o);
        let name = rt.get_prop(src, PropKey::Str(A_NAME))?;
        let name = rt.to_rust_string(name)?;
        let name = ERROR_NAMES.iter().find(|n| **n == name).copied().unwrap_or("Error");
        let message = match rt.get_own_prop_ex(o, PropKey::Str(A_MESSAGE))? {
            Some(p) if !p.is_accessor() => {
                let s = rt.to_str(p.value)?;
                Some(units(rt.str_units(s)))
            }
            _ => None,
        };
        let stack = match rt.get_own_prop(o, PropKey::Str(A_STACK)) {
            Some(Prop { value: Value::String(s), flags, .. }) if flags & ACCESSOR == 0 => Some(units(rt.str_units(s))),
            _ => None,
        };
        let has_cause = rt.get_own_prop_ex(o, PropKey::Str(A_CAUSE))?.is_some();
        let bytes = 64 + message.as_ref().map_or(0, |m| m.len() * 2) + stack.as_ref().map_or(0, |s| s.len() * 2);
        let n = self.push(Node::Error { name, message, stack, cause: None }, bytes)?;
        self.memory.insert(o.0, n);
        if has_cause {
            self.task(rt, Task::Cause { node: n, src: o })?;
        }
        Ok(n)
    }

    /// Fills the objects begun so far, depth-first.
    fn drain(&mut self, rt: &mut Runtime) -> Result<(), Fail> {
        while !self.tasks.is_empty() {
            self.steps += 1;
            if self.steps & 1023 == 0 {
                crate::builtins::tick(rt, 1023)?;
            }
            let Some(top) = self.tasks.last_mut() else { break };
            match top {
                Task::Props { node, src, keys, pos } => {
                    let Some(&k) = keys.get(*pos) else {
                        self.tasks.pop();
                        continue;
                    };
                    *pos += 1;
                    let (node, src) = (*node, *src);
                    let sv = Value::Object(src);
                    let (name, x) = match k {
                        Key::Idx(i) => {
                            let present = matches!(&rt.obj(src).kind, ObjKind::Array(items) if matches!(items.get(i as usize), Some(Some(_))));
                            // (an array keeps its elements in its element vector: a hole now is gone)
                            if !present {
                                continue;
                            }
                            (None, rt.get_idx(sv, i as u64)?)
                        }
                        Key::Name(pk) => {
                            if rt.get_own_prop_ex(src, pk)?.is_none() {
                                continue;
                            }
                            let PropKey::Str(a) = pk else { continue };
                            (Some(units(rt.atom_units(a))), rt.get_prop(sv, pk)?)
                        }
                    };
                    self.grow(32 + name.as_ref().map_or(0, |n| n.len() * 2))?;
                    let cx = self.value(rt, x)?;
                    match (&mut self.nodes[node as usize], k, name) {
                        (Node::Array { items, .. }, Key::Idx(i), _) => items.push((i, cx)),
                        (Node::Array { extra, .. }, _, Some(nm)) => extra.push((nm, cx)),
                        (Node::Plain(props), _, Some(nm)) => props.push((nm, cx)),
                        _ => {}
                    }
                }
                Task::Entries { node, entries, pos, set } => {
                    let Some(&(k, v)) = entries.get(*pos / 2) else {
                        self.tasks.pop();
                        continue;
                    };
                    let (node, set, is_key) = (*node, *set, *pos % 2 == 0);
                    *pos += if set { 2 } else { 1 };
                    let cx = self.value(rt, if is_key { k } else { v })?;
                    rt.drain_pending_steps()?;
                    match &mut self.nodes[node as usize] {
                        Node::Set(items) => items.push(cx),
                        Node::Map(items) if is_key => items.push((cx, CVal::Undef)),
                        Node::Map(items) => {
                            if let Some(last) = items.last_mut() {
                                last.1 = cx;
                            }
                        }
                        _ => {}
                    }
                }
                Task::Cause { node, src } => {
                    let (node, src) = (*node, *src);
                    self.tasks.pop();
                    let c = rt.get_prop(Value::Object(src), PropKey::Str(A_CAUSE))?;
                    let cx = self.value(rt, c)?;
                    if let Node::Error { cause, .. } = &mut self.nodes[node as usize] {
                        *cause = Some(cx);
                    }
                }
            }
        }
        Ok(())
    }
}
