//! Gaps the W4 review named: v128 in dead code, through br_table, call_indirect, block
//! parameters and global initialisers; fuel for the remaining bulk operations; bounds of
//! the eight lane forms; NaN lanes through pmin/pmax. Expected values are worked out by hand.

mod builder;
mod simd_util;
use builder::run::*;
use builder::*;
use invisium_wasm::*;
use simd_util::*;

/// Bytes 0x00..=0x0F: i32 lanes 0x03020100, 0x07060504, 0x0B0A0908, 0x0F0E0D0C.
const A: u128 = 0x0f0e_0d0c_0b0a_0908_0706_0504_0302_0100;
/// i32 lanes 0x33221100, 0x77665544, 0xBBAA9988, 0xFFEEDDCC.
const B: u128 = 0xffee_ddcc_bbaa_9988_7766_5544_3322_1100;

const UNREACHABLE: u8 = 0x00;
const BLOCK: u8 = 0x02;
const IF: u8 = 0x04;
const ELSE: u8 = 0x05;
const BR: u8 = 0x0C;
const DROP: u8 = 0x1A;
const SELECT: u8 = 0x1B;
const EMPTY: u8 = 0x40;

fn cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

fn extract_i32(lane: u8) -> Vec<u8> {
    let mut c = simd(0x1B);
    c.push(lane);
    c
}

fn i32_of(r: Result<Vec<Value>, Trap>) -> Result<i32, TrapKind> {
    match r {
        Ok(v) => match v[..] {
            [Value::I32(x)] => Ok(x),
            _ => panic!("{v:?}"),
        },
        Err(t) => Err(t.kind),
    }
}

#[test]
fn v128_in_unreachable_code_after_unreachable() {
    // if p0 { unreachable; v128.const A; drop; unreachable; select; drop;
    //         unreachable; v128.const A; i32.const 0; select; drop }  ; then 5
    let code = cat(&[
        &[0x20, 0, IF, EMPTY, UNREACHABLE],
        &vconst(A),
        &[DROP, UNREACHABLE, SELECT, DROP, UNREACHABLE],
        &vconst(A),
        &[0x41, 0, SELECT, DROP, END, 0x41, 5, END],
    ]);
    let (mut s, i) = one_func(&[I32], &[I32], &[], &code);
    assert_eq!(i32_of(call(&mut s, i, "f", &[Value::I32(0)])), Ok(5));
    assert_eq!(i32_of(call(&mut s, i, "f", &[Value::I32(1)])), Err(TrapKind::Unreachable));

    // A dead select whose one known operand is v128 gives the then-arm its v128 result:
    // if (result v128) p0 { unreachable; v128.const A; i32.const 0; select } else { B }
    let code = cat(&[
        &[0x20, 0, IF, V128, UNREACHABLE],
        &vconst(A),
        &[0x41, 0, SELECT, ELSE],
        &vconst(B),
        &[END],
        &extract_i32(3),
        &[END],
    ]);
    let (mut s, i) = one_func(&[I32], &[I32], &[], &code);
    assert_eq!(i32_of(call(&mut s, i, "f", &[Value::I32(0)])), Ok(0xFFEE_DDCCu32 as i32));
    assert_eq!(i32_of(call(&mut s, i, "f", &[Value::I32(1)])), Err(TrapKind::Unreachable));
}

#[test]
fn a_v128_block_that_never_ends_normally_then_live_use() {
    // 100 + lane 1 of (p0 ? block (result v128) { unreachable } : A)
    let code = cat(&[
        &i32_const(100),
        &[0x20, 0, IF, V128, BLOCK, V128, UNREACHABLE, END, ELSE],
        &vconst(A),
        &[END],
        &extract_i32(1),
        &[0x6A, END],
    ]);
    let (mut s, i) = one_func(&[I32], &[I32], &[], &code);
    assert_eq!(i32_of(call(&mut s, i, "f", &[Value::I32(0)])), Ok(100 + 0x0706_0504));
    assert_eq!(i32_of(call(&mut s, i, "f", &[Value::I32(1)])), Err(TrapKind::Unreachable));
}

