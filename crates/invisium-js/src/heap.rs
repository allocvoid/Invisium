//! Allocation, handle access, string/atom tables and the mark-and-sweep collector.

use crate::runtime::*;
use crate::value::*;
use std::rc::Rc;

fn array_index_of(units: &[u16]) -> u32 {
    if units.is_empty() || units.len() > 10 {
        return u32::MAX;
    }
    if units.len() > 1 && units[0] == b'0' as u16 {
        return u32::MAX;
    }
    let mut v: u64 = 0;
    for &c in units {
        if !(b'0' as u16..=b'9' as u16).contains(&c) {
            return u32::MAX;
        }
        v = v * 10 + (c - b'0' as u16) as u64;
    }
    if v >= u32::MAX as u64 { u32::MAX } else { v as u32 }
}

/// Most function-data boxes / environment vectors kept for reuse.
const FUNC_POOL_MAX: usize = 4096;
const ENV_POOL_MAX: usize = 512;
/// Environment vectors are pooled by exact capacity, 1 to 15 slots.
const ENV_POOL_SIZES: usize = 16;

impl Runtime {
    // ---- atoms ----
    pub(crate) fn intern16(&mut self, units: &[u16]) -> Atom {
        if let Some(&i) = self.atom_map.get(units) {
            return Atom(i);
        }
        let rc: Rc<[u16]> = units.into();
        let i = self.atoms.len() as u32;
        self.atoms.push(rc.clone());
        self.atom_map.insert(rc, i);
        self.atom_index.push(array_index_of(units));
        self.permanent_bytes += 48 + units.len() * 4;
        Atom(i)
    }

    pub(crate) fn intern(&mut self, s: &str) -> Atom {
        let u: Vec<u16> = s.encode_utf16().collect();
        self.intern16(&u)
    }

    pub(crate) fn atom_units(&self, a: Atom) -> &[u16] {
        self.atoms.get(a.0 as usize).map(|r| &r[..]).unwrap_or(&[])
    }

    pub(crate) fn atom_array_index(&self, a: Atom) -> Option<u32> {
        match self.atom_index.get(a.0 as usize) {
            Some(&i) if i != u32::MAX => Some(i),
            _ => None,
        }
    }

    pub(crate) fn key_str(&mut self, s: &str) -> PropKey {
        PropKey::Str(self.intern(s))
    }

    // ---- strings ----
    pub(crate) fn str_units(&self, s: StrId) -> &[u16] {
        match s.as_atom() {
            Some(a) => self.atom_units(a),
            None => match self.strs.get(s.0 as usize) {
                Some(Some(e)) => match e.flat.get() {
                    Some(f) => f,
                    None => self.flat_text(e).map(|f| &**f).unwrap_or(&[]),
                },
                _ => &[],
            },
        }
    }

    /// Makes a rope flat. Invariant (heap limit and ropes): at no time does the process hold
    /// much more than the heap limit in string text. Text is only ever built here or by the
    /// collector, and both account for it first: here the text is refused (not cached; the
    /// out-of-memory abort is armed for the next safepoint, script sees an empty string until
    /// then) when it would take the heap total past the limit; the collector counts every live
    /// rope's text before it flattens any (see `collect_garbage`).
    fn flat_text<'a>(&'a self, e: &'a StrEntry) -> Option<&'a Rc<[u16]>> {
        let need = e.len as usize * 2;
        if self.total_heap().saturating_add(need) > self.limits.max_heap_bytes {
            self.str_oom.set(true);
            self.pending_steps.set(self.pending_steps.get().max(1));
            return None;
        }
        let _ = e.flat.set(self.flatten(e));
        e.flat.get()
    }

    /// Length in code units (a rope stays a rope).
    #[inline]
    pub(crate) fn str_len(&self, s: StrId) -> usize {
        match s.as_atom() {
            Some(a) => self.atom_units(a).len(),
            None => match self.strs.get(s.0 as usize) {
                Some(Some(e)) => e.len as usize,
                _ => 0,
            },
        }
    }

