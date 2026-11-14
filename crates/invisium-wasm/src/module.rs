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
    /// `v128.const`, lane 0 in the low bits.
    V128(u128),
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
    /// Offsets in `code` of the `drop`s and untyped `select`s on a `v128` (sorted).
    pub(crate) wide: Vec<u32>,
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
    /// The interpreter's code: each function translated on its first call and shared by
    /// every instance (in any store, on any thread).
    pub(crate) code: crate::code::CodeCache,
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

    /// An estimate of the bytes this module holds in memory: the structures it was decoded
    /// into (types, imports and exports with their names, function bodies, segments)
    /// counted by their capacities, plus the translated code once a store has made it.
    /// Allocator overhead and the `Arc` headers of shared type lists are approximated, so
    /// it is an estimate, not an exact count; it is at least the bytes of the function
    /// bodies and data segments (custom sections are skipped by the decoder and not
    /// counted), and costs one pass over the module's tables.
    pub fn approx_bytes(&self) -> usize {
        use std::mem::size_of;
        fn cap<T>(v: &Vec<T>) -> usize {
            v.capacity().saturating_mul(size_of::<T>())
        }
        let ft = |t: &FuncType| (t.params.len() + t.results.len()) * size_of::<ValType>() + 32;
        let ext = |t: &ExternType| match t {
            ExternType::Func(f) => ft(f),
            _ => 0,
        };
        let mut n = size_of::<Module>();
        n += cap(&self.types) + self.types.iter().map(ft).sum::<usize>();
        n += cap(&self.imports) + self.imports.iter().map(|i| i.module.capacity() + i.name.capacity() + ext(&i.ty)).sum::<usize>();
        n += cap(&self.exports) + self.exports.iter().map(|e| e.name.capacity() + ext(&e.ty)).sum::<usize>();
        n += cap(&self.func_types) + cap(&self.tables) + cap(&self.globals) + cap(&self.defined_globals);
        n += cap(&self.elems)
            + self.elems.iter().map(|e| match &e.items {
                ElemItems::Funcs(v) => cap(v),
                ElemItems::Exprs(v) => cap(v),
            }).sum::<usize>();
        n += cap(&self.datas) + self.datas.iter().map(|d| d.bytes.capacity()).sum::<usize>();
        n += cap(&self.bodies) + self.bodies.iter().map(|b| b.code.capacity() + cap(&b.locals) + cap(&b.wide)).sum::<usize>();
        n.saturating_add(self.code.size_bytes())
    }
}