#[test]
fn drop_and_select_on_v128_after_br() {
    // B; block (result v128) { A; br 0; B; drop; i32.const 0; select; [typed select] } ; xor
    for typed in [false, true] {
        let sel: &[u8] = if typed { &[0x1C, 1, V128] } else { &[SELECT] };
        let code = cat(&[
            &vconst(B),
            &[BLOCK, V128],
            &vconst(A),
            &[BR, 0],
            &vconst(B),
            &[DROP, 0x41, 0],
            sel,
            &[END],
            &simd(0x51),
            &[END],
        ]);
        let (mut s, i) = one_func(&[], &[V128], &[], &code);
        assert_eq!(call(&mut s, i, "f", &[]).unwrap(), vec![Value::V128(A ^ B)], "typed {typed}");
    }
}

#[test]
fn br_table_carries_v128_and_i32_v128() {
    // block $o (result v128) { block $i (result v128) { A; br_table [$i] $o (p0) } B; xor }
    let code = cat(&[&[BLOCK, V128, BLOCK, V128], &vconst(A), &[0x20, 0, 0x0E, 1, 0, 1, END], &vconst(B), &simd(0x51), &[END, END]]);
    let (mut s, i) = one_func(&[I32], &[V128], &[], &code);
    assert_eq!(call(&mut s, i, "f", &[Value::I32(0)]).unwrap(), vec![Value::V128(A ^ B)]);
    assert_eq!(call(&mut s, i, "f", &[Value::I32(1)]).unwrap(), vec![Value::V128(A)]);
    assert_eq!(call(&mut s, i, "f", &[Value::I32(7)]).unwrap(), vec![Value::V128(A)]);

    // i64 3 below; blocks of type [] -> [i32 v128]: (9, A) to either target.
    let mut m = M::new();
    let t = m.ty(&[I32], &[I64, I32, V128]);
    let bt = m.ty(&[], &[I32, V128]) as u8;
    let code = cat(&[
        &[0x42, 3, BLOCK, bt, BLOCK, bt, 0x41, 9],
        &vconst(A),
        &[0x20, 0, 0x0E, 1, 0, 1, END],
        &vconst(B),
        &simd(0x51),
        &[END, END],
    ]);
    m.func(t, &[], &code).export("f", 0, 0);
    let (mut s, i) = instance(&m.build());
    assert_eq!(call(&mut s, i, "f", &[Value::I32(0)]).unwrap(), vec![Value::I64(3), Value::I32(9), Value::V128(A ^ B)]);
    assert_eq!(call(&mut s, i, "f", &[Value::I32(1)]).unwrap(), vec![Value::I64(3), Value::I32(9), Value::V128(A)]);
    assert_eq!(call(&mut s, i, "f", &[Value::I32(-1)]).unwrap(), vec![Value::I64(3), Value::I32(9), Value::V128(A)]);
}