    /// The text of a rope, built without recursion (a rope made by a long `+=` loop is a
    /// chain as long as the loop); parts already flat are copied as they are.
    fn flatten(&self, e: &StrEntry) -> Rc<[u16]> {
        let mut out: Vec<u16> = Vec::with_capacity(e.len as usize);
        let mut todo: Vec<StrId> = Vec::new();
        if let Some((l, r)) = e.rope {
            todo.push(r);
            todo.push(l);
        }
        while let Some(s) = todo.pop() {
            match s.as_atom() {
                Some(a) => out.extend_from_slice(self.atom_units(a)),
                None => match self.strs.get(s.0 as usize) {
                    Some(Some(p)) => match (p.flat.get(), p.rope) {
                        (Some(f), _) => out.extend_from_slice(f),
                        (None, Some((l, r))) => {
                            todo.push(r);
                            todo.push(l);
                        }
                        (None, None) => {}
                    },
                    _ => {}
                },
            }
        }
        self.flat_bytes.set(self.flat_bytes.get() + out.len() * 2);
        out.into()
    }

    pub(crate) fn str_rc(&self, s: StrId) -> Rc<[u16]> {
        match s.as_atom() {
            Some(a) => self.atoms.get(a.0 as usize).cloned().unwrap_or_else(|| Rc::from(Vec::new())),
            None => match self.strs.get(s.0 as usize) {
                Some(Some(e)) => match e.flat.get() {
                    Some(f) => f.clone(),
                    None => self.flat_text(e).cloned().unwrap_or_else(|| Rc::from(Vec::new())),
                },
                _ => Rc::from(Vec::new()),
            },
        }
    }

    pub(crate) fn alloc_str_rc(&mut self, units: Rc<[u16]>) -> StrId {
        self.heap_bytes += 40 + units.len() * 2;
        self.alloc_str_entry(StrEntry::flat(units))
    }

    /// A rope `a` + `b` (both non-empty heap strings or atoms; the caller checked the length).
    pub(crate) fn alloc_rope(&mut self, a: StrId, b: StrId, len: usize) -> StrId {
        self.heap_bytes += 48;
        self.alloc_str_entry(StrEntry { flat: std::cell::OnceCell::new(), rope: Some((a, b)), len: len as u32 })
    }

    fn alloc_str_entry(&mut self, e: StrEntry) -> StrId {
        let id = match self.free_strs.pop() {
            Some(i) => {
                self.strs[i as usize] = Some(e);
                StrId(i)
            }
            None => {
                self.strs.push(Some(e));
                StrId(self.strs.len() as u32 - 1)
            }
        };
        if self.native_active {
            self.scratch.push(Value::String(id));
        }
        self.note_alloc();
        id
    }

    /// Creates a string value. Short strings are interned to avoid churn.
    pub(crate) fn new_str16(&mut self, units: Vec<u16>) -> Value {
        if units.len() <= 1 {
            return Value::String(StrId::from_atom(self.intern16(&units)));
        }
        Value::String(self.alloc_str_rc(units.into()))
    }

    pub(crate) fn new_str(&mut self, s: &str) -> Value {
        self.new_str16(s.encode_utf16().collect())
    }

    pub(crate) fn atom_value(&self, a: Atom) -> Value {
        Value::String(StrId::from_atom(a))
    }

    pub(crate) fn rust_string(&self, s: StrId) -> String {
        String::from_utf16_lossy(self.str_units(s))
    }

    // ---- objects ----
    pub(crate) fn obj(&self, id: ObjId) -> &Object {
        match self.objs.get(id.0 as usize) {
            Some(Some(o)) => o,
            _ => self.objs[0].as_ref().expect("dummy object"),
        }
    }

    pub(crate) fn obj_mut(&mut self, id: ObjId) -> &mut Object {
        let idx = match self.objs.get(id.0 as usize) {
            Some(Some(_)) => id.0 as usize,
            _ => 0,
        };
        self.objs[idx].as_mut().expect("dummy object")
    }

    pub(crate) fn alloc(&mut self, o: Object) -> ObjId {
        self.heap_bytes += o.size_estimate();
        let id = match self.free_objs.pop() {
            Some(i) => {
                self.objs[i as usize] = Some(o);
                ObjId(i)
            }
            None => {
                self.objs.push(Some(o));
                ObjId(self.objs.len() as u32 - 1)
            }
        };
        if self.native_active {
            self.scratch.push(Value::Object(id));
        }
        self.note_alloc();
        id
    }

