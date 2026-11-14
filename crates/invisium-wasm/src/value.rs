//! Run-time values, ids into a store, and traps.

use std::fmt;

use crate::types::ValType;

macro_rules! id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub(crate) u32);
        impl $name {
            /// The position in its store (for an embedder's own tables).
            pub fn index(self) -> u32 {
                self.0
            }
        }
    };
}

id!(/// A function in a [`crate::Store`].
    FuncId);
id!(/// A memory in a [`crate::Store`].
    MemoryId);
id!(/// A table in a [`crate::Store`].
    TableId);
id!(/// A global in a [`crate::Store`].
    GlobalId);
id!(/// An instantiated module in a [`crate::Store`].
    InstanceId);

/// A WebAssembly value. `ExternRef` carries an opaque handle; the embedder keeps the table
/// from handle to object.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Value {
    I32(i32),
    I64(i64),
    F32(f32),
    F64(f64),
    FuncRef(Option<FuncId>),
    ExternRef(Option<u32>),
    /// A 128-bit vector; lane 0 is in the low bits (it is first in memory).
    V128(u128),
}

impl Value {
    pub fn ty(&self) -> ValType {
        match self {
            Value::I32(_) => ValType::I32,
            Value::I64(_) => ValType::I64,
            Value::F32(_) => ValType::F32,
            Value::F64(_) => ValType::F64,
            Value::FuncRef(_) => ValType::FuncRef,
            Value::ExternRef(_) => ValType::ExternRef,
            Value::V128(_) => ValType::V128,
        }
    }

    /// The zero value of a type (null for references).
    pub fn default_for(t: ValType) -> Value {
        Value::from_bits(0, t)
    }

    /// The interpreter's slot encoding: numbers by their bits, references as
    /// `0` for null and `index + 1` otherwise, so zeroed locals are the default values.
    /// A `v128` takes two slots (see `push_slots`); here it gives its low half.
    pub(crate) fn to_bits(self) -> u64 {
        match self {
            Value::V128(x) => x as u64,
            Value::I32(x) => u64::from(x as u32),
            Value::I64(x) => x as u64,
            Value::F32(x) => u64::from(x.to_bits()),
            Value::F64(x) => x.to_bits(),
            Value::FuncRef(r) => r.map_or(0, |f| u64::from(f.0) + 1),
            Value::ExternRef(r) => r.map_or(0, |h| u64::from(h) + 1),
        }
    }

    pub(crate) fn from_bits(bits: u64, t: ValType) -> Value {
        let reference = |bits: u64| if bits == 0 { None } else { Some((bits - 1) as u32) };
        match t {
            ValType::I32 => Value::I32(bits as u32 as i32),
            ValType::I64 => Value::I64(bits as i64),
            ValType::F32 => Value::F32(f32::from_bits(bits as u32)),
            ValType::F64 => Value::F64(f64::from_bits(bits)),
            ValType::FuncRef => Value::FuncRef(reference(bits).map(FuncId)),
            ValType::ExternRef => Value::ExternRef(reference(bits)),
            ValType::V128 => Value::V128(u128::from(bits)),
        }
    }

    /// The bits of any value, as globals keep them.
    pub(crate) fn to_u128(self) -> u128 {
        match self {
            Value::V128(x) => x,
            other => u128::from(other.to_bits()),
        }
    }

    pub(crate) fn from_u128(bits: u128, t: ValType) -> Value {
        match t {
            ValType::V128 => Value::V128(bits),
            _ => Value::from_bits(bits as u64, t),
        }
    }

    /// Pushes the value's slots: one, or two for a `v128` (low half first).
    pub(crate) fn push_slots(self, s: &mut Vec<u64>) {
        match self {
            Value::V128(x) => {
                s.push(x as u64);
                s.push((x >> 64) as u64);
            }
            other => s.push(other.to_bits()),
        }
    }

    /// Reads a value of type `t` from `slots` at `*i`, advancing `*i` past it.
    pub(crate) fn from_slots(slots: &[u64], i: &mut usize, t: ValType) -> Value {
        let at = |k: usize| slots.get(k).copied().unwrap_or(0);
        let v = match t {
            ValType::V128 => Value::V128(u128::from(at(*i)) | (u128::from(at(*i + 1)) << 64)),
            _ => Value::from_bits(at(*i), t),
        };
        *i += t.slots() as usize;
        v
    }
}

/// Why a running call stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrapKind {
    Unreachable,
    MemoryOutOfBounds,
    TableOutOfBounds,
    IndirectCallNull,
    IndirectCallType,
    DivideByZero,
    IntegerOverflow,
    InvalidConversion,
    StackExhausted,
    Interrupted,
    OutOfFuel,
    /// A host function failed (in script: the exception it threw, rethrown).
    Host,
    /// The embedder misused the API: wrong argument or value types, an unknown id or one
    /// from another store, a write to an immutable global, a host function returning the
    /// wrong types, memory bytes borrowed or resized behind the store's back (a
    /// `TypeError` in script).
    Misuse,
    /// A resource limit refused an allocation: memory or table size over `Limits`, the
    /// store-wide budget, translated code over the store's limit, out of memory
    /// (a `RangeError` in script).
    ResourceLimit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trap {
    pub kind: TrapKind,
    pub message: String,
}

impl Trap {
    pub fn new(kind: TrapKind, message: impl Into<String>) -> Trap {
        Trap { kind, message: message.into() }
    }
}

impl fmt::Display for Trap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "wasm trap ({:?}): {}", self.kind, self.message)
    }
}

impl std::error::Error for Trap {}

/// Something an instance imports or exports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Extern {
    Func(FuncId),
    Memory(MemoryId),
    Table(TableId),
    Global(GlobalId),
}

/// Why `Store::instantiate` failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstantiateError {
    /// The imports do not match the module (a `LinkError` in script).
    Link(String),
    /// A segment or the start function trapped (a `RuntimeError` in script).
    Trap(Trap),
}

impl fmt::Display for InstantiateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InstantiateError::Link(m) => write!(f, "link error: {m}"),
            InstantiateError::Trap(t) => t.fmt(f),
        }
    }
}

impl std::error::Error for InstantiateError {}
