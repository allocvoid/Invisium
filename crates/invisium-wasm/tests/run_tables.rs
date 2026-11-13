//! Tables, references, `call_indirect` and element segments (W2 part 3).

mod builder;
use builder::run::*;
use builder::*;
use invisium_wasm::{Extern, InstanceId, InstantiateError, Limits, NoHost, Store, TrapKind, Value};

fn table_module() -> Vec<u8> {
    let mut m = M::new();
    let v_i = m.ty(&[], &[I32]);
    let i_i = m.ty(&[I32], &[I32]);
    let ii_i = m.ty(&[I32, I32], &[I32]);
    let i_ = m.ty(&[I32], &[]);
    let iii_ = m.ty(&[I32, I32, I32], &[]);
    let n_ = m.ty(&[], &[]);
    let ii_ = m.ty(&[I32, I32], &[]);
    let ie_ = m.ty(&[I32, EXTERNREF], &[]);
    let i_e = m.ty(&[I32], &[EXTERNREF]);
    let v_f = m.ty(&[], &[FUNCREF]);
    let v_i_dup = m.ty(&[], &[I32]); // structurally equal to v_i
    m.table(FUNCREF, 4, Some(8)).table(EXTERNREF, 2, None);
    let funcs: &[(&str, u32, &[u8])] = &[
        ("one", v_i, &[0x41, 1, END]),
        ("two", v_i, &[0x41, 2, END]),
        ("neg", i_i, &[0x41, 0, 0x20, 0, 0x6B, END]),
        ("dispatch", i_i, &[0x20, 0, 0x11, v_i as u8, 0, END]),
        ("dispatch1", ii_i, &[0x20, 0, 0x20, 1, 0x11, i_i as u8, 0, END]),
        ("size", v_i, &[0xFC, 16, 0, END]),
        ("grow", i_i, &[0xD0, 0x70, 0x20, 0, 0xFC, 15, 0, END]),
        ("is_null", i_i, &[0x20, 0, 0x25, 0, 0xD1, END]),
        ("set_null", i_, &[0x20, 0, 0xD0, 0x70, 0x26, 0, END]),
        ("set_one", i_, &[0x20, 0, 0xD2, 0, 0x26, 0, END]),
        ("init", iii_, &[0x20, 0, 0x20, 1, 0x20, 2, 0xFC, 12, 1, 0, END]),
        ("elem_drop", n_, &[0xFC, 13, 1, END]),
        ("copy", iii_, &[0x20, 0, 0x20, 1, 0x20, 2, 0xFC, 14, 0, 0, END]),
        ("fill", ii_, &[0x20, 0, 0xD2, 1, 0x20, 1, 0xFC, 17, 0, END]),
        ("ext_set", ie_, &[0x20, 0, 0x20, 1, 0x26, 1, END]),
        ("ext_get", i_e, &[0x20, 0, 0x25, 1, END]),
        ("get_ref", v_f, &[0xD2, 2, END]),
        ("dispatch_dup", i_i, &[0x20, 0, 0x11, v_i_dup as u8, 0, END]),
    ];
    for (i, (name, t, code)) in funcs.iter().enumerate() {
        m.func(*t, &[], code).export(name, 0, i as u32);
    }
    m.export("t", 1, 0);
    m.elem(&[0x00, 0x41, 0, END, 3, 0, 1, 2]); // active: table 0 = [one, two, neg]
    m.elem(&[0x01, 0x00, 2, 1, 0]); // passive: [two, one]
    m.build()
}

fn i32s(s: &mut Store, i: InstanceId, name: &str, args: &[i32]) -> Result<i32, TrapKind> {
    let args: Vec<Value> = args.iter().map(|a| Value::I32(*a)).collect();
    match call(s, i, name, &args) {
        Ok(v) if v.is_empty() => Ok(0),
        Ok(v) => match v[0] {
            Value::I32(x) => Ok(x),
            _ => panic!(),
        },
        Err(t) => Err(t.kind),
    }
}

#[test]
fn call_indirect_checks() {
    let (mut s, i) = instance(&table_module());
    assert_eq!(i32s(&mut s, i, "dispatch", &[0]), Ok(1));
    assert_eq!(i32s(&mut s, i, "dispatch", &[1]), Ok(2));
    assert_eq!(i32s(&mut s, i, "dispatch", &[2]), Err(TrapKind::IndirectCallType));
    assert_eq!(i32s(&mut s, i, "dispatch", &[3]), Err(TrapKind::IndirectCallNull));
    assert_eq!(i32s(&mut s, i, "dispatch", &[4]), Err(TrapKind::TableOutOfBounds));
    assert_eq!(i32s(&mut s, i, "dispatch", &[-1]), Err(TrapKind::TableOutOfBounds));
    assert_eq!(i32s(&mut s, i, "dispatch1", &[5, 2]), Ok(-5));
    // A different type index with an equal signature matches.
    assert_eq!(i32s(&mut s, i, "dispatch_dup", &[1]), Ok(2));
}