    /// Frees an engine-internal object at once (an array built for a spread call's arguments,
    /// a destructuring pattern's iterator) when the op that consumed it held the only
    /// reference. Not inside a native call: the object may also sit in `scratch` then.
    pub(crate) fn release_internal(&mut self, o: ObjId) {
        if self.native_active {
            return;
        }
        let Some(slot) = self.objs.get_mut(o.0 as usize) else { return };
        if let Some(ob) = slot.take() {
            self.heap_bytes = self.heap_bytes.saturating_sub(ob.size_estimate());
            self.prop_pool.put(ob.props.into_storage());
            self.free_objs.push(o.0);
        }
    }

    /// Makes room in `o`'s property map for one more entry (from the storage pool).
    #[inline]
    pub(crate) fn props_room(&mut self, o: ObjId) {
        if let Some(Some(obj)) = self.objs.get_mut(o.0 as usize) {
            obj.props.reserve_one(&mut self.prop_pool);
        }
    }

    pub(crate) fn new_object(&mut self, proto: Option<ObjId>) -> ObjId {
        self.alloc(Object::new(proto, ObjKind::Ordinary))
    }

    pub(crate) fn plain_object(&mut self) -> ObjId {
        let p = self.intr.object_proto;
        self.new_object(p)
    }

    pub(crate) fn new_array(&mut self, items: Vec<Option<Value>>) -> ObjId {
        let p = self.intr.array_proto;
        self.alloc(Object::new(p, ObjKind::Array(items)))
    }

    pub(crate) fn new_array_values(&mut self, items: &[Value]) -> Value {
        Value::Object(self.new_array(items.iter().map(|v| Some(*v)).collect()))
    }

    // ---- BigInts ----
    pub(crate) fn alloc_big(&mut self, b: crate::bigint::BigInt) -> Value {
        self.heap_bytes += 48 + b.mag.len() * 4;
        let id = match self.free_bigs.pop() {
            Some(i) => {
                self.bigs[i as usize] = Some(Rc::new(b));
                BigId(i)
            }
            None => {
                self.bigs.push(Some(Rc::new(b)));
                BigId(self.bigs.len() as u32 - 1)
            }
        };
        if self.native_active {
            self.scratch.push(Value::BigInt(id));
        }
        self.note_alloc();
        Value::BigInt(id)
    }

    pub(crate) fn big_ref(&self, id: BigId) -> Option<&crate::bigint::BigInt> {
        self.bigs.get(id.0 as usize).and_then(|b| b.as_deref())
    }

    /// Charges work linear in a BigInt of `limbs` limbs from a `&self` context: recorded
    /// now, added to the step count at the next safepoint.
    pub(crate) fn big_note(&self, limbs: usize) {
        self.pending_steps.set(self.pending_steps.get().saturating_add(limbs as u64 / 8));
    }

    /// The integer behind a handle (zero for a stale handle).
    pub(crate) fn big(&self, id: BigId) -> Rc<crate::bigint::BigInt> {
        self.bigs.get(id.0 as usize).cloned().flatten().unwrap_or_default()
    }

    pub(crate) fn alloc_env(&mut self, parent: Option<EnvId>, n: u32) -> EnvId {
        self.heap_bytes += 32 + n as usize * 16;
        let slots = match self.env_pool.get_mut(n as usize).and_then(|b| b.pop()) {
            Some(mut v) => {
                v.clear();
                v.resize(n as usize, None);
                v
            }
            None => vec![None; n as usize],
        };
        let e = Env { parent, slots };
        let id = match self.free_envs.pop() {
            Some(i) => {
                self.envs[i as usize] = Some(e);
                EnvId(i)
            }
            None => {
                self.envs.push(Some(e));
                EnvId(self.envs.len() as u32 - 1)
            }
        };
        self.note_alloc();
        id
    }

    pub(crate) fn env(&self, id: EnvId) -> Option<&Env> {
        self.envs.get(id.0 as usize).and_then(|e| e.as_ref())
    }

    pub(crate) fn env_mut(&mut self, id: EnvId) -> Option<&mut Env> {
        self.envs.get_mut(id.0 as usize).and_then(|e| e.as_mut())
    }

