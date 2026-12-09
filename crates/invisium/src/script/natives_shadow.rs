//! Natives for shadow trees, slots and custom-element states (the classes are in `43_shadow.js`).

use super::natives::{arg, def, err, node, wrap, Cx, NRes, Native};
use crate::dom::{NodeId, DOCUMENT_NODE};
use invisium_js::{Runtime, Value};
use std::rc::Rc;

fn wrap_list(rt: &mut Runtime, cx: &Cx, ids: &[NodeId]) -> Value {
    let vals: Vec<Value> = ids.iter().map(|&n| wrap(rt, cx, n)).collect();
    rt.array(&vals)
}

/// attachShadow(host, closed, delegatesFocus) -> the shadow root
fn n_attach_shadow(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let host = node(rt, cx, arg(args, 0))?;
    let closed = rt.to_boolean(arg(args, 1));
    let focus = rt.to_boolean(arg(args, 2));
    let root = {
        let mut st = cx.st.borrow_mut();
        match st.page.doc.can_attach_shadow(host) {
            Err(name) => Err(name),
            Ok(()) => {
                let root = st.page.doc.attach_shadow(host, closed, focus);
                if st.page.doc.is_connected(host) {
                    // the host now shows its (empty) shadow tree instead of its children
                    st.tree_changed();
                    st.fx.dirty_layout = true;
                }
                Ok(root)
            }
        }
    };
    match root {
        Ok(r) => Ok(wrap(rt, cx, r)),
        Err(name) => {
            let msg = if name == "NotSupportedError" { "This element does not support attachShadow, or already has a shadow root" } else { "attachShadow failed" };
            Err(err(rt, "Error", &format!("{name}: {msg}")))
        }
    }
}

/// shadowRoot(host) -> the root, open or closed (script hides closed ones itself), or null
fn n_shadow_root(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let host = node(rt, cx, arg(args, 0))?;
    let r = cx.st.borrow().page.doc.shadow_root(host);
    Ok(wrap(rt, cx, r))
}

/// shadowInfo(node) -> [host, closed, delegatesFocus] for a shadow root, else null
fn n_shadow_info(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = node(rt, cx, arg(args, 0))?;
    let info = cx.st.borrow().page.doc.shadow.info.get(&n).copied();
    Ok(match info {
        None => Value::Null,
        Some(i) => {
            let h = wrap(rt, cx, i.host);
            rt.array(&[h, Value::Bool(i.closed), Value::Bool(i.delegates_focus)])
        }
    })
}

/// root(node) -> the root of the node's tree (a shadow root, the document, or a detached top)
fn n_root(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = node(rt, cx, arg(args, 0))?;
    let r = cx.st.borrow().page.doc.tree_root(n);
    Ok(wrap(rt, cx, r))
}

/// assigned(slot) -> the nodes assigned to the slot
fn n_assigned(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = node(rt, cx, arg(args, 0))?;
    let ids = cx.st.borrow().page.doc.assigned_nodes(n);
    Ok(wrap_list(rt, cx, &ids))
}

/// assignedSlot(node) -> the slot the node is assigned to, or null
fn n_assigned_slot(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = node(rt, cx, arg(args, 0))?;
    let s = cx.st.borrow().page.doc.assigned_slot(n);
    Ok(wrap(rt, cx, s))
}

/// ceDefined(element): its custom-element definition ran (`:defined` matches from now on)
fn n_ce_defined(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = node(rt, cx, arg(args, 0))?;
    let mut st = cx.st.borrow_mut();
    if st.page.doc.shadow.defined.insert(n) {
        st.page.doc.changes.note_state(n);
        if st.page.doc.is_connected(n) {
            st.fx.dirty_style = true;
        }
    }
    Ok(Value::Undefined)
}

/// adopt(treeRoot, [holder <style> elements]): the constructed sheets a document or shadow
/// root adopted, in order
fn n_adopt(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let scope = node(rt, cx, arg(args, 0))?;
    let list = arg(args, 1);
    let len = rt.get(list, "length").map(|v| rt.to_number(v)).unwrap_or(0.0).max(0.0) as usize;
    let mut holders = Vec::with_capacity(len.min(256));
    for i in 0..len.min(256) {
        let v = rt.get_index(list, i as u32).unwrap_or(Value::Undefined);
        holders.push(node(rt, cx, v)?);
    }
    let mut st = cx.st.borrow_mut();
    let ok = scope == DOCUMENT_NODE || st.page.doc.is_shadow_root(scope);
    if ok {
        if holders.is_empty() {
            st.page.doc.shadow.adopted.remove(&scope);
        } else {
            st.page.doc.shadow.adopted.insert(scope, holders);
        }
        st.fx.sheets_changed = true;
        st.page.cssom.epoch += 1;
        st.fx.dirty_style = true;
    }
    Ok(Value::Undefined)
}

/// adoptedChanged(holder): a constructed sheet's text changed
fn n_adopted_changed(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = node(rt, cx, arg(args, 0))?;
    let mut st = cx.st.borrow_mut();
    if st.page.doc.shadow.adopted.values().any(|l| l.contains(&n)) {
        st.fx.sheets_changed = true;
        st.page.cssom.epoch += 1;
        st.fx.dirty_style = true;
    }
    Ok(Value::Undefined)
}

/// byTagDeep(name): connected elements with this tag, shadow trees included, in shadow-including
/// tree order (`customElements.define` upgrades these)
fn n_by_tag_deep(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let name = rt.to_string_lossy(arg(args, 0));
    let ids: Vec<NodeId> = {
        let st = cx.st.borrow();
        let doc = &st.page.doc;
        let tag = crate::atom::Atom::lower(&name);
        doc.shadow_including_descendants(DOCUMENT_NODE).into_iter().filter(|&n| doc.tag(n) == tag).collect()
    };
    Ok(wrap_list(rt, cx, &ids))
}

pub(crate) fn install(rt: &mut Runtime, n: Value, cx: &Rc<Cx>) {
    let table: &[(&str, u32, Native)] = &[
        ("attachShadow", 3, n_attach_shadow),
        ("shadowRoot", 1, n_shadow_root),
        ("shadowInfo", 1, n_shadow_info),
        ("root", 1, n_root),
        ("assigned", 1, n_assigned),
        ("assignedSlot", 1, n_assigned_slot),
        ("ceDefined", 1, n_ce_defined),
        ("adopt", 2, n_adopt),
        ("adoptedChanged", 1, n_adopted_changed),
        ("byTagDeep", 1, n_by_tag_deep),
    ];
    for &(name, arity, f) in table {
        def(rt, n, cx, name, arity, f);
    }
}
