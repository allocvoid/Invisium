//! W4 part 1: `v128` as a value — locals, globals, params, results, calls, host calls,
//! `select`, `drop`, block results and branches, `v128.const`, `v128.load`/`store`.

mod builder;
use builder::run::*;
use builder::*;
use invisium_wasm::*;

/// Bytes 0x00..=0x0F: lane 0 (the low byte) is 0x00.
const A: u128 = 0x0f0e_0d0c_0b0a_0908_0706_0504_0302_0100;
const B: u128 = 0xffee_ddcc_bbaa_9988_7766_5544_3322_1100;

fn vconst(x: u128) -> Vec<u8> {
    let mut v = vec![0xFD, 0x0C];
    v.extend(x.to_le_bytes());
    v
}

fn simd(op: u32) -> Vec<u8> {
    let mut v = vec![0xFD];
    v.extend(uleb(op as u64));
    v
}

fn cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

#[test]
fn locals_of_mixed_widths() {
    // params: 0 v128, 1 i32, 2 v128; locals: 3 i64, 4 v128, 5 v128
    let code = cat(&[
        &[0x20, 2, 0x21, 4],       // local4 = p2
        &[0x20, 0, 0x22, 5, 0x1A], // local5 = p0 (tee, then drop a v128)
        &[0x42, 9, 0x21, 3],       // local3 = 9
        &[0x20, 4],                // result 0: local4
        &[0x20, 1, 0x20, 3, 0xA7, 0x6A], // result 1: p1 + wrap(local3)
        &[0x20, 5, 0x1A],          // local5 still readable
        &[END],
    ]);
    let (mut s, i) = one_func(&[V128, I32, V128], &[V128, I32], &[(1, I64), (2, V128)], &code);
    let r = call(&mut s, i, "f", &[Value::V128(A), Value::I32(5), Value::V128(B)]).unwrap();
    assert_eq!(r, vec![Value::V128(B), Value::I32(14)]);
    // Declared v128 locals start as zero.
    let (mut s, i) = one_func(&[], &[V128], &[(3, V128)], &[0x20, 2, END]);
    assert_eq!(call(&mut s, i, "f", &[]).unwrap(), vec![Value::V128(0)]);
}

#[test]
fn select_and_drop_of_v128() {
    for typed in [false, true] {
        let sel: &[u8] = if typed { &[0x1C, 1, V128] } else { &[0x1B] };
        let code = cat(&[&vconst(A), &vconst(B), &[0x20, 0], sel, &[END]]);
        let (mut s, i) = one_func(&[I32], &[V128], &[], &code);
        assert_eq!(call(&mut s, i, "f", &[Value::I32(1)]).unwrap(), vec![Value::V128(A)]);
        assert_eq!(call(&mut s, i, "f", &[Value::I32(0)]).unwrap(), vec![Value::V128(B)]);
    }
    // i32 below a dropped v128 stays intact.
    let code = cat(&[&[0x41, 42], &vconst(A), &[0x1A, END]]);
    let (mut s, i) = one_func(&[], &[I32], &[], &code);
    assert_eq!(call(&mut s, i, "f", &[]).unwrap(), vec![Value::I32(42)]);
}