#[test]
fn call_indirect_with_v128_params_and_results() {
    let mut m = M::new();
    let t_main = m.ty(&[I32, I32], &[V128, I32]);
    let t_sel = m.ty(&[V128, I32, V128], &[V128, I32]);
    let t_other = m.ty(&[I32], &[I32]);
    // main(c, k) = table[k](A, c, B); sel(a, c, b) = (c ? a : b, c + 1)
    let main = cat(&[&vconst(A), &[0x20, 0], &vconst(B), &[0x20, 1, 0x11, t_sel as u8, 0, END]]);
    let sel = [0x20, 1, IF, V128, 0x20, 0, ELSE, 0x20, 2, END, 0x20, 1, 0x41, 1, 0x6A, END];
    m.table(FUNCREF, 2, None)
        .func(t_main, &[], &main)
        .func(t_sel, &[], &sel)
        .func(t_other, &[], &[0x20, 0, END])
        .export("f", 0, 0)
        .elem(&[0x00, 0x41, 0, END, 2, 1, 2]);
    let (mut s, i) = instance(&m.build());
    assert_eq!(call(&mut s, i, "f", &[Value::I32(1), Value::I32(0)]).unwrap(), vec![Value::V128(A), Value::I32(2)]);
    assert_eq!(call(&mut s, i, "f", &[Value::I32(0), Value::I32(0)]).unwrap(), vec![Value::V128(B), Value::I32(1)]);
    assert_eq!(call(&mut s, i, "f", &[Value::I32(0), Value::I32(1)]).unwrap_err().kind, TrapKind::IndirectCallType);
    assert_eq!(call(&mut s, i, "f", &[Value::I32(0), Value::I32(2)]).unwrap_err().kind, TrapKind::TableOutOfBounds);
}

#[test]
fn a_v128_local_tee_feeds_a_block_parameter() {
    // 7 + lane 0 of (block [v128] -> [v128] { B; xor } (local.tee 0 A)) ^ local 0
    let mut m = M::new();
    let t = m.ty(&[], &[I32]);
    let bt = m.ty(&[V128], &[V128]) as u8;
    let code = cat(&[&[0x41, 7], &vconst(A), &[0x22, 0, BLOCK, bt], &vconst(B), &simd(0x51), &[END, 0x20, 0], &simd(0x51), &extract_i32(0), &[0x6A, END]]);
    m.func(t, &[(1, V128)], &code).export("f", 0, 0);
    let (mut s, i) = instance(&m.build());
    assert_eq!(i32_of(call(&mut s, i, "f", &[])), Ok(7 + 0x3322_1100));
}

#[test]
fn an_imported_v128_global_initialises_another() {
    // global 0 imported; global 1 (immutable) and global 2 (mutable) = global.get 0
    let mut m = M::new();
    let t = m.ty(&[], &[V128, V128]);
    m.import_global(V128, false)
        .global(V128, false, &[0x23, 0])
        .global(V128, true, &[0x23, 0])
        .func(t, &[], &[0x23, 1, 0x23, 2, END])
        .export("f", 0, 0)
        .export("g1", 3, 1)
        .export("g2", 3, 2);
    let mut s = Store::new(Limits::default());
    let g = s.new_global(GlobalType { val: ValType::V128, mutable: false }, Value::V128(B)).unwrap();
    let i = s.instantiate(module(&m.build()), &[Extern::Global(g)], &mut NoHost).unwrap();
    // all 128 bits, not just the low half
    for name in ["g1", "g2"] {
        let Some(Extern::Global(x)) = s.export(i, name) else { panic!("no {name}") };
        assert_eq!(s.global_get(x), Some(Value::V128(B)), "{name}");
    }
    assert_eq!(call(&mut s, i, "f", &[]).unwrap(), vec![Value::V128(B), Value::V128(B)]);
}

/// A module of one memory of `pages` pages exporting "f" running `code` (which ends in `end`)
/// with params `params`, the memory as "m", and `datas` as its data segments.
fn mem_module(pages: u32, params: &[u8], code: &[u8], datas: &[Vec<u8>]) -> (Store, InstanceId, MemoryId) {
    let mut m = M::new();
    let t = m.ty(params, &[]);
    m.memory(pages, None).func(t, &[], code).export("f", 0, 0).export("m", 2, 0);
    if !datas.is_empty() {
        m.datacount = Some(datas.len() as u32);
    }
    for d in datas {
        m.data(d);
    }
    let (s, i) = instance(&m.build());
    let Some(Extern::Memory(mem)) = s.export(i, "m") else { panic!("no memory") };
    (s, i, mem)
}

