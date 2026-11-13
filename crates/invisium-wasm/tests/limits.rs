//! Each `Limits` field is enforced: at the bound a module is accepted, one over it is `Limit`.

mod builder;
use builder::*;
use invisium_wasm::*;

fn res(b: &[u8], l: &Limits) -> Result<(), ErrorKind> {
    decode(b, l).map(|_| ()).map_err(|e| e.kind)
}

/// `make(n)` builds a module using `n` of something; `set(l, n)` bounds it at `n`.
fn at_bound(make: impl Fn(u32) -> Vec<u8>, set: impl Fn(&mut Limits, u32)) {
    let mut l = Limits::default();
    set(&mut l, 3);
    assert_eq!(res(&make(3), &l), Ok(()), "at the bound");
    assert_eq!(res(&make(4), &l), Err(ErrorKind::Limit), "over the bound");
}

#[test]
fn defaults_are_the_charter_values() {
    let l = Limits::default();
    assert_eq!(l.max_module_bytes, 256 << 20);
    assert_eq!((l.max_types, l.max_functions, l.max_globals), (1_000_000, 1_000_000, 1_000_000));
    assert_eq!((l.max_imports, l.max_exports), (100_000, 100_000));
    assert_eq!((l.max_tables, l.max_table_elems, l.max_memory_pages), (100, 10_000_000, 32_768));
    assert_eq!((l.max_data_segments, l.max_elem_segments), (100_000, 100_000));
    assert_eq!((l.max_function_body_bytes, l.max_locals), (7_654_321, 50_000));
    assert_eq!((l.max_params, l.max_results), (1_000, 1_000));
}

#[test]
fn module_bytes() {
    let b = header();
    let l = Limits { max_module_bytes: 8, ..Limits::default() };
    assert_eq!(res(&b, &l), Ok(()));
    let l = Limits { max_module_bytes: 7, ..Limits::default() };
    assert_eq!(res(&b, &l), Err(ErrorKind::Limit));
}

#[test]
fn types_params_results() {
    at_bound(|n| { let mut m = M::new(); for _ in 0..n { m.ty(&[], &[]); } m.build() }, |l, n| l.max_types = n);
    at_bound(|n| { let mut m = M::new(); m.ty(&vec![I32; n as usize], &[]); m.build() }, |l, n| l.max_params = n);
    at_bound(|n| { let mut m = M::new(); m.ty(&[], &vec![I32; n as usize]); m.build() }, |l, n| l.max_results = n);
}

#[test]
fn functions_imported_and_defined_together() {
    at_bound(
        |n| {
            let mut m = M::new();
            let t = m.ty(&[], &[]);
            m.import_func(t);
            for _ in 1..n {
                m.func(t, &[], &[END]);
            }
            m.build()
        },
        |l, n| l.max_functions = n,
    );
}

#[test]
fn imports_and_exports() {
    at_bound(|n| { let mut m = M::new(); for _ in 0..n { m.import_global(I32, false); } m.build() }, |l, n| l.max_imports = n);
    at_bound(
        |n| {
            let mut m = M::new();
            m.global(I32, false, &i32_const(0));
            for i in 0..n {
                m.export(&format!("e{i}"), 3, 0);
            }
            m.build()
        },
        |l, n| l.max_exports = n,
    );
}

#[test]
fn globals_imported_and_defined_together() {
    at_bound(
        |n| {
            let mut m = M::new();
            m.import_global(I32, false);
            for _ in 1..n {
                m.global(I32, false, &i32_const(0));
            }
            m.build()
        },
        |l, n| l.max_globals = n,
    );
}

#[test]
fn tables_and_table_size() {
    at_bound(|n| { let mut m = M::new(); for _ in 0..n { m.table(FUNCREF, 0, None); } m.build() }, |l, n| l.max_tables = n);
    at_bound(|n| { let mut m = M::new(); m.table(FUNCREF, n, None); m.build() }, |l, n| l.max_table_elems = n);
    at_bound(|n| { let mut m = M::new(); m.import("a", "t", &[0x01, FUNCREF, 0, n as u8]); m.build() }, |l, n| l.max_table_elems = n);
}

