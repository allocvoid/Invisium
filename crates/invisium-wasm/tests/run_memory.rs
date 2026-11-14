//! Memory, bulk memory and data segments (W2 part 2). Expected values by hand.

mod builder;
use builder::run::*;
use builder::*;
use invisium_wasm::{Extern, InstanceId, InstantiateError, Limits, NoHost, Store, TrapKind, Value};

fn memory_module() -> Vec<u8> {
    let mut m = M::new();
    let ii_ = m.ty(&[I32, I32], &[]);
    let i_i = m.ty(&[I32], &[I32]);
    let i_l = m.ty(&[I32], &[I64]);
    let _i = m.ty(&[], &[I32]);
    let iii_ = m.ty(&[I32, I32, I32], &[]);
    let n_ = m.ty(&[], &[]);
    let ii_i = m.ty(&[I32, I32], &[I32]);
    let il_ = m.ty(&[I32, I64], &[]);
    m.memory(1, Some(3));
    type Func<'a> = (&'a str, u32, &'a [(u32, u8)], &'a [u8]);
    let funcs: &[Func] = &[
        ("store32", ii_, &[], &[0x20, 0, 0x20, 1, 0x36, 2, 0, END]),
        ("load8_s", i_i, &[], &[0x20, 0, 0x2C, 0, 0, END]),
        ("load8_u", i_i, &[], &[0x20, 0, 0x2D, 0, 0, END]),
        ("load16_u", i_i, &[], &[0x20, 0, 0x2F, 1, 0, END]),
        ("load_off4", i_i, &[], &[0x20, 0, 0x28, 2, 4, END]),
        ("load32_s", i_l, &[], &[0x20, 0, 0x34, 2, 0, END]),
        ("size", _i, &[], &[0x3F, 0, END]),
        ("grow", i_i, &[], &[0x20, 0, 0x40, 0, END]),
        ("copy", iii_, &[], &[0x20, 0, 0x20, 1, 0x20, 2, 0xFC, 10, 0, 0, END]),
        ("fill", iii_, &[], &[0x20, 0, 0x20, 1, 0x20, 2, 0xFC, 11, 0, END]),
        ("init", iii_, &[], &[0x20, 0, 0x20, 1, 0x20, 2, 0xFC, 8, 1, 0, END]),
        ("drop", n_, &[], &[0xFC, 9, 1, END]),
        (
            "sum",
            ii_i,
            &[(1, I32)],
            &[
                0x02, 0x40, 0x03, 0x40, 0x20, 1, 0x45, 0x0D, 1, 0x20, 2, 0x20, 0, 0x2D, 0, 0, 0x6A, 0x21, 2, 0x20, 0,
                0x41, 1, 0x6A, 0x21, 0, 0x20, 1, 0x41, 1, 0x6B, 0x21, 1, 0x0C, 0, 0x0B, 0x0B, 0x20, 2, END,
            ],
        ),
        ("store64", il_, &[], &[0x20, 0, 0x20, 1, 0x37, 3, 0, END]),
        ("load64", i_l, &[], &[0x20, 0, 0x29, 3, 0, END]),
    ];
    for (i, (name, t, locals, code)) in funcs.iter().enumerate() {
        m.func(*t, locals, code).export(name, 0, i as u32);
    }
    m.export("mem", 2, 0);
    // Segment 0: bytes 1..=100 at 1000. Segment 1: passive "hello".
    let mut seg0 = vec![0x00, 0x41, 0xE8, 0x07, END, 100];
    seg0.extend(1..=100u8);
    m.data(&seg0).data(&[0x01, 5, b'h', b'e', b'l', b'l', b'o']);
    m.datacount = Some(2);
    m.build()
}

fn i32s(s: &mut Store, i: InstanceId, name: &str, args: &[i32]) -> Result<i32, TrapKind> {
    let args: Vec<Value> = args.iter().map(|a| Value::I32(*a)).collect();
    match call(s, i, name, &args) {
        Ok(v) if v.is_empty() => Ok(0),
        Ok(v) => match v[0] {
            Value::I32(x) => Ok(x),
            Value::I64(x) => Ok(x as i32),
            _ => panic!(),
        },
        Err(t) => Err(t.kind),
    }
}

