//! W2b item 2: a memory's bytes shared with the embedder (`SharedBytes`), the epoch, the
//! borrow given back around host calls, and misuse as a trap.

mod builder;
use std::rc::Rc;

use builder::run::*;
use builder::*;
use invisium_wasm::{
    Extern, FuncType, Host, InstanceId, InstantiateError, Limits, MemoryId, MemoryType, NoHost, SizeLimits, Store,
    Trap, TrapKind, Value,
};

const PAGE: usize = 65_536;

#[derive(Default)]
struct H {
    mode: u32,
    mem: Option<MemoryId>,
    inst: Option<InstanceId>,
    seen: u32,
}

impl Host for H {
    fn call(&mut self, s: &mut Store, _: u32, _: &[Value], _: &mut Vec<Value>) -> Result<(), Trap> {
        let mem = self.mem.expect("memory");
        match self.mode {
            0 => {
                // Read what wasm stored at 0 and answer at 4, through both access paths.
                self.seen = s.with_memory(mem, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))?;
                let h = s.memory_shared(mem).expect("handle");
                h.borrow_mut()[4..8].copy_from_slice(&(self.seen + 1).to_le_bytes());
            }
            1 => {
                assert_eq!(s.memory_grow(mem, 2), Some(1));
            }
            _ => {
                // Re-enter: wasm writes the memory while the outer call is suspended.
                let Some(Extern::Func(f)) = s.export(self.inst.expect("instance"), "store32") else { panic!() };
                s.invoke(f, &[Value::I32(4), Value::I32(99)], self)?;
            }
        }
        Ok(())
    }
}

fn host_module() -> Vec<u8> {
    let mut m = M::new();
    let v = m.ty(&[], &[]);
    let ii = m.ty(&[I32, I32], &[]);
    let i_i = m.ty(&[I32], &[I32]);
    let _i = m.ty(&[], &[I32]);
    m.import_func(v).memory(1, Some(10));
    m.func(ii, &[], &[0x20, 0, 0x20, 1, 0x36, 2, 0, END]).export("store32", 0, 1);
    m.func(i_i, &[], &[0x20, 0, 0x28, 2, 0, END]).export("load32", 0, 2);
    // mem[0] = 0x1234; call host; mem[4]
    let code = [0x41, 0, 0x41, 0xB4, 0x24, 0x36, 2, 0, 0x10, 0, 0x41, 4, 0x28, 2, 0, END];
    m.func(_i, &[], &code).export("callhost", 0, 3);
    m.func(i_i, &[], &[0x20, 0, 0x40, 0, END]).export("grow", 0, 4);
    m.func(_i, &[], &[0x3F, 0, END]).export("size", 0, 5);
    m.export("mem", 2, 0);
    m.build()
}

fn setup() -> (Store, InstanceId, MemoryId, H) {
    let mut s = Store::new(Limits::default());
    let f = s.host_func(FuncType { params: Vec::new().into(), results: Vec::new().into() }, 0);
    let mut h = H::default();
    let i = s.instantiate(module(&host_module()), &[Extern::Func(f)], &mut h).unwrap();
    let Some(Extern::Memory(mem)) = s.export(i, "mem") else { panic!() };
    h.mem = Some(mem);
    h.inst = Some(i);
    (s, i, mem, h)
}

fn run(s: &mut Store, i: InstanceId, h: &mut H, name: &str, args: &[i32]) -> Result<Vec<Value>, Trap> {
    let args: Vec<Value> = args.iter().map(|a| Value::I32(*a)).collect();
    s.invoke(func(s, i, name), &args, h)
}

#[test]
fn the_handle_and_wasm_see_the_same_bytes() {
    let (mut s, i, mem, mut h) = setup();
    let bytes = s.memory_shared(mem).unwrap();
    assert_eq!(bytes.borrow().len(), PAGE);
    run(&mut s, i, &mut h, "store32", &[8, 0x1122_3344]).unwrap();
    assert_eq!(&bytes.borrow()[8..12], &[0x44, 0x33, 0x22, 0x11]);
    bytes.borrow_mut()[100..104].copy_from_slice(&7u32.to_le_bytes());
    assert_eq!(run(&mut s, i, &mut h, "load32", &[100]).unwrap(), vec![Value::I32(7)]);
    s.with_memory_mut(mem, |b| b[200] = 5).unwrap();
    assert_eq!(bytes.borrow()[200], 5);
    assert_eq!(s.memory_pages(mem), Some(1));
    assert!(s.memory_shared(mem).is_some_and(|b| Rc::ptr_eq(&b, &bytes)));
}