#[test]
fn memory_pages() {
    at_bound(|n| { let mut m = M::new(); m.memory(n, None); m.build() }, |l, n| l.max_memory_pages = n);
    at_bound(|n| { let mut m = M::new(); m.import("a", "m", &[0x02, 0, n as u8]); m.build() }, |l, n| l.max_memory_pages = n);
}

#[test]
fn segments() {
    at_bound(
        |n| {
            let mut m = M::new();
            m.memory(1, None);
            for _ in 0..n {
                m.data(&[1, 0]);
            }
            m.build()
        },
        |l, n| l.max_data_segments = n,
    );
    // The data count section alone is checked too (it comes before the data section).
    at_bound(
        |n| {
            let mut m = M::new();
            m.datacount = Some(n);
            for _ in 0..n.min(3) {
                m.data(&[1, 0]);
            }
            m.build()
        },
        |l, n| l.max_data_segments = n,
    );
    at_bound(
        |n| {
            let mut m = M::new();
            for _ in 0..n {
                m.elem(&[1, 0x00, 0]);
            }
            m.build()
        },
        |l, n| l.max_elem_segments = n,
    );
}

#[test]
fn function_body_bytes_and_locals() {
    // A body of `n` bytes: one local declaration group count (0) plus nops and end.
    at_bound(
        |n| {
            let mut code = vec![0x01; n as usize - 2];
            code.push(END);
            func_module(&[], &[], &[], &code)
        },
        |l, n| l.max_function_body_bytes = n as usize,
    );
    at_bound(|n| func_module(&[], &[], &[(n - 1, I32), (1, I64)], &[END]), |l, n| l.max_locals = n);
}

#[test]
fn validation_stack_is_bounded() {
    // Each `call 0` pushes 1,000 results: 1,001 of them exceed the 1,000,000-operand bound
    // long before the 2 KiB body ends, so the stack never grows with max_results x body size.
    let mut m = M::new();
    let t = m.ty(&[], &vec![I32; 1000]);
    let t0 = m.ty(&[], &[]);
    let mut code = vec![0x00];
    m.func(t, &[], &code.iter().copied().chain([END]).collect::<Vec<_>>());
    code.clear();
    for _ in 0..1001 {
        code.extend([0x10, 0]);
    }
    code.push(END);
    m.func(t0, &[], &code);
    assert_eq!(res(&m.build(), &Limits::default()), Err(ErrorKind::Limit));
    // Unreachable code popping a large parameter list repeatedly stays cheap and valid.
    let mut m = M::new();
    let tp = m.ty(&vec![I64; 1000], &[]);
    let t0 = m.ty(&[], &[]);
    m.func(tp, &[], &[END]);
    let mut code = vec![0x00];
    for _ in 0..100_000 {
        code.extend([0x10, 0]);
    }
    code.push(END);
    m.func(t0, &[], &code);
    assert_eq!(res(&m.build(), &Limits::default()), Ok(()));
}

#[test]
fn validation_work_is_bounded() {
    // A function returning 1,000 values pushes them once, then repeats `i32.const 0;
    // br_if 0`: each 4-byte pair costs ~2,000 stack steps, over the 64-per-byte budget.
    let mut m = M::new();
    let t = m.ty(&[], &vec![I32; 1000]);
    let mut code = Vec::new();
    for _ in 0..1000 {
        code.extend([0x41, 0]);
    }
    for _ in 0..100_000 {
        code.extend([0x41, 0, 0x0D, 0]);
    }
    code.push(END);
    m.func(t, &[], &code);
    let started = std::time::Instant::now();
    let r = decode(&m.build(), &Limits::default());
    assert_eq!(r.map(|_| ()).map_err(|e| e.kind), Err(ErrorKind::Limit));
    assert!(started.elapsed().as_secs() < 5, "rejected quickly");
    // A few such branches stay within the budget.
    let mut m = M::new();
    let t = m.ty(&[], &vec![I32; 1000]);
    let mut code = Vec::new();
    for _ in 0..1000 {
        code.extend([0x41, 0]);
    }
    for _ in 0..100 {
        code.extend([0x41, 0, 0x0D, 0]);
    }
    code.push(END);
    m.func(t, &[], &code);
    assert_eq!(res(&m.build(), &Limits::default()), Ok(()));
}
