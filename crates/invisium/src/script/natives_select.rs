//! Ranges and the document's selection as script sees them (`js/45_select.js`): every
//! `Range` is a live range of the document (`dom/live.rs`), the selection is one of them
//! (`page_select.rs`). Offsets of character data are UTF-16 code units.
//!
//! Nothing here reads or writes the clipboard.

use super::natives::{arg, def, node, wrap, Cx, NRes, Native};
use crate::dom::live::Point;
use crate::dom::NO_NODE;
use crate::page::select::compare_points;
use invisium_js::{Runtime, Value};
use std::cmp::Ordering;
use std::rc::Rc;

fn num(rt: &mut Runtime, v: Value) -> u32 {
    let n = rt.to_number(v);
    if n.is_finite() && n > 0.0 {
        n.min(u32::MAX as f64) as u32
    } else {
        0
    }
}

/// A live range id from script (`None` for a negative number: no range).
fn id_of(rt: &mut Runtime, v: Value) -> Option<u32> {
    let n = rt.to_number(v);
    (n.is_finite() && n >= 0.0).then_some(n as u32)
}

/// rangeNew() -> id of a new live range collapsed at (document, 0), or -1 when too many are
/// alive (script collects and tries again, then throws)
fn n_range_new(_rt: &mut Runtime, cx: &Cx, _args: &[Value]) -> NRes {
    let id = cx.st.borrow_mut().page.script_range_new();
    Ok(Value::Number(id.map_or(-1.0, |id| id as f64)))
}

/// rangeGcCount() -> how many collections the engine has run (a reclaim that found nothing
/// may be tried again once another one ran)
fn n_range_gc_count(rt: &mut Runtime, cx: &Cx, _args: &[Value]) -> NRes {
    let n = rt.gc_count();
    let mut st = cx.st.borrow_mut();
    let seen = &mut st.page.sel.gc_seen;
    *seen = Some((seen.map_or(n, |s| s.0), n));
    Ok(Value::Number(n as f64))
}

/// rangeCollect(): collect garbage now (the Range objects script dropped are found dead)
fn n_range_collect(rt: &mut Runtime, cx: &Cx, _args: &[Value]) -> NRes {
    cx.st.borrow_mut().page.sel.forced_gcs += 1;
    rt.gc();
    Ok(Value::Undefined)
}

/// rangeFree(id): a Range object was collected
fn n_range_free(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    if let Some(id) = id_of(rt, arg(args, 0)) {
        cx.st.borrow_mut().page.script_range_free(id);
    }
    Ok(Value::Undefined)
}

/// rangeHold(id): one more Range object stands for live range `id`
fn n_range_hold(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    if let Some(id) = id_of(rt, arg(args, 0)) {
        cx.st.borrow_mut().page.script_range_hold(id);
    }
    Ok(Value::Undefined)
}

/// rangeGet(id) -> [startContainer, startOffset, endContainer, endOffset]
fn n_range_get(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let id = id_of(rt, arg(args, 0));
    let (s, e) = {
        let st = cx.st.borrow();
        match id.and_then(|id| st.page.doc.live.get(id)) {
            Some(slot) => (slot.start, slot.end),
            None => (Point::new(0, 0), Point::new(0, 0)),
        }
    };
    let sc = wrap(rt, cx, s.node);
    let ec = wrap(rt, cx, e.node);
    Ok(rt.array(&[sc, Value::Number(s.off as f64), ec, Value::Number(e.off as f64)]))
}

/// rangeSet(id, sc, so, ec, eo) -> whether that range is the selection's (checks are the
/// script's: the nodes exist, the offsets fit)
fn n_range_set(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let id = id_of(rt, arg(args, 0));
    let sc = node(rt, cx, arg(args, 1))?;
    let so = num(rt, arg(args, 2));
    let ec = node(rt, cx, arg(args, 3))?;
    let eo = num(rt, arg(args, 4));
    let mut st = cx.st.borrow_mut();
    let Some(id) = id else { return Ok(Value::Bool(false)) };
    let (so, eo) = (so.min(st.page.doc.node_len(sc)), eo.min(st.page.doc.node_len(ec)));
    st.page.doc.live.set(id, Point::new(sc, so), Point::new(ec, eo));
    let is_sel = st.page.sel.slot == Some(id);
    if is_sel {
        st.page.dirty_paint = true;
        st.fx.dirty_paint = true;
    }
    Ok(Value::Bool(is_sel))
}

/// cmpPoints(a, ao, b, bo) -> -1, 0, 1, or null when they are in different trees
fn n_cmp_points(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let a = node(rt, cx, arg(args, 0))?;
    let ao = num(rt, arg(args, 1));
    let b = node(rt, cx, arg(args, 2))?;
    let bo = num(rt, arg(args, 3));
    let st = cx.st.borrow();
    Ok(match compare_points(&st.page.doc, Point::new(a, ao), Point::new(b, bo)) {
        Some(Ordering::Less) => Value::Number(-1.0),
        Some(Ordering::Equal) => Value::Number(0.0),
        Some(Ordering::Greater) => Value::Number(1.0),
        None => Value::Null,
    })
}