#[test]
fn blocks_and_branches_carry_v128() {
    // block (result v128): A; br_if 0 (p0); drop; B; end
    let code = cat(&[&[0x02, V128], &vconst(A), &[0x20, 0, 0x0D, 0, 0x1A], &vconst(B), &[END, END]]);
    let (mut s, i) = one_func(&[I32], &[V128], &[], &code);
    assert_eq!(call(&mut s, i, "f", &[Value::I32(1)]).unwrap(), vec![Value::V128(A)]);
    assert_eq!(call(&mut s, i, "f", &[Value::I32(0)]).unwrap(), vec![Value::V128(B)]);
    // A block of type [] -> [i32 v128] left by `br` with extra operands below.
    let mut m = M::new();
    let t = m.ty(&[], &[I32, V128]);
    let b = m.ty(&[], &[I32, V128]);
    let code = cat(&[&[0x02, b as u8], &vconst(B), &[0x41, 5], &vconst(A), &[0x0C, 0, END, END]]);
    m.func(t, &[], &code).export("f", 0, 0);
    let (mut s, i) = instance(&m.build());
    assert_eq!(call(&mut s, i, "f", &[]).unwrap(), vec![Value::I32(5), Value::V128(A)]);
    // A loop with a v128 parameter, counting down p0 times: xor with B each round.
    let mut m = M::new();
    let t = m.ty(&[I32], &[V128]);
    let lt = m.ty(&[V128], &[V128]);
    let code = cat(&[
        &vconst(A),
        &[0x03, lt as u8],
        &vconst(B), &simd(0x51), // v128.xor
        &[0x20, 0, 0x41, 1, 0x6B, 0x22, 0, 0x0D, 0],
        &[END, END],
    ]);
    m.func(t, &[], &code).export("f", 0, 0);
    let (mut s, i) = instance(&m.build());
    assert_eq!(call(&mut s, i, "f", &[Value::I32(3)]).unwrap(), vec![Value::V128(A ^ B)]);
    assert_eq!(call(&mut s, i, "f", &[Value::I32(4)]).unwrap(), vec![Value::V128(A)]);
}

#[test]
fn calls_with_v128_params_and_results() {
    let mut m = M::new();
    let t_main = m.ty(&[I32], &[V128, I32]);
    let t_sel = m.ty(&[V128, I32, V128], &[V128]);
    // sel(a, c, b) = c ? a : b ; main(c) = (sel(A, c, B), 55)
    let main = cat(&[&[0x41, 55, 0x21, 1], &vconst(A), &[0x20, 0], &vconst(B), &[0x10, 1, 0x20, 1, END]]);
    m.func(t_main, &[(1, I32)], &main);
    m.func(t_sel, &[], &[0x20, 0, 0x20, 2, 0x20, 1, 0x1B, END]);
    m.export("f", 0, 0);
    let (mut s, i) = instance(&m.build());
    assert_eq!(call(&mut s, i, "f", &[Value::I32(1)]).unwrap(), vec![Value::V128(A), Value::I32(55)]);
    assert_eq!(call(&mut s, i, "f", &[Value::I32(0)]).unwrap(), vec![Value::V128(B), Value::I32(55)]);
}

struct Xor;
impl Host for Xor {
    fn call(&mut self, _: &mut Store, _: u32, args: &[Value], results: &mut Vec<Value>) -> Result<(), Trap> {
        match args {
            [Value::I32(k), Value::V128(v)] => results.push(Value::V128(v ^ (*k as u128))),
            _ => return Err(Trap::new(TrapKind::Host, "bad args")),
        }
        Ok(())
    }
}

#[test]
fn host_functions_take_and_give_v128() {
    let mut m = M::new();
    let th = m.ty(&[I32, V128], &[V128]);
    let tf = m.ty(&[], &[V128]);
    m.import_func(th);
    let code = cat(&[&[0x41, 0x3F], &vconst(A), &[0x10, 0, END]]);
    m.func(tf, &[], &code).export("f", 0, 1);
    let mut s = Store::new(Limits::default());
    let h = s.host_func(FuncType { params: vec![ValType::I32, ValType::V128].into(), results: vec![ValType::V128].into() }, 0);
    let i = s.instantiate(module(&m.build()), &[Extern::Func(h)], &mut Xor).unwrap();
    let f = func(&s, i, "f");
    assert_eq!(s.invoke(f, &[], &mut Xor).unwrap(), vec![Value::V128(A ^ 0x3F)]);
    // Wrong argument types are misuse, not a panic.
    assert_eq!(s.invoke(h, &[Value::V128(1), Value::I32(1)], &mut Xor).unwrap_err().kind, TrapKind::Misuse);
}

