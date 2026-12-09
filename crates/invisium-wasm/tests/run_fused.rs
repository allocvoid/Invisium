//! Fused ops (WASM-SPEED): every integer operator the translator fuses, in every operand
//! form it fuses (locals, constants, stack values, a destination local, `local.tee`,
//! `br_if`), gives what the unfused ops give; branches that land inside a sequence keep it
//! unfused; fused backward branches use fuel exactly like plain ones.

mod builder;
use builder::run::*;
use builder::*;
use invisium_wasm::*;

fn kind<T: std::fmt::Debug>(r: Result<T, Trap>) -> TrapKind {
    r.expect_err("expected a trap").kind
}

fn konst(t: u8, k: i64) -> Vec<u8> {
    match t {
        I32 => cat(&[&[0x41], &sleb(k as i32 as i64)]),
        _ => cat(&[&[0x42], &sleb(k)]),
    }
}

fn cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

/// `x` inside a block: the block's end is a label, so nothing after it fuses with `x`.
fn blk(t: u8, x: &[u8]) -> Vec<u8> {
    cat(&[&[0x02, t], x, &[0x0B]])
}

fn ops() -> Vec<(u8, u8, u8)> {
    // (opcode, operand type, result type)
    let mut v = Vec::new();
    for op in (0x46..=0x4F).chain(0x51..=0x5A) {
        v.push((op, if op < 0x51 { I32 } else { I64 }, I32));
    }
    for op in (0x6A..=0x6C).chain(0x71..=0x78) {
        v.push((op, I32, I32));
    }
    for op in (0x7C..=0x7E).chain(0x83..=0x8A) {
        v.push((op, I64, I64));
    }
    v
}

fn inputs(t: u8) -> Vec<Value> {
    let raw: [i64; 10] = [0, 1, -1, 5, 31, 32, 63, 64, i32::MIN as i64, 0x1234_5678_9ABC_DEF0];
    raw.iter()
        .map(|&x| if t == I32 { Value::I32(x as i32) } else { Value::I64(x) })
        .chain(if t == I64 { vec![Value::I64(i64::MAX), Value::I64(0x8000_0000)] } else { vec![Value::I32(i32::MAX)] })
        .collect()
}

fn consts(t: u8) -> Vec<i64> {
    match t {
        I32 => vec![-1, 13, 40_000, i32::MIN as i64, i32::MAX as i64, 32_767, 32_768, -32_768, -32_769],
        _ => vec![-5, 7, 0x7FFF_FFFF, -0x8000_0000, 0x8000_0000, 0xFFFF_FFFF, 1 << 40, 32_767, 32_768, -32_768, -32_769],
    }
}

/// Pairs (fused form, reference form) computing `op` on locals 0 and 1 (and a constant),
/// each leaving the result on the stack; local 2 has the result type. When the result
/// has the operand type, the destination may also be an operand (local 0 or 1).
fn forms(op: u8, t: u8, rt: u8) -> Vec<(Vec<u8>, Vec<u8>)> {
    let (a, b) = (vec![0x20, 0], vec![0x20, 1]);
    let mut rights: Vec<(Vec<u8>, Vec<u8>)> = vec![(b.clone(), blk(t, &b)), (blk(t, &b), blk(t, &b)), (a.clone(), blk(t, &a))];
    for k in consts(t) {
        rights.push((konst(t, k), blk(t, &konst(t, k))));
        rights.push((blk(t, &konst(t, k)), blk(t, &konst(t, k))));
    }
    // `b op' a` pushed by one fused op after `local.get a`: the commutative reorder.
    let add = if t == I32 { 0x6A } else { 0x7C };
    let inner = cat(&[&b, &a, &[add]]);
    rights.push((inner.clone(), blk(t, &inner)));
    let mut tails: Vec<Vec<u8>> = vec![vec![], vec![0x21, 2, 0x20, 2], vec![0x22, 2]];
    if rt == t {
        for x in [0, 1] {
            tails.push(vec![0x21, x, 0x20, x]);
            tails.push(vec![0x22, x, 0x20, x, add]);
        }
    }
    let mut out = Vec::new();
    for left in [a.clone(), b.clone()] {
        for wrapped in [false, true] {
            let l = if wrapped { blk(t, &left) } else { left.clone() };
            for (r, r_ref) in &rights {
                let fused = cat(&[&l, r, &[op]]);
                let reference = cat(&[&blk(t, &left), r_ref, &[op]]);
                for tail in &tails {
                    out.push((cat(&[&fused, tail]), cat(&[&reference, tail])));
                }
            }
        }
    }
    out
}

