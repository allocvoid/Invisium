//! Helpers for the run-time tests: instantiate built modules and call their exports.

use std::sync::Arc;

use invisium_wasm::*;

pub fn module(bytes: &[u8]) -> Arc<Module> {
    match decode(bytes, &Limits::default()) {
        Ok(m) => Arc::new(m),
        Err(e) => panic!("test module does not decode: {e}"),
    }
}

/// A fresh store with the module instantiated without imports.
pub fn instance(bytes: &[u8]) -> (Store, InstanceId) {
    let mut s = Store::new(Limits::default());
    let i = s.instantiate(module(bytes), &[], &mut NoHost).expect("instantiate");
    (s, i)
}

pub fn func(s: &Store, i: InstanceId, name: &str) -> FuncId {
    match s.export(i, name) {
        Some(Extern::Func(f)) => f,
        other => panic!("export {name}: {other:?}"),
    }
}

pub fn call(s: &mut Store, i: InstanceId, name: &str, args: &[Value]) -> Result<Vec<Value>, Trap> {
    let f = func(s, i, name);
    s.invoke(f, args, &mut NoHost)
}

/// The bits of a value, so NaNs and signed zeros compare exactly.
pub fn bits(v: &Value) -> u64 {
    match *v {
        Value::I32(x) => x as u32 as u64,
        Value::I64(x) => x as u64,
        Value::F32(x) => x.to_bits() as u64,
        Value::F64(x) => x.to_bits(),
        Value::FuncRef(f) => f.map_or(u64::MAX, |f| f.index() as u64),
        Value::ExternRef(h) => h.map_or(u64::MAX, u64::from),
        Value::V128(x) => x as u64,
    }
}

pub fn valtype_byte(v: &Value) -> u8 {
    match v {
        Value::I32(_) => super::I32,
        Value::I64(_) => super::I64,
        Value::F32(_) => super::F32,
        Value::F64(_) => super::F64,
        Value::FuncRef(_) => super::FUNCREF,
        Value::ExternRef(_) => super::EXTERNREF,
        Value::V128(_) => super::V128,
    }
}

/// Runs `local.get 0 .. local.get n-1; op` in a function of the given types.
pub fn apply(op: &[u8], args: &[Value], result: u8) -> Result<Value, Trap> {
    let params: Vec<u8> = args.iter().map(valtype_byte).collect();
    let mut code = Vec::new();
    for i in 0..args.len() {
        code.extend([0x20, i as u8]);
    }
    code.extend_from_slice(op);
    code.push(super::END);
    let mut m = super::M::new();
    let t = m.ty(&params, &[result]);
    m.func(t, &[], &code).export("f", 0, 0);
    let (mut s, i) = instance(&m.build());
    call(&mut s, i, "f", args).map(|v| v[0])
}

/// A module with one exported function `f`.
pub fn one_func(params: &[u8], results: &[u8], locals: &[(u32, u8)], code: &[u8]) -> (Store, InstanceId) {
    let mut m = super::M::new();
    let t = m.ty(params, results);
    m.func(t, locals, code).export("f", 0, 0);
    instance(&m.build())
}

/// A copy of a memory's bytes.
pub fn bytes(s: &Store, m: MemoryId) -> Vec<u8> {
    s.with_memory(m, |b| b.to_vec()).expect("memory")
}