fn mem(s: &Store, i: InstanceId) -> invisium_wasm::MemoryId {
    match s.export(i, "mem") {
        Some(Extern::Memory(m)) => m,
        _ => panic!("no memory export"),
    }
}

#[test]
fn loads_and_stores_little_endian() {
    let (mut s, i) = instance(&memory_module());
    use TrapKind::MemoryOutOfBounds as Oob;
    i32s(&mut s, i, "store32", &[0, 0x1234_5678]).unwrap();
    assert_eq!(i32s(&mut s, i, "load8_u", &[0]), Ok(0x78));
    assert_eq!(i32s(&mut s, i, "load8_u", &[3]), Ok(0x12));
    assert_eq!(i32s(&mut s, i, "load16_u", &[1]), Ok(0x3456));
    i32s(&mut s, i, "store32", &[4, 0x80]).unwrap();
    assert_eq!(i32s(&mut s, i, "load8_s", &[4]), Ok(-128));
    assert_eq!(i32s(&mut s, i, "load8_u", &[4]), Ok(128));
    i32s(&mut s, i, "store32", &[8, i32::MIN]).unwrap();
    assert_eq!(call(&mut s, i, "load32_s", &[Value::I32(8)]).unwrap(), vec![Value::I64(-2_147_483_648)]);
    call(&mut s, i, "store64", &[Value::I32(16), Value::I64(0x0102_0304_0506_0708)]).unwrap();
    assert_eq!(i32s(&mut s, i, "load8_u", &[16]), Ok(8));
    assert_eq!(i32s(&mut s, i, "load8_u", &[23]), Ok(1));
    assert_eq!(call(&mut s, i, "load64", &[Value::I32(16)]).unwrap(), vec![Value::I64(0x0102_0304_0506_0708)]);
    // Bounds: the last whole word, one past it, and an address that would wrap in 32 bits.
    assert!(i32s(&mut s, i, "load_off4", &[65_528]).is_ok());
    assert_eq!(i32s(&mut s, i, "load_off4", &[65_529]), Err(Oob));
    assert_eq!(i32s(&mut s, i, "load_off4", &[-2]), Err(Oob));
    assert!(call(&mut s, i, "load64", &[Value::I32(65_528)]).is_ok());
    assert_eq!(call(&mut s, i, "load64", &[Value::I32(65_529)]).unwrap_err().kind, Oob);
    assert_eq!(i32s(&mut s, i, "store32", &[65_533, 1]), Err(Oob));
    assert_eq!(i32s(&mut s, i, "load8_u", &[65_535]), Ok(0));
    assert_eq!(i32s(&mut s, i, "load8_u", &[65_536]), Err(Oob));
    // The embedder sees the same bytes.
    let m = mem(&s, i);
    assert_eq!(&bytes(&s, m)[0..4], &[0x78, 0x56, 0x34, 0x12]);
    s.with_memory_mut(m, |b| b[100] = 0xEE).unwrap();
    assert_eq!(i32s(&mut s, i, "load8_u", &[100]), Ok(0xEE));
}

#[test]
fn active_data_and_checksum_loop() {
    let (mut s, i) = instance(&memory_module());
    // 1 + 2 + ... + 100
    assert_eq!(i32s(&mut s, i, "sum", &[1000, 100]), Ok(5050));
    assert_eq!(i32s(&mut s, i, "sum", &[1000, 10]), Ok(55));
}

