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
        }
    }

    /// The zero value of a type (null for references).
    pub fn default_for(t: ValType) -> Value {
        Value::from_bits(0, t)
    }

    /// The interpreter's slot encoding: numbers by their bits, references as
    /// `0` for null and `index + 1` otherwise, so zeroed locals are the default values.
    pub(crate) fn to_bits(self) -> u64 {
        match self {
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
        }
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
    /// A host function failed, or the embedder misused the API (wrong argument types,
    /// an id from another store, a write to an immutable global).
    Host,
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
