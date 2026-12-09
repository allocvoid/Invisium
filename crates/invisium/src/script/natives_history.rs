//! `history.pushState` / `replaceState` and `location.hash` (see `page_history.rs`).

use super::natives::{arg, def, Cx, NRes, Native};
use crate::page::history::may_rewrite;
use invisium_js::{Runtime, Value};
use std::rc::Rc;

/// histPush(url or null, replace): the document's address changes without a load, as a new
/// entry or the current one. Returns the entry's number, or -1 if the address may not be used
/// (another origin: the caller throws `SecurityError`).
fn n_hist_push(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let url = arg(args, 0);
    let replace = rt.to_boolean(arg(args, 1));
    let mut st = cx.st.borrow_mut();
    let url = if matches!(url, Value::Undefined | Value::Null) {
        st.page.url.clone()
    } else {
        let reference = rt.to_string_lossy(url);
        match st.resolve(&reference) {
            Some(u) => u,
            None => return Ok(Value::Number(-1.0)),
        }
    };
    if !may_rewrite(&st.page.url, &url) {
        return Ok(Value::Number(-1.0));
    }
    Ok(Value::Number(st.page.record_same_doc(url, replace) as f64))
}

/// fragmentNav(url): `location.hash` and the like. True if it was a fragment navigation of
/// this document (a new entry; the target is scrolled to once script returns); false if the
/// caller has to navigate.
fn n_fragment_nav(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let reference = rt.to_string_lossy(arg(args, 0));
    let mut st = cx.st.borrow_mut();
    let Some(url) = st.resolve(&reference) else { return Ok(Value::Bool(false)) };
    let doc = st.page.url.clone();
    let strip = |u: &str| u.split('#').next().unwrap_or("").to_string();
    if !url.contains('#') || strip(&url) != strip(&doc) || !may_rewrite(&doc, &url) {
        return Ok(Value::Bool(false));
    }
    st.page.record_same_doc(url.clone(), url == doc);
    st.page.hist.frag_due = true;
    Ok(Value::Bool(true))
}

/// histCur(): the entry the document is at.
fn n_hist_cur(_rt: &mut Runtime, cx: &Cx, _args: &[Value]) -> NRes {
    Ok(Value::Number(cx.st.borrow().page.history_entry() as f64))
}

/// histLen(): entries this document made, the one it was loaded in included.
fn n_hist_len(_rt: &mut Runtime, cx: &Cx, _args: &[Value]) -> NRes {
    Ok(Value::Number(cx.st.borrow().page.history_length() as f64))
}

/// histGo(n): ask the window to move `n` entries; one request at a time.
fn n_hist_go(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = rt.to_number(arg(args, 0));
    let n = if n.is_finite() { n.trunc().clamp(i32::MIN as f64, i32::MAX as f64) as i32 } else { 0 };
    let mut st = cx.st.borrow_mut();
    if n != 0 && st.page.hist.go.is_none() {
        st.page.hist.go = Some(n);
    }
    Ok(Value::Undefined)
}

pub(crate) fn install(rt: &mut Runtime, n: Value, cx: &Rc<Cx>) {
    let table: &[(&str, u32, Native)] = &[("histPush", 2, n_hist_push), ("fragmentNav", 1, n_fragment_nav), ("histCur", 0, n_hist_cur), ("histLen", 0, n_hist_len), ("histGo", 1, n_hist_go)];
    for &(name, arity, f) in table {
        def(rt, n, cx, name, arity, f);
    }
}
