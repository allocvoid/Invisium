//! Host re-entry and the loop's stack room (WASM-SPEED follow-up): a call back in from a
//! host function is measured from the real stack pointer, not from the room the running
//! frames keep for their operands, and frames entered inside the loop keep their values
//! when a call back in grows (moves) the stack.

mod builder;
use builder::run::*;
use builder::*;
use invisium_wasm::{Extern, FuncType, Host, InstanceId, Limits, Store, Trap, TrapKind, ValType, Value};

fn ft(params: &[ValType], results: &[ValType]) -> FuncType {
    FuncType { params: params.to_vec().into(), results: results.to_vec().into() }
}

/// Host function 0 calls export `name` of `inst` with its arguments.
struct Reenter {
    inst: Option<InstanceId>,
    name: &'static str,
}

impl Host for Reenter {
    fn call(&mut self, store: &mut Store, _id: u32, args: &[Value], results: &mut Vec<Value>) -> Result<(), Trap> {
        let Some(Extern::Func(f)) = store.export(self.inst.expect("instance"), self.name) else { panic!("no export") };
        results.extend(store.invoke(f, args, self)?);
        Ok(())
    }
}

/// `count` constants pushed and dropped: a max operand height of `count`.
fn tall(count: usize) -> Vec<u8> {
    let mut v = [0x41, 0].repeat(count);
    v.extend(std::iter::repeat_n(0x1A, count));
    v
}

/// A function body and its extra locals.
type Body<'a> = (Vec<u8>, &'a [(u32, u8)]);

fn setup(name: &'static str, funcs: &[Body]) -> (Store, InstanceId, Reenter) {
    let mut s = Store::new(Limits::default());
    let mut h = Reenter { inst: None, name };
    let hf = s.host_func(ft(&[ValType::I32], &[ValType::I32]), 0);
    let mut m = M::new();
    let t = m.ty(&[I32], &[I32]);
    m.import_func(t);
    for (n, (code, locals)) in funcs.iter().enumerate() {
        m.func(t, locals, code).export(&format!("f{}", n + 1), 0, n as u32 + 1);
    }
    let i = s.instantiate(module(&m.build()), &[Extern::Func(hf)], &mut h).unwrap();
    h.inst = Some(i);
    (s, i, h)
}

#[test]
fn reentry_depth_counts_the_real_stack_not_the_room() {
    // f1(n) = n == 0 ? 0 : host(n - 1) + 1, the host calling f1 again; f1 keeps room for
    // 300 operands but holds two slots when it calls the host.
    let code = [
        tall(300),
        vec![0x20, 0, 0x04, I32, 0x20, 0, 0x41, 1, 0x6B, 0x10, 0, 0x41, 1, 0x6A, 0x05, 0x41, 0, 0x0B, END],
    ]
    .concat();
    let (mut s, i, mut h) = setup("f1", &[(code, &[])]);
    // 8,192 slots: 100 nested calls of a few real slots each fit; 100 x 300 slots of room
    // would not.
    s.set_stack_limits(10_000, 8_192 * 8, 1_000);
    let f = func(&s, i, "f1");
    assert_eq!(s.invoke(f, &[Value::I32(100)], &mut h).unwrap(), vec![Value::I32(100)]);
    assert_eq!(s.invoke(f, &[Value::I32(5_000)], &mut h).unwrap_err().kind, TrapKind::StackExhausted);
    assert_eq!(s.invoke(f, &[Value::I32(7)], &mut h).unwrap(), vec![Value::I32(7)], "the store recovers");
}

#[test]
fn a_call_back_in_that_moves_the_stack_keeps_the_callers_frames() {
    // f1(n): l = 3n; 1000 + f2(n) + l + l + l + l (each `l` in a block, so not fused).
    let l = [0x02, I32, 0x20, 1, 0x0B];
    let f1 = [
        &[0x20, 0, 0x41, 3, 0x6C, 0x21, 1, 0x41, 0xE8, 0x07, 0x20, 0, 0x10, 2][..],
        &l, &l, &l, &l,
        &[0x6A, 0x6A, 0x6A, 0x6A, 0x6A, END],
    ]
    .concat();
    // f2(n) = 7 + host(n), the host calling f3(n).
    let f2 = vec![0x41, 7, 0x20, 0, 0x10, 0, 0x6A, END];
    // f3(n) = n == 0 ? 0 : f3(n - 1) + 1, with room for 2,000 operands per frame.
    let f3 = [
        tall(2_000),
        vec![0x20, 0, 0x45, 0x04, I32, 0x41, 0, 0x05, 0x20, 0, 0x41, 1, 0x6B, 0x10, 3, 0x41, 1, 0x6A, 0x0B, END],
    ]
    .concat();
    let (mut s, i, mut h) = setup("f3", &[(f1, &[(1, I32)]), (f2, &[]), (f3, &[])]);
    let f = func(&s, i, "f1");
    for n in [0, 1, 60, 300] {
        let want = 1000 + 7 + n + 4 * 3 * n;
        assert_eq!(s.invoke(f, &[Value::I32(n)], &mut h).unwrap(), vec![Value::I32(want)], "n = {n}");
    }
}