#[test]
fn table_get_set_size_grow() {
    let (mut s, i) = instance(&table_module());
    assert_eq!(i32s(&mut s, i, "size", &[]), Ok(4));
    assert_eq!(i32s(&mut s, i, "is_null", &[0]), Ok(0));
    assert_eq!(i32s(&mut s, i, "is_null", &[3]), Ok(1));
    assert_eq!(i32s(&mut s, i, "is_null", &[4]), Err(TrapKind::TableOutOfBounds));
    i32s(&mut s, i, "set_null", &[0]).unwrap();
    assert_eq!(i32s(&mut s, i, "dispatch", &[0]), Err(TrapKind::IndirectCallNull));
    i32s(&mut s, i, "set_one", &[3]).unwrap();
    assert_eq!(i32s(&mut s, i, "dispatch", &[3]), Ok(1));
    assert_eq!(i32s(&mut s, i, "set_one", &[4]), Err(TrapKind::TableOutOfBounds));
    assert_eq!(i32s(&mut s, i, "grow", &[2]), Ok(4));
    assert_eq!(i32s(&mut s, i, "size", &[]), Ok(6));
    assert_eq!(i32s(&mut s, i, "grow", &[3]), Ok(-1));
    assert_eq!(i32s(&mut s, i, "grow", &[2]), Ok(6));
    assert_eq!(i32s(&mut s, i, "is_null", &[7]), Ok(1));
    assert_eq!(i32s(&mut s, i, "grow", &[0]), Ok(8));
    assert_eq!(i32s(&mut s, i, "grow", &[1]), Ok(-1));
    // The embedder's view.
    let Some(Extern::Table(t)) = s.export(i, "t") else { panic!() };
    assert_eq!(s.table_size(t), Some(8));
    let one = func(&s, i, "one");
    assert_eq!(s.table_get(t, 3), Some(Value::FuncRef(Some(one))));
    assert_eq!(s.table_get(t, 8), None);
    assert!(s.table_set(t, 0, Value::I32(1)).is_err());
    s.table_set(t, 0, Value::FuncRef(Some(func(&s, i, "two")))).unwrap();
    assert_eq!(i32s(&mut s, i, "dispatch", &[0]), Ok(2));
    assert_eq!(s.table_grow(t, 1, Value::FuncRef(None)), None);
}

#[test]
fn bulk_table_operations() {
    let (mut s, i) = instance(&table_module());
    use TrapKind::TableOutOfBounds as Oob;
    i32s(&mut s, i, "init", &[1, 0, 2]).unwrap(); // [one, two, one, null]
    assert_eq!(i32s(&mut s, i, "dispatch", &[1]), Ok(2));
    assert_eq!(i32s(&mut s, i, "dispatch", &[2]), Ok(1));
    assert_eq!(i32s(&mut s, i, "init", &[3, 1, 2]), Err(Oob));
    assert_eq!(i32s(&mut s, i, "init", &[3, 0, 2]), Err(Oob));
    assert_eq!(i32s(&mut s, i, "is_null", &[3]), Ok(1), "a trapping init writes nothing");
    i32s(&mut s, i, "copy", &[2, 0, 2]).unwrap(); // [one, two, one, two]
    assert_eq!(i32s(&mut s, i, "dispatch", &[3]), Ok(2));
    i32s(&mut s, i, "copy", &[0, 1, 3]).unwrap(); // [two, one, two, two]
    assert_eq!(i32s(&mut s, i, "dispatch", &[0]), Ok(2));
    assert_eq!(i32s(&mut s, i, "dispatch", &[1]), Ok(1));
    assert_eq!(i32s(&mut s, i, "copy", &[3, 0, 2]), Err(Oob));
    i32s(&mut s, i, "set_null", &[3]).unwrap();
    i32s(&mut s, i, "fill", &[2, 2]).unwrap(); // [two, one, two, two]
    assert_eq!(i32s(&mut s, i, "dispatch", &[3]), Ok(2));
    assert_eq!(i32s(&mut s, i, "fill", &[3, 2]), Err(Oob));
    assert_eq!(i32s(&mut s, i, "fill", &[4, 0]), Ok(0));
    i32s(&mut s, i, "elem_drop", &[]).unwrap();
    assert_eq!(i32s(&mut s, i, "init", &[0, 0, 1]), Err(Oob));
    assert_eq!(i32s(&mut s, i, "init", &[0, 0, 0]), Ok(0));
}

#[test]
fn references_cross_the_boundary() {
    let (mut s, i) = instance(&table_module());
    for h in [Some(42), Some(u32::MAX), Some(0), None] {
        call(&mut s, i, "ext_set", &[Value::I32(0), Value::ExternRef(h)]).unwrap();
        assert_eq!(call(&mut s, i, "ext_get", &[Value::I32(0)]).unwrap(), vec![Value::ExternRef(h)]);
    }
    assert_eq!(call(&mut s, i, "ext_get", &[Value::I32(1)]).unwrap(), vec![Value::ExternRef(None)]);
    assert_eq!(call(&mut s, i, "ext_get", &[Value::I32(2)]).unwrap_err().kind, TrapKind::TableOutOfBounds);
    let r = call(&mut s, i, "get_ref", &[]).unwrap();
    let [Value::FuncRef(Some(neg))] = r[..] else { panic!("{r:?}") };
    assert_eq!(neg, func(&s, i, "neg"));
    assert_eq!(s.invoke(neg, &[Value::I32(7)], &mut NoHost).unwrap(), vec![Value::I32(-7)]);
}

#[test]
fn out_of_range_active_element_segment_traps() {
    let mut m = M::new();
    let t = m.ty(&[], &[]);
    m.func(t, &[], &[END]).table(FUNCREF, 2, None);
    m.elem(&[0x00, 0x41, 1, END, 2, 0, 0]); // offset 1, two items, table of 2
    let mut s = Store::new(Limits::default());
    match s.instantiate(module(&m.build()), &[], &mut NoHost) {
        Err(InstantiateError::Trap(t)) => assert_eq!(t.kind, TrapKind::TableOutOfBounds),
        other => panic!("{other:?}"),
    }
}