#[test]
fn fused_operators_match_unfused_ones() {
    let mut checked = 0;
    for (op, t, rt) in ops() {
        let pairs = forms(op, t, rt);
        let mut m = M::new();
        let ty = m.ty(&[t, t], &[rt]);
        for (n, (fused, reference)) in pairs.iter().enumerate() {
            m.func(ty, &[(1, rt)], &cat(&[fused, &[END]])).export(&format!("f{n}"), 0, 2 * n as u32);
            m.func(ty, &[(1, rt)], &cat(&[reference, &[END]])).export(&format!("r{n}"), 0, 2 * n as u32 + 1);
        }
        let (mut s, i) = instance(&m.build());
        // Every second input: the specified values themselves are checked below.
        let some: Vec<Value> = inputs(t).into_iter().step_by(2).collect();
        for &x in &some {
            for &y in &some {
                for n in 0..pairs.len() {
                    let want = call(&mut s, i, &format!("r{n}"), &[x, y]).unwrap();
                    let got = call(&mut s, i, &format!("f{n}"), &[x, y]).unwrap();
                    assert_eq!(got, want, "op {op:#x} form {n} on {x:?}, {y:?}");
                    checked += 1;
                }
            }
        }
    }
    assert!(checked > 100_000);
}

#[test]
fn fused_br_if_matches_the_comparison() {
    for (op, t, _) in ops().into_iter().filter(|o| o.2 == I32 && o.0 < 0x6A) {
        let (a, b) = (blk(t, &[0x20, 0]), blk(t, &[0x20, 1]));
        // block { a; b; op; br_if 0 (BrIfCmp); return 0 }; 1
        let taken = cat(&[&[0x02, 0x40], &a, &b, &[op, 0x0D, 0, 0x41, 0, 0x0F, 0x0B, 0x41, 1, END]]);
        // block { a; b; op; eqz; br_if 0 (BrUnless); return 1 }; 0
        let unless = cat(&[&[0x02, 0x40], &a, &b, &[op, 0x45, 0x0D, 0, 0x41, 1, 0x0F, 0x0B, 0x41, 0, END]]);
        let reference = cat(&[&a, &b, &[op, END]]);
        let mut m = M::new();
        let ty = m.ty(&[t, t], &[I32]);
        m.func(ty, &[], &taken).export("taken", 0, 0);
        m.func(ty, &[], &unless).export("unless", 0, 1);
        m.func(ty, &[], &reference).export("ref", 0, 2);
        let (mut s, i) = instance(&m.build());
        for x in inputs(t) {
            for y in inputs(t) {
                let want = call(&mut s, i, "ref", &[x, y]).unwrap();
                assert_eq!(call(&mut s, i, "taken", &[x, y]).unwrap(), want, "op {op:#x} on {x:?}, {y:?}");
                assert_eq!(call(&mut s, i, "unless", &[x, y]).unwrap(), want, "op {op:#x} on {x:?}, {y:?}");
            }
        }
    }
}

#[test]
fn a_branch_landing_inside_a_sequence_keeps_it_unfused() {
    // a; block (result i32) { b; b; br_if 0; drop; 7 }; add   =  a + (b != 0 ? b : 7)
    let code = [0x20, 0, 0x02, I32, 0x20, 1, 0x20, 1, 0x0D, 0, 0x1A, 0x41, 7, 0x0B, 0x6A, END];
    // a; loop { the label is here } ; b; xor; set 2; get 2  (a label between the operands)
    let code2 = [0x20, 0, 0x03, 0x40, 0x0B, 0x20, 1, 0x73, 0x21, 2, 0x20, 2, END];
    let mut m = M::new();
    let ty = m.ty(&[I32, I32], &[I32]);
    m.func(ty, &[], &code).export("f", 0, 0);
    m.func(ty, &[(1, I32)], &code2).export("g", 0, 1);
    let (mut s, i) = instance(&m.build());
    for (a, b) in [(1, 0), (1, 5), (-3, -4), (100, 0)] {
        let want = a + if b != 0 { b } else { 7 };
        assert_eq!(call(&mut s, i, "f", &[Value::I32(a), Value::I32(b)]).unwrap(), vec![Value::I32(want)]);
        assert_eq!(call(&mut s, i, "g", &[Value::I32(a), Value::I32(b)]).unwrap(), vec![Value::I32(a ^ b)]);
    }
}

