//! W4 part 5: the SIMD memory forms — extending loads, splat loads, zero loads, lane
//! loads and stores — little-endian, at the end of memory, and their validation.

mod builder;
mod simd_util;
use builder::run::*;
use builder::*;
use invisium_wasm::*;
use simd_util::*;

/// The 16 bytes put at address 0 and at the last 16 bytes of the one page.
const DATA: [u8; 16] = [0x80, 0x01, 0xFF, 0x7F, 0x00, 0x80, 0x34, 0x12, 0x78, 0x56, 0x34, 0x12, 0xF0, 0xDE, 0xBC, 0x9A];

/// A module with that memory and `f(addr) -> results` running `local.get 0; code`.
fn mem_module(code: &[u8], results: &[u8]) -> (Store, InstanceId, MemoryId) {
    let mut m = M::new();
    let t = m.ty(&[I32], results);
    let mut c = vec![0x20, 0];
    c.extend_from_slice(code);
    c.push(END);
    m.memory(1, None).func(t, &[], &c).export("f", 0, 0).export("m", 2, 0);
    for at in [0i32, 65520] {
        let mut seg = vec![0];
        seg.extend(expr(&i32_const(at)));
        seg.push(16);
        seg.extend(DATA);
        m.data(&seg);
    }
    let (s, i) = instance(&m.build());
    let Some(Extern::Memory(mem)) = s.export(i, "m") else { panic!() };
    (s, i, mem)
}

/// Runs load `op` (align, offset 0) at `addr`.
fn load(op: u32, align: u8, addr: i32) -> Result<u128, TrapKind> {
    let mut code = simd(op);
    code.extend([align, 0]);
    let (mut s, i, _) = mem_module(&code, &[V128]);
    match call(&mut s, i, "f", &[Value::I32(addr)]) {
        Ok(v) => match v[..] {
            [Value::V128(x)] => Ok(x),
            _ => panic!("{v:?}"),
        },
        Err(t) => Err(t.kind),
    }
}

const OOB: Result<u128, TrapKind> = Err(TrapKind::MemoryOutOfBounds);

#[test]
fn extending_loads() {
    assert_eq!(load(0x01, 3, 0), Ok(i16s([-128, 1, -1, 127, 0, -128, 0x34, 0x12])));
    assert_eq!(load(0x02, 3, 0), Ok(i16s([128, 1, 255, 127, 0, 128, 0x34, 0x12])));
    assert_eq!(load(0x03, 3, 0), Ok(i32s([0x0180, 0x7FFF, -32768, 0x1234])));
    assert_eq!(load(0x04, 3, 0), Ok(i32s([0x0180, 0x7FFF, 32768, 0x1234])));
    assert_eq!(load(0x05, 3, 8), Ok(i64s([0x1234_5678, 0x9ABC_DEF0u32 as i32 as i64])));
    assert_eq!(load(0x06, 3, 8), Ok(i64s([0x1234_5678, 0x9ABC_DEF0])));
    // The last 8 bytes are in range, one byte further is not.
    assert_eq!(load(0x05, 3, 65528), Ok(i64s([0x1234_5678, 0x9ABC_DEF0u32 as i32 as i64])));
    assert_eq!(load(0x01, 0, 65529), OOB);
    assert_eq!(load(0x06, 0, -1), OOB);
}

#[test]
fn splat_and_zero_loads() {
    assert_eq!(load(0x07, 0, 2), Ok(u128::MAX));
    assert_eq!(load(0x08, 1, 6), Ok(i16s([0x1234; 8])));
    assert_eq!(load(0x09, 2, 8), Ok(i32s([0x1234_5678; 4])));
    assert_eq!(load(0x0A, 3, 8), Ok(i64s([0x9ABC_DEF0_1234_5678u64 as i64; 2])));
    assert_eq!(load(0x5C, 2, 12), Ok(0x9ABC_DEF0));
    assert_eq!(load(0x5D, 3, 0), Ok(0x1234_8000_7FFF_0180));
    assert_eq!(load(0x00, 4, 65520), Ok(u128::from_le_bytes(DATA)));
    // End of memory, for each size.
    assert_eq!(load(0x07, 0, 65535), Ok(u128::from_le_bytes([0x9A; 16])));
    assert_eq!(load(0x07, 0, 65536), OOB);
    assert_eq!(load(0x08, 0, 65535), OOB);
    assert_eq!(load(0x09, 0, 65533), OOB);
    assert_eq!(load(0x0A, 0, 65529), OOB);
    assert_eq!(load(0x5C, 0, 65532), Ok(0x9ABC_DEF0));
    assert_eq!(load(0x5C, 0, 65533), OOB);
    assert_eq!(load(0x5D, 0, 65529), OOB);
    assert_eq!(load(0x00, 0, 65521), OOB);
}

