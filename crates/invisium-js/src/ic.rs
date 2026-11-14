//! Inline caches for named property reads and writes (`GetProp`, `GetPropKeep`, `PutProp`).
//!
//! A cache slot (one `u32` per op of a running function, see `rtcode::Code::ics`) holds
//! *position hints*: where on the lookup path the property was found, as `depth << 28 |
//! (index + 1)` (index bits 0 = no hint). `depth` counts prototype hops from the lookup's base
//! object, `index` is the property's position in that object's insertion-ordered map. Property
//! ops keep two such hints in their slot (see "two-entry slots" below); a slot that keeps
//! missing turns polymorphic (`MEGA`) and stops caching: the generic lookup is then cheaper
//! than refilling hints on every access.
//!
//! A hint is never trusted. Every use re-checks, on the objects actually reached:
//! - each object passed over (depth > 0) is neither a host object nor a proxy and has no own
//!   property with the key (so the ordinary lookup would also pass over it);
//! - the holder is neither a host object nor a proxy, the entry at `index` has exactly the key,
//!   and it is a data property (accessors always take the generic path).
//! Only then is the value used. So a hint can go stale in any way (properties added, deleted or
//! reordered, prototypes swapped, objects collected and their slots reused) and the result
//! stays the one the generic lookup gives: a stale hint only costs a miss. Nothing is cached
//! for keys that exotic objects answer outside their property map (array indices, `length`).

use crate::runtime::*;
use crate::value::*;

const DEPTH_SHIFT: u32 = 28;
const INDEX_MASK: u32 = (1 << DEPTH_SHIFT) - 1;
/// A slot that gave up caching.
pub(crate) const MEGA: u32 = u32::MAX;
/// Prototype hops a hint may span.
const MAX_DEPTH: u32 = 3;

#[inline]
fn opaque(kind: &ObjKind) -> bool {
    matches!(kind, ObjKind::Host(..) | ObjKind::Proxy(_))
}

impl Runtime {
    /// The object a named lookup on `v` starts at (primitives: their prototype).
    #[inline]
    pub(crate) fn lookup_base(&self, v: Value) -> Option<ObjId> {
        match v {
            Value::Object(o) => Some(o),
            Value::String(_) => self.intr.string_proto,
            Value::Number(_) => self.intr.number_proto,
            Value::Bool(_) => self.intr.boolean_proto,
            _ => None,
        }
    }

    /// A data property's value through a validated hint, or None.
    #[inline]
    pub(crate) fn ic_get(&self, base: ObjId, k: PropKey, hint: u32) -> Option<Value> {
        if hint & INDEX_MASK == 0 || hint == MEGA {
            return None;
        }
        let mut obj = self.obj(base);
        for _ in 0..((hint >> DEPTH_SHIFT) & 3) {
            if opaque(&obj.kind) || obj.props.find(k).is_some() {
                return None;
            }
            obj = self.obj(obj.proto?);
        }
        if opaque(&obj.kind) {
            return None;
        }
        let s = obj.props.slot_at(((hint & INDEX_MASK) - 1) as usize)?;
        if s.key == k && s.flags & ACCESSOR == 0 { Some(s.value) } else { None }
    }

    /// Whether `k` may be cached at all: not a key exotic objects answer themselves.
    #[inline]
    pub(crate) fn ic_key_ok(&self, k: PropKey) -> bool {
        match k {
            PropKey::Str(a) => a != A_LENGTH && self.atom_array_index(a).is_none(),
            PropKey::Sym(_) => true,
        }
    }

    /// The hint for where an ordinary lookup of `k` from `base` finds a data property (0 when
    /// it is not found within `MAX_DEPTH` hops, is an accessor, or the path is not ordinary).
    pub(crate) fn ic_find(&self, base: ObjId, k: PropKey) -> u32 {
        if !self.ic_key_ok(k) {
            return 0;
        }
        let mut o = base;
        for depth in 0..=MAX_DEPTH {
            let obj = self.obj(o);
            if opaque(&obj.kind) {
                return 0;
            }
            if let Some(i) = obj.props.find(k) {
                let data = obj.props.slot_at(i).map(|s| s.flags & ACCESSOR == 0).unwrap_or(false);
                if !data || i as u32 >= INDEX_MASK {
                    return 0;
                }
                return depth << DEPTH_SHIFT | (i as u32 + 1);
            }
            match obj.proto {
                Some(p) => o = p,
                None => return 0,
            }
        }
        0
    }

