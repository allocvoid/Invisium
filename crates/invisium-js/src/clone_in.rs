//! Structured clone, the reading half (`CloneData` into a runtime), and the embedding API.

use crate::clone_data::*;
use crate::runtime::*;
use crate::value::*;
use crate::JsError;

/// What is left to do for an object once every object exists.
enum Fill {
    Props(ObjId, Vec<(Units, CVal)>),
    Items(ObjId, Vec<(u32, CVal)>, Vec<(Units, CVal)>),
    Entries(ObjId, Vec<(CVal, CVal)>),
    Members(ObjId, Vec<CVal>),
    Cause(ObjId, CVal),
}

impl Runtime {
    fn clone_val(&mut self, objs: &[ObjId], v: CVal) -> Value {
        match v {
            CVal::Undef => Value::Undefined,
            CVal::Null => Value::Null,
            CVal::Bool(b) => Value::Bool(b),
            CVal::Num(n) => Value::Number(n),
            CVal::Str(u) => self.new_str16(u.into_vec()),
            CVal::Big(neg, mag) => self.alloc_big(crate::bigint::BigInt::new(neg, mag.into_vec())),
            CVal::Ref(i) => objs.get(i as usize).map(|o| Value::Object(*o)).unwrap_or(Value::Undefined),
        }
    }

    fn clone_tick(&mut self, i: usize) -> JsResult<()> {
        if i % 64 == 63 {
            self.steps = self.steps.saturating_add(63);
            self.safepoint_counted()?;
            self.check_alloc(64 * 96).map_err(|t| self.thrown_to_exc(t))?;
        }
        Ok(())
    }

    /// Rebuilds a cloned value graph. Every object made is rooted until the caller returns.
    pub(crate) fn clone_build(&mut self, data: CloneData, host: &mut dyn CloneHost) -> JsResult<Value> {
        let CloneData { nodes, root, .. } = data;
        let mut objs: Vec<ObjId> = Vec::with_capacity(nodes.len());
        let mut fills: Vec<Fill> = Vec::new();
        for (i, node) in nodes.into_iter().enumerate() {
            self.clone_tick(i)?;
            let o = match node {
                Node::Plain(props) => {
                    let o = self.plain_object();
                    fills.push(Fill::Props(o, props));
                    o
                }
                Node::Array { len, items, extra } => {
                    self.check_alloc(len.saturating_mul(16)).map_err(|t| self.thrown_to_exc(t))?;
                    let o = self.new_array(vec![None; len]);
                    fills.push(Fill::Items(o, items, extra));
                    o
                }
                Node::Bool(b) => self.alloc(Object::new(self.intr.boolean_proto, ObjKind::Boolean(b))),
                Node::Num(n) => self.alloc(Object::new(self.intr.number_proto, ObjKind::Number(n))),
                Node::Str(u) => {
                    let Value::String(s) = self.new_str16(u.into_vec()) else { unreachable!() };
                    self.alloc(Object::new(self.intr.string_proto, ObjKind::String(s)))
                }
                Node::Big(neg, mag) => {
                    let Value::BigInt(b) = self.alloc_big(crate::bigint::BigInt::new(neg, mag.into_vec())) else { unreachable!() };
                    self.alloc(Object::new(self.intr.bigint_proto, ObjKind::BigInt(b)))
                }
                Node::Date(t) => self.alloc(Object::new(self.intr.date_proto, ObjKind::Date(t))),
                Node::RegExp(source, flags) => {
                    let f = self.parse_flags(&flags.encode_utf16().collect::<Vec<u16>>())?;
                    let prog = self.regex_compile(source.into_vec().into(), f)?;
                    let proto = self.intr.regexp_proto;
                    let Value::Object(o) = self.regexp_alloc(prog, proto) else { unreachable!() };
                    o
                }
                Node::Buffer(bytes) => {
                    self.reserve_bytes(bytes.len())?;
                    let p = self.intr.array_buffer_proto;
                    self.new_buffer(bytes, p)
                }
                Node::View { buffer, offset, length, kind } => {
                    let buffer = objs.get(buffer as usize).copied().unwrap_or(ObjId(0));
                    let (proto, k) = match kind {
                        Some(k) => (self.intr.typed_protos[k as usize], ObjKind::TypedArray(ViewData { buffer, offset, length, kind: k })),
                        None => (self.intr.data_view_proto, ObjKind::DataView(ViewData { buffer, offset, length, kind: TypedKind::Uint8 })),
                    };
                    self.alloc(Object::new(proto, k))
                }
                Node::Map(entries) => {
                    let o = self.alloc(Object::new(self.intr.map_proto, ObjKind::Map(Box::default())));
                    fills.push(Fill::Entries(o, entries));
                    o
                }
                Node::Set(members) => {
                    let o = self.alloc(Object::new(self.intr.set_proto, ObjKind::Set(Box::default())));
                    fills.push(Fill::Members(o, members));
                    o
                }
                Node::Error { name, message, stack, cause } => {
                    let msg = message.as_ref().map(|m| String::from_utf16_lossy(m)).unwrap_or_default();
                    let Value::Object(o) = self.make_error(name, &msg) else { unreachable!() };
                    if message.is_none() {
                        self.obj_mut(o).props.remove(PropKey::Str(A_MESSAGE));
                    }
                    if let Some(s) = stack {
                        let s = self.new_str16(s.into_vec());
                        self.define_value(o, PropKey::Str(A_STACK), s, HIDDEN);
                    }
                    if let Some(c) = cause {
                        fills.push(Fill::Cause(o, c));
                    }
                    o
                }
                Node::Host(tag, bytes) => {
                    let r = self.rooted(|rt| host.read_host(rt, tag, &bytes));
                    match r {
                        Ok(Value::Object(o)) => o,
                        Ok(_) => return Err(self.type_error("A host object could not be read back")),
                        Err(e) => return Err(self.js_error_to_exc(e)),
                    }
                }
            };
            self.scratch.push(Value::Object(o));
            objs.push(o);
        }
        for (i, fill) in fills.into_iter().enumerate() {
            self.clone_tick(i)?;
            match fill {
                Fill::Props(o, props) => {
                    for (name, v) in props {
                        let k = PropKey::Str(self.intern16(&name));
                        let v = self.clone_val(&objs, v);
                        self.define_value(o, k, v, DEFAULT_FLAGS);
                    }
                }
                Fill::Items(o, items, extra) => {
                    for (i, v) in items {
                        let v = self.clone_val(&objs, v);
                        if let ObjKind::Array(dst) = &mut self.obj_mut(o).kind {
                            if let Some(slot) = dst.get_mut(i as usize) {
                                *slot = Some(v);
                            }
                        }
                    }
                    for (name, v) in extra {
                        let k = PropKey::Str(self.intern16(&name));
                        let v = self.clone_val(&objs, v);
                        self.define_value(o, k, v, DEFAULT_FLAGS);
                    }
                }
                Fill::Entries(o, entries) => {
                    for (k, v) in entries {
                        let k = self.clone_val(&objs, k);
                        let v = self.clone_val(&objs, v);
                        self.map_insert(o, k, v);
                        self.drain_pending_steps()?;
                    }
                }
                Fill::Members(o, members) => {
                    for k in members {
                        let k = self.clone_val(&objs, k);
                        self.map_insert(o, k, k);
                        self.drain_pending_steps()?;
                    }
                }
                Fill::Cause(o, c) => {
                    let c = self.clone_val(&objs, c);
                    self.define_value(o, PropKey::Str(A_CAUSE), c, HIDDEN);
                }
            }
        }
        let v = self.clone_val(&objs, root);
        if matches!(v, Value::String(_) | Value::BigInt(_)) {
            self.scratch.push(v);
        }
        Ok(v)
    }

