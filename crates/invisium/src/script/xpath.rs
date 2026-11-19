//! An XPath 1.0 evaluator over the engine's DOM (`document.evaluate`; the script side is
//! `js/49_xpath.js`, the natives `natives_xpath.rs`, the parser `xpath_parse.rs`).
//!
//! The data model: the engine's nodes (doctypes are left out, as the standard's model has
//! none), plus attribute nodes named by their element and index. Name tests follow the HTML
//! standard's rule for HTML documents: an unprefixed name matches HTML elements whatever its
//! case, and elements in other namespaces only through a prefix; `*` matches every element.
//!
//! Bounds against hostile expressions: work (nodes visited, characters made) is counted against
//! [`MAX_WORK`], a node-set holds at most [`MAX_NODES`] nodes and a string at most
//! [`MAX_STRING`] bytes. Going past any of them ends the evaluation with an error.

use super::xpath_parse::{Axis, Expr, Op, Step, Test};
use crate::dom::{Document, NodeData, NodeId, NO_NODE, NS_HTML};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub(crate) const MAX_WORK: u64 = 30_000_000;
pub(crate) const MAX_NODES: usize = 1 << 20;
pub(crate) const MAX_STRING: usize = 16 << 20;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum XNode {
    Node(NodeId),
    /// an element's attribute (index into its list)
    Attr(NodeId, u32),
}

#[derive(Debug)]
pub(crate) enum XValue {
    Nodes(Vec<XNode>),
    Str(String),
    Num(f64),
    Bool(bool),
}

#[derive(Debug)]
pub(crate) enum XError {
    /// a value of the wrong type (`TypeError`)
    Type(String),
    /// a prefix with no namespace (`NamespaceError`)
    Namespace(String),
    /// one of the bounds above
    Limit(String),
}

type R<T> = Result<T, XError>;

#[derive(Clone, Copy)]
pub(crate) struct Ctx {
    pub node: XNode,
    pub pos: usize,
    pub size: usize,
}

pub(crate) struct Eval<'a> {
    pub doc: &'a Document,
    /// prefix -> namespace URI (resolved by the caller)
    pub ns: &'a HashMap<String, String>,
    work: u64,
    /// document-order keys, made on demand per tree (`u32::MAX`: not yet)
    order: Vec<u32>,
    next_order: u32,
    /// the page's stop request (`StopHandle`), looked at as work is counted
    stop: Option<Arc<AtomicBool>>,
}

/// Work counted between two looks at the stop request.
const STOP_EVERY: u64 = 1 << 14;

const XLINK: &str = "http://www.w3.org/1999/xlink";
const XML: &str = "http://www.w3.org/XML/1998/namespace";
const XMLNS: &str = "http://www.w3.org/2000/xmlns/";

