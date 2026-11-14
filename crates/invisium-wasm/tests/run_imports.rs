//! Imports and `Host` (W2 part 4): host functions, memories/tables/globals shared between
//! two instances of one store, import type matching (spec 4.5.2), the start function,
//! partial initialisation after a trap, and re-entry.

mod builder;
use builder::run::*;
use builder::*;
use invisium_wasm::{
    Extern, FuncType, GlobalType, Host, InstanceId, InstantiateError, Limits, MemoryType, SizeLimits, Store,
    TableType, Trap, TrapKind, ValType, Value,
};

fn ft(params: &[ValType], results: &[ValType]) -> FuncType {
    FuncType { params: params.to_vec().into(), results: results.to_vec().into() }
}

#[derive(Default)]
struct H {
    inst: Option<InstanceId>,
    calls: u32,
}

impl Host for H {
    fn call(&mut self, store: &mut Store, id: u32, args: &[Value], results: &mut Vec<Value>) -> Result<(), Trap> {
        self.calls += 1;
        match id {
            0 => {
                let (Value::I32(a), Value::I32(b)) = (args[0], args[1]) else { panic!("{args:?}") };
                results.push(Value::I32(a.wrapping_add(b)));
                Ok(())
            }
            1 => Err(Trap::new(TrapKind::Host, "boom")),
            2 => {
                results.push(Value::I64(1));
                Ok(())
            }
            _ => {
                // Re-enter the instance: fac(n) of the module.
                let Some(Extern::Func(f)) = store.export(self.inst.expect("instance"), "fac") else { panic!() };
                results.extend(store.invoke(f, args, self)?);
                Ok(())
            }
        }
    }
}

fn mem_type(min: u32, max: Option<u32>) -> MemoryType {
    MemoryType { limits: SizeLimits { min, max } }
}

#[test]
fn host_functions() {
    let mut s = Store::new(Limits::default());
    let ty = ft(&[ValType::I32, ValType::I32], &[ValType::I32]);
    let add = s.host_func(ty.clone(), 0);
    let boom = s.host_func(ty.clone(), 1);
    let wrong = s.host_func(ty.clone(), 2);
    let mut m = M::new();
    let t = m.ty(&[I32, I32], &[I32]);
    m.import_func(t);
    // f(a, b) = add(a, b) * 2
    m.func(t, &[], &[0x20, 0, 0x20, 1, 0x10, 0, 0x41, 2, 0x6C, END]).export("f", 0, 1);
    let module = module(&m.build());
    let mut h = H::default();
    let cases = [(add, Ok(Value::I32(10))), (boom, Err(("boom", TrapKind::Host))), (wrong, Err(("wrong types", TrapKind::Misuse)))];
    for (import, want) in cases {
        let i = s.instantiate(module.clone(), &[Extern::Func(import)], &mut h).unwrap();
        let r = s.invoke(func(&s, i, "f"), &[Value::I32(2), Value::I32(3)], &mut h);
        match (r, want) {
            (Ok(v), Ok(w)) => assert_eq!(v, vec![w]),
            (Err(t), Err((m, kind))) => {
                assert_eq!(t.kind, kind);
                assert!(t.message.contains(m), "{}", t.message);
            }
            (r, w) => panic!("{r:?} vs {w:?}"),
        }
    }
    // A host function invoked directly.
    assert_eq!(s.invoke(add, &[Value::I32(1), Value::I32(-1)], &mut h).unwrap(), vec![Value::I32(0)]);
    assert_eq!(h.calls, 4);
}