    /// Writes `v` to an existing own writable data property through a validated depth-0 hint;
    /// false when the hint does not apply (the caller takes the generic [[Set]]).
    #[inline]
    pub(crate) fn ic_put(&mut self, o: ObjId, k: PropKey, v: Value, hint: u32) -> bool {
        if hint & INDEX_MASK == 0 || hint == MEGA || (hint >> DEPTH_SHIFT) & 3 != 0 {
            return false;
        }
        let obj = self.obj_mut(o);
        if !matches!(obj.kind, ObjKind::Ordinary | ObjKind::Function(_)) {
            return false;
        }
        match obj.props.slot_at_mut(((hint & INDEX_MASK) - 1) as usize) {
            Some(s) if s.key == k && s.flags & (ACCESSOR | WRITABLE) == WRITABLE => {
                s.value = v;
                true
            }
            _ => false,
        }
    }

    /// [[Set]] of a property that does not exist yet, when the answer is plainly "create an
    /// own data property": `o` is an extensible ordinary object (or function) without `k`,
    /// and no object on its prototype chain has `k` or answers lookups itself (host objects,
    /// proxies). Returns false, having changed nothing, in every other case.
    pub(crate) fn try_add_own(&mut self, o: ObjId, k: PropKey, v: Value) -> bool {
        if !self.ic_key_ok(k) {
            return false;
        }
        let obj = self.obj(o);
        if !matches!(obj.kind, ObjKind::Ordinary | ObjKind::Function(_)) || !obj.extensible || obj.props.find(k).is_some() {
            return false;
        }
        let mut p = obj.proto;
        let mut hops = 0;
        while let Some(po) = p {
            let pobj = self.obj(po);
            hops += 1;
            if hops > 64 || opaque(&pobj.kind) || pobj.props.find(k).is_some() {
                return false;
            }
            p = pobj.proto;
        }
        self.props_room(o);
        self.obj_mut(o).props.push_new_data(k, v, DEFAULT_FLAGS);
        self.grow(48);
        self.note_iter_key(o, k);
        true
    }

    /// [[DefineOwnProperty]] of a new enumerable/writable/configurable data property on an
    /// extensible ordinary object (object literals); false when that does not apply.
    #[inline]
    pub(crate) fn try_define_new(&mut self, o: ObjId, k: PropKey, v: Value) -> bool {
        let obj = self.obj(o);
        if !matches!(obj.kind, ObjKind::Ordinary) || !obj.extensible || obj.props.find(k).is_some() {
            return false;
        }
        self.props_room(o);
        self.obj_mut(o).props.push_new_data(k, v, DEFAULT_FLAGS);
        self.grow(48);
        true
    }

    /// The depth-0 hint for an own writable data property of an ordinary object, or 0.
    pub(crate) fn ic_find_own(&self, o: ObjId, k: PropKey) -> u32 {
        let obj = self.obj(o);
        if !matches!(obj.kind, ObjKind::Ordinary | ObjKind::Function(_)) || !self.ic_key_ok(k) || self.iter_watched_key(o, k) {
            return 0;
        }
        match obj.props.find(k) {
            Some(i) if (i as u32) < INDEX_MASK => match obj.props.slot_at(i) {
                Some(s) if s.flags & (ACCESSOR | WRITABLE) == WRITABLE => i as u32 + 1,
                _ => 0,
            },
            _ => 0,
        }
    }
}