    pub(crate) fn note_alloc(&mut self) {
        if self.heap_bytes + self.permanent_bytes + self.flat_bytes.get() > self.gc_threshold {
            self.gc_requested = true;
        }
    }

    /// Asked at each point where the engine may collect: should it collect here? True when an
    /// allocation requested a collection, or when GC stress says this point's turn has come.
    #[inline]
    pub(crate) fn gc_due(&mut self) -> bool {
        let r = self.gc_requested;
        self.gc_due_or(r)
    }

    /// Like `gc_due` for a point whose own condition is `cond` instead of `gc_requested`.
    #[inline]
    pub(crate) fn gc_due_or(&mut self, cond: bool) -> bool {
        if self.gc_stress != 0 {
            self.gc_stress_tick += 1;
            if self.gc_stress_tick >= self.gc_stress {
                self.gc_stress_tick = 0;
                return true;
            }
        }
        cond
    }

    pub(crate) fn grow(&mut self, bytes: usize) {
        self.heap_bytes += bytes;
        self.note_alloc();
    }

    /// Fails (by arming an uncatchable abort) if allocating `bytes` more would exceed the cap.
    pub(crate) fn check_alloc(&mut self, bytes: usize) -> Result<(), crate::Thrown> {
        if self.total_heap().saturating_add(bytes) > self.limits.max_heap_bytes {
            self.pending_abort = Some(ErrorKind::OutOfMemory);
            return Err(crate::Thrown(Value::Undefined));
        }
        Ok(())
    }

    pub(crate) fn total_heap(&self) -> usize {
        self.heap_bytes + self.permanent_bytes + self.flat_bytes.get()
    }

    pub(crate) fn measure_heap(&self) -> usize {
        let mut m = ObjMeasure::default();
        for o in self.objs.iter().flatten() {
            m.add(o);
        }
        self.measure_heap_rest(m.bytes, None)
    }

    /// The heap's size given `objs`, the charge of every live object (`ObjMeasure`); with
    /// `live`, only the strings it marks are counted (the collector measures before it sweeps
    /// strings: a rope's parts are not marked, it needs them only until it is flat).
    fn measure_heap_rest(&self, objs: usize, live: Option<&[bool]>) -> usize {
        let mut n = objs + self.objs.len() * 8 + self.strs.len() * 8 + self.envs.len() * 8 + self.jobs.len() * 64;
        for (i, s) in self.strs.iter().enumerate() {
            let Some(s) = s else { continue };
            if live.is_some_and(|m| !m.get(i).copied().unwrap_or(false)) {
                continue;
            }
            n += match s.flat.get() {
                Some(f) => 40 + f.len() * 2,
                // a live rope is charged the text it will need (the collector builds it next)
                None => 48 + s.len as usize * 2,
            };
        }
        for e in self.envs.iter().flatten() {
            n += 32 + e.slots.len() * 16;
        }
        for p in self.regex_cache.values() {
            n += 64 + p.bytes / Rc::strong_count(p).max(1);
        }
        n += self.bigs.len() * 8;
        for b in self.bigs.iter().flatten() {
            n += 48 + b.mag.len() * 4;
        }
        n
    }