/// nodeLen(node) -> its length as a boundary point counts it
fn n_node_len(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = node(rt, cx, arg(args, 0))?;
    Ok(Value::Number(cx.st.borrow().page.doc.node_len(n) as f64))
}

/// nodeIndex(node) -> its index among its parent's children
fn n_node_index(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = node(rt, cx, arg(args, 0))?;
    Ok(Value::Number(cx.st.borrow().page.doc.index_of(n) as f64))
}

/// selInfo() -> [id of the selection's range or -1, backward]
fn n_sel_info(rt: &mut Runtime, cx: &Cx, _args: &[Value]) -> NRes {
    let (id, backward) = {
        let st = cx.st.borrow();
        (st.page.sel.slot.filter(|&i| st.page.doc.live.get(i).is_some()), st.page.sel.backward)
    };
    Ok(rt.array(&[Value::Number(id.map_or(-1.0, |i| i as f64)), Value::Bool(backward)]))
}

/// selUse(id or -1, backward): the selection's range becomes that one (or none)
fn n_sel_use(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let id = id_of(rt, arg(args, 0));
    let backward = rt.to_boolean(arg(args, 1));
    let mut st = cx.st.borrow_mut();
    st.page.sel_use_slot(id, backward);
    // script fires `selectionchange` for what it does itself
    st.page.sel.change_due = false;
    st.fx.dirty_paint = true;
    Ok(Value::Undefined)
}

/// selText() -> the selection's text as it would be copied
fn n_sel_text(rt: &mut Runtime, cx: &Cx, _args: &[Value]) -> NRes {
    let text = {
        let mut st = cx.st.borrow_mut();
        let st = &mut *st;
        // what is copied is what layout shows: lay out what script changed first
        if st.page.force_layout(&mut st.fx) {
            st.box_index = None;
        }
        st.page.selection_text()
    };
    Ok(rt.string(&text))
}

/// rangeText(id) -> `Range.toString()`
fn n_range_text(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let id = id_of(rt, arg(args, 0));
    let text = {
        let st = cx.st.borrow();
        match id.and_then(|id| st.page.doc.live.get(id)) {
            Some(s) => crate::page::select::text::raw_text(&st.page.doc, s.start, s.end),
            None => String::new(),
        }
    };
    Ok(rt.string(&text))
}

/// rangeRects(id) -> [x, y, w, h, x, y, w, h, ...] in viewport coordinates
fn n_range_rects(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let id = id_of(rt, arg(args, 0));
    let rects = {
        let mut st = cx.st.borrow_mut();
        let st = &mut *st;
        if st.page.force_layout(&mut st.fx) {
            st.box_index = None;
        }
        match id.and_then(|id| st.page.doc.live.get(id)).map(|s| (s.start, s.end)) {
            Some((s, e)) => st.page.range_rects(s, e),
            None => Vec::new(),
        }
    };
    let vals: Vec<Value> = rects.iter().flatten().map(|&v| Value::Number(v as f64)).collect();
    Ok(rt.array(&vals))
}

/// liveSplit(old, new, at): `splitText` moves the points past `at` into the new node
fn n_live_split(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let old = node(rt, cx, arg(args, 0))?;
    let new = node(rt, cx, arg(args, 1))?;
    let at = num(rt, arg(args, 2));
    if old != NO_NODE && new != NO_NODE {
        cx.st.borrow_mut().page.doc.live_split(old, new, at);
    }
    Ok(Value::Undefined)
}

pub(crate) fn install(rt: &mut Runtime, n: Value, cx: &Rc<Cx>) {
    let table: &[(&str, u32, Native)] = &[
        ("rangeNew", 0, n_range_new),
        ("rangeFree", 1, n_range_free),
        ("rangeCollect", 0, n_range_collect),
        ("rangeGcCount", 0, n_range_gc_count),
        ("rangeHold", 1, n_range_hold),
        ("rangeGet", 1, n_range_get),
        ("rangeSet", 5, n_range_set),
        ("cmpPoints", 4, n_cmp_points),
        ("nodeLen", 1, n_node_len),
        ("nodeIndex", 1, n_node_index),
        ("selInfo", 0, n_sel_info),
        ("selUse", 2, n_sel_use),
        ("selText", 0, n_sel_text),
        ("rangeText", 1, n_range_text),
        ("rangeRects", 1, n_range_rects),
        ("liveSplit", 3, n_live_split),
    ];
    for &(name, arity, f) in table {
        def(rt, n, cx, name, arity, f);
    }
}
