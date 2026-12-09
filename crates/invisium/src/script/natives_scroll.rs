//! Scroll containers as script sees them (`scrollTop` / `scrollLeft`, `scrollTo` / `scrollBy`
//! / `scroll`, `scrollIntoView`, `focus()` bringing the element into view: `js/20_element.js`)
//! over the positions of `page_scroll.rs`. The viewport keeps `scrollTo` in natives_env.rs.

use super::host::HostState;
use super::natives::{arg, def, node, Cx, NRes, Native};
use crate::layout::NO_BOX;
use invisium_js::{Runtime, Value};
use std::rc::Rc;

fn ensure_layout(st: &mut HostState) {
    if st.page.force_layout(&mut st.fx) {
        st.box_index = None;
    }
}

/// The element's box if it is a scroll container the page scrolls.
fn container(st: &mut HostState, n: crate::dom::NodeId) -> crate::layout::BoxId {
    ensure_layout(st);
    if !st.page.laid_out {
        return NO_BOX;
    }
    let b = st.box_of(n);
    if b != NO_BOX && st.page.scroller_node(b) == n {
        b
    } else {
        NO_BOX
    }
}

/// scrollPos(el) -> [x, y, is a scroll container]
fn n_scroll_pos(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = node(rt, cx, arg(args, 0))?;
    let (x, y, is) = {
        let mut st = cx.st.borrow_mut();
        let b = container(&mut st, n);
        let (x, y) = st.page.inner_pos(n);
        (x, y, b != NO_BOX)
    };
    Ok(rt.array(&[Value::Number(x as f64), Value::Number(y as f64), Value::Bool(is)]))
}

fn num(rt: &mut Runtime, v: Value) -> f32 {
    let x = rt.to_number(v);
    if x.is_finite() {
        x.clamp(-1.0e9, 1.0e9) as f32
    } else {
        0.0
    }
}

/// scrollSet(el, x, y, behavior) -> whether it scrolls (behavior: 0 auto, 1 instant, 2 smooth)
fn n_scroll_set(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = node(rt, cx, arg(args, 0))?;
    let (x, y) = (num(rt, arg(args, 1)), num(rt, arg(args, 2)));
    let behavior = num(rt, arg(args, 3)) as u8;
    let mut st = cx.st.borrow_mut();
    let b = container(&mut st, n);
    Ok(Value::Bool(b != NO_BOX && st.page.script_scroll(n, b, x, y, behavior)))
}

/// scrollInto(el, block, inline, behavior): scroll the containers around it, then the
/// viewport (block / inline: 0 start, 1 center, 2 end, 3 nearest)
fn n_scroll_into(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = node(rt, cx, arg(args, 0))?;
    let block = num(rt, arg(args, 1)).clamp(0.0, 3.0) as u8;
    let inline = num(rt, arg(args, 2)).clamp(0.0, 3.0) as u8;
    let behavior = num(rt, arg(args, 3)).clamp(0.0, 2.0) as u8;
    let mut st = cx.st.borrow_mut();
    ensure_layout(&mut st);
    if !st.page.laid_out {
        return Ok(Value::Undefined);
    }
    let b = st.box_of(n);
    if let Some(to) = st.page.scroll_into_view(b, block, inline, behavior) {
        // the viewport as `scrollTo` moves it (natives_env.rs), gliding when asked
        let before = st.page.scroll;
        let now = st.page.script_scroll_doc(to.0, to.1, behavior);
        if now != before {
            st.fx.scroll_to = Some(now);
        }
    }
    Ok(Value::Undefined)
}

/// wheelListen(passive): a `wheel` / `mousewheel` listener was added somewhere in the page
/// (never forgotten: the window then always lets the page see the wheel first)
fn n_wheel_listen(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let passive = rt.to_boolean(arg(args, 0));
    cx.st.borrow_mut().page.inner.wheel_listened(passive);
    Ok(Value::Undefined)
}

/// keyListen(): a `keydown` / `keypress` listener that may cancel was added (never forgotten:
/// scrolling keys then go through the page first, `page_keys.rs`)
fn n_key_listen(_rt: &mut Runtime, cx: &Cx, _args: &[Value]) -> NRes {
    cx.st.borrow_mut().page.inner.keys_cancel = true;
    Ok(Value::Undefined)
}

pub(crate) fn install(rt: &mut Runtime, n: Value, cx: &Rc<Cx>) {
    let table: &[(&str, u32, Native)] = &[
        ("scrollPos", 1, n_scroll_pos),
        ("scrollSet", 4, n_scroll_set),
        ("scrollInto", 4, n_scroll_into),
        ("wheelListen", 1, n_wheel_listen),
        ("keyListen", 0, n_key_listen),
    ];
    for &(name, arity, f) in table {
        def(rt, n, cx, name, arity, f);
    }
}
