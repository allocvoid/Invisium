//! Native primitives behind `WebAssembly` (see `natives_wasm.rs` for the encoding and
//! `js/49_wasm.js` for the objects scripts see).

use super::natives::{arg, def, Cx, NRes, Native};
use super::natives_wasm::{
    decode, encode_or_fail, fail, fuel_end, fuel_start, has_v128, put_store, refresh_buffers, take_store, throw, trap_error, type_char, types_text, with_store,
    Fail, HostSig, Hooks, JsHost, MAX_MODULE_INPUT, TOO_MANY, V128_JS,
};
use invisium_js::{Runtime, Value};
use invisium_wasm::{decode as decode_module, ExternKind, ExternType, Extern, InstantiateError};
use std::rc::Rc;
use std::sync::Arc;

/// Host functions (script imports) a document may make.
const MAX_HOST_FUNCS: usize = 1_000_000;

fn num(rt: &mut Runtime, v: Value) -> f64 {
    match v {
        Value::Number(n) => n,
        _ => rt.to_number(v),
    }
}

fn kind_char(k: ExternKind) -> &'static str {
    match k {
        ExternKind::Func => "function",
        ExternKind::Table => "table",
        ExternKind::Memory => "memory",
        ExternKind::Global => "global",
    }
}

/// `wasmHooks(takePending, fail, CompileError, LinkError, RuntimeError)`.
fn n_hooks(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let h = Hooks {
        take_pending: arg(args, 0),
        fail: arg(args, 1),
        compile_error: arg(args, 2),
        link_error: arg(args, 3),
        runtime_error: arg(args, 4),
    };
    for v in [h.take_pending, h.fail, h.compile_error, h.link_error, h.runtime_error] {
        rt.root(v);
    }
    cx.wasm.borrow_mut().hooks = Some(h);
    Ok(Value::Undefined)
}

const TOO_BIG: &str = "WebAssembly module source is larger than 256 MiB";
const TOO_MANY_MODULES: &str = "too many WebAssembly modules for one document";

/// `wasmValidate(bytes)`: true if the bytes are a valid module.
fn n_validate(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let limits = cx.wasm.borrow().limits.clone();
    match rt.with_bytes(arg(args, 0), |b| (b.len() <= MAX_MODULE_INPUT).then(|| decode_module(b, &limits).is_ok())) {
        Some(Some(ok)) => Ok(Value::Bool(ok)),
        Some(None) => Err(rt.throw_error("RangeError", &format!("WebAssembly.validate(): {TOO_BIG}"))),
        None => Err(rt.throw_error("TypeError", "WebAssembly.validate(): Argument 0 must be a buffer source")),
    }
}

/// `wasmCompile(bytes)`: the module's number, or a CompileError.
fn n_compile(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let (limits, room) = {
        let ws = cx.wasm.borrow();
        (ws.limits.clone(), ws.module_room())
    };
    if !room {
        return Err(rt.throw_error("RangeError", TOO_MANY_MODULES));
    }
    let r = match rt.with_bytes(arg(args, 0), |b| (b.len() <= MAX_MODULE_INPUT).then(|| decode_module(b, &limits))) {
        Some(r) => r,
        None => return Err(rt.throw_error("TypeError", "WebAssembly.Module(): Argument 0 must be a buffer source")),
    };
    let r = match r {
        None => Err(Fail('G', format!("WebAssembly.Module(): {TOO_BIG}"))),
        Some(Ok(m)) => {
            let mut ws = cx.wasm.borrow_mut();
            if ws.charge_module(&m) {
                ws.modules.push(Arc::new(m));
                Ok(ws.modules.len() - 1)
            } else {
                Err(Fail('G', TOO_MANY_MODULES.into()))
            }
        }
        Some(Err(e)) => Err(Fail('C', format!("WebAssembly.Module(): {} @+{}", e.message, e.offset))),
    };
    match r {
        Ok(i) => Ok(Value::Number(i as f64)),
        Err(f) => Err(throw(rt, cx, f)),
    }
}

fn module(rt: &mut Runtime, cx: &Cx, v: Value) -> Result<Arc<invisium_wasm::Module>, invisium_js::Thrown> {
    module_num(rt, cx, v).map(|(_, m)| m)
}

/// The module a number stands for, with its index.
fn module_num(rt: &mut Runtime, cx: &Cx, v: Value) -> Result<(usize, Arc<invisium_wasm::Module>), invisium_js::Thrown> {
    let n = num(rt, v);
    let m = {
        let ws = cx.wasm.borrow();
        if n >= 0.0 && n.fract() == 0.0 { ws.modules.get(n as usize).cloned().map(|m| (n as usize, m)) } else { None }
    };
    m.ok_or_else(|| rt.throw_error("TypeError", "not a WebAssembly.Module"))
}

