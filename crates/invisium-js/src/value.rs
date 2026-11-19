//! Value representation and heap object layout.

use std::collections::HashMap;
use std::rc::Rc;

/// Handle to a string. Strings with the high bit set are interned atoms (never collected).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct StrId(pub(crate) u32);
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct SymId(pub(crate) u32);
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ObjId(pub(crate) u32);
/// Handle to a BigInt (an immutable arbitrary-precision integer owned by the runtime).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct BigId(pub(crate) u32);
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Atom(pub(crate) u32);
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct EnvId(pub(crate) u32);

pub const ATOM_BIT: u32 = 0x8000_0000;

impl StrId {
    pub(crate) fn from_atom(a: Atom) -> StrId {
        StrId(a.0 | ATOM_BIT)
    }
    pub(crate) fn as_atom(self) -> Option<Atom> {
        if self.0 & ATOM_BIT != 0 { Some(Atom(self.0 & !ATOM_BIT)) } else { None }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Value {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(StrId),
    Symbol(SymId),
    Object(ObjId),
    BigInt(BigId),
}

impl Value {
    pub fn is_nullish(self) -> bool {
        matches!(self, Value::Undefined | Value::Null)
    }
    pub fn as_obj(self) -> Option<ObjId> {
        if let Value::Object(o) = self { Some(o) } else { None }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PropKey {
    Str(Atom),
    Sym(SymId),
}

pub const WRITABLE: u8 = 1;
pub const ENUMERABLE: u8 = 2;
pub const CONFIGURABLE: u8 = 4;
pub const ACCESSOR: u8 = 8;
pub const DEFAULT_FLAGS: u8 = WRITABLE | ENUMERABLE | CONFIGURABLE;
pub const HIDDEN: u8 = WRITABLE | CONFIGURABLE;

/// `Object::integrity` bits (arrays): the level of the elements in the element vector.
pub const INTEG_LEVEL: u8 = 3;
/// Some index properties are kept in the property map (accessors, other attributes).
pub const IDX_SIDE: u8 = 4;
/// The array's `length` is read-only.
pub const LEN_RO: u8 = 8;

/// Attributes of an element held in an array's element vector at integrity `level`.
#[inline]
pub fn elem_flags(integrity: u8) -> u8 {
    match integrity & INTEG_LEVEL {
        0 => DEFAULT_FLAGS,
        1 => ENUMERABLE | WRITABLE,
        _ => ENUMERABLE,
    }
}

/// A property slot. For accessors `value` holds the getter and `setter` the setter.
#[derive(Clone, Copy, Debug)]
pub struct Prop {
    pub value: Value,
    pub setter: Value,
    pub flags: u8,
}

impl Prop {
    pub fn data(value: Value, flags: u8) -> Prop {
        Prop { value, setter: Value::Undefined, flags }
    }
    pub fn is_accessor(&self) -> bool {
        self.flags & ACCESSOR != 0
    }
}

/// A multiply-rotate hasher for maps keyed by engine handles (atoms, symbols, object ids).
/// Those keys are small integers handed out in sequence, never text a script chooses, so
/// SipHash's flooding resistance buys nothing there and costs a lot on every lookup.
#[derive(Default, Clone, Copy)]
pub struct HandleHasher(u64);

const HANDLE_SEED: u64 = 0x51_7c_c1_b7_27_22_0a_95;

impl std::hash::Hasher for HandleHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(b as u64);
        }
    }
    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.write_u64(i as u64);
    }
    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.write_u64(i as u64);
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(HANDLE_SEED);
    }
    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.write_u64(i as u64);
    }
    #[inline]
    fn write_isize(&mut self, i: isize) {
        self.write_u64(i as u64);
    }
    #[inline]
    fn finish(&self) -> u64 {
        // fold the high bits down: a product's low bits depend only on the input's low bits,
        // so handles congruent modulo a power of two would share buckets in small tables
        self.0 ^ (self.0 >> 32)
    }
}

pub type HandleMap<K, V> = HashMap<K, V, std::hash::BuildHasherDefault<HandleHasher>>;