#[test]
fn fuel_bounds_memory_copy_and_init() {
    // memory.copy(dst p0, src p1, n p2); bytes 1 2 3 4 at 1 MiB.
    let mut seg = vec![0];
    seg.extend(expr(&i32_const(1 << 20)));
    seg.extend([4, 1, 2, 3, 4]);
    let copy = [0x20, 0, 0x20, 1, 0x20, 2, 0xFC, 10, 0, 0, END];
    let (mut s, i, mem) = mem_module(33, &[I32, I32, I32], &copy, &[seg]);
    let args = |d: i32, src: i32, n: i32| [Value::I32(d), Value::I32(src), Value::I32(n)];
    // 1 MiB is 16 ticks: 15 is not enough and nothing is written
    s.set_fuel(Some(15));
    assert_eq!(call(&mut s, i, "f", &args(0, 1 << 20, 1 << 20)).unwrap_err().kind, TrapKind::OutOfFuel);
    assert_eq!(s.fuel(), Some(0));
    assert_eq!(&bytes(&s, mem)[..4], &[0, 0, 0, 0]);
    s.set_fuel(Some(16));
    call(&mut s, i, "f", &args(0, 1 << 20, 1 << 20)).unwrap();
    assert_eq!(s.fuel(), Some(0));
    assert_eq!(&bytes(&s, mem)[..4], &[1, 2, 3, 4]);
    // 65,537 bytes are 2 ticks
    s.set_fuel(Some(1));
    assert_eq!(call(&mut s, i, "f", &args(8, 1 << 20, 65537)).unwrap_err().kind, TrapKind::OutOfFuel);
    assert_eq!(&bytes(&s, mem)[8..12], &[0, 0, 0, 0]);
    s.set_fuel(Some(2));
    call(&mut s, i, "f", &args(8, 1 << 20, 65537)).unwrap();
    assert_eq!((s.fuel(), &bytes(&s, mem)[8..12]), (Some(0), &[1, 2, 3, 4][..]));
    s.set_fuel(Some(0));
    call(&mut s, i, "f", &args(0, 0, 0)).unwrap();

    // memory.init 0 (dst p0, offset p1, n p2) from a passive segment of 65,537 sevens
    let mut seg = vec![1];
    seg.extend(uleb(65537));
    seg.extend(std::iter::repeat_n(7u8, 65537));
    let init = [0x20, 0, 0x20, 1, 0x20, 2, 0xFC, 8, 0, 0, END];
    let (mut s, i, mem) = mem_module(2, &[I32, I32, I32], &init, &[seg]);
    s.set_fuel(Some(1));
    assert_eq!(call(&mut s, i, "f", &args(0, 0, 65537)).unwrap_err().kind, TrapKind::OutOfFuel);
    assert!(bytes(&s, mem).iter().all(|b| *b == 0));
    s.set_fuel(Some(2));
    call(&mut s, i, "f", &args(0, 0, 65537)).unwrap();
    assert_eq!((s.fuel(), bytes(&s, mem)[65536], bytes(&s, mem)[65537]), (Some(0), 7, 0));
    s.set_fuel(Some(1));
    call(&mut s, i, "f", &args(0, 1, 65536)).unwrap();
    assert_eq!(s.fuel(), Some(0));
}

/// A funcref table of 20,000 exported as "t"; "f" runs `code` with params `params`.
fn table_module(params: &[u8], code: &[u8], elem: &[u8]) -> (Store, InstanceId, TableId) {
    let mut m = M::new();
    let t = m.ty(params, &[]);
    m.table(FUNCREF, 20_000, None).func(t, &[], code).export("f", 0, 0).export("t", 1, 0).elem(elem);
    let (s, i) = instance(&m.build());
    let Some(Extern::Table(tab)) = s.export(i, "t") else { panic!("no table") };
    (s, i, tab)
}

fn is_func(s: &Store, t: TableId, at: u32) -> bool {
    matches!(s.table_get(t, at), Some(Value::FuncRef(Some(_))))
}