#[test]
fn shared_memory_table_and_global() {
    let mut s = Store::new(Limits::default());
    let mem = s.new_memory(mem_type(1, Some(2))).unwrap();
    let table = s.new_table(TableType { elem: ValType::FuncRef, limits: SizeLimits { min: 2, max: None } }, Value::FuncRef(None)).unwrap();
    let g = s.new_global(GlobalType { val: ValType::I32, mutable: true }, Value::I32(5)).unwrap();
    let imports = [Extern::Memory(mem), Extern::Table(table), Extern::Global(g)];
    let import_all = |m: &mut M| {
        m.import("env", "m", &[0x02, 0x00, 1]);
        m.import("env", "t", &[0x01, FUNCREF, 0x00, 2]);
        m.import("env", "g", &[0x03, I32, 1]);
    };
    // A: store bytes, bump the global, put `seven` into table slot 1.
    let mut a = M::new();
    import_all(&mut a);
    let ii_ = a.ty(&[I32, I32], &[]);
    let v_i = a.ty(&[], &[I32]);
    a.func(ii_, &[], &[0x20, 0, 0x20, 1, 0x3A, 0, 0, 0x23, 0, 0x41, 1, 0x6A, 0x24, 0, END]).export("poke", 0, 0);
    a.func(v_i, &[], &[0x41, 7, END]);
    a.elem(&[0x00, 0x41, 1, END, 1, 1]);
    // B: read bytes and the global, call through the table.
    let mut b = M::new();
    import_all(&mut b);
    let i_i = b.ty(&[I32], &[I32]);
    let v_i = b.ty(&[], &[I32]);
    b.func(i_i, &[], &[0x20, 0, 0x2D, 0, 0, END]).export("peek", 0, 0);
    b.func(v_i, &[], &[0x23, 0, END]).export("g", 0, 1);
    b.func(i_i, &[], &[0x20, 0, 0x11, v_i as u8, 0, END]).export("call", 0, 2);
    let mut h = H::default();
    let ia = s.instantiate(module(&a.build()), &imports, &mut h).unwrap();
    let ib = s.instantiate(module(&b.build()), &imports, &mut h).unwrap();
    call(&mut s, ia, "poke", &[Value::I32(100), Value::I32(0x5A)]).unwrap();
    assert_eq!(call(&mut s, ib, "peek", &[Value::I32(100)]).unwrap(), vec![Value::I32(0x5A)]);
    assert_eq!(bytes(&s, mem)[100], 0x5A);
    assert_eq!(call(&mut s, ib, "g", &[]).unwrap(), vec![Value::I32(6)]);
    assert_eq!(s.global_get(g), Some(Value::I32(6)));
    // A call through the shared table runs A's code from B.
    assert_eq!(call(&mut s, ib, "call", &[Value::I32(1)]).unwrap(), vec![Value::I32(7)]);
    assert_eq!(call(&mut s, ib, "call", &[Value::I32(0)]).unwrap_err().kind, TrapKind::IndirectCallNull);
    // Growing the shared memory is seen by both.
    assert_eq!(s.memory_grow(mem, 1), Some(1));
    assert_eq!(call(&mut s, ib, "peek", &[Value::I32(65_536 + 5)]).unwrap(), vec![Value::I32(0)]);
}

#[test]
fn import_matching() {
    let mut s = Store::new(Limits::default());
    let f = s.host_func(ft(&[ValType::I32], &[]), 0);
    let mem1 = s.new_memory(mem_type(1, None)).unwrap();
    let mem1_2 = s.new_memory(mem_type(1, Some(2))).unwrap();
    let mem1_3 = s.new_memory(mem_type(1, Some(3))).unwrap();
    let tab = s.new_table(TableType { elem: ValType::ExternRef, limits: SizeLimits { min: 1, max: None } }, Value::ExternRef(None)).unwrap();
    let gi = s.new_global(GlobalType { val: ValType::I32, mutable: false }, Value::I32(1)).unwrap();
    let gm = s.new_global(GlobalType { val: ValType::I32, mutable: true }, Value::I32(1)).unwrap();
    let mut h = H::default();
    let mut try_import = |desc: &[u8], with: Extern, s: &mut Store| -> bool {
        let mut m = M::new();
        m.ty(&[I32], &[]);
        m.import("env", "x", desc);
        let r = s.instantiate(module(&m.build()), &[with], &mut h);
        match r {
            Ok(_) => true,
            Err(InstantiateError::Link(_)) => false,
            Err(e) => panic!("{e:?}"),
        }
    };
    assert!(try_import(&[0x00, 0], Extern::Func(f), &mut s));
    assert!(!try_import(&[0x00, 0], Extern::Memory(mem1), &mut s), "kind");
    let mut m = M::new();
    let t = m.ty(&[I64], &[]);
    m.import_func(t);
    assert!(matches!(s.instantiate(module(&m.build()), &[Extern::Func(f)], &mut H::default()), Err(InstantiateError::Link(_))), "func type");
    assert!(matches!(s.instantiate(module(&m.build()), &[], &mut H::default()), Err(InstantiateError::Link(_))), "count");
    // Memories: actual min >= import min; an import max needs an actual max not above it.
    assert!(try_import(&[0x02, 0x00, 1], Extern::Memory(mem1), &mut s));
    assert!(!try_import(&[0x02, 0x00, 2], Extern::Memory(mem1), &mut s), "min");
    assert!(!try_import(&[0x02, 0x01, 1, 2], Extern::Memory(mem1), &mut s), "no max");
    assert!(try_import(&[0x02, 0x01, 1, 2], Extern::Memory(mem1_2), &mut s));
    assert!(try_import(&[0x02, 0x01, 0, 3], Extern::Memory(mem1_2), &mut s));
    assert!(!try_import(&[0x02, 0x01, 1, 2], Extern::Memory(mem1_3), &mut s), "max too large");
    // Tables: element type and limits.
    assert!(try_import(&[0x01, EXTERNREF, 0x00, 1], Extern::Table(tab), &mut s));
    assert!(!try_import(&[0x01, FUNCREF, 0x00, 1], Extern::Table(tab), &mut s), "elem type");
    assert!(!try_import(&[0x01, EXTERNREF, 0x00, 2], Extern::Table(tab), &mut s), "table min");
    // Globals: value type and mutability exactly.
    assert!(try_import(&[0x03, I32, 0], Extern::Global(gi), &mut s));
    assert!(try_import(&[0x03, I32, 1], Extern::Global(gm), &mut s));
    assert!(!try_import(&[0x03, I32, 1], Extern::Global(gi), &mut s), "mutability");
    assert!(!try_import(&[0x03, I32, 0], Extern::Global(gm), &mut s), "mutability");
    assert!(!try_import(&[0x03, I64, 0], Extern::Global(gi), &mut s), "value type");
}