/// A heap string: flat text, or a rope (`left` followed by `right`, made by concatenation)
/// whose text is built on first use and kept. A rope's parts stay alive until it is flat.
pub struct StrEntry {
    pub(crate) flat: std::cell::OnceCell<Rc<[u16]>>,
    pub(crate) rope: Option<(StrId, StrId)>,
    pub(crate) len: u32,
}

impl StrEntry {
    pub fn flat(units: Rc<[u16]>) -> StrEntry {
        let len = units.len() as u32;
        StrEntry { flat: std::cell::OnceCell::from(units), rope: None, len }
    }
}

/// One stored property: key, value (an accessor's getter) and attributes. An accessor's setter
/// lives out of line (`PropExtra::setters[aux]`): most properties are data properties, so the
/// entry stays 32 bytes instead of carrying a second value.
#[derive(Clone, Copy, Debug)]
pub struct Slot {
    pub key: PropKey,
    pub value: Value,
    pub flags: u8,
    /// Accessors: index of the setter in `PropExtra::setters`.
    aux: u32,
}

impl Slot {
    #[inline]
    pub fn is_accessor(&self) -> bool {
        self.flags & ACCESSOR != 0
    }
}

/// The parts of a property map only some objects need: the hash index of a large map and the
/// setters of accessors.
#[derive(Default)]
struct PropExtra {
    index: Option<HandleMap<PropKey, u32>>,
    setters: Vec<Value>,
    /// Setter slots no accessor uses (blanked when an accessor became a data property or
    /// went away), reused before the list grows: the list never holds more slots than the
    /// most accessors the map had at once, and a remove compacts it.
    free: Vec<u32>,
}

/// Insertion-ordered property map with a hash index once it grows.
#[derive(Default)]
pub struct PropMap {
    entries: Vec<Slot>,
    extra: Option<Box<PropExtra>>,
}

const INDEX_THRESHOLD: usize = 12;

/// Capacities of the property vectors `PropPool` keeps.
const POOL_CAPS: [usize; 3] = [4, 8, 16];
/// Most bytes of spare property storage a runtime keeps (allocator-level slack, like a
/// vector's spare capacity: not counted as script heap).
const POOL_MAX_BYTES: usize = 2 << 20;

/// Property storage of collected objects, kept for the next objects that need it: the system
/// allocator is much slower than reusing a vector, and most objects have a handful of properties.
#[derive(Default)]
pub struct PropPool {
    free: [Vec<Vec<Slot>>; 3],
    bytes: usize,
}

impl PropPool {
    pub fn put(&mut self, mut v: Vec<Slot>) {
        let Some(c) = POOL_CAPS.iter().position(|&n| n == v.capacity()) else { return };
        let b = v.capacity() * std::mem::size_of::<Slot>();
        if self.bytes + b <= POOL_MAX_BYTES {
            v.clear();
            self.bytes += b;
            self.free[c].push(v);
        }
    }
    fn get(&mut self, c: usize) -> Vec<Slot> {
        match self.free[c].pop() {
            Some(v) => {
                self.bytes -= v.capacity() * std::mem::size_of::<Slot>();
                v
            }
            None => Vec::with_capacity(POOL_CAPS[c]),
        }
    }
}