/// `wasmModuleImports(m)`: [module, name, kind, value type or '', mutable] per import.
fn n_module_imports(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let m = module(rt, cx, arg(args, 0))?;
    let mut out = Vec::with_capacity(m.imports().len() * 5);
    for i in m.imports() {
        out.push(rt.string(&i.module));
        out.push(rt.string(&i.name));
        out.push(rt.string(kind_char(i.kind)));
        let (t, mutable) = match &i.ty {
            ExternType::Global(g) => (type_char(g.val).to_string(), g.mutable),
            ExternType::Table(t) => (type_char(t.elem).to_string(), false),
            ExternType::Func(f) => (format!("{}:{}", types_text(&f.params), types_text(&f.results)), false),
            _ => (String::new(), false),
        };
        out.push(rt.string(&t));
        out.push(Value::Bool(mutable));
    }
    Ok(rt.array(&out))
}

/// `wasmModuleExports(m)`: [name, kind] per export.
fn n_module_exports(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let m = module(rt, cx, arg(args, 0))?;
    let mut out = Vec::with_capacity(m.exports().len() * 2);
    for e in m.exports() {
        out.push(rt.string(&e.name));
        out.push(rt.string(kind_char(e.kind)));
    }
    Ok(rt.array(&out))
}

/// `wasmHostFunc(m, i, caller)`: a function for import `i` of module `m` that calls script
/// through `caller` (the binding's function for this import: it takes the encoded arguments
/// and returns the encoded result(s) or `fail`): [function number, host id].
fn n_host_func(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let m = module(rt, cx, arg(args, 0))?;
    let i = num(rt, arg(args, 1));
    let caller = arg(args, 2);
    let ty = match m.imports().get(i as usize).map(|imp| &imp.ty) {
        Some(ExternType::Func(t)) if i >= 0.0 && rt.is_callable(caller) => t.clone(),
        _ => return Err(rt.throw_error("TypeError", "not a function import")),
    };
    let (f, host) = with_store(rt, cx, |ws, s, rt| {
        if ws.host_types.len() >= MAX_HOST_FUNCS || ws.funcs.full(ws.caps.funcs) {
            return fail('G', "too many WebAssembly imports for one document");
        }
        let host = ws.host_types.len() as u32;
        let f = s.host_func(ty.clone(), host);
        let cap = ws.caps.funcs;
        let n = ws.funcs.num(f, cap).ok_or(Fail('G', TOO_MANY.into()))?;
        // the callers live as long as the document, as the host functions do
        rt.root(caller);
        ws.host_types.push(HostSig { v128: has_v128(&ty), results: ty.results.clone(), caller });
        Ok((n, host))
    })?;
    Ok(rt.array(&[Value::Number(f as f64), Value::Number(host as f64)]))
}

