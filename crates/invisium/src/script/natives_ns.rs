//! Natives for element namespaces (inline SVG and MathML, and elements in no or an unknown
//! namespace): `namespaceURI`, `localName`, `prefix`, `tagName` and `createElementNS`. Names are
//! stored lower-case in the engine; `html/foreign.rs` holds the tables that give them their
//! standard spelling and `dom/names.rs` the names script wrote that the tables cannot give.

use super::natives::{arg, def, err, node, wrap, Cx, NRes, Native};
use crate::dom::NS_HTML;
use crate::html::foreign;
use invisium_js::{Runtime, Value};
use std::rc::Rc;

/// ns(el): 0 HTML, 1 SVG, 2 MathML, 3 none / unknown (non-elements: 0).
fn n_ns(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = node(rt, cx, arg(args, 0))?;
    let ns = cx.st.borrow().page.doc.ns(n);
    Ok(Value::Number(ns as f64))
}

/// nsUri(el): the element's namespace URI, or null.
fn n_ns_uri(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = node(rt, cx, arg(args, 0))?;
    let uri = cx.st.borrow().page.doc.ns_uri(n).map(str::to_owned);
    Ok(match uri {
        Some(u) => rt.string(&u),
        None => Value::Null,
    })
}

/// localName(el): `foreignObject`, `linearGradient`, or the name script wrote.
fn n_local_name(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = node(rt, cx, arg(args, 0))?;
    let name = cx.st.borrow().page.doc.local_name(n).to_owned();
    Ok(rt.string(&name))
}

/// prefix(el): the namespace prefix script gave, or null.
fn n_prefix(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = node(rt, cx, arg(args, 0))?;
    let p = cx.st.borrow().page.doc.prefix(n).map(str::to_owned);
    Ok(match p {
        Some(p) => rt.string(&p),
        None => Value::Null,
    })
}

/// tagName(el): the qualified name, upper-cased for HTML elements.
fn n_tag_name(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = node(rt, cx, arg(args, 0))?;
    let name = {
        let st = cx.st.borrow();
        let doc = &st.page.doc;
        let q = doc.qualified_name(n);
        if doc.ns(n) == NS_HTML {
            q.to_ascii_uppercase()
        } else {
            q
        }
    };
    Ok(rt.string(&name))
}

/// createElementNS(uri | null, qualifiedName).
fn n_create_element_ns(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let uri = match arg(args, 0) {
        Value::Null | Value::Undefined => None,
        v => Some(rt.to_string_lossy(v)).filter(|s| !s.is_empty()),
    };
    let name = rt.to_string_lossy(arg(args, 1));
    let (prefix, local) = match name.split_once(':') {
        Some((p, l)) => (Some(p), l),
        None => (None, name.as_str()),
    };
    let bad = |s: &str| s.is_empty() || s.contains(':') || s.chars().any(|c| c.is_whitespace() || matches!(c, '<' | '>' | '/' | '=' | '"' | '\'' | '\0'));
    if bad(local) || prefix.map_or(false, bad) {
        return Err(err(rt, "Error", "InvalidCharacterError: invalid element name"));
    }
    if prefix.is_some() && uri.is_none() {
        return Err(err(rt, "Error", "NamespaceError: a prefix needs a namespace"));
    }
    let ns = foreign::ns_of_uri(uri.as_deref());
    let id = cx.st.borrow_mut().page.doc.create_element_ns(ns, uri.as_deref(), prefix, local);
    Ok(wrap(rt, cx, id))
}

pub(crate) fn install(rt: &mut Runtime, n: Value, cx: &Rc<Cx>) {
    let table: &[(&str, u32, Native)] = &[
        ("ns", 1, n_ns),
        ("nsUri", 1, n_ns_uri),
        ("localName", 1, n_local_name),
        ("prefix", 1, n_prefix),
        ("tagName", 1, n_tag_name),
        ("createElementNS", 2, n_create_element_ns),
    ];
    for &(name, arity, f) in table {
        def(rt, n, cx, name, arity, f);
    }
}