    // ---- garbage collection ----
    pub(crate) fn collect_garbage(&mut self) {
        self.gc_count += 1;
        self.peak_heap = self.peak_heap.max(self.total_heap());
        self.gc_scanned += self.total_heap() as u64;
        let mut mo = vec![false; self.objs.len()];
        let mut me = vec![false; self.envs.len()];
        let mut ms = vec![false; self.strs.len()];
        let mut mb = vec![false; self.bigs.len()];
        let mut work_o: Vec<u32> = Vec::new();
        let mut work_e: Vec<u32> = Vec::new();
        let mut weak_objs: Vec<u32> = Vec::new();
        let mut weak_refs: Vec<u32> = Vec::new();
        let mut busy_maps: std::collections::HashSet<u32> = std::collections::HashSet::new();
        mo[0] = true;

        let mut roots: Vec<Value> = Vec::new();
        let mut env_roots: Vec<EnvId> = Vec::new();
        roots.push(Value::Object(self.global));
        let i = self.intr;
        for p in [
            i.object_proto, i.function_proto, i.array_proto, i.string_proto, i.number_proto, i.boolean_proto,
            i.symbol_proto, i.error_proto, i.type_error_proto, i.range_error_proto, i.syntax_error_proto,
            i.reference_error_proto, i.eval_error_proto, i.uri_error_proto, i.iterator_proto, i.array_iter_proto,
            i.string_iter_proto, i.regexp_proto, i.array_values, self.stack_overflow_error,
            i.promise_proto, i.aggregate_error_proto, i.generator_proto, i.async_generator_proto,
            i.async_from_sync_proto, i.gen_return_marker, i.map_proto, i.set_proto, i.map_iter_proto,
            i.set_iter_proto, i.weakmap_proto, i.weakset_proto, i.regexp_ctor, i.regexp_exec, i.regexp_iter_proto,
            i.date_proto, i.array_buffer_proto, i.data_view_proto, i.error_ctor, i.eval_fn,
            i.species_getter, i.array_ctor, i.promise_ctor, i.from_async, i.weakref_proto, i.finreg_proto,
            i.bigint_proto,
        ]
        .into_iter()
        .chain(i.typed_protos)
        .chain(i.typed_ctors)
        .chain(i.intl_protos)
        .flatten()
        {
            roots.push(Value::Object(p));
        }
        for j in &self.jobs {
            j.trace(&mut |v| roots.push(v));
        }
        roots.extend(self.pending_rejections.iter().map(|o| Value::Object(*o)));
        roots.extend(self.stack.iter().copied());
        roots.extend(self.locals.iter().flatten().copied());
        roots.extend(self.roots.values().copied());
        roots.extend(self.scratch.iter().copied());
        roots.push(self.native_new_target);
        roots.extend(self.host_objs.values().map(|o| Value::Object(*o)));
        roots.extend(self.template_cache.values().map(|(_, o)| Value::Object(*o)));
        roots.extend(self.global_lex.values().filter_map(|g| g.value));
        roots.extend(self.big_literals.values().map(|b| Value::BigInt(*b)));
        self.modules.trace(&mut |v| roots.push(v), &mut |e| env_roots.push(e));
        for f in &self.frames {
            f.trace(&mut |v| roots.push(v), &mut |e| env_roots.push(e));
        }
        for h in &self.handlers {
            if let Some(e) = h.env {
                env_roots.push(e);
            }
        }

        fn mark_val(v: Value, mo: &mut [bool], ms: &mut [bool], mb: &mut [bool], wo: &mut Vec<u32>) {
            match v {
                Value::BigInt(b) => {
                    if let Some(m) = mb.get_mut(b.0 as usize) {
                        *m = true;
                    }
                }
                Value::Object(o) => {
                    let i = o.0 as usize;
                    if i < mo.len() && !mo[i] {
                        mo[i] = true;
                        wo.push(o.0);
                    }
                }
                Value::String(s) => {
                    if s.as_atom().is_none() {
                        if let Some(m) = ms.get_mut(s.0 as usize) {
                            *m = true;
                        }
                    }
                }
                _ => {}
            }
        }
        fn mark_env(e: EnvId, me: &mut [bool], we: &mut Vec<u32>) {
            let i = e.0 as usize;
            if i < me.len() && !me[i] {
                me[i] = true;
                we.push(e.0);
            }
        }

        for v in roots {
            mark_val(v, &mut mo, &mut ms, &mut mb, &mut work_o);
        }
        for e in env_roots {
            mark_env(e, &mut me, &mut work_e);
        }
        loop {
            if let Some(oi) = work_o.pop() {
                let Some(Some(o)) = self.objs.get(oi as usize) else { continue };
                if let Some(p) = o.proto {
                    mark_val(Value::Object(p), &mut mo, &mut ms, &mut mb, &mut work_o);
                }
                o.props.trace(&mut |v| mark_val(v, &mut mo, &mut ms, &mut mb, &mut work_o));
                match &o.kind {
                    ObjKind::Array(items) => {
                        for v in items.iter().flatten() {
                            mark_val(*v, &mut mo, &mut ms, &mut mb, &mut work_o);
                        }
                    }
                    ObjKind::Function(f) => match &**f {
                        FuncData::Closure(c) => {
                            if let Some(e) = c.env {
                                mark_env(e, &mut me, &mut work_e);
                            }
                            mark_val(c.this_val, &mut mo, &mut ms, &mut mb, &mut work_o);
                            mark_val(c.new_target, &mut mo, &mut ms, &mut mb, &mut work_o);
                            for x in [c.home, c.ctor_callee, c.fields].into_iter().flatten() {
                                mark_val(Value::Object(x), &mut mo, &mut ms, &mut mb, &mut work_o);
                            }
                        }
                        FuncData::Native { .. } | FuncData::Builtin { .. } | FuncData::GenMethod(_) => {}
                        FuncData::Bound { target, this, args } => {
                            mark_val(Value::Object(*target), &mut mo, &mut ms, &mut mb, &mut work_o);
                            mark_val(*this, &mut mo, &mut ms, &mut mb, &mut work_o);
                            for a in args {
                                mark_val(*a, &mut mo, &mut ms, &mut mb, &mut work_o);
                            }
                        }
                        FuncData::Intern { slots, .. } => {
                            for a in slots {
                                mark_val(*a, &mut mo, &mut ms, &mut mb, &mut work_o);
                            }
                        }
                    },
                    ObjKind::String(s) => mark_val(Value::String(*s), &mut mo, &mut ms, &mut mb, &mut work_o),
                    ObjKind::ArrayIter { target, .. } => mark_val(*target, &mut mo, &mut ms, &mut mb, &mut work_o),
                    ObjKind::StringIter { s, .. } => mark_val(Value::String(*s), &mut mo, &mut ms, &mut mb, &mut work_o),
                    ObjKind::ForIn { keys, obj, .. } => {
                        for k in keys {
                            mark_val(Value::String(*k), &mut mo, &mut ms, &mut mb, &mut work_o);
                        }
                        mark_val(*obj, &mut mo, &mut ms, &mut mb, &mut work_o);
                    }
                    ObjKind::MapIter { map, .. } => {
                        // a live iterator pins its collection's entry positions
                        busy_maps.insert(map.0);
                        mark_val(Value::Object(*map), &mut mo, &mut ms, &mut mb, &mut work_o);
                    }
                    // weak entries are not traced here: see the ephemeron pass below
                    ObjKind::WeakMap(_) | ObjKind::WeakSet(_) => weak_objs.push(oi),
                    ObjKind::WeakRef(_) => weak_refs.push(oi),
                    ObjKind::BigInt(b) => mark_val(Value::BigInt(*b), &mut mo, &mut ms, &mut mb, &mut work_o),
                    ObjKind::FinReg(d) => {
                        // the callback and the held values are strong; targets and tokens are not
                        mark_val(d.callback, &mut mo, &mut ms, &mut mb, &mut work_o);
                        for c in &d.cells {
                            mark_val(c.held, &mut mo, &mut ms, &mut mb, &mut work_o);
                        }
                        weak_refs.push(oi);
                    }
                    other => other.trace_extra(&mut |v| mark_val(v, &mut mo, &mut ms, &mut mb, &mut work_o), &mut |e| mark_env(e, &mut me, &mut work_e)),
                }
            } else if let Some(ei) = work_e.pop() {
                let Some(Some(e)) = self.envs.get(ei as usize) else { continue };
                if let Some(p) = e.parent {
                    mark_env(p, &mut me, &mut work_e);
                }
                for v in e.slots.iter().flatten() {
                    mark_val(*v, &mut mo, &mut ms, &mut mb, &mut work_o);
                }
            } else {
                // ephemerons: a weak entry's value is alive only while its key is
                for &wi in &weak_objs {
                    let Some(Some(o)) = self.objs.get(wi as usize) else { continue };
                    if let ObjKind::WeakMap(m) | ObjKind::WeakSet(m) = &o.kind {
                        for (k, v) in m.iter() {
                            if mo.get(*k as usize).copied().unwrap_or(false) {
                                mark_val(*v, &mut mo, &mut ms, &mut mb, &mut work_o);
                            }
                        }
                    }
                }
                if work_o.is_empty() {
                    break;
                }
            }
        }
        for wi in weak_objs {
            if let Some(Some(o)) = self.objs.get_mut(wi as usize) {
                if let ObjKind::WeakMap(m) | ObjKind::WeakSet(m) = &mut o.kind {
                    m.retain(|k, _| mo.get(*k as usize).copied().unwrap_or(false));
                }
            }
        }
        // weak references to dead targets are cleared; registries get a cleanup job per dead target
        let alive = |o: ObjId| mo.get(o.0 as usize).copied().unwrap_or(false);
        let mut cleanups: Vec<Job> = Vec::new();
        for wi in weak_refs {
            match self.objs.get_mut(wi as usize).and_then(|o| o.as_mut()).map(|o| &mut o.kind) {
                Some(ObjKind::WeakRef(t)) => {
                    if matches!(*t, Some(x) if !alive(x)) {
                        *t = None;
                    }
                }
                Some(ObjKind::FinReg(d)) => {
                    let callback = d.callback;
                    d.cells.retain_mut(|c| {
                        if matches!(c.token, Some(t) if !alive(t)) {
                            c.token = None;
                        }
                        if alive(c.target) {
                            return true;
                        }
                        cleanups.push(Job::Cleanup { callback, held: c.held });
                        false
                    });
                }
                _ => {}
            }
        }
        self.jobs.extend(cleanups);
        let mut measure = ObjMeasure::default();
        for (i, m) in mo.iter().enumerate() {
            match &mut self.objs[i] {
                Some(_) if !m => {
                    if let Some(o) = self.objs[i].take() {
                        self.prop_pool.put(o.props.into_storage());
                        if let ObjKind::Function(mut b) = o.kind {
                            if self.func_pool.len() < FUNC_POOL_MAX {
                                // drop what it holds now, keep the allocation
                                *b = FuncData::GenMethod(0);
                                self.func_pool.push(b);
                            }
                        }
                    }
                    self.free_objs.push(i as u32);
                }
                Some(o) => {
                    if let ObjKind::Map(d) | ObjKind::Set(d) = &mut o.kind {
                        if d.entries.len() > d.live && !busy_maps.contains(&(i as u32)) {
                            d.compact();
                        }
                    }
                    // the heap measure's object part, taken in this pass (no second walk)
                    measure.add(o);
                }
                None => {}
            }
        }
        for (i, m) in me.iter().enumerate() {
            if !m && self.envs[i].is_some() {
                if let Some(e) = self.envs[i].take() {
                    let c = e.slots.capacity();
                    if (1..ENV_POOL_SIZES).contains(&c) {
                        if self.env_pool.len() < ENV_POOL_SIZES {
                            self.env_pool.resize_with(ENV_POOL_SIZES, Vec::new);
                        }
                        if self.env_pool[c].len() < ENV_POOL_MAX {
                            self.env_pool[c].push(e.slots);
                        }
                    }
                }
                self.free_envs.push(i as u32);
            }
        }
        for (i, m) in mb.iter().enumerate() {
            if !m && self.bigs[i].is_some() {
                self.bigs[i] = None;
                self.free_bigs.push(i as u32);
            }
        }
        // compiled patterns no live RegExp uses stay cached only while they are small in total
        let idle: usize = self.regex_cache.values().filter(|p| Rc::strong_count(p) == 1).map(|p| p.bytes).sum();
        if idle > (256 << 10) || self.regex_cache.len() > 512 {
            self.regex_cache.retain(|_, p| Rc::strong_count(p) > 1);
        }
        // the live heap, every live rope charged the text it needs (see `flat_text`); a rope's
        // parts are not marked and not counted
        let measured = self.measure_heap_rest(measure.bytes, Some(&ms));
        if measured + self.permanent_bytes <= self.limits.max_heap_bytes {
            // live ropes are made flat here (their parts are all still present): a rope keeps a
            // node per `+=`, so between collections at most what was concatenated since the
            // last one is held as nodes, and parts nothing else uses are freed now
            for (i, m) in ms.iter().enumerate() {
                if let (true, Some(e)) = (*m, &self.strs[i]) {
                    if e.flat.get().is_none() && e.rope.is_some() {
                        let _ = e.flat.set(self.flatten(e));
                    }
                }
            }
        } else {
            // all that text does not fit under the limit: none is built (the total, over the
            // limit, makes the caller raise the out-of-memory abort), and the live ropes keep
            // their parts
            let mut todo: Vec<StrId> = Vec::new();
            for (i, m) in ms.iter().enumerate() {
                if let (true, Some(e)) = (*m, &self.strs[i]) {
                    if let (None, Some((l, r))) = (e.flat.get(), e.rope) {
                        todo.push(l);
                        todo.push(r);
                    }
                }
            }
            while let Some(s) = todo.pop() {
                let i = s.0 as usize;
                if s.as_atom().is_some() || ms.get(i).copied().unwrap_or(true) {
                    continue;
                }
                ms[i] = true;
                if let Some(Some(e)) = self.strs.get(i) {
                    if let (None, Some((l, r))) = (e.flat.get(), e.rope) {
                        todo.push(l);
                        todo.push(r);
                    }
                }
            }
        }
        for (i, m) in ms.iter().enumerate() {
            if !m && self.strs[i].is_some() {
                self.strs[i] = None;
                self.free_strs.push(i as u32);
            } else if let Some(e) = &mut self.strs[i] {
                // a flat rope no longer needs its parts
                if e.rope.is_some() && e.flat.get().is_some() {
                    e.rope = None;
                }
            }
        }
        // flat texts were already counted as the ropes' pending text (8 bytes over per rope)
        self.heap_bytes = measured;
        self.flat_bytes.set(0);
        let live = self.total_heap();
        let max = self.limits.max_heap_bytes;
        self.gc_threshold = next_threshold(live, max);
        self.gc_requested = false;
    }
}