#[test]
fn globals_of_type_v128() {
    let mut m = M::new();
    let t = m.ty(&[], &[V128, V128]);
    m.import_global(V128, false);
    m.global(V128, true, &vconst(A));
    // (imported, then global 1 after setting it to B)
    let code = cat(&[&[0x23, 0], &vconst(B), &[0x24, 1, 0x23, 1, END]]);
    m.func(t, &[], &code).export("f", 0, 0).export("g", 3, 1);
    let mut s = Store::new(Limits::default());
    let g = s.new_global(GlobalType { val: ValType::V128, mutable: false }, Value::V128(u128::MAX)).unwrap();
    let i = s.instantiate(module(&m.build()), &[Extern::Global(g)], &mut NoHost).unwrap();
    let Some(Extern::Global(g1)) = s.export(i, "g") else { panic!("no global") };
    assert_eq!(s.global_get(g1), Some(Value::V128(A)));
    assert_eq!(call(&mut s, i, "f", &[]).unwrap(), vec![Value::V128(u128::MAX), Value::V128(B)]);
    assert_eq!(s.global_get(g1), Some(Value::V128(B)));
    s.global_set(g1, Value::V128(7)).unwrap();
    assert_eq!(s.global_get(g1), Some(Value::V128(7)));
    assert!(s.global_set(g1, Value::I64(7)).is_err());
}

#[test]
fn load_and_store_v128() {
    // store A at p0 (offset 16), then load it back from p0 + 16.
    let code = cat(&[&[0x20, 0], &vconst(A), &simd(0x0B), &[4, 16], &[0x20, 0, 0x41, 16, 0x6A], &simd(0x00), &[4, 0, END]]);
    let mut m = M::new();
    let t = m.ty(&[I32], &[V128]);
    m.memory(1, None).func(t, &[], &code).export("f", 0, 0).export("m", 2, 0);
    let (mut s, i) = instance(&m.build());
    assert_eq!(call(&mut s, i, "f", &[Value::I32(100)]).unwrap(), vec![Value::V128(A)]);
    let Some(Extern::Memory(mem)) = s.export(i, "m") else { panic!() };
    let b = bytes(&s, mem);
    assert_eq!(&b[116..132], &A.to_le_bytes()); // little-endian: lane 0 first
    assert_eq!(b[116], 0x00);
    assert_eq!(b[131], 0x0F);
    // The last 16 bytes are reachable; one further traps and writes nothing.
    assert_eq!(call(&mut s, i, "f", &[Value::I32(65536 - 32)]).unwrap(), vec![Value::V128(A)]);
    let before = bytes(&s, mem);
    let e = call(&mut s, i, "f", &[Value::I32(65536 - 31)]).unwrap_err();
    assert_eq!(e.kind, TrapKind::MemoryOutOfBounds);
    assert_eq!(bytes(&s, mem), before);
    // The effective address does not wrap at 2^32.
    assert_eq!(call(&mut s, i, "f", &[Value::I32(-16)]).unwrap_err().kind, TrapKind::MemoryOutOfBounds);
}

#[test]
fn v128_values_decode_and_validate() {
    // v128 in a block type, a typed select, a global; operand type errors are Invalid.
    let bad = |params: &[u8], code: &[u8]| {
        let b = func_module_env(params, &[], &cat(&[code, &[END]]));
        decode(&b, &Limits::default()).map(|_| ()).map_err(|e| e.kind)
    };
    assert_eq!(bad(&[], &cat(&[&vconst(A), &[0x1A]])), Ok(()));
    assert_eq!(bad(&[], &cat(&[&vconst(A), &[0x41, 1, 0x6A, 0x1A]])), Err(ErrorKind::Invalid)); // i32.add of v128
    assert_eq!(bad(&[V128], &[0x20, 0, 0x41, 0, 0x1B, 0x1A]), Err(ErrorKind::Invalid)); // select v128 / i32
    assert_eq!(bad(&[], &[0x41, 0, 0xFD, 0x00, 5, 0, 0x1A]), Err(ErrorKind::Invalid)); // align 32 > 16
    assert_eq!(bad(&[], &[0x41, 0, 0xFD, 0x00, 4, 0, 0x1A]), Ok(()));
    assert_eq!(bad(&[], &[0xFD, 0x0C, 1, 2, 3]), Err(ErrorKind::Malformed)); // const cut short
    // A v128 result where i32 is expected.
    let b = func_module(&[], &[I32], &[], &cat(&[&vconst(A), &[END]]));
    assert_eq!(decode(&b, &Limits::default()).unwrap_err().kind, ErrorKind::Invalid);
}