#[test]
fn fuel_bounds_table_copy_and_init() {
    let args = |d: i32, src: i32, n: i32| [Value::I32(d), Value::I32(src), Value::I32(n)];
    // table.copy(dst p0, src p1, n p2); function 0 at 16,384. 8,193 elements are 2 ticks.
    let mut elem = vec![0x00];
    elem.extend(expr(&i32_const(16_384)));
    elem.extend([1, 0]);
    let copy = [0x20, 0, 0x20, 1, 0x20, 2, 0xFC, 14, 0, 0, END];
    let (mut s, i, tab) = table_module(&[I32, I32, I32], &copy, &elem);
    s.set_fuel(Some(1));
    assert_eq!(call(&mut s, i, "f", &args(0, 8192, 8193)).unwrap_err().kind, TrapKind::OutOfFuel);
    assert!(!is_func(&s, tab, 8192));
    s.set_fuel(Some(2));
    call(&mut s, i, "f", &args(0, 8192, 8193)).unwrap();
    assert_eq!(s.fuel(), Some(0));
    assert!(is_func(&s, tab, 8192));
    s.set_fuel(Some(1));
    call(&mut s, i, "f", &args(0, 0, 8192)).unwrap();
    assert_eq!(s.fuel(), Some(0));

    // table.init 0 0 (dst p0, offset p1, n p2) from a passive segment of 8,193 functions
    let mut elem = vec![0x01, 0x00];
    elem.extend(uleb(8193));
    elem.extend(std::iter::repeat_n(0u8, 8193));
    let init = [0x20, 0, 0x20, 1, 0x20, 2, 0xFC, 12, 0, 0, END];
    let (mut s, i, tab) = table_module(&[I32, I32, I32], &init, &elem);
    s.set_fuel(Some(1));
    assert_eq!(call(&mut s, i, "f", &args(0, 0, 8193)).unwrap_err().kind, TrapKind::OutOfFuel);
    assert!(!is_func(&s, tab, 0));
    s.set_fuel(Some(2));
    call(&mut s, i, "f", &args(0, 0, 8193)).unwrap();
    assert_eq!(s.fuel(), Some(0));
    assert!(is_func(&s, tab, 8192) && !is_func(&s, tab, 8193));
}

#[test]
fn an_out_of_bounds_bulk_operation_is_charged_before_its_bounds_check() {
    // Pinned order: the fuel (and the interrupt flag) are checked before the bounds, so an
    // out-of-bounds operation still costs its ticks, and one over the fuel left is
    // OutOfFuel even though it would also be out of bounds. Either trap writes nothing.
    let copy = [0x20, 0, 0x20, 1, 0x20, 2, 0xFC, 10, 0, 0, END];
    let (mut s, i, mem) = mem_module(1, &[I32, I32, I32], &copy, &[]);
    let args = [Value::I32(0), Value::I32(1), Value::I32(2 << 20)]; // 2 MiB in a 64 KiB memory: 32 ticks
    s.set_fuel(Some(100));
    assert_eq!(call(&mut s, i, "f", &args).unwrap_err().kind, TrapKind::MemoryOutOfBounds);
    assert_eq!(s.fuel(), Some(68));
    s.set_fuel(Some(31));
    assert_eq!(call(&mut s, i, "f", &args).unwrap_err().kind, TrapKind::OutOfFuel);
    assert_eq!(s.fuel(), Some(0));
    assert!(bytes(&s, mem).iter().all(|b| *b == 0));
    // a table operation the same way: 20,001 elements are 3 ticks
    let copy = [0x20, 0, 0x20, 1, 0x20, 2, 0xFC, 14, 0, 0, END];
    let (mut s, i, _) = table_module(&[I32, I32, I32], &copy, &[0x00, 0x41, 0, END, 0]);
    let args = [Value::I32(0), Value::I32(0), Value::I32(20_001)];
    s.set_fuel(Some(3));
    assert_eq!(call(&mut s, i, "f", &args).unwrap_err().kind, TrapKind::TableOutOfBounds);
    assert_eq!(s.fuel(), Some(0));
    s.set_fuel(Some(2));
    assert_eq!(call(&mut s, i, "f", &args).unwrap_err().kind, TrapKind::OutOfFuel);
}