#[test]
fn fused_backward_branches_use_fuel_like_plain_ones() {
    // loop { x = x - 1 (tee); block (result i32) { 0 }; gt_s; br_if 0 (BrIfCmp) }
    let cmp = [0x03, 0x40, 0x20, 0, 0x41, 1, 0x6B, 0x22, 0, 0x02, I32, 0x41, 0, 0x0B, 0x4A, 0x0D, 0, 0x0B, END];
    // loop { x = x - 1 (tee); eqz; eqz; br_if 0 (BrUnless) }
    let unless = [0x03, 0x40, 0x20, 0, 0x41, 1, 0x6B, 0x22, 0, 0x45, 0x45, 0x0D, 0, 0x0B, END];
    for code in [&cmp[..], &unless[..]] {
        let (mut s, i) = one_func(&[I32], &[], &[], code);
        // n = 10 takes the back-edge 9 times.
        s.set_fuel(Some(9));
        call(&mut s, i, "f", &[Value::I32(10)]).unwrap();
        assert_eq!(s.fuel(), Some(0));
        s.set_fuel(Some(8));
        assert_eq!(kind(call(&mut s, i, "f", &[Value::I32(10)])), TrapKind::OutOfFuel);
        s.set_fuel(None);
        call(&mut s, i, "f", &[Value::I32(10)]).unwrap();
    }
}

/// `op` on two values, written from the specification apart from `fused::bin`.
fn eval(op: u8, x: Value, y: Value) -> Value {
    let c = |v: bool| Value::I32(i32::from(v));
    match (x, y) {
        (Value::I32(x), Value::I32(y)) => {
            let (ux, uy) = (x as u32, y as u32);
            match op {
                0x46 => c(x == y),
                0x47 => c(x != y),
                0x48 => c(x < y),
                0x49 => c(ux < uy),
                0x4A => c(x > y),
                0x4B => c(ux > uy),
                0x4C => c(x <= y),
                0x4D => c(ux <= uy),
                0x4E => c(x >= y),
                0x4F => c(ux >= uy),
                0x6A => Value::I32(x.wrapping_add(y)),
                0x6B => Value::I32(x.wrapping_sub(y)),
                0x6C => Value::I32(x.wrapping_mul(y)),
                0x71 => Value::I32(x & y),
                0x72 => Value::I32(x | y),
                0x73 => Value::I32(x ^ y),
                0x74 => Value::I32(x << (uy % 32)),
                0x75 => Value::I32(x >> (uy % 32)),
                0x76 => Value::I32((ux >> (uy % 32)) as i32),
                0x77 => Value::I32(ux.rotate_left(uy % 32) as i32),
                0x78 => Value::I32(ux.rotate_right(uy % 32) as i32),
                _ => panic!("op {op:#x}"),
            }
        }
        (Value::I64(x), Value::I64(y)) => {
            let (ux, uy) = (x as u64, y as u64);
            let sh = (uy % 64) as u32;
            match op {
                0x51 => c(x == y),
                0x52 => c(x != y),
                0x53 => c(x < y),
                0x54 => c(ux < uy),
                0x55 => c(x > y),
                0x56 => c(ux > uy),
                0x57 => c(x <= y),
                0x58 => c(ux <= uy),
                0x59 => c(x >= y),
                0x5A => c(ux >= uy),
                0x7C => Value::I64(x.wrapping_add(y)),
                0x7D => Value::I64(x.wrapping_sub(y)),
                0x7E => Value::I64(x.wrapping_mul(y)),
                0x83 => Value::I64(x & y),
                0x84 => Value::I64(x | y),
                0x85 => Value::I64(x ^ y),
                0x86 => Value::I64(x << sh),
                0x87 => Value::I64(x >> sh),
                0x88 => Value::I64((ux >> sh) as i64),
                0x89 => Value::I64(ux.rotate_left(sh) as i64),
                0x8A => Value::I64(ux.rotate_right(sh) as i64),
                _ => panic!("op {op:#x}"),
            }
        }
        _ => panic!("operand types"),
    }
}