#[test]
fn imported_globals_in_constant_expressions_and_start() {
    let mut s = Store::new(Limits::default());
    let base = s.new_global(GlobalType { val: ValType::I32, mutable: false }, Value::I32(40)).unwrap();
    let out = s.new_global(GlobalType { val: ValType::I32, mutable: true }, Value::I32(0)).unwrap();
    let mut m = M::new();
    let n_ = m.ty(&[], &[]);
    m.import("env", "base", &[0x03, I32, 0]).import("env", "out", &[0x03, I32, 1]);
    m.memory(1, None).global(I32, false, &[0x23, 0]).export("copy", 3, 2).export("mem", 2, 0);
    // start: out = base + 2
    m.func(n_, &[], &[0x23, 0, 0x41, 2, 0x6A, 0x24, 1, END]);
    m.start = Some(0);
    m.data(&[0x00, 0x23, 0, END, 1, 0x77]);
    let i = s.instantiate(module(&m.build()), &[Extern::Global(base), Extern::Global(out)], &mut H::default()).unwrap();
    assert_eq!(s.global_get(out), Some(Value::I32(42)));
    let Some(Extern::Global(copy)) = s.export(i, "copy") else { panic!() };
    assert_eq!(s.global_get(copy), Some(Value::I32(40)));
    let Some(Extern::Memory(mem)) = s.export(i, "mem") else { panic!() };
    assert_eq!(bytes(&s, mem)[40], 0x77);
}

#[test]
fn partial_initialisation_stays_after_a_trap() {
    let mut s = Store::new(Limits::default());
    let mem = s.new_memory(mem_type(1, None)).unwrap();
    // A good segment, then one that runs past the end.
    let mut m = M::new();
    m.import("env", "m", &[0x02, 0x00, 1]);
    m.data(&[0x00, 0x41, 0, END, 2, b'o', b'k']);
    m.data(&[0x00, 0x41, 0xFF, 0xFF, 0x03, END, 3, b'x', b'y', b'z']);
    let r = s.instantiate(module(&m.build()), &[Extern::Memory(mem)], &mut H::default());
    assert!(matches!(r, Err(InstantiateError::Trap(Trap { kind: TrapKind::MemoryOutOfBounds, .. }))), "{r:?}");
    assert_eq!(&bytes(&s, mem)[0..2], b"ok");
    assert_eq!(bytes(&s, mem)[65_535], 0);
    // Segments are written before the start function runs, and stay when it traps.
    let mut m = M::new();
    let n_ = m.ty(&[], &[]);
    m.import("env", "m", &[0x02, 0x00, 1]);
    m.func(n_, &[], &[0x00, END]);
    m.start = Some(0);
    m.data(&[0x00, 0x41, 10, END, 1, b's']);
    let r = s.instantiate(module(&m.build()), &[Extern::Memory(mem)], &mut H::default());
    assert!(matches!(r, Err(InstantiateError::Trap(Trap { kind: TrapKind::Unreachable, .. }))), "{r:?}");
    assert_eq!(bytes(&s, mem)[10], b's');
}

/// fac(n) = n <= 1 ? 1 : n * host(n - 1), where the host calls fac again through invoke.
fn reentrant_fac(s: &mut Store, h: &mut H) -> InstanceId {
    let hf = s.host_func(ft(&[ValType::I32], &[ValType::I32]), 3);
    let mut m = M::new();
    let t = m.ty(&[I32], &[I32]);
    m.import_func(t);
    let code = [
        0x20, 0, 0x41, 1, 0x4C, 0x04, 0x7F, 0x41, 1, 0x05, 0x20, 0, 0x20, 0, 0x41, 1, 0x6B, 0x10, 0, 0x6C, 0x0B, 0x0B,
    ];
    m.func(t, &[], &code).export("fac", 0, 1);
    let i = s.instantiate(module(&m.build()), &[Extern::Func(hf)], h).unwrap();
    h.inst = Some(i);
    i
}

#[test]
fn host_reentry() {
    let mut s = Store::new(Limits::default());
    let mut h = H::default();
    let i = reentrant_fac(&mut s, &mut h);
    let fac = func(&s, i, "fac");
    assert_eq!(s.invoke(fac, &[Value::I32(12)], &mut h).unwrap(), vec![Value::I32(479_001_600)]);
    assert_eq!(h.calls, 11);
    // Nesting deeper than 32 invokes is refused, and the store recovers.
    assert_eq!(s.invoke(fac, &[Value::I32(40)], &mut h).unwrap_err().kind, TrapKind::StackExhausted);
    assert_eq!(s.invoke(fac, &[Value::I32(5)], &mut h).unwrap(), vec![Value::I32(120)]);
}
