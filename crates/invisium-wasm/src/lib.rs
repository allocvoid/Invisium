//! WebAssembly for the Invisium engine, written from scratch: a module is decoded and
//! validated, then run by an interpreter over a translated internal code. A module is
//! hostile input, like a script: nothing in this crate may panic, overflow the stack or
//! allocate without bound because of what a module contains. There is no compiler to
//! machine code.

#![forbid(unsafe_code)]

mod code;
mod decode;
mod error;
mod exec;
mod fast;
mod fused;
mod instance;
mod instr;
mod limits;
mod mem;
mod module;
mod num;
mod ops;
mod reader;
mod segments;
mod store;
mod simd;
mod simd_arith;
mod stack;
mod table;
mod translate;
mod types;
mod validate;
mod value;

pub use decode::decode;
pub use error::{Error, ErrorKind};
pub use limits::Limits;
pub use mem::SharedBytes;
pub use module::{
    ConstExpr, DataMode, DataSegment, ElemItems, ElemMode, ElemSegment, Export, FuncBody, Global, Import,
    Module,
};
pub use store::{Host, NoHost, Store};
pub use types::{
    BlockType, ExternKind, ExternType, FuncType, GlobalType, MemoryType, SizeLimits, TableType,
    ValType,
};
pub use value::{
    Extern, FuncId, GlobalId, InstanceId, InstantiateError, MemoryId, TableId, Trap, TrapKind, Value,
};
