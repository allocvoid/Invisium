//! Native primitives behind `WebAssembly.Memory`, `Table` and `Global`.

use super::natives::{arg, def, Cx, NRes, Native};
use super::natives_wasm::{decode, encode_or_fail, fail, refresh_buffers, type_char, type_from, with_store, Buffer, TOO_MANY, V128_JS};
use invisium_js::{Runtime, Value};
use invisium_wasm::Value as W;
use invisium_wasm::{GlobalType, MemoryType, SizeLimits, TableType, ValType};
use std::rc::Rc;

fn num(rt: &mut Runtime, v: Value) -> f64 {
    match v {
        Value::Number(n) => n,
        _ => rt.to_number(v),
    }
}

/// A size argument script already range-checked; -1 (or anything negative) = none.
fn size(n: f64) -> Option<u32> {
    (n >= 0.0 && n <= u32::MAX as f64).then_some(n as u32)
}

/// `wasmMemNew(initial, maximum or -1)`: a new memory's number, or a RangeError.
fn n_mem_new(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let initial = num(rt, arg(args, 0));
    let max = num(rt, arg(args, 1));
    let n = with_store(rt, cx, |ws, s, _| {
        let Some(min) = size(initial) else { return fail('G', "WebAssembly.Memory(): bad initial size") };
        if ws.mems.full(ws.caps.objects) {
            return fail('G', TOO_MANY);
        }
        let ty = MemoryType { limits: SizeLimits { min, max: size(max) } };
        match s.new_memory(ty) {
            Ok(m) => Ok(ws.mems.num(m, usize::MAX).unwrap_or(0)),
            Err(t) => fail('G', format!("WebAssembly.Memory(): could not allocate memory ({})", t.message)),
        }
    })?;
    Ok(Value::Number(n as f64))
}

/// `wasmMemBuffer(m)`: the ArrayBuffer over the memory's bytes (the same one until it grows).
fn n_mem_buffer(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = num(rt, arg(args, 0));
    with_store(rt, cx, |ws, s, rt| {
        let Some(m) = ws.mems.get(n) else { return fail('T', "not a WebAssembly.Memory") };
        refresh_buffers(rt, ws, s);
        if let Some(b) = ws.buffers.iter().find(|b| b.mem == m) {
            return Ok(b.value);
        }
        let Some(bytes) = s.memory_shared(m) else { return fail('T', "not a WebAssembly.Memory") };
        let value = rt.new_shared_array_buffer(bytes);
        let root = rt.root(value);
        ws.buffers.push(Buffer { mem: m, epoch: s.memory_epoch(m), value, root });
        Ok(value)
    })
}

/// `wasmMemGrow(m, delta)`: the old size in pages, or a RangeError. Detaches the old buffer.
fn n_mem_grow(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = num(rt, arg(args, 0));
    let delta = num(rt, arg(args, 1));
    let old = with_store(rt, cx, |ws, s, rt| {
        let Some(m) = ws.mems.get(n) else { return fail('T', "not a WebAssembly.Memory") };
        let Some(d) = size(delta) else { return fail('G', "WebAssembly.Memory.grow(): bad delta") };
        let r = s.memory_grow(m, d);
        // a grow by 0 still gives a new buffer (the specification refreshes it)
        if r.is_some() {
            for b in ws.buffers.iter_mut().filter(|b| b.mem == m) {
                b.epoch = u64::MAX;
            }
        }
        refresh_buffers(rt, ws, s);
        r.map_or_else(|| fail('G', "WebAssembly.Memory.grow(): Maximum memory size exceeded"), Ok)
    })?;
    Ok(Value::Number(old as f64))
}

/// `wasmTableNew(element, initial, maximum or -1, init)`.
fn n_table_new(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let elem = rt.to_string_lossy(arg(args, 0));
    let initial = num(rt, arg(args, 1));
    let max = num(rt, arg(args, 2));
    let init = arg(args, 3);
    let n = with_store(rt, cx, |ws, s, rt| {
        let Some(t) = type_from(&elem).filter(|t| t.is_ref()) else { return fail('T', "bad element type") };
        let Some(min) = size(initial) else { return fail('G', "WebAssembly.Table(): bad initial size") };
        if ws.tables.full(ws.caps.objects) {
            return fail('G', TOO_MANY);
        }
        let Some(v) = decode(rt, ws, init, t) else { return fail('T', "WebAssembly.Table(): bad initial value") };
        match s.new_table(TableType { elem: t, limits: SizeLimits { min, max: size(max) } }, v) {
            Ok(id) => Ok(ws.tables.num(id, usize::MAX).unwrap_or(0)),
            Err(e) => fail('G', format!("WebAssembly.Table(): could not allocate table ({})", e.message)),
        }
    })?;
    Ok(Value::Number(n as f64))
}

/// `wasmTableLen(t)`.
fn n_table_len(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = num(rt, arg(args, 0));
    let len = with_store(rt, cx, |ws, s, _| {
        ws.tables.get(n).and_then(|t| s.table_size(t)).map_or_else(|| fail('T', "not a WebAssembly.Table"), Ok)
    })?;
    Ok(Value::Number(len as f64))
}

/// `wasmTableGet(t, i)`: the encoded element, or a RangeError.
fn n_table_get(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = num(rt, arg(args, 0));
    let i = num(rt, arg(args, 1));
    with_store(rt, cx, |ws, s, rt| {
        let Some(t) = ws.tables.get(n) else { return fail('T', "not a WebAssembly.Table") };
        match size(i).and_then(|i| s.table_get(t, i)) {
            Some(v) => encode_or_fail(rt, ws, v),
            None => fail('G', "WebAssembly.Table.get(): invalid address"),
        }
    })
}