/// `wasmInstantiate(m, [kind, number, ...])`: links the imports (in the module's order) and
/// returns the instance's number. When NO instance was made (the document is full, an
/// import does not link) the error is returned, not thrown: only then may the caller reuse
/// the host functions it made for this call. The decision is made here, from the store's
/// answer, never from what the error looks like (a page can throw a `LinkError` itself
/// from a start function, after its instance exists).
fn n_instantiate(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let (mi, m) = match module_num(rt, cx, arg(args, 0)) {
        Ok(x) => x,
        Err(e) => return Ok(e.0),
    };
    // counted before anything runs, so a start function that instantiates again cannot
    // overshoot the cap; given back below if linking fails
    {
        let mut ws = cx.wasm.borrow_mut();
        if ws.instances_made >= ws.caps.instances {
            drop(ws);
            return Ok(rt.throw_error("RangeError", "too many WebAssembly instances for one document").0);
        }
        ws.instances_made += 1;
    }
    let unreserve = |cx: &Cx| {
        let mut ws = cx.wasm.borrow_mut();
        ws.instances_made = ws.instances_made.saturating_sub(1);
    };
    let list = arg(args, 1);
    let mut flat = Vec::with_capacity(m.imports().len() * 2);
    for i in 0..m.imports().len() * 2 {
        match rt.get_index(list, i as u32) {
            Ok(v) => flat.push(v),
            Err(e) => {
                unreserve(cx);
                return Ok(rt.throw_error("TypeError", &e.message).0);
            }
        }
    }
    let mut store = match take_store(rt, cx) {
        Ok(s) => s,
        Err(e) => {
            unreserve(cx);
            return Ok(e.0);
        }
    };
    let externs: Result<Vec<Extern>, Fail> = {
        let ws = cx.wasm.borrow();
        flat.chunks(2)
            .map(|c| {
                let k = if matches!(c[0], Value::String(_)) { rt.to_string_lossy(c[0]) } else { String::new() };
                let n = match c[1] {
                    Value::Number(n) => n,
                    _ => -1.0,
                };
                let e = match k.as_str() {
                    "function" => ws.funcs.get(n).map(Extern::Func),
                    "memory" => ws.mems.get(n).map(Extern::Memory),
                    "table" => ws.tables.get(n).map(Extern::Table),
                    "global" => ws.globals.get(n).map(Extern::Global),
                    _ => None,
                };
                e.ok_or(Fail('T', "bad import".into()))
            })
            .collect()
    };
    let r = match externs {
        Ok(ex) => {
            let outer = fuel_start(cx, &mut store);
            let r = store.instantiate(m.clone(), &ex, &mut JsHost { rt: &mut *rt, cx });
            fuel_end(cx, &mut store, outer);
            r
        }
        Err(f) => Err(InstantiateError::Link(f.1)),
    };
    {
        let mut ws = cx.wasm.borrow_mut();
        refresh_buffers(rt, &mut ws, &store);
    }
    put_store(cx, store);
    match r {
        Ok(inst) => {
            let mut ws = cx.wasm.borrow_mut();
            ws.instances.push((inst, mi));
            Ok(Value::Number((ws.instances.len() - 1) as f64))
        }
        // the store made no instance (nothing of it stays): the only "nothing was linked"
        Err(InstantiateError::Link(msg)) => {
            unreserve(cx);
            Ok(throw(rt, cx, Fail('L', format!("WebAssembly.Instance(): {msg}"))).0)
        }
        // a trap in a segment or the start function: the instance exists and keeps its imports
        Err(InstantiateError::Trap(t)) => Err(trap_error(rt, cx, &t)),
    }
}

/// `wasmInstanceExports(i)`: [name, kind, number, extra] per export; extra is the function
/// index, a table's element type, or a global's type followed by 1 if it is mutable.
fn n_instance_exports(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = num(rt, arg(args, 0));
    let found = {
        let ws = cx.wasm.borrow();
        if n >= 0.0 && n.fract() == 0.0 { ws.instances.get(n as usize).map(|&(i, m)| (i, ws.modules[m].clone())) } else { None }
    };
    let Some((inst, m)) = found else { return Err(rt.throw_error("TypeError", "not a WebAssembly.Instance")) };
    let rows = with_store(rt, cx, |ws, s, _| {
        let mut rows = Vec::new();
        let (fcap, ocap) = (ws.caps.funcs, ws.caps.objects);
        // every number is checked for room first, so a cap never leaves numbers taken
        // without the wrappers they were taken for
        let all: Vec<Extern> = m.exports().iter().filter_map(|e| s.export(inst, &e.name)).collect();
        let room = ws.funcs.room_for(all.iter().filter_map(|x| if let Extern::Func(f) = *x { Some(f) } else { None }), fcap)
            && ws.mems.room_for(all.iter().filter_map(|x| if let Extern::Memory(v) = *x { Some(v) } else { None }), ocap)
            && ws.tables.room_for(all.iter().filter_map(|x| if let Extern::Table(v) = *x { Some(v) } else { None }), ocap)
            && ws.globals.room_for(all.iter().filter_map(|x| if let Extern::Global(v) = *x { Some(v) } else { None }), ocap);
        if !room {
            return fail('G', TOO_MANY);
        }
        for e in m.exports() {
            let Some(x) = s.export(inst, &e.name) else { continue };
            let (k, number, extra) = match (x, &e.ty) {
                (Extern::Func(f), _) => ("function", ws.funcs.num(f, fcap), e.index.to_string()),
                (Extern::Memory(mm), _) => ("memory", ws.mems.num(mm, ocap), String::new()),
                (Extern::Table(t), ExternType::Table(tt)) => ("table", ws.tables.num(t, ocap), type_char(tt.elem).to_string()),
                (Extern::Global(g), _) => {
                    let gt = s.global_type(g);
                    let extra = gt.map(|gt| format!("{}{}", type_char(gt.val), if gt.mutable { "1" } else { "" })).unwrap_or_default();
                    ("global", ws.globals.num(g, ocap), extra)
                }
                _ => continue,
            };
            let Some(number) = number else { return fail('G', TOO_MANY) };
            rows.push((e.name.clone(), k, number, extra));
        }
        Ok(rows)
    })?;
    let mut out = Vec::with_capacity(rows.len() * 4);
    for (name, k, number, extra) in rows {
        out.push(rt.string(&name));
        out.push(rt.string(k));
        out.push(Value::Number(number as f64));
        out.push(rt.string(&extra));
    }
    Ok(rt.array(&out))
}