impl PropMap {
    #[inline]
    fn index(&self) -> Option<&HandleMap<PropKey, u32>> {
        self.extra.as_ref().and_then(|x| x.index.as_ref())
    }
    #[inline]
    fn pos(&self, k: PropKey) -> Option<usize> {
        match self.index() {
            Some(ix) => ix.get(&k).map(|&i| i as usize),
            None => self.entries.iter().position(|s| s.key == k),
        }
    }
    /// Makes room for one more entry, growing small maps with storage from `pool` (the old
    /// storage goes back to it).
    #[inline]
    pub fn reserve_one(&mut self, pool: &mut PropPool) {
        if self.entries.len() < self.entries.capacity() {
            return;
        }
        let next = match self.entries.capacity() {
            0 => 0,
            4 => 1,
            8 => 2,
            _ => return,
        };
        let mut v = pool.get(next);
        v.append(&mut self.entries);
        let old = std::mem::replace(&mut self.entries, v);
        pool.put(old);
    }
    /// The entry storage, for reuse once the object is dead.
    pub fn into_storage(self) -> Vec<Slot> {
        self.entries
    }
    /// Position of `k` in insertion order.
    #[inline]
    pub fn find(&self, k: PropKey) -> Option<usize> {
        self.pos(k)
    }
    #[inline]
    pub fn slot_at(&self, i: usize) -> Option<&Slot> {
        self.entries.get(i)
    }
    /// The entry at `i`, for changing its value or attributes in place (not its kind: an
    /// accessor stays an accessor, a data property a data property).
    #[inline]
    pub fn slot_at_mut(&mut self, i: usize) -> Option<&mut Slot> {
        self.entries.get_mut(i)
    }
    #[inline]
    fn setter_of(&self, s: &Slot) -> Value {
        if s.flags & ACCESSOR == 0 {
            return Value::Undefined;
        }
        self.extra.as_ref().and_then(|x| x.setters.get(s.aux as usize).copied()).unwrap_or(Value::Undefined)
    }
    #[inline]
    fn prop_of(&self, s: &Slot) -> Prop {
        Prop { value: s.value, setter: self.setter_of(s), flags: s.flags }
    }
    #[inline]
    pub fn get(&self, k: PropKey) -> Option<Prop> {
        self.pos(k).map(|i| self.prop_of(&self.entries[i]))
    }
    /// The entry of `k`, for changing its value or attributes in place (see `slot_at_mut`).
    #[inline]
    pub fn slot_mut(&mut self, k: PropKey) -> Option<&mut Slot> {
        match self.pos(k) {
            Some(i) => Some(&mut self.entries[i]),
            None => None,
        }
    }
    /// The setter slot for a new accessor entry (reusing `old`, the slot of the accessor it
    /// replaces).
    fn store_setter(&mut self, old: Option<u32>, setter: Value) -> u32 {
        let x = self.extra.get_or_insert_with(Default::default);
        match old {
            Some(i) if (i as usize) < x.setters.len() => {
                x.setters[i as usize] = setter;
                i
            }
            _ => match x.free.pop() {
                Some(i) if (i as usize) < x.setters.len() => {
                    x.setters[i as usize] = setter;
                    i
                }
                _ => {
                    x.setters.push(setter);
                    x.setters.len() as u32 - 1
                }
            },
        }
    }
    /// Blanks the setter slot `i` of an accessor that is gone and makes it reusable.
    fn release_setter(&mut self, i: u32) {
        if let Some(x) = self.extra.as_mut() {
            if let Some(s) = x.setters.get_mut(i as usize) {
                *s = Value::Undefined;
                x.free.push(i);
            }
        }
    }
    fn slot_for(&mut self, k: PropKey, p: Prop, old: Option<&Slot>) -> Slot {
        let old_aux = old.filter(|s| s.is_accessor()).map(|s| s.aux);
        let aux = if p.is_accessor() {
            self.store_setter(old_aux, p.setter)
        } else {
            if let Some(i) = old_aux {
                self.release_setter(i);
            }
            0
        };
        Slot { key: k, value: p.value, flags: p.flags, aux }
    }
    /// Inserts or replaces; returns true when a new entry was added.
    pub fn insert(&mut self, k: PropKey, p: Prop) -> bool {
        if let Some(i) = self.pos(k) {
            let old = self.entries[i];
            self.entries[i] = self.slot_for(k, p, Some(&old));
            return false;
        }
        let s = self.slot_for(k, p, None);
        self.entries.push(s);
        let n = self.entries.len();
        match self.extra.as_mut().and_then(|x| x.index.as_mut()) {
            Some(ix) => {
                ix.insert(k, n as u32 - 1);
            }
            None if n > INDEX_THRESHOLD => self.rebuild(),
            None => {}
        }
        true
    }
    /// Appends a data property the caller knows is absent (no search).
    #[inline]
    pub fn push_new_data(&mut self, k: PropKey, v: Value, flags: u8) {
        self.entries.push(Slot { key: k, value: v, flags, aux: 0 });
        let n = self.entries.len();
        match self.extra.as_mut().and_then(|x| x.index.as_mut()) {
            Some(ix) => {
                ix.insert(k, n as u32 - 1);
            }
            None if n > INDEX_THRESHOLD => self.rebuild(),
            None => {}
        }
    }
    /// Rebuilds the hash index (and drops setters no accessor refers to any more).
    fn rebuild(&mut self) {
        let n = self.entries.len();
        let x = self.extra.get_or_insert_with(Default::default);
        if n > INDEX_THRESHOLD {
            let mut ix = HandleMap::with_capacity_and_hasher(n, Default::default());
            for (i, s) in self.entries.iter().enumerate() {
                ix.insert(s.key, i as u32);
            }
            x.index = Some(ix);
        } else {
            x.index = None;
        }
        let live = self.entries.iter().filter(|s| s.flags & ACCESSOR != 0).count();
        if x.setters.len() > 2 * live + 4 {
            let mut setters = Vec::with_capacity(live);
            for s in self.entries.iter_mut().filter(|s| s.flags & ACCESSOR != 0) {
                setters.push(x.setters.get(s.aux as usize).copied().unwrap_or(Value::Undefined));
                s.aux = setters.len() as u32 - 1;
            }
            x.setters = setters;
            x.free.clear();
        }
        if x.index.is_none() && x.setters.is_empty() {
            self.extra = None;
        }
    }
    pub fn remove(&mut self, k: PropKey) -> bool {
        match self.pos(k) {
            Some(i) => {
                let old = self.entries.remove(i);
                if old.is_accessor() {
                    self.release_setter(old.aux);
                }
                if self.extra.is_some() {
                    self.rebuild();
                }
                true
            }
            None => false,
        }
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    /// Bytes this map owns outside the object (entry vector, hash index, setters), for the
    /// bytes-per-object report.
    #[cfg(test)]
    pub fn footprint(&self) -> usize {
        let e = self.entries.capacity() * std::mem::size_of::<Slot>();
        let x = self.extra.as_ref().map_or(0, |x| {
            std::mem::size_of::<PropExtra>()
                + x.index.as_ref().map_or(0, |m| m.capacity() * (std::mem::size_of::<(PropKey, u32)>() + 1))
                + x.setters.capacity() * 16
        });
        e + x
    }
    /// Bytes of the setter list (and its free slots), for the heap measure (the hash index is
    /// covered by the per-property charge).
    pub fn extra_bytes(&self) -> usize {
        self.extra.as_ref().map_or(0, |x| x.setters.capacity() * 16 + x.free.capacity() * 4)
    }
    /// Every property in order, by value (accessors with their setters).
    pub fn iter(&self) -> impl Iterator<Item = (PropKey, Prop)> + '_ {
        self.entries.iter().map(move |s| (s.key, self.prop_of(s)))
    }
    pub fn keys(&self) -> impl Iterator<Item = PropKey> + '_ {
        self.entries.iter().map(|s| s.key)
    }
    /// The entries, for changing values or attributes in place (see `slot_at_mut`).
    pub fn slots_mut(&mut self) -> impl Iterator<Item = &mut Slot> {
        self.entries.iter_mut()
    }
    /// Every value the map holds (for the collector): values, getters and setters.
    pub fn trace(&self, f: &mut impl FnMut(Value)) {
        for s in &self.entries {
            f(s.value);
        }
        if let Some(x) = &self.extra {
            for v in &x.setters {
                f(*v);
            }
        }
    }
}