/// `wasmTableSet(t, i, value)`.
fn n_table_set(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = num(rt, arg(args, 0));
    let i = num(rt, arg(args, 1));
    let v = arg(args, 2);
    with_store(rt, cx, |ws, s, rt| {
        let Some(t) = ws.tables.get(n) else { return fail('T', "not a WebAssembly.Table") };
        let Some(cur) = size(i).and_then(|i| s.table_get(t, i)) else { return fail('G', "WebAssembly.Table.set(): invalid address") };
        let Some(w) = decode(rt, ws, v, cur.ty()) else { return fail('T', "WebAssembly.Table.set(): bad value") };
        s.table_set(t, i as u32, w).map_err(|e| super::natives_wasm::Fail('M', e.message))?;
        Ok(Value::Undefined)
    })
}

/// `wasmTableGrow(t, delta, init, element type)`: the old length, or a RangeError.
fn n_table_grow(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = num(rt, arg(args, 0));
    let delta = num(rt, arg(args, 1));
    let init = arg(args, 2);
    let elem = rt.to_string_lossy(arg(args, 3));
    let old = with_store(rt, cx, |ws, s, rt| {
        let Some(t) = ws.tables.get(n) else { return fail('T', "not a WebAssembly.Table") };
        let Some(et) = type_from(&elem).filter(|t| t.is_ref()) else { return fail('T', "bad element type") };
        let Some(w) = decode(rt, ws, init, et) else { return fail('T', "WebAssembly.Table.grow(): bad value") };
        let Some(d) = size(delta) else { return fail('G', "WebAssembly.Table.grow(): bad delta") };
        s.table_grow(t, d, w).map_or_else(|| fail('G', "WebAssembly.Table.grow(): failed to grow table"), Ok)
    })?;
    Ok(Value::Number(old as f64))
}

/// `wasmGlobalNew(type, mutable, value)`.
fn n_global_new(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let ty = rt.to_string_lossy(arg(args, 0));
    let mutable = rt.to_boolean(arg(args, 1));
    let v = arg(args, 2);
    let n = with_store(rt, cx, |ws, s, rt| {
        let Some(t) = type_from(&ty) else { return fail('T', "WebAssembly.Global(): bad value type") };
        // a v128 global takes only its default value (script passes undefined for it)
        let w = if t == ValType::V128 {
            if v != Value::Undefined {
                return fail('T', V128_JS);
            }
            W::V128(0)
        } else {
            let Some(w) = decode(rt, ws, v, t) else { return fail('T', "WebAssembly.Global(): bad value") };
            w
        };
        if ws.globals.full(ws.caps.objects) {
            return fail('G', TOO_MANY);
        }
        match s.new_global(GlobalType { val: t, mutable }, w) {
            Ok(g) => Ok(ws.globals.num(g, usize::MAX).unwrap_or(0)),
            Err(e) => fail('M', e.message),
        }
    })?;
    Ok(Value::Number(n as f64))
}

/// `wasmGlobalGet(g)`: the encoded value.
fn n_global_get(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = num(rt, arg(args, 0));
    with_store(rt, cx, |ws, s, rt| {
        let Some(g) = ws.globals.get(n) else { return fail('T', "not a WebAssembly.Global") };
        if s.global_type(g).is_some_and(|gt| gt.val == ValType::V128) {
            return fail('T', V128_JS);
        }
        match s.global_get(g) {
            Some(v) => encode_or_fail(rt, ws, v),
            None => fail('T', "not a WebAssembly.Global"),
        }
    })
}

/// `wasmGlobalSet(g, value)`: a TypeError for an immutable global.
fn n_global_set(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = num(rt, arg(args, 0));
    let v = arg(args, 1);
    with_store(rt, cx, |ws, s, rt| {
        let Some(g) = ws.globals.get(n) else { return fail('T', "not a WebAssembly.Global") };
        let Some(gt) = s.global_type(g) else { return fail('T', "not a WebAssembly.Global") };
        if !gt.mutable {
            return fail('T', "Can't set the value of an immutable global.");
        }
        if gt.val == ValType::V128 {
            return fail('T', V128_JS);
        }
        let Some(w) = decode(rt, ws, v, gt.val) else { return fail('T', "bad value") };
        s.global_set(g, w).map_err(|e| super::natives_wasm::Fail('M', e.message))?;
        Ok(Value::Undefined)
    })
}

/// `wasmGlobalType(g)`: the value type followed by 1 if mutable.
fn n_global_type(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = num(rt, arg(args, 0));
    let t = with_store(rt, cx, |ws, s, _| {
        ws.globals.get(n).and_then(|g| s.global_type(g)).map_or_else(|| fail('T', "not a WebAssembly.Global"), Ok)
    })?;
    Ok(rt.string(&format!("{}{}", type_char(t.val), if t.mutable { "1" } else { "" })))
}

pub(crate) fn install(rt: &mut Runtime, n: Value, cx: &Rc<Cx>) {
    let table: &[(&str, u32, Native)] = &[
        ("wasmMemNew", 2, n_mem_new),
        ("wasmMemBuffer", 1, n_mem_buffer),
        ("wasmMemGrow", 2, n_mem_grow),
        ("wasmTableNew", 4, n_table_new),
        ("wasmTableLen", 1, n_table_len),
        ("wasmTableGet", 2, n_table_get),
        ("wasmTableSet", 3, n_table_set),
        ("wasmTableGrow", 4, n_table_grow),
        ("wasmGlobalNew", 3, n_global_new),
        ("wasmGlobalGet", 1, n_global_get),
        ("wasmGlobalSet", 2, n_global_set),
        ("wasmGlobalType", 1, n_global_type),
    ];
    for &(name, arity, f) in table {
        def(rt, n, cx, name, arity, f);
    }
}