// ---- two-entry slots for `GetProp`, `GetPropKeep`, `PutProp` ----
//
// A property op's slot holds up to two position hints, so a site that sees objects of two
// layouts (the key at two positions) hits for both: `strike << 31 | e1 << 15 | e0`, each entry
// `depth << 13 | (index + 1)` (15 bits; positions from 8190 on are not cached). A lookup that
// finds nothing cacheable, or a third position while both entries are taken, is a strike: the
// first sets the strike bit (a full slot then drops its older entry for the new one), the
// second turns the slot `MEGA`. Every entry is validated on use exactly like a one-entry hint
// (`ic_get` / `ic_put`), so nothing needs invalidating.

const E_SHIFT: u32 = 13;
const E_INDEX: u32 = (1 << E_SHIFT) - 1;
const E_MASK: u32 = (1 << 15) - 1;
const STRIKE: u32 = 1 << 31;

#[inline(always)]
fn entry_hint(e: u32) -> u32 {
    (e >> E_SHIFT) << DEPTH_SHIFT | (e & E_INDEX)
}

#[inline]
fn hint_entry(h: u32) -> u32 {
    let idx1 = h & INDEX_MASK;
    if h == MEGA || idx1 == 0 || idx1 >= E_INDEX {
        return 0;
    }
    ((h >> DEPTH_SHIFT) & 3) << E_SHIFT | idx1
}

impl Runtime {
    /// A data property's value through either entry of a two-entry slot, or None.
    #[inline]
    pub(crate) fn ic_get2(&self, base: ObjId, k: PropKey, slot: u32) -> Option<Value> {
        if slot == MEGA {
            return None;
        }
        let e0 = slot & E_MASK;
        if e0 != 0 {
            if let Some(v) = self.ic_get(base, k, entry_hint(e0)) {
                return Some(v);
            }
        }
        let e1 = (slot >> 15) & E_MASK;
        if e1 != 0 {
            return self.ic_get(base, k, entry_hint(e1));
        }
        None
    }

    /// `ic_put` through either entry of a two-entry slot.
    #[inline]
    pub(crate) fn ic_put2(&mut self, o: ObjId, k: PropKey, v: Value, slot: u32) -> bool {
        if slot == MEGA {
            return false;
        }
        let e0 = slot & E_MASK;
        if e0 != 0 && self.ic_put(o, k, v, entry_hint(e0)) {
            return true;
        }
        let e1 = (slot >> 15) & E_MASK;
        e1 != 0 && self.ic_put(o, k, v, entry_hint(e1))
    }

    /// The slot after a miss that found `hint` (0 = nothing cacheable).
    pub(crate) fn ic_refill2(slot: u32, hint: u32) -> u32 {
        if slot == MEGA {
            return MEGA;
        }
        let e = hint_entry(hint);
        let (e0, e1) = (slot & E_MASK, (slot >> 15) & E_MASK);
        let struck = slot & STRIKE != 0;
        if e != 0 && (e == e0 || e == e1) {
            // the hint is there already (the miss was another layout's): nothing to learn
            return if struck { MEGA } else { slot | STRIKE };
        }
        match (e, e0, e1) {
            (0, ..) if struck => MEGA,
            (0, ..) => slot | STRIKE,
            (e, 0, _) => slot & !E_MASK | e,
            (e, _, 0) => slot | e << 15,
            (e, _, _) if !struck => STRIKE | e << 15 | e1,
            _ => MEGA,
        }
    }
}

// ---- global variable hints (`GetGlobal`, `PutGlobal`) ----
//
// A global name is looked up first among the global lexical bindings (`global_lex`), then on
// the global object. A slot holds `index + 1` of the global object's property where the name was
// found as a data property. It is used only while the name's bit in `lex_bloom` is clear: bits
// are set for every name that ever enters `global_lex` and never cleared, so a clear bit proves
// no lexical binding shadows the property. The entry at `index` must still have exactly the key
// and be a data property (a write also needs it writable), so deletes, re-adds and redefinitions
// only cost a miss. Lexical-binding hits are not cached (their hash lookup is the fast path).