#[test]
fn grow_within_the_declared_maximum() {
    let (mut s, i) = instance(&memory_module());
    assert_eq!(i32s(&mut s, i, "size", &[]), Ok(1));
    assert_eq!(i32s(&mut s, i, "grow", &[1]), Ok(1));
    assert_eq!(i32s(&mut s, i, "size", &[]), Ok(2));
    assert_eq!(i32s(&mut s, i, "grow", &[2]), Ok(-1));
    assert_eq!(i32s(&mut s, i, "grow", &[1]), Ok(2));
    assert_eq!(i32s(&mut s, i, "grow", &[0]), Ok(3));
    assert_eq!(i32s(&mut s, i, "grow", &[1]), Ok(-1));
    assert_eq!(i32s(&mut s, i, "grow", &[-1]), Ok(-1));
    let m = mem(&s, i);
    assert_eq!(bytes(&s, m).len(), 3 * 65_536);
    assert_eq!(i32s(&mut s, i, "load8_u", &[3 * 65_536 - 1]), Ok(0));
    assert_eq!(s.memory_grow(m, 1), None);
}

#[test]
fn bulk_memory() {
    let (mut s, i) = instance(&memory_module());
    use TrapKind::MemoryOutOfBounds as Oob;
    let m = mem(&s, i);
    i32s(&mut s, i, "init", &[0, 0, 5]).unwrap();
    assert_eq!(&bytes(&s, m)[0..5], b"hello");
    i32s(&mut s, i, "init", &[20, 1, 3]).unwrap();
    assert_eq!(&bytes(&s, m)[20..23], b"ell");
    // Out of range in the segment or in memory: trap, nothing written.
    assert_eq!(i32s(&mut s, i, "init", &[30, 3, 3]), Err(Oob));
    assert_eq!(i32s(&mut s, i, "init", &[65_534, 0, 5]), Err(Oob));
    assert_eq!(&bytes(&s, m)[65_534..], &[0, 0]);
    assert_eq!(&bytes(&s, m)[30..33], &[0, 0, 0]);
    // Overlapping copies in both directions.
    i32s(&mut s, i, "copy", &[2, 0, 5]).unwrap();
    assert_eq!(&bytes(&s, m)[0..7], b"hehello");
    i32s(&mut s, i, "copy", &[0, 2, 5]).unwrap();
    assert_eq!(&bytes(&s, m)[0..7], b"hellolo");
    assert_eq!(i32s(&mut s, i, "copy", &[65_535, 0, 2]), Err(Oob));
    assert_eq!(i32s(&mut s, i, "copy", &[0, 65_535, 2]), Err(Oob));
    assert_eq!(bytes(&s, m)[65_535], 0);
    assert_eq!(i32s(&mut s, i, "copy", &[65_536, 0, 0]), Ok(0));
    assert_eq!(i32s(&mut s, i, "copy", &[65_537, 0, 0]), Err(Oob));
    i32s(&mut s, i, "fill", &[10, 0x1AB, 3]).unwrap();
    assert_eq!(&bytes(&s, m)[9..14], &[0, 0xAB, 0xAB, 0xAB, 0]);
    assert_eq!(i32s(&mut s, i, "fill", &[65_535, 1, 2]), Err(Oob));
    assert_eq!(bytes(&s, m)[65_535], 0);
    // After data.drop the segment is empty: only zero-length inits at 0 succeed.
    i32s(&mut s, i, "drop", &[]).unwrap();
    assert_eq!(i32s(&mut s, i, "init", &[0, 0, 1]), Err(Oob));
    assert_eq!(i32s(&mut s, i, "init", &[0, 0, 0]), Ok(0));
    assert_eq!(i32s(&mut s, i, "init", &[0, 1, 0]), Err(Oob));
}

#[test]
fn out_of_range_active_segment_traps_at_instantiation() {
    let mut m = M::new();
    m.memory(1, None);
    m.data(&[0x00, 0x41, 0, END, 2, b'a', b'b']);
    m.data(&[0x00, 0x41, 0xFF, 0xFF, 0x03, END, 3, b'x', b'y', b'z']); // offset 65535
    let mut s = Store::new(Limits::default());
    let r = s.instantiate(module(&m.build()), &[], &mut NoHost);
    match r {
        Err(InstantiateError::Trap(t)) => assert_eq!(t.kind, TrapKind::MemoryOutOfBounds),
        other => panic!("{other:?}"),
    }
}
