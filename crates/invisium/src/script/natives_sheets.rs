//! Natives for the style sheets scripts see (the classes are in `31_cssom.js`; the engine side,
//! with who may read what, is `page_cssom.rs`).

use super::host::HostState;
use super::natives::{arg, def, node, wrap, Cx, NRes, Native};
use crate::page::cssom::{check_rule, rule_texts, Edit};
use invisium_js::{Runtime, Value};
use std::rc::Rc;

/// Bring the page's sheet list up to date with the document, if the document changed since.
fn ensure_synced(st: &mut HostState) {
    let c = &st.page.cssom;
    if c.synced != c.epoch {
        st.page.sync_sheets();
        st.page.cssom.synced = st.page.cssom.epoch;
    }
}

/// A base key as a script number (52 bits are plenty to tell sheets apart).
fn base_num(b: u64) -> Value {
    Value::Number((b >> 12) as f64)
}

fn strings(rt: &mut Runtime, list: &[String]) -> Value {
    let vals: Vec<Value> = list.iter().map(|s| rt.string(s)).collect();
    rt.array(&vals)
}

/// sheetEpoch() -> a number that changes when sheets come, go or are replaced
fn n_sheet_epoch(_rt: &mut Runtime, cx: &Cx, _args: &[Value]) -> NRes {
    Ok(Value::Number(cx.st.borrow().page.cssom.epoch as f64))
}

/// sheetBase(element) -> the base key of its style sheet, or null if it has none
fn n_sheet_base(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = node(rt, cx, arg(args, 0))?;
    let mut st = cx.st.borrow_mut();
    ensure_synced(&mut st);
    Ok(st.page.sheet_base_of(n).map_or(Value::Null, base_num))
}

/// sheetOwners(treeRoot) -> the elements whose sheets the tree lists, in tree order
fn n_sheet_owners(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let scope = node(rt, cx, arg(args, 0))?;
    let ids = {
        let mut st = cx.st.borrow_mut();
        ensure_synced(&mut st);
        st.page.sheet_owner_list(scope)
    };
    let vals: Vec<Value> = ids.iter().map(|&n| wrap(rt, cx, n)).collect();
    Ok(rt.array(&vals))
}

fn path_of(rt: &mut Runtime, v: Value) -> Vec<u32> {
    if !matches!(v, Value::Object(_)) {
        return Vec::new();
    }
    let len = rt.get(v, "length").map(|l| rt.to_number(l)).unwrap_or(0.0).clamp(0.0, 64.0) as u32;
    (0..len).map(|i| rt.get_index(v, i).map(|x| rt.to_number(x) as u32).unwrap_or(0)).collect()
}

/// sheetRules(element, importPath) -> the texts of the sheet's top-level rules, or an error
/// code (-1 no sheet, -3 another origin's)
fn n_sheet_rules(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = node(rt, cx, arg(args, 0))?;
    let path = path_of(rt, arg(args, 1));
    let got = {
        let mut st = cx.st.borrow_mut();
        ensure_synced(&mut st);
        st.page.sheet_rules(n, &path)
    };
    Ok(match got {
        Ok(list) => strings(rt, &list),
        Err(e) => Value::Number(e.code() as f64),
    })
}

/// sheetEdit(element, base, op, index, text) -> 0, or an error code (`SheetErr::code`).
/// op: 0 insert, 1 delete, 2 replace.
fn n_sheet_edit(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = node(rt, cx, arg(args, 0))?;
    let base = rt.to_number(arg(args, 1));
    let op = match rt.to_number(arg(args, 2)) as i32 {
        0 => Edit::Insert,
        1 => Edit::Delete,
        _ => Edit::Replace,
    };
    let index = rt.to_number(arg(args, 3));
    let text = rt.to_string_lossy(arg(args, 4));
    let mut st = cx.st.borrow_mut();
    let st = &mut *st;
    let Some(have) = st.page.sheet_base_of(n) else { return Ok(Value::Number(-1.0)) };
    if (have >> 12) as f64 != base {
        return Ok(Value::Number(-2.0));
    }
    if !(index >= 0.0 && index <= u32::MAX as f64) {
        return Ok(Value::Number(-4.0));
    }
    Ok(Value::Number(match st.page.sheet_edit(n, have, op, index as usize, &text) {
        Ok(()) => {
            // (the sheet is parsed again at the next style pass, not now)
            st.fx.sheets_changed = true;
            st.fx.dirty_style = true;
            0.0
        }
        Err(e) => e.code() as f64,
    }))
}

/// sheetDisabled(element[, value]) -> whether the sheet is disabled (after setting it)
fn n_sheet_disabled(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = node(rt, cx, arg(args, 0))?;
    let set = if args.len() > 1 { Some(rt.to_boolean(arg(args, 1))) } else { None };
    let mut st = cx.st.borrow_mut();
    // (a sheet just adopted or added has no slot until the sheets are synced)
    ensure_synced(&mut st);
    Ok(Value::Bool(st.page.sheet_disabled(n, set)))
}

/// cssSplit(text) -> the texts of its top-level rules (a block's rules, a constructed sheet's)
fn n_css_split(rt: &mut Runtime, _cx: &Cx, args: &[Value]) -> NRes {
    let text = rt.to_string_lossy(arg(args, 0));
    let list = rule_texts(&text);
    Ok(strings(rt, &list))
}

/// cssCheck(text) -> the rule's text if it is one rule `insertRule` takes, else an error code
fn n_css_check(rt: &mut Runtime, _cx: &Cx, args: &[Value]) -> NRes {
    let text = rt.to_string_lossy(arg(args, 0));
    Ok(match check_rule(&text) {
        Ok(t) => rt.string(&t),
        Err(e) => Value::Number(e.code() as f64),
    })
}

pub(crate) fn install(rt: &mut Runtime, n: Value, cx: &Rc<Cx>) {
    let table: &[(&str, u32, Native)] = &[
        ("sheetEpoch", 0, n_sheet_epoch),
        ("sheetBase", 1, n_sheet_base),
        ("sheetOwners", 1, n_sheet_owners),
        ("sheetRules", 2, n_sheet_rules),
        ("sheetEdit", 5, n_sheet_edit),
        ("sheetDisabled", 2, n_sheet_disabled),
        ("cssSplit", 1, n_css_split),
        ("cssCheck", 1, n_css_check),
    ];
    for &(name, arity, f) in table {
        def(rt, n, cx, name, arity, f);
    }
}