#[test]
fn fused_operators_give_the_specified_values() {
    for (op, t, rt) in ops() {
        // f0: both locals (BinLL); f1: both from the stack (Bin); fK..: local and constant
        // (BinLK), and the same into local 2 (BinLKS / BinLK then set).
        let mut m = M::new();
        let ty = m.ty(&[t, t], &[rt]);
        m.func(ty, &[], &[0x20, 0, 0x20, 1, op, END]).export("ll", 0, 0);
        m.func(ty, &[], &cat(&[&blk(t, &[0x20, 0]), &blk(t, &[0x20, 1]), &[op, END]])).export("ss", 0, 1);
        let ks = consts(t);
        for (n, k) in ks.iter().enumerate() {
            let code = cat(&[&[0x20, 0], &konst(t, *k), &[op, 0x21, 2, 0x20, 2, END]]);
            m.func(ty, &[(1, rt)], &code).export(&format!("k{n}"), 0, 2 + n as u32);
        }
        let (mut s, i) = instance(&m.build());
        for x in inputs(t) {
            for y in inputs(t) {
                let want = vec![eval(op, x, y)];
                assert_eq!(call(&mut s, i, "ll", &[x, y]).unwrap(), want, "op {op:#x} on {x:?}, {y:?}");
                assert_eq!(call(&mut s, i, "ss", &[x, y]).unwrap(), want, "op {op:#x} on {x:?}, {y:?}");
            }
            for (n, k) in ks.iter().enumerate() {
                let kv = if t == I32 { Value::I32(*k as i32) } else { Value::I64(*k) };
                let got = call(&mut s, i, &format!("k{n}"), &[x, x]).unwrap();
                assert_eq!(got, vec![eval(op, x, kv)], "op {op:#x} on {x:?}, constant {k}");
            }
        }
    }
}

#[test]
fn copies_and_tees_into_an_operand() {
    let mut m = M::new();
    let ty = m.ty(&[I32, I32], &[I32]);
    // a; (a = b); a - a'  =  a - b
    m.func(ty, &[], &[0x20, 0, 0x20, 1, 0x21, 0, 0x20, 0, 0x6B, END]).export("copy", 0, 0);
    // a; (b = b); + b  =  a + b
    m.func(ty, &[], &[0x20, 0, 0x20, 1, 0x21, 1, 0x20, 1, 0x6A, END]).export("self", 0, 1);
    // (a = a - b, tee) - a  =  0 ... then + b: (a - b) - (a - b) + b = b
    m.func(ty, &[], &[0x20, 0, 0x20, 1, 0x6B, 0x22, 0, 0x20, 0, 0x6B, 0x20, 1, 0x6A, END]).export("tee", 0, 2);
    // b = a - b (tee) ; - a  = (a - b) - a
    m.func(ty, &[], &[0x20, 0, 0x20, 1, 0x6B, 0x22, 1, 0x20, 0, 0x6B, END]).export("tee_b", 0, 3);
    let (mut s, i) = instance(&m.build());
    for (a, b) in [(5, 3), (-7, 100), (i32::MIN, 1), (0, 0)] {
        let args = [Value::I32(a), Value::I32(b)];
        assert_eq!(call(&mut s, i, "copy", &args).unwrap(), vec![Value::I32(a.wrapping_sub(b))]);
        assert_eq!(call(&mut s, i, "self", &args).unwrap(), vec![Value::I32(a.wrapping_add(b))]);
        assert_eq!(call(&mut s, i, "tee", &args).unwrap(), vec![Value::I32(b)]);
        assert_eq!(call(&mut s, i, "tee_b", &args).unwrap(), vec![Value::I32(a.wrapping_sub(b).wrapping_sub(a))]);
    }
}

#[test]
fn locals_beyond_the_fused_fields_keep_plain_ops() {
    let local = |op: u8, x: u32| cat(&[&[op], &uleb(u64::from(x))]);
    let (x, y, z, w) = (0x1_0001, 0x8000, 0x7FFF, 0xFFFF);
    let code = [
        cat(&[&[0x20, 0], &local(0x21, x)]),                          // x = a (dest too large)
        cat(&[&local(0x20, x), &[0x20, 1, 0x6B]]),                    // x - b (operand too large)
        cat(&[&local(0x20, x), &[0x41, 5, 0x73, 0x6A]]),              // + (x ^ 5)
        local(0x21, y),                                                // y = v (dest has the TEE bit)
        cat(&[&local(0x20, y), &local(0x20, y), &[0x6A], &local(0x22, y)]), // tee y = 2v
        cat(&[&[0x41, 9], &local(0x21, x), &local(0x20, x), &[0x6A]]), // x = 9; + x
        cat(&[&local(0x20, x), &local(0x21, y), &local(0x20, y), &[0x6A]]), // y = x; + y
        cat(&[&[0x20, 0, 0x20, 1, 0x6A], &local(0x21, z), &local(0x20, z), &[0x6A]]), // z = a + b; + z
        cat(&[&[0x20, 0], &local(0x21, w), &local(0x20, w), &[0x41, 3, 0x6C, 0x6A]]), // w = a; + 3w
        vec![END],
    ]
    .concat();
    // More locals than the default limit allows, so an index passes 0xFFFF.
    let limits = Limits { max_locals: 70_000, ..Limits::default() };
    let mut m = M::new();
    let ty = m.ty(&[I32, I32], &[I32]);
    m.func(ty, &[(0x1_0002, I32)], &code).export("f", 0, 0);
    let module = std::sync::Arc::new(decode(&m.build(), &limits).expect("decode"));
    let mut s = Store::new(limits);
    let i = s.instantiate(module, &[], &mut NoHost).expect("instantiate");
    for (a, b) in [(5, 3), (-7, 100), (i32::MAX, -1)] {
        let v = a.wrapping_sub(b).wrapping_add(a ^ 5);
        let want = v.wrapping_mul(2).wrapping_add(18).wrapping_add(a.wrapping_add(b)).wrapping_add(a.wrapping_mul(3));
        assert_eq!(call(&mut s, i, "f", &[Value::I32(a), Value::I32(b)]).unwrap(), vec![Value::I32(want)]);
    }
}