pub type NativeFn = Rc<dyn Fn(&mut crate::Runtime, Value, &[Value]) -> Result<Value, crate::Thrown>>;

pub struct Closure {
    pub code: Rc<crate::rtcode::Code>,
    pub env: Option<EnvId>,
    /// Arrow functions: captured `this` / `new.target`.
    pub this_val: Value,
    pub new_target: Value,
    pub home: Option<ObjId>,
    /// Arrow functions inside derived constructors: the constructor whose parent `super()` calls.
    pub ctor_callee: Option<ObjId>,
    /// Class constructors: the instance-field initialiser.
    pub fields: Option<ObjId>,
}

/// Engine-internal native: receives its captured values (`slots`), which the collector traces.
pub type InternFn = fn(&mut crate::Runtime, &[Value], Value, &[Value]) -> Result<Value, crate::runtime::Exc>;

/// A built-in native written in this crate: called directly, its exceptions passed as they are.
pub type BuiltinFn = fn(&mut crate::Runtime, Value, &[Value]) -> Result<Value, crate::runtime::Exc>;

pub enum FuncData {
    Closure(Closure),
    Native { f: NativeFn, ctor: bool },
    Builtin { f: BuiltinFn, ctor: bool },
    Bound { target: ObjId, this: Value, args: Vec<Value> },
    Intern { f: InternFn, slots: Vec<Value> },
    /// Generator / async-generator `next` (0, 3), `throw` (1, 4), `return` (2, 5): resumes a
    /// suspended frame on the VM's own frame stack instead of recursing natively.
    GenMethod(u8),
}

