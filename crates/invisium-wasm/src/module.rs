//! A decoded and validated module: what the interpreter (W2) and the embedding (W3) read.

use crate::types::{ExternKind, ExternType, FuncType, GlobalType, MemoryType, TableType, ValType};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    pub module: String,
    pub name: String,
    pub kind: ExternKind,
    pub ty: ExternType,
    /// For a function import, its index in the type section.
    pub type_index: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Export {
    pub name: String,
    pub kind: ExternKind,
    /// Index in the index space of `kind` (imports first, then definitions).
    pub index: u32,
    pub ty: ExternType,
}

/// A validated constant expression (spec 3.3.10). Floats are kept as their bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConstExpr {
    I32(i32),
    I64(i64),
    F32(u32),
    F64(u64),
    RefNull(ValType),
    RefFunc(u32),
    /// `global.get` of an imported immutable global.
    GlobalGet(u32),
}

/// A global defined by the module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Global {
    pub ty: GlobalType,
    pub init: ConstExpr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElemMode {
    Passive,
    Declarative,
    Active { table: u32, offset: ConstExpr },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElemSegment {
    pub mode: ElemMode,
    /// A reference type.
    pub elem_type: ValType,
    pub items: ElemItems,
}

/// The items of an element segment, kept in the form the binary used: plain function
/// indices cost 4 bytes each instead of a whole `ConstExpr`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElemItems {
    Funcs(Vec<u32>),
    /// Each item is `ref.func`, `ref.null` or `global.get`.
    Exprs(Vec<ConstExpr>),
}

impl ElemItems {
    pub fn len(&self) -> usize {
        match self {
            ElemItems::Funcs(v) => v.len(),
            ElemItems::Exprs(v) => v.len(),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataMode {
    Passive,
    /// Always memory 0 (one memory only).
    Active { offset: ConstExpr },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataSegment {
    pub mode: DataMode,
    pub bytes: Vec<u8>,
}

/// A defined function's validated body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuncBody {
    /// Declared locals as written: `(count, type)` groups, parameters not included. Kept
    /// compressed so a module cannot make the decoder store `max_locals` entries per body.
    pub locals: Vec<(u32, ValType)>,
    /// Total declared locals (the sum of the group counts).
    pub local_count: u32,
    /// The instruction bytes, from after the local declarations through the final `end`.
    pub code: Vec<u8>,
    /// Offset of `code` in the module, for error and trap locations.
    pub code_offset: usize,
    /// Highest operand stack height validation saw (an upper bound for the interpreter).
    pub max_operand_depth: u32,
    /// Deepest block nesting, counting the function's own frame.
    pub max_control_depth: u32,
}

/// A decoded and validated module.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Module {
    pub(crate) types: Vec<FuncType>,
    pub(crate) imports: Vec<Import>,
    pub(crate) func_types: Vec<u32>,
    pub(crate) imported_funcs: u32,
    pub(crate) tables: Vec<TableType>,
    pub(crate) imported_tables: u32,
    pub(crate) memory: Option<MemoryType>,
    pub(crate) memory_imported: bool,
    pub(crate) globals: Vec<GlobalType>,
    pub(crate) imported_globals: u32,
    pub(crate) defined_globals: Vec<Global>,
    pub(crate) exports: Vec<Export>,
    pub(crate) start: Option<u32>,
    pub(crate) elems: Vec<ElemSegment>,
    pub(crate) data_count: Option<u32>,
    pub(crate) datas: Vec<DataSegment>,
    pub(crate) bodies: Vec<FuncBody>,
}

impl Module {
    pub fn imports(&self) -> &[Import] {
        &self.imports
    }
    pub fn exports(&self) -> &[Export] {
        &self.exports
    }
    /// The type section.
    pub fn types(&self) -> &[FuncType] {
        &self.types
    }
    /// Type index of every function, imported ones first.
    pub fn func_type_indices(&self) -> &[u32] {
        &self.func_types
    }
    pub fn func_type(&self, func: u32) -> Option<&FuncType> {
        let t = self.func_types.get(func as usize)?;
        self.types.get(*t as usize)
    }
    pub fn imported_func_count(&self) -> u32 {
        self.imported_funcs
    }
    /// Every table, imported ones first.
    pub fn tables(&self) -> &[TableType] {
        &self.tables
    }
    pub fn imported_table_count(&self) -> u32 {
        self.imported_tables
    }
    /// The one memory, imported or defined.
    pub fn memory(&self) -> Option<MemoryType> {
        self.memory
    }
    pub fn memory_imported(&self) -> bool {
        self.memory_imported
    }
    /// The type of every global, imported ones first.
    pub fn global_types(&self) -> &[GlobalType] {
        &self.globals
    }
    pub fn imported_global_count(&self) -> u32 {
        self.imported_globals
    }
    /// Globals the module defines, with their initialisers.
    pub fn defined_globals(&self) -> &[Global] {
        &self.defined_globals
    }
    pub fn start(&self) -> Option<u32> {
        self.start
    }
    pub fn elem_segments(&self) -> &[ElemSegment] {
        &self.elems
    }
    pub fn data_segments(&self) -> &[DataSegment] {
        &self.datas
    }
    /// The data count section's value, if present.
    pub fn data_count(&self) -> Option<u32> {
        self.data_count
    }
    /// Bodies of the defined functions; body `i` is function `imported_func_count() + i`.
    pub fn bodies(&self) -> &[FuncBody] {
        &self.bodies
    }
}
