//! The selection of text fields as script sees it (`selectionStart`, `selectionEnd`,
//! `selectionDirection`, `setSelectionRange`, `select()`, `setRangeText` in
//! `js/44_edit.js`): offsets in UTF-16 code units over the field state of `page_edit.rs`.
//!
//! Nothing here reads or writes the clipboard: a page only ever gets clipboard text from the
//! user's paste key.

use super::natives::{arg, def, node, Cx, NRes, Native};
use crate::page::field::SelDir;
use invisium_js::{Runtime, Value};
use std::rc::Rc;

fn dir_of(rt: &mut Runtime, v: Value) -> SelDir {
    if matches!(v, Value::Undefined) {
        return SelDir::None;
    }
    match rt.to_string_lossy(v).as_str() {
        "forward" => SelDir::Forward,
        "backward" => SelDir::Backward,
        _ => SelDir::None,
    }
}

fn offset(rt: &mut Runtime, v: Value) -> usize {
    let n = rt.to_number(v);
    if n.is_finite() && n > 0.0 {
        n.min(u32::MAX as f64) as usize
    } else {
        0
    }
}

/// selGet(el) -> [start, end, direction]
fn n_sel_get(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = node(rt, cx, arg(args, 0))?;
    let (s, e, d) = cx.st.borrow_mut().page.script_selection(n);
    let d = rt.string(d.as_str());
    Ok(rt.array(&[Value::Number(s as f64), Value::Number(e as f64), d]))
}

/// selSet(el, start, end, direction) -> whether the selection changed
fn n_sel_set(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = node(rt, cx, arg(args, 0))?;
    let (s, e) = (offset(rt, arg(args, 1)), offset(rt, arg(args, 2)));
    let d = dir_of(rt, arg(args, 3));
    let mut st = cx.st.borrow_mut();
    let changed = st.page.script_set_selection(n, s, e, d);
    if changed {
        st.fx.dirty_paint = true;
    }
    Ok(Value::Bool(changed))
}

pub(crate) fn install(rt: &mut Runtime, n: Value, cx: &Rc<Cx>) {
    let table: &[(&str, u32, Native)] = &[("selGet", 1, n_sel_get), ("selSet", 4, n_sel_set)];
    for &(name, arity, f) in table {
        def(rt, n, cx, name, arity, f);
    }
}