impl<'a> Eval<'a> {
    /// `stop`: the flag a stop of the page raises (the script interrupt cannot reach a native).
    pub(crate) fn new(doc: &'a Document, ns: &'a HashMap<String, String>, stop: Option<Arc<AtomicBool>>) -> Eval<'a> {
        Eval { doc, ns, work: 0, order: Vec::new(), next_order: 0, stop }
    }

    /// Count `n` units of work: past `MAX_WORK`, or when the page is being stopped, the
    /// evaluation ends with an error. Every node visited, every evaluation step and every 64
    /// bytes of string made or scanned are counted (strings through [`Eval::charge`]).
    pub(super) fn tick(&mut self, n: u64) -> R<()> {
        let before = self.work;
        self.work = self.work.saturating_add(n);
        if self.work > MAX_WORK {
            return Err(XError::Limit("XPath evaluation too costly".into()));
        }
        if before / STOP_EVERY != self.work / STOP_EVERY {
            if let Some(s) = &self.stop {
                if s.load(Ordering::Relaxed) {
                    return Err(XError::Limit("XPath evaluation stopped".into()));
                }
            }
        }
        Ok(())
    }

    /// Count the work of making, copying or scanning `len` bytes of string.
    pub(super) fn charge(&mut self, len: usize) -> R<()> {
        if len > MAX_STRING {
            return Err(XError::Limit("XPath string too long".into()));
        }
        self.tick(len as u64 / 64 + 1)
    }

    /// `s` copied, its length counted.
    pub(super) fn copied(&mut self, s: &str) -> R<String> {
        self.charge(s.len())?;
        Ok(s.to_string())
    }

    // ───────── the data model ─────────

    /// An element in the XPath sense (not a fragment or shadow root, whose tags start with `#`).
    pub(super) fn is_element(&self, n: NodeId) -> bool {
        matches!(&self.doc.nodes[n as usize].data, NodeData::Element(e) if !e.tag.as_str().starts_with('#'))
    }
    fn is_doctype(&self, n: NodeId) -> bool {
        matches!(self.doc.nodes[n as usize].data, NodeData::Doctype)
    }
    fn can_have_children(&self, n: NodeId) -> bool {
        matches!(self.doc.nodes[n as usize].data, NodeData::Element(_) | NodeData::Document)
    }

    /// The attribute's name as the page wrote it (SVG's `viewBox`, `xlink:href`).
    pub(super) fn attr_qname(&self, owner: NodeId, i: u32) -> Option<&'a str> {
        let e = self.doc.element(owner)?;
        let at = e.attrs.get(i as usize)?;
        Some(crate::html::foreign::attr_name(e.ns, at.name.as_str()))
    }
    fn attr_value(&self, owner: NodeId, i: u32) -> &'a str {
        self.doc.element(owner).and_then(|e| e.attrs.get(i as usize)).map_or("", |a| &*a.value)
    }

    pub(crate) fn root_of(&self, x: XNode) -> NodeId {
        let mut n = match x {
            XNode::Node(n) | XNode::Attr(n, _) => n,
        };
        // (bounded by the number of nodes, whatever the links say)
        for _ in 0..self.doc.nodes.len() {
            let p = self.doc.parent(n);
            if p == NO_NODE {
                break;
            }
            n = p;
        }
        n
    }

    fn order_of(&mut self, n: NodeId) -> R<u32> {
        if self.order.is_empty() {
            self.order = vec![u32::MAX; self.doc.nodes.len()];
        }
        if self.order[n as usize] == u32::MAX {
            let root = self.root_of(XNode::Node(n));
            let mut count = 1u64;
            self.order[root as usize] = self.next_order;
            self.next_order += 1;
            for d in self.doc.descendants(root) {
                self.order[d as usize] = self.next_order;
                self.next_order += 1;
                count += 1;
            }
            self.tick(count)?;
        }
        Ok(self.order[n as usize])
    }

    fn key(&mut self, x: XNode) -> R<(u32, u32)> {
        Ok(match x {
            XNode::Node(n) => (self.order_of(n)?, 0),
            XNode::Attr(o, i) => (self.order_of(o)?, i + 1),
        })
    }

    /// Sort into document order and drop duplicates.
    pub(crate) fn sort(&mut self, v: &mut Vec<XNode>) -> R<()> {
        if v.len() < 2 {
            return Ok(());
        }
        let mut keyed = Vec::with_capacity(v.len());
        for &x in v.iter() {
            keyed.push((self.key(x)?, x));
        }
        keyed.sort_unstable_by_key(|k| k.0);
        keyed.dedup_by_key(|k| k.0);
        v.clear();
        v.extend(keyed.into_iter().map(|k| k.1));
        Ok(())
    }

    pub(crate) fn string_of(&mut self, x: XNode) -> R<String> {
        match x {
            XNode::Attr(o, i) => {
                let v = self.attr_value(o, i);
                self.copied(v)
            }
            XNode::Node(n) => match &self.doc.nodes[n as usize].data {
                NodeData::Text(t) | NodeData::Comment(t) => self.copied(t),
                NodeData::Doctype => self.copied(""),
                _ => {
                    let mut out = String::new();
                    let doc = self.doc;
                    for d in doc.descendants(n) {
                        self.tick(1)?;
                        if let Some(t) = doc.text(d) {
                            self.charge(t.len())?;
                            out.push_str(t);
                            if out.len() > MAX_STRING {
                                return Err(XError::Limit("XPath string too long".into()));
                            }
                        }
                    }
                    Ok(out)
                }
            },
        }
    }

    // ───────── node tests and axes ─────────

    fn uri_of(&self, prefix: &str) -> R<&'a str> {
        self.ns.get(prefix).map(String::as_str).ok_or_else(|| XError::Namespace(format!("no namespace for prefix '{prefix}'")))
    }

    fn matches(&self, x: XNode, test: &Test, attr_axis: bool) -> R<bool> {
        let (prefix, local) = match test {
            Test::Node => return Ok(true),
            Test::Text => return Ok(matches!(x, XNode::Node(n) if self.doc.text(n).is_some())),
            Test::Comment => return Ok(matches!(x, XNode::Node(n) if matches!(self.doc.nodes[n as usize].data, NodeData::Comment(_)))),
            Test::Pi => return Ok(false),
            Test::Name { prefix, local } => (prefix.as_deref(), local.as_deref()),
        };
        match x {
            XNode::Attr(o, i) if attr_axis => {
                let Some(q) = self.attr_qname(o, i) else { return Ok(false) };
                let (ap, al) = match q.split_once(':') {
                    Some((p, l)) => (Some(p), l),
                    None => (None, q),
                };
                match prefix {
                    None => Ok(local.map_or(true, |l| {
                        ap.is_none() && if self.doc.ns(o) == NS_HTML { al.eq_ignore_ascii_case(l) } else { al == l }
                    })),
                    Some(p) => {
                        let uri = self.uri_of(p)?;
                        let have = match ap {
                            Some("xlink") => XLINK,
                            Some("xml") => XML,
                            Some("xmlns") => XMLNS,
                            _ => return Ok(false),
                        };
                        Ok(have == uri && local.map_or(true, |l| l == al))
                    }
                }
            }
            XNode::Node(n) if !attr_axis && self.is_element(n) => match prefix {
                None => Ok(match local {
                    None => true,
                    Some(l) if self.doc.ns(n) == NS_HTML => self.doc.local_name(n).eq_ignore_ascii_case(l),
                    Some(l) => self.doc.ns_uri(n).is_none() && self.doc.local_name(n) == l,
                }),
                Some(p) => {
                    let uri = self.uri_of(p)?;
                    Ok(self.doc.ns_uri(n) == Some(uri) && local.map_or(true, |l| self.doc.local_name(n) == l))
                }
            },
            _ => Ok(false),
        }
    }

    /// Push `x` if it passes the test (counting the visit).
    fn take(&mut self, x: XNode, test: &Test, attr_axis: bool, out: &mut Vec<XNode>) -> R<()> {
        self.tick(1)?;
        if let XNode::Node(n) = x {
            if self.is_doctype(n) {
                return Ok(());
            }
        }
        if self.matches(x, test, attr_axis)? {
            if out.len() >= MAX_NODES {
                return Err(XError::Limit("XPath node-set too large".into()));
            }
            out.push(x);
        }
        Ok(())
    }

    fn subtree(&mut self, n: NodeId, with_self: bool, test: &Test, out: &mut Vec<XNode>) -> R<()> {
        if with_self {
            self.take(XNode::Node(n), test, false, out)?;
        }
        let doc = self.doc;
        for d in doc.descendants(n) {
            self.take(XNode::Node(d), test, false, out)?;
        }
        Ok(())
    }

    /// The nodes of `axis` from `x` that pass `test`, in the axis's order.
    fn axis(&mut self, x: XNode, axis: Axis, test: &Test, out: &mut Vec<XNode>) -> R<()> {
        let doc = self.doc;
        let (n, is_attr) = match x {
            XNode::Node(n) => (n, false),
            XNode::Attr(o, _) => (o, true),
        };
        match axis {
            Axis::SelfAxis => self.take(x, test, false, out)?,
            Axis::Child if !is_attr => {
                if self.can_have_children(n) {
                    for c in doc.children(n) {
                        self.take(XNode::Node(c), test, false, out)?;
                    }
                }
            }
            Axis::Descendant if !is_attr => self.subtree(n, false, test, out)?,
            Axis::DescendantOrSelf => {
                if is_attr {
                    self.take(x, test, false, out)?;
                } else {
                    self.subtree(n, true, test, out)?;
                }
            }
            Axis::Parent => {
                let p = if is_attr { n } else { doc.parent(n) };
                if p != NO_NODE {
                    self.take(XNode::Node(p), test, false, out)?;
                }
            }
            Axis::Ancestor | Axis::AncestorOrSelf => {
                if axis == Axis::AncestorOrSelf {
                    self.take(x, test, false, out)?;
                }
                let mut p = if is_attr { n } else { doc.parent(n) };
                while p != NO_NODE {
                    self.take(XNode::Node(p), test, false, out)?;
                    p = doc.parent(p);
                }
            }
            Axis::FollowingSibling | Axis::PrecedingSibling if !is_attr => {
                let fwd = axis == Axis::FollowingSibling;
                let mut s = if fwd { doc.nodes[n as usize].next } else { doc.nodes[n as usize].prev };
                while s != NO_NODE {
                    self.take(XNode::Node(s), test, false, out)?;
                    s = if fwd { doc.nodes[s as usize].next } else { doc.nodes[s as usize].prev };
                }
            }
            Axis::Following => {
                if is_attr {
                    self.subtree(n, false, test, out)?;
                }
                let mut a = n;
                while a != NO_NODE {
                    let mut s = doc.nodes[a as usize].next;
                    while s != NO_NODE {
                        self.subtree(s, true, test, out)?;
                        s = doc.nodes[s as usize].next;
                    }
                    a = doc.parent(a);
                }
            }
            Axis::Preceding => {
                let mut a = n;
                let mut part = Vec::new();
                while a != NO_NODE {
                    let mut s = doc.nodes[a as usize].prev;
                    while s != NO_NODE {
                        part.clear();
                        self.subtree(s, true, test, &mut part)?;
                        out.extend(part.drain(..).rev());
                        s = doc.nodes[s as usize].prev;
                    }
                    a = doc.parent(a);
                }
            }
            Axis::Attribute if !is_attr => {
                if let Some(e) = doc.element(n) {
                    for i in 0..e.attrs.len() as u32 {
                        // namespace declarations are no attributes in the XPath model
                        let q = self.attr_qname(n, i).unwrap_or("");
                        if q == "xmlns" || q.starts_with("xmlns:") {
                            continue;
                        }
                        self.take(XNode::Attr(n, i), test, true, out)?;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    // ───────── expressions ─────────

    pub(crate) fn eval(&mut self, e: &Expr, c: Ctx) -> R<XValue> {
        self.tick(1)?;
        Ok(match e {
            Expr::Lit(s) => XValue::Str(self.copied(s)?),
            Expr::Num(n) => XValue::Num(*n),
            Expr::Var(v) => return Err(XError::Type(format!("no variable ${v}"))),
            Expr::Neg(a) => {
                let v = self.eval(a, c)?;
                XValue::Num(-self.num(v)?)
            }
            Expr::Func(name, args) => self.call(name, args, c)?,
            Expr::Chain(first, rest) => {
                let mut acc = self.eval(first, c)?;
                for (op, b) in rest {
                    acc = self.apply(*op, acc, b, c)?;
                }
                acc
            }
            Expr::Filter(p, preds) => {
                let mut nodes = self.nodes(p, c)?;
                for pr in preds {
                    nodes = self.filter(nodes, pr)?;
                }
                XValue::Nodes(nodes)
            }
            Expr::Path(start, steps) => {
                let mut nodes = match start {
                    None => vec![c.node],
                    Some(None) => vec![XNode::Node(self.root_of(c.node))],
                    Some(Some(e)) => self.nodes(e, c)?,
                };
                for st in steps {
                    nodes = self.step(&nodes, st)?;
                }
                XValue::Nodes(nodes)
            }
        })
    }

    pub(super) fn nodes(&mut self, e: &Expr, c: Ctx) -> R<Vec<XNode>> {
        match self.eval(e, c)? {
            XValue::Nodes(v) => Ok(v),
            _ => Err(XError::Type("the expression does not give a node-set".into())),
        }
    }

    fn step(&mut self, input: &[XNode], st: &Step) -> R<Vec<XNode>> {
        let mut out = Vec::new();
        let mut cand = Vec::new();
        for &x in input {
            cand.clear();
            self.axis(x, st.axis, &st.test, &mut cand)?;
            let mut kept = std::mem::take(&mut cand);
            for pr in &st.preds {
                kept = self.filter(kept, pr)?;
            }
            if out.len() + kept.len() > MAX_NODES {
                return Err(XError::Limit("XPath node-set too large".into()));
            }
            out.extend_from_slice(&kept);
            cand = kept;
        }
        // one context node and a forward axis: already in document order, without duplicates
        if input.len() > 1 || st.axis.reverse() {
            self.sort(&mut out)?;
        }
        Ok(out)
    }

    /// Keep the nodes (in axis order) for which `pred` holds.
    fn filter(&mut self, nodes: Vec<XNode>, pred: &Expr) -> R<Vec<XNode>> {
        if let Expr::Num(n) = pred {
            // `[3]`: no need to look at the others
            let i = *n as usize;
            return Ok(if *n == i as f64 && i >= 1 && i <= nodes.len() { vec![nodes[i - 1]] } else { Vec::new() });
        }
        let size = nodes.len();
        let mut out = Vec::new();
        for (i, &x) in nodes.iter().enumerate() {
            self.tick(1)?;
            let v = self.eval(pred, Ctx { node: x, pos: i + 1, size })?;
            let keep = match v {
                XValue::Num(n) => n == (i + 1) as f64,
                v => self.boolean(v),
            };
            if keep {
                out.push(x);
            }
        }
        Ok(out)
    }

    /// `l op b`, with `l` already evaluated.
    fn apply(&mut self, op: Op, l: XValue, b: &Expr, c: Ctx) -> R<XValue> {
        match op {
            Op::Or => {
                if self.boolean(l) {
                    return Ok(XValue::Bool(true));
                }
                let r = self.eval(b, c)?;
                Ok(XValue::Bool(self.boolean(r)))
            }
            Op::And => {
                if !self.boolean(l) {
                    return Ok(XValue::Bool(false));
                }
                let r = self.eval(b, c)?;
                Ok(XValue::Bool(self.boolean(r)))
            }
            Op::Union => {
                let XValue::Nodes(mut l) = l else { return Err(XError::Type("the expression does not give a node-set".into())) };
                let r = self.nodes(b, c)?;
                if l.len() + r.len() > MAX_NODES {
                    return Err(XError::Limit("XPath node-set too large".into()));
                }
                l.extend(r);
                self.sort(&mut l)?;
                Ok(XValue::Nodes(l))
            }
            Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge => {
                let r = self.eval(b, c)?;
                Ok(XValue::Bool(self.compare(op, l, r)?))
            }
            Op::Add | Op::Sub | Op::Mul | Op::Div | Op::Mod => {
                let l = self.num(l)?;
                let r = self.eval(b, c)?;
                let r = self.num(r)?;
                Ok(XValue::Num(match op {
                    Op::Add => l + r,
                    Op::Sub => l - r,
                    Op::Mul => l * r,
                    Op::Div => l / r,
                    _ => l % r,
                }))
            }
        }
    }
}