/// What live objects are charged: each one's estimate, the source text kept alive by closures
/// of script-compiled code (once per text) and what uncompiled functions keep (once).
#[derive(Default)]
struct ObjMeasure {
    bytes: usize,
    sources: std::collections::HashSet<usize>,
    kept: Option<crate::lazy::KeptCount>,
}

impl ObjMeasure {
    #[inline]
    fn add(&mut self, o: &Object) {
        self.bytes += o.size_estimate();
        if let ObjKind::Function(f) = &o.kind {
            if let FuncData::Closure(c) = &**f {
                if c.code.dynamic && self.sources.insert(c.code.source.as_ptr() as usize) {
                    self.bytes += c.code.source_charge;
                }
                if c.code.ops.is_empty() && c.code.lazy.is_some() {
                    self.bytes += self.kept.get_or_insert_with(Default::default).charge(&c.code.f);
                }
            }
        }
    }
}

/// Next collection point: the heap may double (as before) and is collected at `GC_MIN_STEP`
/// at the earliest (as before), but it grows by at most `GC_MAX_STEP` past the live size (a
/// large heap no longer doubles: low memory comes first). Never past the heap limit unless
/// already within a megabyte of it (as before).
///
/// Measured (gc_bench): more headroom for small heaps (8 or 16 MB minimum steps) did not make
/// collection cheaper here. Every collection measures and sweeps the whole arena, so the
/// collector's work follows the bytes allocated, not the number of collections, and the
/// bigger arena was slower to sweep (cache misses) while raising the peak.
pub(crate) const GC_MIN_STEP: usize = 4 << 20;
pub(crate) const GC_MAX_STEP: usize = 64 << 20;

pub(crate) fn next_threshold(live: usize, max: usize) -> usize {
    (live + live.min(GC_MAX_STEP)).max(GC_MIN_STEP).min(max.max(live + (1 << 20)))
}

#[cfg(test)]
mod threshold_tests {
    use super::next_threshold;
    const MB: usize = 1 << 20;

    #[test]
    fn headroom_is_bounded_and_respects_the_limit() {
        assert_eq!(next_threshold(MB, 512 * MB), 4 * MB);
        assert_eq!(next_threshold(3 * MB, 512 * MB), 6 * MB);
        assert_eq!(next_threshold(20 * MB, 512 * MB), 40 * MB);
        assert_eq!(next_threshold(200 * MB, 512 * MB), 264 * MB);
        // near the heap limit: capped at the limit, or live + 1 MB when already past it
        assert_eq!(next_threshold(300 * MB, 320 * MB), 320 * MB);
        assert_eq!(next_threshold(330 * MB, 320 * MB), 331 * MB);
    }
}