#[test]
fn lane_loads_and_stores() {
    // load into lane `lane` of the constant X, from `addr`.
    const X: u128 = 0x1111_2222_3333_4444_5555_6666_7777_8888;
    let load_lane = |op: u8, lane: u8, addr: i32| {
        let mut code = vconst(X);
        code.extend([0xFD, op, 0, 0, lane]);
        let (mut s, i, _) = mem_module(&code, &[V128]);
        call(&mut s, i, "f", &[Value::I32(addr)]).map(|v| v[0]).map_err(|t| t.kind)
    };
    assert_eq!(load_lane(0x54, 15, 2), Ok(Value::V128((X & !(0xFF << 120)) | (0xFF << 120))));
    assert_eq!(load_lane(0x54, 0, 0), Ok(Value::V128((X & !0xFF) | 0x80)));
    assert_eq!(load_lane(0x55, 7, 6), Ok(Value::V128((X & !(0xFFFF << 112)) | (0x1234 << 112))));
    assert_eq!(load_lane(0x56, 1, 8), Ok(Value::V128((X & !(0xFFFF_FFFF << 32)) | (0x1234_5678 << 32))));
    assert_eq!(load_lane(0x57, 1, 8), Ok(Value::V128((X & u128::from(u64::MAX)) | (0x9ABC_DEF0_1234_5678 << 64))));
    assert_eq!(load_lane(0x57, 0, 65528), Ok(Value::V128((X & !u128::from(u64::MAX)) | 0x9ABC_DEF0_1234_5678)));
    assert_eq!(load_lane(0x57, 0, 65529), Err(TrapKind::MemoryOutOfBounds));
    assert_eq!(load_lane(0x54, 3, 65536), Err(TrapKind::MemoryOutOfBounds));
    // store lane `lane` of X at `addr`, then read the memory.
    let store_lane = |op: u8, lane: u8, addr: i32| {
        let mut code = vconst(X);
        code.extend([0xFD, op, 0, 0, lane]);
        let (mut s, i, mem) = mem_module(&code, &[]);
        let r = call(&mut s, i, "f", &[Value::I32(addr)]).map(|_| ()).map_err(|t| t.kind);
        (r, bytes(&s, mem))
    };
    let (r, b) = store_lane(0x58, 15, 100);
    assert_eq!((r, &b[99..102]), (Ok(()), &[0, 0x11, 0][..]));
    let (r, b) = store_lane(0x59, 1, 100);
    assert_eq!((r, &b[100..102]), (Ok(()), &[0x77, 0x77][..]));
    let (r, b) = store_lane(0x5A, 2, 100);
    assert_eq!((r, &b[100..105]), (Ok(()), &[0x44, 0x44, 0x33, 0x33, 0][..]));
    let (r, b) = store_lane(0x5B, 1, 65528);
    assert_eq!((r, &b[65528..]), (Ok(()), &[0x44, 0x44, 0x33, 0x33, 0x22, 0x22, 0x11, 0x11][..]));
    let (r, b) = store_lane(0x5B, 1, 65529);
    assert_eq!(r, Err(TrapKind::MemoryOutOfBounds));
    assert_eq!(&b[65520..], &DATA); // nothing written
    let (r, _) = store_lane(0x5A, 0, -4);
    assert_eq!(r, Err(TrapKind::MemoryOutOfBounds));
}

#[test]
fn memory_forms_validate() {
    let load = |op: u8, align: u8| code_error(&[], &[0x41, 0, 0xFD, op, align, 0, 0x1A]);
    let lane = |op: u8, align: u8, lane: u8, store: bool| {
        let mut c = vec![0x41, 0];
        c.extend(vconst(0));
        c.extend([0xFD, op, align, 0, lane]);
        if !store {
            c.push(0x1A);
        }
        code_error(&[], &c)
    };
    let invalid = Some(ErrorKind::Invalid);
    // natural alignments: load 16, extending 8, splats 1/2/4/8, zero 4/8
    for (op, natural) in [(0x00, 4), (0x01, 3), (0x06, 3), (0x07, 0), (0x08, 1), (0x09, 2), (0x0A, 3), (0x5C, 2), (0x5D, 3)] {
        assert_eq!(load(op, natural), None, "op {op:#x}");
        assert_eq!(load(op, natural + 1), invalid, "op {op:#x}");
    }
    for (op, natural, lanes) in [(0x54, 0, 16), (0x55, 1, 8), (0x56, 2, 4), (0x57, 3, 2)] {
        assert_eq!(lane(op, natural, lanes - 1, false), None);
        assert_eq!(lane(op, natural + 1, 0, false), invalid);
        assert_eq!(lane(op, natural, lanes, false), invalid);
        assert_eq!(lane(op + 4, natural, lanes - 1, true), None);
        assert_eq!(lane(op + 4, natural + 1, 0, true), invalid);
        assert_eq!(lane(op + 4, natural, lanes, true), invalid);
    }
    // v128.store wants [i32 v128]; the operands swapped are a type error.
    let mut c = vconst(0);
    c.extend([0x41, 0, 0xFD, 0x0B, 4, 0]);
    assert_eq!(code_error(&[], &c), invalid);
    // No memory: unknown memory 0.
    let mut m = M::new();
    let t = m.ty(&[], &[]);
    m.func(t, &[], &[0x41, 0, 0xFD, 0x00, 4, 0, 0x1A, END]);
    assert_eq!(decode(&m.build(), &Limits::default()).unwrap_err().kind, ErrorKind::Invalid);
}
