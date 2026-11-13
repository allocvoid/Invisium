//! Bounds a hostile module cannot exceed.

/// Bounds a hostile module cannot exceed. `Limits::default()` is what pages get.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    pub max_module_bytes: usize,
    pub max_types: u32,
    pub max_functions: u32,
    pub max_imports: u32,
    pub max_exports: u32,
    pub max_globals: u32,
    pub max_tables: u32,
    /// Bounds a table's initial size (a declared maximum above it is clamped at run time).
    pub max_table_elems: u32,
    /// Bounds the memory's initial size (a declared maximum above it is clamped at run time).
    pub max_memory_pages: u32,
    pub max_data_segments: u32,
    pub max_elem_segments: u32,
    pub max_function_body_bytes: usize,
    pub max_locals: u32,
    pub max_params: u32,
    pub max_results: u32,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            max_module_bytes: 256 * 1024 * 1024,
            max_types: 1_000_000,
            max_functions: 1_000_000,
            max_imports: 100_000,
            max_exports: 100_000,
            max_globals: 1_000_000,
            max_tables: 100,
            max_table_elems: 10_000_000,
            max_memory_pages: 32_768,
            max_data_segments: 100_000,
            max_elem_segments: 100_000,
            max_function_body_bytes: 7_654_321,
            max_locals: 50_000,
            max_params: 1_000,
            max_results: 1_000,
        }
    }
}
