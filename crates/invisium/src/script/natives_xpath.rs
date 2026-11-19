//! Natives for `document.evaluate` (`js/49_xpath.js`): parse an XPath 1.0 expression and
//! evaluate it against the document with the evaluator in `xpath.rs`.

use super::natives::{arg, def, node, wrap, Cx, NRes, Native};
use super::xpath::{Ctx, Eval, XError, XNode, XValue};
use super::xpath_parse;
use invisium_js::{Runtime, Value};
use std::collections::HashMap;
use std::rc::Rc;

/// xpathCheck(expr) → the namespace prefixes the expression uses (an array), or the reason it
/// is not a valid expression (a string).
fn n_check(rt: &mut Runtime, _cx: &Cx, args: &[Value]) -> NRes {
    let src = rt.to_string_lossy(arg(args, 0));
    match xpath_parse::parse(&src) {
        Ok(e) => {
            let mut ps = Vec::new();
            xpath_parse::prefixes(&e, &mut ps);
            let vals: Vec<Value> = ps.iter().map(|p| rt.string(p)).collect();
            Ok(rt.array(&vals))
        }
        Err(msg) => Ok(rt.string(&msg)),
    }
}

/// xpathEval(expr, contextNode, [prefix, uri, ...], attrName | null, want) → [kind, value]:
/// `want` 1, 2 or 3 converts the result to a number, string or boolean (XPath's own
/// conversions; the expression text is not rewritten for that). Kind 0
/// a number, 1 a string, 2 a boolean, 3 a node-set (an array of nodes in document order, an
/// attribute as [element, name]); -1 a syntax error, -2 a type error, -3 a namespace error,
/// -4 a bound was reached (value: the message). `attrName` makes the context that attribute
/// of the element.
fn n_eval(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let src = rt.to_string_lossy(arg(args, 0));
    let ctx_node = node(rt, cx, arg(args, 1))?;
    let mut ns = HashMap::new();
    let flat = arg(args, 2);
    if !matches!(flat, Value::Undefined | Value::Null) {
        let len_v = rt.get(flat, "length").unwrap_or(Value::Undefined);
        let len = (rt.to_number(len_v).max(0.0) as u32).min(512);
        let mut i = 0;
        while i + 1 < len {
            let p = rt.get(flat, &i.to_string()).unwrap_or(Value::Undefined);
            let u = rt.get(flat, &(i + 1).to_string()).unwrap_or(Value::Undefined);
            let (p, u) = (rt.to_string_lossy(p), rt.to_string_lossy(u));
            ns.insert(p, u);
            i += 2;
        }
    }
    let attr_name = match arg(args, 3) {
        Value::Null | Value::Undefined => None,
        v => Some(rt.to_string_lossy(v)),
    };
    let want = rt.to_number(arg(args, 4));
    let fail = |rt: &mut Runtime, kind: f64, msg: &str| {
        let m = rt.string(msg);
        Ok(rt.array(&[Value::Number(kind), m]))
    };
    let expr = match xpath_parse::parse(&src) {
        Ok(e) => e,
        Err(msg) => return fail(rt, -1.0, &msg),
    };
    let result = {
        let st = cx.st.borrow();
        let doc = &st.page.doc;
        let mut ev = Eval::new(doc, &ns, Some(st.wasm_stop.clone()));
        let start = match &attr_name {
            None => XNode::Node(ctx_node),
            Some(name) => {
                let at = doc.element(ctx_node).and_then(|e| e.attrs.iter().position(|a| crate::html::foreign::attr_name(e.ns, a.name.as_str()) == name.as_str()));
                match at {
                    Some(i) => XNode::Attr(ctx_node, i as u32),
                    None => XNode::Node(ctx_node),
                }
            }
        };
        let value = ev.eval(&expr, Ctx { node: start, pos: 1, size: 1 }).and_then(|v| {
            Ok(if want == 1.0 {
                XValue::Num(ev.num(v)?)
            } else if want == 2.0 {
                XValue::Str(ev.string(v)?)
            } else if want == 3.0 {
                XValue::Bool(ev.boolean(v))
            } else {
                v
            })
        });
        match value {
            // (attribute names are looked up now: the borrow of the document ends here)
            Ok(XValue::Nodes(v)) => Ok(Err(v
                .into_iter()
                .map(|x| match x {
                    XNode::Node(n) => (n, None),
                    XNode::Attr(o, i) => (o, ev.attr_qname(o, i).map(str::to_owned)),
                })
                .collect::<Vec<_>>())),
            Ok(v) => Ok(Ok(v)),
            Err(e) => Err(e),
        }
    };
    match result {
        Err(XError::Type(m)) => fail(rt, -2.0, &m),
        Err(XError::Namespace(m)) => fail(rt, -3.0, &m),
        Err(XError::Limit(m)) => fail(rt, -4.0, &m),
        Ok(Ok(v)) => {
            let (kind, val) = match v {
                XValue::Num(n) => (0.0, Value::Number(n)),
                XValue::Str(s) => (1.0, rt.string(&s)),
                XValue::Bool(b) => (2.0, Value::Bool(b)),
                XValue::Nodes(_) => unreachable!("node-sets are taken above"),
            };
            Ok(rt.array(&[Value::Number(kind), val]))
        }
        Ok(Err(nodes)) => {
            let mut items = Vec::with_capacity(nodes.len());
            for (n, attr) in nodes {
                let w = wrap(rt, cx, n);
                items.push(match attr {
                    None => w,
                    Some(name) => {
                        let s = rt.string(&name);
                        rt.array(&[w, s])
                    }
                });
            }
            let list = rt.array(&items);
            Ok(rt.array(&[Value::Number(3.0), list]))
        }
    }
}

/// xpathTreeGen() → a number that changes whenever a node is inserted into or removed from any
/// tree of the document (iterator results become invalid then).
fn n_tree_gen(_rt: &mut Runtime, cx: &Cx, _args: &[Value]) -> NRes {
    Ok(Value::Number(cx.st.borrow().page.doc.live.tree_gen as f64))
}

pub(crate) fn install(rt: &mut Runtime, n: Value, cx: &Rc<Cx>) {
    let table: &[(&str, u32, Native)] = &[("xpathCheck", 1, n_check), ("xpathEval", 5, n_eval), ("xpathTreeGen", 0, n_tree_gen)];
    for &(name, arity, f) in table {
        def(rt, n, cx, name, arity, f);
    }
}