#[test]
fn labels_inside_fusable_sequences() {
    let mut m = M::new();
    let ty = m.ty(&[I32, I32], &[I32]);
    let loop_ty = m.ty(&[I32], &[I32]);
    // a; block { block { b; br_table [0] 1 (on b) } drop; 100 } add: a + (b == 0 ? 100 : b)
    let table = [0x20, 0, 0x02, I32, 0x02, I32, 0x20, 1, 0x20, 1, 0x0E, 1, 0, 1, 0x0B, 0x1A, 0x41, 0xE4, 0, 0x0B, 0x6A, END];
    // a; loop (param i32) { b add; b = b - 1 (tee); br_if 0 }: a + b(b+1)/2 for b >= 1
    let looped = [0x20, 0, 0x03, loop_ty as u8, 0x20, 1, 0x6A, 0x20, 1, 0x41, 1, 0x6B, 0x22, 1, 0x0D, 0, 0x0B, END];
    // a ? b + 3 : b - 5, then + b
    let iffed = [0x20, 0, 0x04, I32, 0x20, 1, 0x41, 3, 0x6A, 0x05, 0x20, 1, 0x41, 5, 0x6B, 0x0B, 0x20, 1, 0x6A, END];
    m.func(ty, &[], &table).export("table", 0, 0);
    m.func(ty, &[], &looped).export("loop", 0, 1);
    m.func(ty, &[], &iffed).export("if", 0, 2);
    let (mut s, i) = instance(&m.build());
    for (a, b) in [(1, 0), (1, 5), (-3, 4), (100, 1), (0, 9)] {
        let args = [Value::I32(a), Value::I32(b)];
        let t = a + if b == 0 { 100 } else { b };
        assert_eq!(call(&mut s, i, "table", &args).unwrap(), vec![Value::I32(t)]);
        if b >= 1 {
            assert_eq!(call(&mut s, i, "loop", &args).unwrap(), vec![Value::I32(a + b * (b + 1) / 2)]);
        }
        let f = if a != 0 { b + 3 } else { b - 5 } + b;
        assert_eq!(call(&mut s, i, "if", &args).unwrap(), vec![Value::I32(f)]);
    }
}

#[test]
fn fused_backward_branches_stop_on_an_interrupt() {
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    // loop { 1 > 0 (block-wrapped, so BrIfCmp); br_if 0 } forever
    let cmp = [0x03, 0x40, 0x02, I32, 0x41, 1, 0x0B, 0x02, I32, 0x41, 0, 0x0B, 0x4A, 0x0D, 0, 0x0B, END];
    // loop { eqz(eqz(1)) (BrUnless); br_if 0 } forever
    let unless = [0x03, 0x40, 0x02, I32, 0x41, 1, 0x0B, 0x45, 0x45, 0x0D, 0, 0x0B, END];
    for code in [&cmp[..], &unless[..]] {
        let (mut s, i) = one_func(&[], &[], &[], code);
        s.set_interrupt(Arc::new(AtomicBool::new(true)));
        assert_eq!(kind(call(&mut s, i, "f", &[])), TrapKind::Interrupted);
        s.set_interrupt(Arc::new(AtomicBool::new(false)));
        s.set_fuel(Some(1_000));
        assert_eq!(kind(call(&mut s, i, "f", &[])), TrapKind::OutOfFuel);
    }
}