/// What happens when a promise settles.
#[derive(Clone, Copy)]
pub enum Reaction {
    /// `then` handlers; `derived` is the promise returned by `then` (None for internal uses).
    Then { on_ok: Value, on_err: Value, derived: Option<ObjId> },
    /// `then` handlers whose derived promise came from a foreign constructor: `cap` is the
    /// internal `[resolve, reject]` record of its PromiseCapability.
    ThenCap { on_ok: Value, on_err: Value, cap: ObjId },
    /// Resume the coroutine (async function / async generator) suspended at an `await`.
    Await { coro: ObjId },
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum GenStatus { Start, Yielded, Awaiting, Running, Done }

/// A frame taken off the VM stacks while its generator / async function is suspended.
pub struct SavedFrame {
    pub frame: crate::vm::Frame,
    pub locals: Vec<Option<Value>>,
    /// Arguments followed by the operand stack.
    pub stack: Vec<Value>,
    /// Handlers with `sp` relative to the frame's `args_base`.
    pub handlers: Vec<crate::vm::Handler>,
}

/// A queued `next` / `throw` / `return` call on an async generator.
pub struct GenRequest {
    pub mode: u8,
    pub value: Value,
    pub promise: ObjId,
}

pub struct GenState {
    pub status: GenStatus,
    /// 0 = generator, 1 = async function, 2 = async generator.
    pub kind: u8,
    pub frame: Option<Box<SavedFrame>>,
    /// Suspended inside `yield*`: a resume delivers (value, mode) instead of acting on the mode.
    pub delegating: bool,
    pub pending_return: Value,
    /// Async functions: the promise the call returned.
    pub promise: Option<ObjId>,
    pub queue: std::collections::VecDeque<GenRequest>,
}

impl GenState {
    fn trace(&self, f: &mut dyn FnMut(Value), fe: &mut dyn FnMut(EnvId)) {
        f(self.pending_return);
        if let Some(p) = self.promise {
            f(Value::Object(p));
        }
        for r in &self.queue {
            f(r.value);
            f(Value::Object(r.promise));
        }
        if let Some(s) = &self.frame {
            s.frame.trace(f, fe);
            s.locals.iter().flatten().for_each(|v| f(*v));
            s.stack.iter().for_each(|v| f(*v));
            s.handlers.iter().filter_map(|h| h.env).for_each(fe);
        }
    }
}

pub struct PromiseData {
    /// 0 = pending, 1 = fulfilled, 2 = rejected.
    pub state: u8,
    pub value: Value,
    pub reactions: Vec<Reaction>,
    pub handled: bool,
}

/// An entry of the promise job (microtask) queue.
#[derive(Clone, Copy)]
pub enum Job {
    Reaction { reaction: Reaction, rejected: bool, value: Value },
    Thenable { promise: ObjId, thenable: Value, then: Value },
    Call(Value),
    /// A FinalizationRegistry callback for a collected target: `callback(held)`.
    Cleanup { callback: Value, held: Value },
}

/// One `FinalizationRegistry.prototype.register` entry; `target` and `token` are weak.
pub struct FinCell {
    pub target: ObjId,
    pub held: Value,
    pub token: Option<ObjId>,
}

pub struct FinRegData {
    pub callback: Value,
    pub cells: Vec<FinCell>,
}

impl Reaction {
    pub fn trace(&self, f: &mut dyn FnMut(Value)) {
        match self {
            Reaction::Then { on_ok, on_err, derived } => {
                f(*on_ok);
                f(*on_err);
                if let Some(d) = derived {
                    f(Value::Object(*d));
                }
            }
            Reaction::ThenCap { on_ok, on_err, cap } => {
                f(*on_ok);
                f(*on_err);
                f(Value::Object(*cap));
            }
            Reaction::Await { coro } => f(Value::Object(*coro)),
        }
    }
}

impl Job {
    pub fn trace(&self, f: &mut dyn FnMut(Value)) {
        match self {
            Job::Reaction { reaction, value, .. } => {
                reaction.trace(f);
                f(*value);
            }
            Job::Thenable { promise, thenable, then } => {
                f(Value::Object(*promise));
                f(*thenable);
                f(*then);
            }
            Job::Call(v) => f(*v),
            Job::Cleanup { callback, held } => {
                f(*callback);
                f(*held);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum IterKind { Keys, Values, Entries }

pub enum ObjKind {
    Ordinary,
    Array(Vec<Option<Value>>),
    Function(Box<FuncData>),
    Error,
    Boolean(bool),
    Number(f64),
    String(StrId),
    Symbol(SymId),
    /// `Some`: a sloppy function's arguments object whose indices alias its parameters.
    Arguments(Option<Box<ArgMap>>),
    Host(u32, u64),
    /// `internal`: made by the engine's own iteration of a pristine array (`get_iterator`),
    /// never handed to script.
    ArrayIter { target: Value, index: u32, kind: IterKind, done: bool, internal: bool },
    StringIter { s: StrId, pos: u32 },
    ForIn { keys: Vec<StrId>, index: usize, obj: Value },
    /// Time value in milliseconds since the epoch (NaN = invalid date).
    Date(f64),
    /// Raw bytes; typed arrays and DataViews point at the buffer object by handle.
    ArrayBuffer(BufStore),
    /// `length` counts elements.
    TypedArray(ViewData),
    /// `length` counts bytes; `kind` is unused.
    DataView(ViewData),
    /// A compiled pattern, shared with the runtime's regex cache.
    RegExp(Rc<RegexProg>),
    /// The iterator returned by `RegExp.prototype[Symbol.matchAll]`.
    RegExpStringIter { rx: Value, s: StrId, global: bool, unicode: bool, done: bool },
    Promise(Box<PromiseData>),
    Generator(Box<GenState>),
    /// Async iterator wrapping a sync iterator (`for await` over a sync iterable).
    AsyncFromSync(Value),
    Map(Box<MapData>),
    /// A Set stores each element as both key and value of its `MapData`.
    Set(Box<MapData>),
    MapIter { map: ObjId, pos: usize, kind: IterKind },
    /// Weak collections, keyed by object handle. The collector treats entries as ephemerons
    /// and drops those whose key died (see `collect_garbage`).
    WeakMap(Box<HashMap<u32, Value>>),
    WeakSet(Box<HashMap<u32, Value>>),
    Proxy(ProxyData),
    /// A BigInt wrapper object (`Object(1n)`).
    BigInt(BigId),
    /// The target is not traced; the collector clears it when the target dies.
    WeakRef(Option<ObjId>),
    FinReg(Box<FinRegData>),
    /// An `Intl` service object (DateTimeFormat, NumberFormat, ...).
    Intl(Box<crate::builtins::intl::IntlObj>),
    /// A module import binding: the exporting module's environment and binding slot.
    ImportCell(EnvId, u32),
}

/// The parameter bindings a mapped arguments object aliases: index -> slot of `env`
/// (`u32::MAX` once the index is unmapped).
pub struct ArgMap {
    pub env: EnvId,
    pub slots: Vec<u32>,
}

/// Element type of a typed array.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TypedKind { Int8, Uint8, Uint8Clamped, Int16, Uint16, Int32, Uint32, Float32, Float64, BigInt64, BigUint64 }

impl TypedKind {
    pub const ALL: [TypedKind; 11] = [
        TypedKind::Int8, TypedKind::Uint8, TypedKind::Uint8Clamped, TypedKind::Int16, TypedKind::Uint16,
        TypedKind::Int32, TypedKind::Uint32, TypedKind::Float32, TypedKind::Float64, TypedKind::BigInt64, TypedKind::BigUint64,
    ];
    pub fn size(self) -> usize {
        match self {
            TypedKind::Int8 | TypedKind::Uint8 | TypedKind::Uint8Clamped => 1,
            TypedKind::Int16 | TypedKind::Uint16 => 2,
            TypedKind::Int32 | TypedKind::Uint32 | TypedKind::Float32 => 4,
            TypedKind::Float64 | TypedKind::BigInt64 | TypedKind::BigUint64 => 8,
        }
    }
    pub fn name(self) -> &'static str {
        [
            "Int8Array", "Uint8Array", "Uint8ClampedArray", "Int16Array", "Uint16Array", "Int32Array", "Uint32Array", "Float32Array",
            "Float64Array", "BigInt64Array", "BigUint64Array",
        ][self as usize]
    }
    /// Elements are BigInts (64-bit integers) rather than Numbers.
    pub fn is_big(self) -> bool {
        matches!(self, TypedKind::BigInt64 | TypedKind::BigUint64)
    }
}

/// Bytes an embedder shares with an ArrayBuffer (see `Runtime::new_shared_array_buffer`).
pub type SharedBytes = Rc<std::cell::RefCell<Vec<u8>>>;

/// Where an ArrayBuffer's bytes live.
pub enum BufStore {
    Own(Vec<u8>),
    /// The embedder's bytes; `len` is the byteLength fixed when the buffer was made.
    Shared { bytes: SharedBytes, len: usize },
    Detached,
}

/// A window onto an ArrayBuffer: a typed array or a DataView.
#[derive(Clone, Copy)]
pub struct ViewData {
    pub buffer: ObjId,
    /// Byte offset into the buffer.
    pub offset: usize,
    pub length: usize,
    pub kind: TypedKind,
}

/// A compiled regular expression with the pattern text it came from.
pub struct RegexProg {
    pub regex: invisium_regex::Regex,
    pub source: Rc<[u16]>,
    /// Heap charge: compiled program plus pattern text.
    pub bytes: usize,
}

/// A Proxy exotic object; `target`/`handler` are None once revoked.
#[derive(Clone, Copy)]
pub struct ProxyData {
    pub target: Option<ObjId>,
    pub handler: Option<ObjId>,
    pub callable: bool,
    pub ctor: bool,
}

/// Hashable identity of a value under SameValueZero.
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum MapKey {
    Undefined,
    Null,
    Bool(bool),
    Num(u64),
    Str(Rc<[u16]>),
    Sym(u32),
    Obj(u32),
    /// A BigInt by value: sign and magnitude.
    Big(bool, Rc<[u32]>),
}

#[derive(Default)]
pub struct MapData {
    /// Insertion-ordered entries. A deleted entry leaves a tombstone so live iterators keep
    /// their position; tombstones are squeezed out by the collector when no iterator is alive.
    pub entries: Vec<Option<(Value, Value)>>,
    pub index: HashMap<MapKey, usize>,
    pub live: usize,
}

impl MapData {
    /// Removes the tombstones (only valid while no iterator holds a position).
    pub fn compact(&mut self) {
        let mut remap = Vec::with_capacity(self.entries.len());
        let mut n = 0;
        for e in &self.entries {
            remap.push(n);
            if e.is_some() {
                n += 1;
            }
        }
        self.entries.retain(|e| e.is_some());
        self.entries.shrink_to_fit();
        for v in self.index.values_mut() {
            *v = remap.get(*v).copied().unwrap_or(0);
        }
    }
}

impl ObjKind {
    /// Reports the values held by the Milestone 2 object kinds to the collector.
    pub fn trace_extra(&self, f: &mut dyn FnMut(Value), fe: &mut dyn FnMut(EnvId)) {
        match self {
            ObjKind::Promise(p) => {
                f(p.value);
                for r in &p.reactions {
                    r.trace(f);
                }
            }
            ObjKind::Generator(g) => g.trace(f, fe),
            ObjKind::AsyncFromSync(it) => f(*it),
            ObjKind::Intl(d) => d.trace(f),
            ObjKind::ImportCell(e, _) => fe(*e),
            ObjKind::Arguments(Some(m)) => fe(m.env),
            ObjKind::TypedArray(v) | ObjKind::DataView(v) => f(Value::Object(v.buffer)),
            ObjKind::RegExpStringIter { rx, s, .. } => {
                f(*rx);
                f(Value::String(*s));
            }
            ObjKind::Proxy(p) => {
                for o in [p.target, p.handler].into_iter().flatten() {
                    f(Value::Object(o));
                }
            }
            ObjKind::Map(d) | ObjKind::Set(d) => {
                for (k, v) in d.entries.iter().flatten() {
                    f(*k);
                    f(*v);
                }
            }
            _ => {}
        }
    }
}

pub struct Object {
    pub proto: Option<ObjId>,
    pub kind: ObjKind,
    pub props: PropMap,
    pub extensible: bool,
    /// Arrays: bits `INTEG_LEVEL` = 1 sealed, 2 frozen (the attributes of every element held
    /// in the element vector); `IDX_SIDE`: some index properties with other attributes live in
    /// `props` (their element slot is a hole); `LEN_RO`: `length` is not writable.
    /// Every bit set takes the array off the element fast paths (they need `integrity == 0`).
    pub integrity: u8,
}

impl Object {
    pub fn new(proto: Option<ObjId>, kind: ObjKind) -> Object {
        Object { proto, kind, props: PropMap::default(), extensible: true, integrity: 0 }
    }
    pub fn size_estimate(&self) -> usize {
        let base = 96 + self.props.len() * 48 + self.props.extra_bytes();
        base + match &self.kind {
            ObjKind::Array(v) => v.capacity() * 16,
            ObjKind::Function(f) => match &**f {
                FuncData::Bound { args, .. } => 64 + args.len() * 16,
                FuncData::Intern { slots, .. } => 48 + slots.len() * 16,
                // an uncompiled function also keeps what it needs to be compiled later (`lazy.rs`)
                FuncData::Closure(c) if c.code.ops.is_empty() => 128 + c.code.lazy.as_ref().map_or(0, |l| l.kept as usize),
                _ => 128,
            },
            ObjKind::ForIn { keys, .. } => keys.len() * 4,
            ObjKind::Promise(p) => 64 + p.reactions.capacity() * 56,
            ObjKind::Map(d) | ObjKind::Set(d) => 96 + d.entries.capacity() * 40 + d.index.len() * 56,
            ObjKind::WeakMap(m) | ObjKind::WeakSet(m) => 64 + m.len() * 40,
            ObjKind::FinReg(d) => 64 + d.cells.len() * 40,
            ObjKind::ArrayBuffer(BufStore::Own(b)) => b.capacity(),
            // a program is shared by the cache and every RegExp made from it: charge a share
            ObjKind::RegExp(p) => p.bytes / Rc::strong_count(p).max(1),
            ObjKind::Generator(g) => 160 + g.queue.len() * 40 + g.frame.as_ref().map(|s| 200 + (s.locals.len() + s.stack.len()) * 16 + s.handlers.len() * 40).unwrap_or(0),
            _ => 0,
        }
    }
}

pub struct Env {
    pub parent: Option<EnvId>,
    pub slots: Vec<Option<Value>>,
}

#[derive(Clone, Copy)]
pub struct GlobalLex {
    pub value: Option<Value>,
    pub mutable: bool,
}