impl Runtime {
    #[inline]
    fn lex_bit(a: Atom) -> (usize, u64) {
        let h = (a.0 as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 54; // 10 bits
        ((h >> 6) as usize & 15, 1u64 << (h & 63))
    }

    /// Records a global lexical binding (every insertion into `global_lex` goes through here).
    pub(crate) fn global_lex_insert(&mut self, a: Atom, g: GlobalLex) {
        let (w, b) = Self::lex_bit(a);
        self.lex_bloom[w] |= b;
        self.global_lex.insert(a, g);
    }

    #[inline]
    fn maybe_lex(&self, a: Atom) -> bool {
        let (w, b) = Self::lex_bit(a);
        self.lex_bloom[w] & b != 0
    }

    /// A read hint is an ordinary property hint from the global object (`ic_get`): the global
    /// object's own data properties and those of its prototype chain (a browser's `window`
    /// inherits from `Window.prototype`, `EventTarget.prototype`, `Object.prototype`).
    #[inline]
    pub(crate) fn global_ic_get(&self, a: Atom, hint: u32) -> Option<Value> {
        if hint == 0 || self.maybe_lex(a) {
            return None;
        }
        self.ic_get(self.global, PropKey::Str(a), hint)
    }

    /// GetValue of an unresolvable-to-a-binding global name: the global lexical bindings, then
    /// one walk up the global object's prototype chain (what `has_property` and `get_from` do
    /// in two walks), calling a getter with the global object as `this`. Also returns the read
    /// hint for a data property found within `MAX_DEPTH` hops (0 otherwise).
    pub(crate) fn get_global_hint(&mut self, a: Atom, typeof_mode: bool) -> JsResult<(Value, u32)> {
        if let Some(g) = self.global_lex.get(&a) {
            return match g.value {
                Some(v) => Ok((v, 0)),
                None => Err(self.tdz_error()),
            };
        }
        let g = self.global;
        let k = PropKey::Str(a);
        let mut c = g;
        let mut depth = 0u32;
        loop {
            if depth > 64 || opaque(&self.obj(c).kind) {
                return Ok((self.get_global_generic(a, typeof_mode)?, 0));
            }
            if let Some(p) = self.get_own_prop(c, k) {
                if p.is_accessor() {
                    if p.value == Value::Undefined {
                        return Ok((Value::Undefined, 0));
                    }
                    return Ok((self.call_value(p.value, Value::Object(g), &[])?, 0));
                }
                let mut hint = 0;
                if depth <= MAX_DEPTH && self.ic_key_ok(k) {
                    if let Some(i) = self.obj(c).props.find(k) {
                        if (i as u32) < INDEX_MASK {
                            hint = depth << DEPTH_SHIFT | (i as u32 + 1);
                        }
                    }
                }
                return Ok((p.value, hint));
            }
            match self.obj(c).proto {
                Some(p) => c = p,
                None => return Ok((self.global_missing(a, typeof_mode)?, 0)),
            }
            depth += 1;
        }
    }

    #[inline]
    pub(crate) fn global_ic_put(&mut self, a: Atom, v: Value, hint: u32) -> bool {
        if hint == 0 || self.maybe_lex(a) {
            return false;
        }
        let g = self.global;
        match self.obj_mut(g).props.slot_at_mut((hint - 1) as usize) {
            Some(s) if s.key == PropKey::Str(a) && s.flags & (ACCESSOR | WRITABLE) == WRITABLE => {
                s.value = v;
                true
            }
            _ => false,
        }
    }

    /// The hint for global `a` (0 = not cacheable).
    pub(crate) fn global_ic_find(&self, a: Atom, write: bool) -> u32 {
        let obj = self.obj(self.global);
        if self.maybe_lex(a) || opaque(&obj.kind) {
            return 0;
        }
        let need = if write { ACCESSOR | WRITABLE } else { ACCESSOR };
        let want = if write { WRITABLE } else { 0 };
        match obj.props.find(PropKey::Str(a)) {
            Some(i) if i < u32::MAX as usize - 1 => match obj.props.slot_at(i) {
                Some(s) if s.flags & need == want => i as u32 + 1,
                _ => 0,
            },
            _ => 0,
        }
    }
}