    /// An embedder's error, thrown inside the engine.
    fn js_error_to_exc(&mut self, e: JsError) -> Exc {
        match e.kind {
            crate::ErrorKind::Thrown | crate::ErrorKind::Syntax => {
                let class = if ["Error", "TypeError", "RangeError", "SyntaxError", "ReferenceError", "EvalError", "URIError"].contains(&e.name.as_str()) { e.name.clone() } else { "Error".into() };
                Exc::Throw(self.make_error(&class, &e.message))
            }
            k => Exc::Abort(k),
        }
    }

    /// Serializes then deserializes inside this runtime (`structuredClone`).
    pub(crate) fn clone_here(&mut self, v: Value, transfer: &[Value], host: &mut dyn CloneHost) -> Result<Value, Fail> {
        let data = Ser::new(host, self.max_clone_bytes).run(self, v, transfer)?;
        Ok(self.clone_build(data, host)?)
    }

    /// The HTML structured-clone algorithm: `v` read into a form that owns everything and can
    /// be sent to another thread. `transfer` lists ArrayBuffers whose bytes move (no copy)
    /// and which are detached here once the whole clone succeeded; on any failure nothing is
    /// detached. An ArrayBuffer whose bytes the embedder shares (and any view over one) is
    /// cloned as a copy into an ordinary ArrayBuffer; it cannot be transferred, and while the
    /// embedder holds its bytes mutably borrowed it is `NotClonable`. Objects nested more
    /// than 20,000 deep fail with `Thrown` of kind `StackOverflow`.
    pub fn clone_out(&mut self, v: Value, transfer: &[Value], host: &mut dyn CloneHost) -> Result<CloneData, CloneFailure> {
        let mark = self.host_enter_with(&[v], transfer);
        let r = match Ser::new(host, self.max_clone_bytes).run(self, v, transfer) {
            Ok(d) => Ok(Ok(d)),
            Err(Fail::Not(m)) => Ok(Err(m)),
            Err(Fail::Exc(e)) => Err(e),
        };
        match self.finish_with(r, mark) {
            Ok(Ok(d)) => Ok(d),
            Ok(Err(m)) => Err(CloneFailure::NotClonable(m)),
            Err(e) => Err(CloneFailure::Thrown(e)),
        }
    }

    /// Builds the value `data` stands for in this runtime.
    pub fn clone_in(&mut self, data: CloneData, host: &mut dyn CloneHost) -> Result<Value, JsError> {
        let mark = self.host_enter_with(&[], &[]);
        let r = self.clone_build(data, host);
        let r = self.finish_with(r, mark);
        if let Ok(v) = r {
            self.keep_for_native(v);
        }
        r
    }

    /// The most bytes `clone_out` / `structuredClone` may produce (default 512 MiB); beyond
    /// it the value is not clonable.
    pub fn set_max_clone_bytes(&mut self, bytes: usize) {
        self.max_clone_bytes = bytes;
    }

    /// The host hook script's `structuredClone` uses for host objects (none by default:
    /// host objects are then not clonable).
    pub fn set_clone_host(&mut self, host: Option<Box<dyn CloneHost>>) {
        self.clone_host = host;
    }
}
