//! Review items with W4: fuel and interrupts bound bulk memory and table operations;
//! `Module::approx_bytes` for the embedder.

mod builder;
use builder::run::*;
use builder::*;
use invisium_wasm::*;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

/// memory.fill(0, p1, p0) in a function of a module with `pages` pages, exported as `f`;
/// `g(k)` runs k fills of the whole memory in a loop.
fn fill_module(pages: u32) -> (Store, InstanceId, MemoryId) {
    let mut m = M::new();
    let t = m.ty(&[I32, I32], &[]);
    let tg = m.ty(&[I32], &[]);
    let size = (pages * 65536) as i64;
    let mut g = vec![0x03, 0x40, 0x41, 0, 0x41, 1];
    g.push(0x41);
    g.extend(sleb(size));
    g.extend([0xFC, 11, 0, 0x20, 0, 0x41, 1, 0x6B, 0x22, 0, 0x0D, 0, END, END]);
    m.memory(pages, None)
        .func(t, &[], &[0x41, 0, 0x20, 1, 0x20, 0, 0xFC, 11, 0, END])
        .func(tg, &[], &g)
        .export("f", 0, 0)
        .export("g", 0, 1)
        .export("m", 2, 0);
    let (s, i) = instance(&m.build());
    let Some(Extern::Memory(mem)) = s.export(i, "m") else { panic!("no memory") };
    (s, i, mem)
}

#[test]
fn fuel_bounds_bulk_memory_operations() {
    // 1,024 fills of 1 MiB (1 GiB in all): 16 ticks per fill plus one per back-edge.
    let (mut s, i, mem) = fill_module(16);
    s.set_fuel(Some(5_000));
    let e = call(&mut s, i, "g", &[Value::I32(1024)]).unwrap_err();
    assert_eq!(e.kind, TrapKind::OutOfFuel);
    // Charged before the work: a fill over the remaining fuel writes nothing.
    let (mut s, i, mem2) = fill_module(16);
    s.set_fuel(Some(15));
    assert_eq!(call(&mut s, i, "f", &[Value::I32(16 * 65536), Value::I32(1)]).unwrap_err().kind, TrapKind::OutOfFuel);
    assert!(bytes(&s, mem2).iter().all(|b| *b == 0));
    assert_eq!(s.fuel(), Some(0));
    // Exactly enough: 16 ticks for 1 MiB; 65,537 bytes cost 2.
    s.set_fuel(Some(16));
    call(&mut s, i, "f", &[Value::I32(16 * 65536), Value::I32(1)]).unwrap();
    assert_eq!(s.fuel(), Some(0));
    s.set_fuel(Some(2));
    call(&mut s, i, "f", &[Value::I32(65537), Value::I32(2)]).unwrap();
    assert_eq!(s.fuel(), Some(0));
    // Zero bytes cost nothing.
    s.set_fuel(Some(0));
    call(&mut s, i, "f", &[Value::I32(0), Value::I32(3)]).unwrap();
    let _ = mem;
}

#[test]
fn an_interrupt_stops_a_large_fill() {
    let (mut s, i, mem) = fill_module(32);
    s.set_interrupt(Arc::new(AtomicBool::new(true)));
    // More than 1 MiB: checked before the work (no back-edge or call in between).
    let e = call(&mut s, i, "f", &[Value::I32(2 << 20), Value::I32(1)]).unwrap_err();
    assert_eq!(e.kind, TrapKind::Interrupted);
    assert!(bytes(&s, mem).iter().all(|b| *b == 0));
    // 1 MiB or less is not checked.
    call(&mut s, i, "f", &[Value::I32(1 << 20), Value::I32(1)]).unwrap();
}

#[test]
fn fuel_bounds_bulk_table_operations() {
    // table.fill(0, null, p0) on a table of 100,000 externrefs: 8,192 elements per tick.
    let mut m = M::new();
    let t = m.ty(&[I32], &[]);
    m.table(EXTERNREF, 100_000, None)
        .func(t, &[], &[0x41, 0, 0xD0, EXTERNREF, 0x20, 0, 0xFC, 17, 0, END])
        .export("f", 0, 0);
    let (mut s, i) = instance(&m.build());
    s.set_fuel(Some(12));
    assert_eq!(call(&mut s, i, "f", &[Value::I32(100_000)]).unwrap_err().kind, TrapKind::OutOfFuel);
    s.set_fuel(Some(13));
    call(&mut s, i, "f", &[Value::I32(100_000)]).unwrap();
    assert_eq!(s.fuel(), Some(0));
}

#[test]
fn approx_bytes_grows_with_the_module() {
    let small = func_module(&[], &[], &[], &[END]);
    let mut big = M::new();
    let t = big.ty(&[I32], &[I32]);
    for _ in 0..200 {
        let mut code = vec![];
        for _ in 0..100 {
            code.extend([0x20, 0, 0x41, 3, 0x6A, 0x21, 0]);
        }
        code.extend([0x20, 0, END]);
        big.func(t, &[], &code);
    }
    big.export("f", 0, 0);
    big.memory(1, None).data(&[0, 0x41, 0, END, 0x80, 0x08, 0xAB].iter().copied().chain([7u8; 1023]).collect::<Vec<_>>());
    let big = big.build();
    let a = module(&small);
    let b = module(&big);
    assert!(a.approx_bytes() >= small.len());
    assert!(b.approx_bytes() >= big.len(), "{} < {}", b.approx_bytes(), big.len());
    assert!(b.approx_bytes() > a.approx_bytes() + 140_000);
    // Once translated (W5: at a function's first call), the code is counted too.
    let before = b.approx_bytes();
    let mut s = Store::new(Limits::default());
    let i = s.instantiate(b.clone(), &[], &mut NoHost).unwrap();
    assert_eq!(b.approx_bytes(), before, "instantiation translates nothing");
    let Some(Extern::Func(f)) = s.export(i, "f") else { panic!() };
    s.invoke(f, &[Value::I32(1)], &mut NoHost).unwrap();
    assert!(b.approx_bytes() > before);
}