#[test]
fn the_eight_lane_forms_trap_out_of_bounds() {
    // (load op, store op, bytes): each lane form at the last address it fits, one further,
    // through the offset immediate, and at a 33-bit effective address (no wrap).
    const X: u128 = 0x1111_2222_3333_4444_5555_6666_7777_8888;
    for (load, store, size) in [(0x54u8, 0x58u8, 1i32), (0x55, 0x59, 2), (0x56, 0x5A, 4), (0x57, 0x5B, 8)] {
        for (op, is_store) in [(load, false), (store, true)] {
            let run = |addr: i32, offset: u32| {
                let mut code = vec![0x20, 0];
                code.extend(vconst(X));
                code.extend([0xFD, op, 0]);
                code.extend(uleb(offset as u64));
                code.push(0);
                if !is_store {
                    code.push(DROP);
                }
                code.push(END);
                let (mut s, i, mem) = mem_module(1, &[I32], &code, &[]);
                let r = call(&mut s, i, "f", &[Value::I32(addr)]).map(|_| ()).map_err(|t| t.kind);
                (r, bytes(&s, mem).iter().all(|b| *b == 0))
            };
            let oob = (Err(TrapKind::MemoryOutOfBounds), true);
            let last = 65536 - size;
            let (r, _) = run(last, 0);
            assert_eq!(r, Ok(()), "op {op:#x} at {last}");
            assert_eq!(run(last + 1, 0), oob, "op {op:#x} at {}", last + 1);
            assert_eq!(run(0, last as u32 + 1), oob, "op {op:#x} offset");
            assert_eq!(run(-1, 1), oob, "op {op:#x} 33-bit");
            assert_eq!(run(65536, 0), oob, "op {op:#x} at the end");
        }
    }
}

#[test]
fn pmin_and_pmax_keep_nan_lanes_of_the_first_operand() {
    // pmin(a, b) = b < a ? b : a; pmax(a, b) = a < b ? b : a. A comparison with NaN is
    // false, so a NaN lane on either side gives a's lane, bits unchanged.
    let a = f32s([f32::from_bits(0x7FC0_1234), 1.0, 2.0, f32::from_bits(0xFFA0_0001)]);
    let b = f32s([1.0, f32::from_bits(0x7FC0_0042), 3.0, -0.0]);
    assert_eq!(f32_bits(vop(0xEA, &[a, b])), [0x7FC0_1234, 0x3F80_0000, 0x4000_0000, 0xFFA0_0001]);
    assert_eq!(f32_bits(vop(0xEB, &[a, b])), [0x7FC0_1234, 0x3F80_0000, 0x4040_0000, 0xFFA0_0001]);
    // signed zeros compare equal: a's lane
    let a = f64s([f64::from_bits(0x7FF8_0000_0000_0001), -0.0]);
    let b = f64s([5.0, 0.0]);
    assert_eq!(f64_bits(vop(0xF6, &[a, b])), [0x7FF8_0000_0000_0001, 0x8000_0000_0000_0000]);
    assert_eq!(f64_bits(vop(0xF7, &[a, b])), [0x7FF8_0000_0000_0001, 0x8000_0000_0000_0000]);
    let a = f64s([1.0, 2.0]);
    let b = f64s([f64::from_bits(0xFFF0_0000_0000_0002), 1.0]);
    assert_eq!(f64_bits(vop(0xF6, &[a, b])), [0x3FF0_0000_0000_0000, 0x3FF0_0000_0000_0000]);
    assert_eq!(f64_bits(vop(0xF7, &[a, b])), [0x3FF0_0000_0000_0000, 0x4000_0000_0000_0000]);
}
