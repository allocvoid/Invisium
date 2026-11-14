//! `structuredClone(value, { transfer })`: the same structured-clone code the embedder uses
//! between engines (`clone_data.rs`, `clone_in.rs`), run within one runtime. Host objects go
//! through the hook set with `Runtime::set_clone_host`.

use super::arg;
use crate::clone_data::{Fail, NoHost};
use crate::runtime::*;
use crate::value::*;

fn clone_error(rt: &mut Runtime, text: &str) -> Exc {
    let e = rt.make_error("Error", text);
    if let Value::Object(o) = e {
        let name = rt.new_str("DataCloneError");
        rt.define_value(o, PropKey::Str(A_NAME), name, HIDDEN);
    }
    Exc::Throw(e)
}

fn structured_clone(rt: &mut Runtime, _: Value, a: &[Value]) -> JsResult<Value> {
    if a.is_empty() {
        return Err(rt.type_error("structuredClone requires 1 argument"));
    }
    let opts = arg(a, 1);
    let transfer = if opts.is_nullish() {
        Vec::new()
    } else {
        let k = PropKey::Str(rt.intern("transfer"));
        let list = rt.get_prop(opts, k)?;
        if list == Value::Undefined {
            Vec::new()
        } else {
            rt.iterate_to_vec(list)?
        }
    };
    rt.scratch.extend_from_slice(&transfer);
    // the hook is taken out while it runs: a nested structuredClone sees no host
    let mut host = rt.clone_host.take();
    let r = match host.as_deref_mut() {
        Some(h) => rt.clone_here(arg(a, 0), &transfer, h),
        None => rt.clone_here(arg(a, 0), &transfer, &mut NoHost),
    };
    if rt.clone_host.is_none() {
        rt.clone_host = host;
    }
    match r {
        Ok(v) => Ok(v),
        Err(Fail::Not(text)) => Err(clone_error(rt, &text)),
        Err(Fail::Exc(e)) => Err(e),
    }
}

pub(super) fn setup(rt: &mut Runtime) {
    let g = rt.global;
    rt.method(g, "structuredClone", 1, structured_clone);
}