#[test]
fn the_epoch_rises_on_every_successful_grow() {
    let (mut s, i, mem, mut h) = setup();
    let bytes = s.memory_shared(mem).unwrap();
    assert_eq!(s.memory_epoch(mem), 0);
    assert_eq!(run(&mut s, i, &mut h, "grow", &[1]).unwrap(), vec![Value::I32(1)]);
    assert_eq!(s.memory_epoch(mem), 1);
    assert_eq!(bytes.borrow().len(), 2 * PAGE, "the same handle sees the new size");
    assert_eq!(run(&mut s, i, &mut h, "grow", &[9]).unwrap(), vec![Value::I32(-1)], "over the maximum");
    assert_eq!(s.memory_epoch(mem), 1);
    assert_eq!(run(&mut s, i, &mut h, "grow", &[0]).unwrap(), vec![Value::I32(2)]);
    assert_eq!(s.memory_epoch(mem), 2, "grow(0) succeeds too");
    assert_eq!(s.memory_grow(mem, 3), Some(2));
    assert_eq!(s.memory_epoch(mem), 3);
    assert_eq!(s.memory_grow(mem, 100), None);
    assert_eq!(s.memory_epoch(mem), 3);
    assert_eq!(bytes.borrow().len(), 5 * PAGE);
    assert_eq!(s.memory_epoch(mem), 3);
}

#[test]
fn a_host_function_reads_writes_and_grows_the_memory() {
    let (mut s, i, mem, mut h) = setup();
    assert_eq!(run(&mut s, i, &mut h, "callhost", &[]).unwrap(), vec![Value::I32(0x1235)]);
    assert_eq!(h.seen, 0x1234);
    h.mode = 1;
    run(&mut s, i, &mut h, "callhost", &[]).unwrap();
    assert_eq!(run(&mut s, i, &mut h, "size", &[]).unwrap(), vec![Value::I32(3)]);
    assert_eq!(s.memory_epoch(mem), 1);
    // Re-entry from the host writes the memory; the outer call reads it after.
    h.mode = 2;
    assert_eq!(run(&mut s, i, &mut h, "callhost", &[]).unwrap(), vec![Value::I32(99)]);
}

#[test]
fn a_borrow_held_by_the_embedder_is_misuse_not_a_panic() {
    let (mut s, i, mem, mut h) = setup();
    let bytes = s.memory_shared(mem).unwrap();
    {
        let _w = bytes.borrow_mut();
        assert_eq!(run(&mut s, i, &mut h, "load32", &[0]).unwrap_err().kind, TrapKind::Misuse);
        assert_eq!(s.with_memory(mem, |b| b.len()).unwrap_err().kind, TrapKind::Misuse);
        assert_eq!(s.memory_grow(mem, 1), None);
    }
    {
        let _r = bytes.borrow();
        assert_eq!(run(&mut s, i, &mut h, "store32", &[0, 1]).unwrap_err().kind, TrapKind::Misuse);
        assert_eq!(s.with_memory(mem, |b| b.len()).unwrap(), PAGE, "reading beside a reader is fine");
        assert_eq!(s.with_memory_mut(mem, |b| b.len()).unwrap_err().kind, TrapKind::Misuse);
    }
    // Released: everything works again and nothing was lost.
    run(&mut s, i, &mut h, "store32", &[0, 3]).unwrap();
    assert_eq!(run(&mut s, i, &mut h, "load32", &[0]).unwrap(), vec![Value::I32(3)]);
    assert_eq!(bytes.borrow().len(), PAGE);
    // Instantiation writing an imported memory the embedder borrows.
    let mut m = M::new();
    m.import("env", "m", &[0x02, 0x00, 0x01]);
    m.data(&[0x00, 0x41, 0, END, 2, b'h', b'i']);
    let module = module(&m.build());
    let mem2 = s.new_memory(MemoryType { limits: SizeLimits { min: 1, max: None } }).unwrap();
    let bytes2 = s.memory_shared(mem2).unwrap();
    {
        let _w = bytes2.borrow_mut();
        match s.instantiate(module.clone(), &[Extern::Memory(mem2)], &mut NoHost) {
            Err(InstantiateError::Trap(t)) => assert_eq!(t.kind, TrapKind::Misuse),
            other => panic!("{other:?}"),
        }
    }
    s.instantiate(module, &[Extern::Memory(mem2)], &mut NoHost).unwrap();
    assert_eq!(&bytes2.borrow()[0..2], b"hi");
}

#[test]
fn bytes_resized_behind_the_stores_back_are_misuse() {
    let (mut s, i, mem, mut h) = setup();
    let bytes = s.memory_shared(mem).unwrap();
    bytes.borrow_mut().truncate(10);
    assert_eq!(run(&mut s, i, &mut h, "load32", &[0]).unwrap_err().kind, TrapKind::Misuse);
    assert_eq!(s.with_memory(mem, |b| b.len()).unwrap_err().kind, TrapKind::Misuse);
    assert_eq!(s.memory_grow(mem, 1), None);
    bytes.borrow_mut().resize(2 * PAGE, 0);
    assert_eq!(run(&mut s, i, &mut h, "load32", &[0]).unwrap_err().kind, TrapKind::Misuse);
    bytes.borrow_mut().truncate(PAGE);
    assert_eq!(run(&mut s, i, &mut h, "load32", &[0]).unwrap(), vec![Value::I32(0)]);
}
