//! Types of the binary format (section 5.3) and their decoding.

use std::sync::Arc;

use crate::error::{Error, Result};
use crate::reader::Reader;

/// A value type. `FuncRef` and `ExternRef` are the reference types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ValType {
    I32,
    I64,
    F32,
    F64,
    FuncRef,
    ExternRef,
    /// The 128-bit vector type of the SIMD proposal.
    V128,
}

impl ValType {
    pub fn is_ref(self) -> bool {
        matches!(self, ValType::FuncRef | ValType::ExternRef)
    }
    /// A number type (`i32 i64 f32 f64`).
    pub fn is_num(self) -> bool {
        matches!(self, ValType::I32 | ValType::I64 | ValType::F32 | ValType::F64)
    }
    /// The vector type `v128`.
    pub fn is_vec(self) -> bool {
        self == ValType::V128
    }
    /// Interpreter stack slots (8 bytes each) a value of this type takes.
    pub(crate) fn slots(self) -> u32 {
        if self == ValType::V128 { 2 } else { 1 }
    }
}

/// Interpreter stack slots of a list of values.
pub(crate) fn slots(ts: &[ValType]) -> u32 {
    ts.iter().map(|t| t.slots()).sum()
}

/// A function type `[params] -> [results]`. Shared slices, so the copies in imports and
/// exports cost nothing however often a module names a large type.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct FuncType {
    pub params: Arc<[ValType]>,
    pub results: Arc<[ValType]>,
}

/// Size bounds of a table (in elements) or memory (in 64 KiB pages).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SizeLimits {
    pub min: u32,
    pub max: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TableType {
    /// A reference type.
    pub elem: ValType,
    pub limits: SizeLimits,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryType {
    pub limits: SizeLimits,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GlobalType {
    pub val: ValType,
    pub mutable: bool,
}

/// The type of an import or export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExternType {
    Func(FuncType),
    Table(TableType),
    Memory(MemoryType),
    Global(GlobalType),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternKind {
    Func,
    Table,
    Memory,
    Global,
}

/// The type of a block, loop or if.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockType {
    Empty,
    Value(ValType),
    /// An index into the type section (multi-value).
    Func(u32),
}

pub(crate) const EH: &str = "exception handling";
pub(crate) const GC: &str = "garbage collection";
pub(crate) const RELAXED_SIMD: &str = "relaxed SIMD";
pub(crate) const TYPED_REFS: &str = "typed function references";
pub(crate) const THREADS: &str = "threads and atomics";
pub(crate) const MEMORY64: &str = "64-bit memory";
pub(crate) const MULTI_MEMORY: &str = "multiple memories";
pub(crate) const TAIL_CALL: &str = "tail call";

/// Maps a value-type byte; `at` is its offset.
pub(crate) fn valtype_from_byte(b: u8, at: usize) -> Result<ValType> {
    match b {
        0x7F => Ok(ValType::I32),
        0x7E => Ok(ValType::I64),
        0x7D => Ok(ValType::F32),
        0x7C => Ok(ValType::F64),
        0x70 => Ok(ValType::FuncRef),
        0x6F => Ok(ValType::ExternRef),
        0x7B => Ok(ValType::V128),
        0x69 | 0x74 => Err(Error::unsupported(at, EH)),
        0x63 | 0x64 => Err(Error::unsupported(at, TYPED_REFS)),
        0x6A..=0x6E | 0x71..=0x73 => Err(Error::unsupported(at, GC)),
        _ => Err(Error::malformed(at, format!("malformed value type 0x{b:02x}"))),
    }
}

pub(crate) fn read_valtype(r: &mut Reader) -> Result<ValType> {
    let at = r.offset();
    let b = r.u8()?;
    valtype_from_byte(b, at)
}

pub(crate) fn read_reftype(r: &mut Reader) -> Result<ValType> {
    let at = r.offset();
    let t = read_valtype(r)?;
    if t.is_ref() {
        Ok(t)
    } else {
        Err(Error::malformed(at, "malformed reference type"))
    }
}

/// Reads limits; `is_memory` picks the wording of the proposal behind unknown flags.
pub(crate) fn read_limits(r: &mut Reader, is_memory: bool) -> Result<SizeLimits> {
    let at = r.offset();
    let flags = r.u8()?;
    let has_max = match flags {
        0x00 => false,
        0x01 => true,
        0x02 | 0x03 if is_memory => return Err(Error::unsupported(at, THREADS)),
        0x04..=0x07 => return Err(Error::unsupported(at, MEMORY64)),
        _ => return Err(Error::malformed(at, format!("malformed limits flags 0x{flags:02x}"))),
    };
    let min = r.u32()?;
    let max = if has_max { Some(r.u32()?) } else { None };
    if let Some(max) = max {
        if min > max {
            return Err(Error::invalid(at, "size minimum must not be greater than maximum"));
        }
    }
    Ok(SizeLimits { min, max })
}

pub(crate) fn read_table_type(r: &mut Reader) -> Result<TableType> {
    let elem = read_reftype(r)?;
    let limits = read_limits(r, false)?;
    Ok(TableType { elem, limits })
}

/// Memory type; spec 3.2.4: both bounds at most 2^16 pages.
pub(crate) fn read_memory_type(r: &mut Reader) -> Result<MemoryType> {
    let at = r.offset();
    let limits = read_limits(r, true)?;
    if limits.min > 65_536 || limits.max.is_some_and(|m| m > 65_536) {
        return Err(Error::invalid(at, "memory size must be at most 65536 pages (4 GiB)"));
    }
    Ok(MemoryType { limits })
}

pub(crate) fn read_global_type(r: &mut Reader) -> Result<GlobalType> {
    let val = read_valtype(r)?;
    let at = r.offset();
    let mutable = match r.u8()? {
        0x00 => false,
        0x01 => true,
        _ => return Err(Error::malformed(at, "malformed mutability")),
    };
    Ok(GlobalType { val, mutable })
}
