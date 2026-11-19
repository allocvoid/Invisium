//! Natives behind `getComputedStyle` (`js/20_element.js`): the resolved value of one property
//! (serialisers in `cssom*.rs`), the list of longhands, and the check `element.style` uses to
//! drop values the engine cannot parse.
//!
//! Cost: a read brings style and layout up to date only when the document changed since the
//! last forced pass (`Page::force_layout` is a no-op otherwise; style and layout are one pass
//! there), then finds the box through the cached node -> box index. Each property after that is
//! a hash lookup plus string formatting: no property walks the tree, except grid track lists
//! (the container's children) and insets (the ancestors up to the containing block).

use super::cssom::{resolve, Ctx, LONGHANDS};
use super::host::HostState;
use super::natives::{arg, def, node, Cx, NRes, Native};
use crate::css::properties::parse_declaration;
use crate::css::tokenizer::tokenize_value;
use crate::dom::{NodeId, DOCUMENT_NODE, NO_NODE};
use crate::layout::{BoxId, F_AFTER, F_BEFORE, F_POSITIONED, NO_BOX};
use crate::style::{ComputedStyle, Position};
use invisium_js::{Runtime, Value};
use std::rc::Rc;

/// The style a property is read from: the element's (or pseudo-element's) own, or, for an
/// element under `display: none` (which the cascade skips), its nearest styled ancestor's
/// inherited values. `None` for an element that is not in the document.
fn style_for(st: &HostState, n: NodeId, pseudo: u8) -> Option<Rc<ComputedStyle>> {
    let styles = &st.page.styles;
    let own = styles.id_of(n);
    if own != crate::style::NO_STYLE {
        let map = match pseudo {
            1 => Some(&styles.before),
            2 => Some(&styles.after),
            _ => None,
        };
        return Some(match map.and_then(|m| m.get(&n)) {
            Some(&id) => styles.rc(id),
            None if pseudo != 0 => Rc::new(ComputedStyle::inherit_from(&styles.rc(own))),
            None => styles.rc(own),
        });
    }
    let mut p = st.page.doc.parent(n);
    while p != NO_NODE && p != DOCUMENT_NODE {
        if let Some(ps) = styles.get(p) {
            return Some(Rc::new(ComputedStyle::inherit_from(ps)));
        }
        p = st.page.doc.parent(p);
    }
    None
}

/// The containing block's size for a box of `position`, and for absolute and fixed boxes the
/// box's border-box offset from the containing block's padding edge.
fn containing_block(st: &HostState, b: BoxId, position: Position) -> ((f32, f32), Option<(f32, f32)>) {
    let tree = &st.page.tree;
    let vp = st.page.viewport;
    let at = tree.abs_pos(b);
    if position == Position::Fixed {
        // fixed boxes are laid out as if the document were not scrolled
        return (vp, Some(at));
    }
    let padding_box = |id: BoxId| {
        let p = &tree.boxes[id as usize];
        let bw = st.page.styles.style(p.style).border_width;
        ((p.w - bw[1] - bw[3]).max(0.0), (p.h - bw[0] - bw[2]).max(0.0), p.pad, (bw[3], bw[0]))
    };
    let mut p = tree.boxes[b as usize].parent;
    if position == Position::Absolute {
        while p != NO_BOX {
            if tree.boxes[p as usize].flags & F_POSITIONED != 0 {
                let (w, h, _, (bl, bt)) = padding_box(p);
                let o = tree.abs_pos(p);
                return ((w, h), Some((at.0 - o.0 - bl, at.1 - o.1 - bt)));
            }
            p = tree.boxes[p as usize].parent;
        }
        return (vp, Some(at));
    }
    if p == NO_BOX {
        return (vp, None);
    }
    let (w, h, pad, _) = padding_box(p);
    (((w - pad[1] - pad[3]).max(0.0), (h - pad[0] - pad[2]).max(0.0)), None)
}

/// computed(element, property, pseudo) -> the resolved value ('' for unknown properties and
/// elements outside the document). `pseudo`: 0 none, 1 `::before`, 2 `::after`.
fn n_computed(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = node(rt, cx, arg(args, 0))?;
    let raw = rt.to_string_lossy(arg(args, 1));
    let prop = if raw.starts_with("--") { raw } else { raw.to_ascii_lowercase() };
    let pseudo = rt.to_number(arg(args, 2)) as u8;
    let out = {
        let mut st = cx.st.borrow_mut();
        let st = &mut *st;
        if st.page.force_layout(&mut st.fx) {
            st.box_index = None;
        }
        let mut b = if st.page.laid_out { st.box_of(n) } else { NO_BOX };
        if pseudo != 0 && b != NO_BOX {
            let flag = if pseudo == 1 { F_BEFORE } else { F_AFTER };
            let mut c = st.page.tree.boxes[b as usize].first_child;
            b = NO_BOX;
            while c != NO_BOX {
                if st.page.tree.boxes[c as usize].flags & flag != 0 {
                    b = c;
                    break;
                }
                c = st.page.tree.boxes[c as usize].next;
            }
        }
        match style_for(st, n, pseudo) {
            None => String::new(),
            Some(s) => {
                let st = &*st;
                let bx = if b != NO_BOX { st.page.tree.boxes.get(b as usize) } else { None };
                let (cb, abs) = if bx.is_some() { containing_block(st, b, s.position) } else { (st.page.viewport, None) };
                let ctx = Ctx {
                    s: &s,
                    bx,
                    tree: bx.map(|_| (&st.page.tree, b)),
                    len: st.page.styles.len_ctx(s.font_size),
                    cb,
                    abs,
                    registered: &st.page.styles.registered,
                };
                resolve(&prop, &ctx).unwrap_or_default()
            }
        }
    };
    Ok(rt.string(&out))
}

/// computedNames() -> the longhands a computed style lists, in order.
fn n_computed_names(rt: &mut Runtime, _cx: &Cx, _args: &[Value]) -> NRes {
    let vals: Vec<Value> = LONGHANDS.iter().map(|s| rt.string(s)).collect();
    Ok(rt.array(&vals))
}

/// cssValid(property, value) -> 1 valid, 0 the engine knows the property and cannot parse the
/// value (an inline style keeps its old value then, as in other browsers), 2 the engine does
/// not know the property (script decides from its list of names other browsers know).
fn n_css_valid(rt: &mut Runtime, _cx: &Cx, args: &[Value]) -> NRes {
    let name = rt.to_string_lossy(arg(args, 0));
    let value = rt.to_string_lossy(arg(args, 1));
    if name.starts_with("--") {
        return Ok(Value::Number(if value.trim().is_empty() { 0.0 } else { 1.0 }));
    }
    if crate::css::properties::prop_from_name(&name.to_ascii_lowercase()).is_none() {
        return Ok(Value::Number(2.0));
    }
    let toks = tokenize_value(&value);
    let mut out = Vec::new();
    parse_declaration(&name, &toks, &value, false, &|u: &str| Some(u.to_string()), &mut out);
    Ok(Value::Number(if out.is_empty() { 0.0 } else { 1.0 }))
}

pub(crate) fn install(rt: &mut Runtime, n: Value, cx: &Rc<Cx>) {
    let table: &[(&str, u32, Native)] = &[("computed", 3, n_computed), ("computedNames", 0, n_computed_names), ("cssValid", 2, n_css_valid)];
    for &(name, arity, f) in table {
        def(rt, n, cx, name, arity, f);
    }
}
