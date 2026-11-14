//! W2b review follow-ups: a panicking host keeps the memory, the code-size limit on a
//! cached module, translated code in the store budget.

mod builder;
use std::panic::{catch_unwind, AssertUnwindSafe};

use builder::run::*;
use builder::*;
use invisium_wasm::{
    Extern, FuncType, Host, InstantiateError, Limits, NoHost, Store, Trap, TrapKind, Value,
};

struct Panics;

impl Host for Panics {
    fn call(&mut self, _: &mut Store, _: u32, _: &[Value], _: &mut Vec<Value>) -> Result<(), Trap> {
        panic!("host function panics");
    }
}

#[test]
fn a_panicking_host_function_leaves_the_bytes_in_the_cell() {
    let mut s = Store::new(Limits::default());
    let f = s.host_func(FuncType { params: Vec::new().into(), results: Vec::new().into() }, 0);
    let mut m = M::new();
    let v = m.ty(&[], &[]);
    m.import_func(v).memory(1, None);
    // mem[16] = 0x55; call host
    m.func(v, &[], &[0x41, 16, 0x41, 0xD5, 0, 0x3A, 0, 0, 0x10, 0, END]).export("f", 0, 1).export("mem", 2, 0);
    let i = s.instantiate(module(&m.build()), &[Extern::Func(f)], &mut NoHost).unwrap();
    let Some(Extern::Memory(mem)) = s.export(i, "mem") else { panic!() };
    let cell = s.memory_shared(mem).unwrap();
    let g = func(&s, i, "f");
    let r = catch_unwind(AssertUnwindSafe(|| s.invoke(g, &[], &mut Panics)));
    assert!(r.is_err(), "the panic went through");
    let b = cell.borrow();
    assert_eq!((b.len(), b[16]), (65_536, 0x55));
}

fn big_module() -> Vec<u8> {
    // 300 x (i32.const 0; drop): about 900 body bytes, 600 ops (at least 4.8 KB translated).
    let mut code: Vec<u8> = (0..300).flat_map(|_| [0x41, 0, 0x1A]).collect();
    code.push(END);
    let mut m = M::new();
    let t = m.ty(&[], &[]);
    m.func(t, &[], &code).export("f", 0, 0);
    m.build()
}

#[test]
fn the_code_size_limit_also_applies_to_cached_code() {
    // W5: checked when a store first calls the function, also when another store has
    // already translated it.
    let wasm = module(&big_module());
    let mut large = Store::new(Limits::default());
    let i = large.instantiate(wasm.clone(), &[], &mut NoHost).unwrap();
    call(&mut large, i, "f", &[]).unwrap();
    let mut small = Store::new(Limits::default());
    small.set_resource_limits(u64::MAX, 1024);
    let j = small.instantiate(wasm.clone(), &[], &mut NoHost).unwrap();
    let used = small.store_bytes_used();
    let e = call(&mut small, j, "f", &[]).unwrap_err();
    assert!(e.kind == TrapKind::ResourceLimit && e.message.contains("over the limit"), "{e:?}");
    assert_eq!(small.store_bytes_used(), used);
    call(&mut large, i, "f", &[]).unwrap();
}

#[test]
fn translated_code_counts_against_the_store_budget() {
    let mut s = Store::new(Limits::default());
    s.set_resource_limits(100_000, 1 << 30);
    let mut last = 0;
    for n in 0.. {
        // A distinct module each time, as a page compiling in a loop would make.
        let i = match s.instantiate(module(&big_module()), &[], &mut NoHost) {
            Ok(i) => i,
            Err(InstantiateError::Trap(t)) => {
                assert_eq!(t.kind, TrapKind::ResourceLimit);
                break;
            }
            Err(e) => panic!("{e:?}"),
        };
        let before = s.store_bytes_used();
        match call(&mut s, i, "f", &[]) {
            Ok(_) => {
                assert!(s.store_bytes_used() >= before + 4_800, "code charged at the first call");
                last = s.store_bytes_used();
                call(&mut s, i, "f", &[]).unwrap();
                assert_eq!(s.store_bytes_used(), last, "charged once");
                assert!(n < 30, "the budget must stop this");
            }
            Err(t) => {
                assert_eq!(t.kind, TrapKind::ResourceLimit);
                assert_eq!(s.store_bytes_used(), before, "nothing charged");
                assert!(last > 0);
                break;
            }
        }
    }
}
