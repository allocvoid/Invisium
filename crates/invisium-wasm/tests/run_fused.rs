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
        I32 => vec![-1, 13, 40_000, i32::MIN as i64, i32::MAX as i64],
        _ => vec![-5, 7, 0x7FFF_FFFF, -0x8000_0000, 0x8000_0000, 0xFFFF_FFFF, 1 << 40],
    }
}

/// Pairs (fused form, reference form) computing `op` on locals 0 and 1 (and a constant),
/// each leaving the result on the stack; local 2 has the result type.
fn forms(op: u8, t: u8) -> Vec<(Vec<u8>, Vec<u8>)> {
    let (a, b) = (vec![0x20, 0], vec![0x20, 1]);
    let mut rights: Vec<(Vec<u8>, Vec<u8>)> = vec![(b.clone(), blk(t, &b)), (blk(t, &b), blk(t, &b))];
    for k in consts(t) {
        rights.push((konst(t, k), blk(t, &konst(t, k))));
        rights.push((blk(t, &konst(t, k)), blk(t, &konst(t, k))));
    }
    // `b op' a` pushed by one fused op after `local.get a`: the commutative reorder.
    let add = if t == I32 { 0x6A } else { 0x7C };
    let inner = cat(&[&b, &a, &[add]]);
    rights.push((inner.clone(), blk(t, &inner)));
    let mut out = Vec::new();
    for left in [a.clone(), blk(t, &a)] {
        for (r, r_ref) in &rights {
            let fused = cat(&[&left, r, &[op]]);
            let reference = cat(&[&blk(t, &a), r_ref, &[op]]);
            for tail in [&[][..], &[0x21, 2, 0x20, 2][..], &[0x22, 2][..]] {
                out.push((cat(&[&fused, tail]), cat(&[&reference, tail])));
            }
        }
    }
    out
}

#[test]
fn fused_operators_match_unfused_ones() {
    let mut checked = 0;
    for (op, t, rt) in ops() {
        let pairs = forms(op, t);
        let mut m = M::new();
        let ty = m.ty(&[t, t], &[rt]);
        for (n, (fused, reference)) in pairs.iter().enumerate() {
            m.func(ty, &[(1, rt)], &cat(&[fused, &[END]])).export(&format!("f{n}"), 0, 2 * n as u32);
            m.func(ty, &[(1, rt)], &cat(&[reference, &[END]])).export(&format!("r{n}"), 0, 2 * n as u32 + 1);
        }
        let (mut s, i) = instance(&m.build());
        for x in inputs(t) {
            for y in inputs(t) {
                for n in 0..pairs.len() {
                    let want = call(&mut s, i, &format!("r{n}"), &[x, y]).unwrap();
                    let got = call(&mut s, i, &format!("f{n}"), &[x, y]).unwrap();
                    assert_eq!(got, want, "op {op:#x} form {n} on {x:?}, {y:?}");
                    checked += 1;
                }
            }
        }
    }
    assert!(checked > 10_000);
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