/// `wasmFuncType(f)`: [parameter types, result types], or null for an unknown function.
fn n_func_type(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = num(rt, arg(args, 0));
    let t = with_store(rt, cx, |ws, s, _| Ok(ws.funcs.get(n).map(|f| s.func_type(f).clone())))?;
    match t {
        Some(t) => {
            let p = rt.string(&types_text(&t.params));
            let r = rt.string(&types_text(&t.results));
            Ok(rt.array(&[p, r]))
        }
        None => Ok(Value::Null),
    }
}

/// `wasmCall(f, ...args)`: calls a function with encoded arguments; its encoded result
/// (undefined, a value, or an array of several).
fn n_call(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = num(rt, arg(args, 0));
    let mut store = take_store(rt, cx)?;
    let prepared = {
        let ws = cx.wasm.borrow();
        match ws.funcs.get(n) {
            None => Err(Fail('T', "not a WebAssembly function".into())),
            Some(f) if has_v128(store.func_type(f)) => Err(Fail('T', V128_JS.into())),
            Some(f) => {
                let ty = store.func_type(f).clone();
                let mut w = Vec::with_capacity(ty.params.len());
                let mut bad = false;
                for (i, &t) in ty.params.iter().enumerate() {
                    match decode(rt, &ws, arg(args, i + 1), t) {
                        Some(x) => w.push(x),
                        None => bad = true,
                    }
                }
                if bad { Err(Fail('T', "bad argument".into())) } else { Ok((f, w)) }
            }
        }
    };
    let (f, w) = match prepared {
        Ok(p) => p,
        Err(e) => {
            put_store(cx, store);
            return Err(throw(rt, cx, e));
        }
    };
    let outer = fuel_start(cx, &mut store);
    let r = store.invoke(f, &w, &mut JsHost { rt: &mut *rt, cx });
    fuel_end(cx, &mut store, outer);
    {
        let mut ws = cx.wasm.borrow_mut();
        refresh_buffers(rt, &mut ws, &store);
    }
    put_store(cx, store);
    match r {
        Ok(vals) => {
            let r = {
                let mut ws = cx.wasm.borrow_mut();
                let out: Result<Vec<Value>, Fail> = vals.iter().map(|&v| encode_or_fail(rt, &mut ws, v)).collect();
                out
            };
            match r {
                Err(f) => Err(throw(rt, cx, f)),
                Ok(out) => match out.len() {
                    0 => Ok(Value::Undefined),
                    1 => Ok(out[0]),
                    _ => Ok(rt.array(&out)),
                },
            }
        }
        Err(t) => Err(trap_error(rt, cx, &t)),
    }
}

/// `wasmInstanceRoom()`: a RangeError when the document has all the instances it may have
/// (checked before the imports object is read, so nothing is made for a doomed instance).
fn n_instance_room(rt: &mut Runtime, cx: &Cx, _: &[Value]) -> NRes {
    let full = {
        let ws = cx.wasm.borrow();
        ws.instances_made >= ws.caps.instances
    };
    if full {
        return Err(rt.throw_error("RangeError", "too many WebAssembly instances for one document"));
    }
    Ok(Value::Undefined)
}

/// `wasmExternCap()`: how many externref handles the document may make.
fn n_extern_cap(_: &mut Runtime, cx: &Cx, _: &[Value]) -> NRes {
    Ok(Value::Number(cx.wasm.borrow().caps.externs as f64))
}

pub(crate) fn install(rt: &mut Runtime, n: Value, cx: &Rc<Cx>) {
    let table: &[(&str, u32, Native)] = &[
        ("wasmHooks", 5, n_hooks),
        ("wasmExternCap", 0, n_extern_cap),
        ("wasmInstanceRoom", 0, n_instance_room),
        ("wasmValidate", 1, n_validate),
        ("wasmCompile", 1, n_compile),
        ("wasmModuleImports", 1, n_module_imports),
        ("wasmModuleExports", 1, n_module_exports),
        ("wasmHostFunc", 3, n_host_func),
        ("wasmInstantiate", 2, n_instantiate),
        ("wasmInstanceExports", 1, n_instance_exports),
        ("wasmFuncType", 1, n_func_type),
        ("wasmCall", 1, n_call),
    ];
    for &(name, arity, f) in table {
        def(rt, n, cx, name, arity, f);
    }
    super::natives_wasm_objs::install(rt, n, cx);
}
