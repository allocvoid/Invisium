//! XPath 1.0 values: conversions, comparisons and the core function library (part of the
//! evaluator in `xpath.rs`).

use super::xpath::{Ctx, Eval, XError, XNode, XValue, MAX_NODES, MAX_STRING};
use super::xpath_parse::{Expr, Op};
use crate::dom::{NodeId, NO_NODE};

type R<T> = Result<T, XError>;

/// A string as an XPath number: optional whitespace, an optional `-`, digits with an optional
/// fraction (no exponent, no `+`); anything else is NaN.
pub(crate) fn str_to_num(s: &str) -> f64 {
    let t = s.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\r'));
    let body = t.strip_prefix('-').unwrap_or(t);
    let ok = !body.is_empty()
        && body.chars().all(|c| c.is_ascii_digit() || c == '.')
        && body.matches('.').count() <= 1
        && body != ".";
    if !ok {
        return f64::NAN;
    }
    t.parse::<f64>().unwrap_or(f64::NAN)
}

/// A number as an XPath string: integers without a fraction, never an exponent.
pub(crate) fn num_to_str(n: f64) -> String {
    if n.is_nan() {
        "NaN".into()
    } else if n.is_infinite() {
        if n > 0.0 { "Infinity".into() } else { "-Infinity".into() }
    } else if n == 0.0 {
        "0".into()
    } else {
        // (Rust's shortest round-trip form, which never uses an exponent)
        format!("{n}")
    }
}

fn round(n: f64) -> f64 {
    if n.is_nan() || n.is_infinite() || n == 0.0 {
        return n;
    }
    if (-0.5..0.0).contains(&n) {
        return -0.0;
    }
    (n + 0.5).floor()
}

fn limit(s: String) -> R<String> {
    if s.len() > MAX_STRING {
        return Err(XError::Limit("XPath string too long".into()));
    }
    Ok(s)
}

impl<'a> Eval<'a> {
    pub(crate) fn boolean(&self, v: XValue) -> bool {
        match v {
            XValue::Bool(b) => b,
            XValue::Num(n) => n != 0.0 && !n.is_nan(),
            XValue::Str(s) => !s.is_empty(),
            XValue::Nodes(v) => !v.is_empty(),
        }
    }

    pub(crate) fn num(&mut self, v: XValue) -> R<f64> {
        Ok(match v {
            XValue::Num(n) => n,
            XValue::Bool(b) => b as u8 as f64,
            XValue::Str(s) => {
                self.charge(s.len())?;
                str_to_num(&s)
            }
            v @ XValue::Nodes(_) => str_to_num(&self.string(v)?),
        })
    }

    pub(crate) fn string(&mut self, v: XValue) -> R<String> {
        Ok(match v {
            // (the consumer scans it: counted here, so no string function can forget it)
            XValue::Str(s) => {
                self.charge(s.len())?;
                s
            }
            XValue::Num(n) => {
                let s = num_to_str(n);
                self.charge(s.len())?;
                s
            }
            XValue::Bool(b) => (if b { "true" } else { "false" }).into(),
            XValue::Nodes(v) => match v.first() {
                Some(&x) => self.string_of(x)?,
                None => String::new(),
            },
        })
    }

    /// `=`, `!=`, `<`, `<=`, `>`, `>=` with the standard's rules for node-sets.
    pub(crate) fn compare(&mut self, op: Op, l: XValue, r: XValue) -> R<bool> {
        let eq = matches!(op, Op::Eq | Op::Ne);
        let num_cmp = |a: f64, b: f64| match op {
            Op::Eq => a == b,
            Op::Ne => a != b,
            Op::Lt => a < b,
            Op::Le => a <= b,
            Op::Gt => a > b,
            _ => a >= b,
        };
        match (l, r) {
            (XValue::Nodes(a), XValue::Nodes(b)) => self.compare_sets(op, a, b),
            (XValue::Nodes(a), other) => self.compare_set(op, a, other, false),
            (other, XValue::Nodes(b)) => self.compare_set(op, b, other, true),
            (l, r) => {
                if eq {
                    let same = match (&l, &r) {
                        (XValue::Bool(_), _) | (_, XValue::Bool(_)) => self.boolean(l) == self.boolean(r),
                        (XValue::Num(_), _) | (_, XValue::Num(_)) => self.num(l)? == self.num(r)?,
                        _ => self.string(l)? == self.string(r)?,
                    };
                    Ok(same == (op == Op::Eq))
                } else {
                    let (a, b) = (self.num(l)?, self.num(r)?);
                    Ok(num_cmp(a, b))
                }
            }
        }
    }

    /// Two node-sets. At most two strings are held at once (the right side is kept as hashes
    /// and numbers), whatever the sets hold.
    fn compare_sets(&mut self, op: Op, a: Vec<XNode>, b: Vec<XNode>) -> R<bool> {
        if a.is_empty() || b.is_empty() {
            return Ok(false);
        }
        match op {
            Op::Ne => {
                // some pair differs unless every string of both sets is the same one
                let first = self.string_of(b[0])?;
                for x in a.into_iter().chain(b.into_iter().skip(1)) {
                    if self.string_of(x)? != first {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            Op::Eq => {
                use std::hash::{Hash, Hasher};
                let hash = |s: &str| {
                    let mut h = std::collections::hash_map::DefaultHasher::new();
                    s.hash(&mut h);
                    h.finish()
                };
                let mut by_hash: std::collections::HashMap<u64, Vec<XNode>> = std::collections::HashMap::new();
                for x in b {
                    let s = self.string_of(x)?;
                    by_hash.entry(hash(&s)).or_default().push(x);
                }
                for x in a {
                    let s = self.string_of(x)?;
                    let same = by_hash.get(&hash(&s)).cloned().unwrap_or_default();
                    for y in same {
                        // (equal hashes: compare the strings themselves)
                        if self.string_of(y)? == s {
                            return Ok(true);
                        }
                    }
                }
                Ok(false)
            }
            _ => {
                // exists a, b with a op b: compare with the smallest or largest number of b
                let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
                for x in b {
                    let n = str_to_num(&self.string_of(x)?);
                    if !n.is_nan() {
                        lo = lo.min(n);
                        hi = hi.max(n);
                    }
                }
                if lo > hi {
                    return Ok(false);
                }
                for x in a {
                    let n = str_to_num(&self.string_of(x)?);
                    let hit = match op {
                        Op::Lt => n < hi,
                        Op::Le => n <= hi,
                        Op::Gt => n > lo,
                        _ => n >= lo,
                    };
                    if hit {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
        }
    }

    /// A node-set against another value (`flip`: the node-set is on the right).
    fn compare_set(&mut self, op: Op, set: Vec<XNode>, other: XValue, flip: bool) -> R<bool> {
        let op = if flip {
            match op {
                Op::Lt => Op::Gt,
                Op::Le => Op::Ge,
                Op::Gt => Op::Lt,
                Op::Ge => Op::Le,
                o => o,
            }
        } else {
            op
        };
        if let XValue::Bool(b) = other {
            let a = !set.is_empty();
            return self.compare(op, XValue::Bool(a), XValue::Bool(b));
        }
        for x in set {
            let s = self.string_of(x)?;
            let l = match &other {
                XValue::Num(_) => XValue::Num(str_to_num(&s)),
                _ if !matches!(op, Op::Eq | Op::Ne) => XValue::Num(str_to_num(&s)),
                _ => XValue::Str(s),
            };
            let r = match &other {
                XValue::Num(n) => XValue::Num(*n),
                XValue::Str(t) => XValue::Str(t.clone()),
                _ => XValue::Bool(false),
            };
            if self.compare(op, l, r)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn arg_string(&mut self, args: &[Expr], i: usize, c: Ctx) -> R<String> {
        match args.get(i) {
            Some(e) => {
                let v = self.eval(e, c)?;
                self.string(v)
            }
            None => self.string_of(c.node),
        }
    }
    fn arg_num(&mut self, args: &[Expr], i: usize, c: Ctx) -> R<f64> {
        let v = self.eval(&args[i], c)?;
        self.num(v)
    }
    /// The node a name function looks at: the first of its argument, else the context node.
    fn arg_node(&mut self, args: &[Expr], c: Ctx) -> R<Option<XNode>> {
        match args.first() {
            Some(e) => Ok(self.nodes(e, c)?.first().copied()),
            None => Ok(Some(c.node)),
        }
    }

    /// (qualified name, local name, namespace URI) of a node, as the name functions see it.
    fn names(&self, x: XNode) -> (String, String, String) {
        match x {
            XNode::Attr(o, i) => {
                let q = self.attr_qname(o, i).unwrap_or("").to_string();
                let (local, uri) = match q.split_once(':') {
                    Some(("xlink", l)) => (l.to_string(), "http://www.w3.org/1999/xlink"),
                    Some(("xml", l)) => (l.to_string(), "http://www.w3.org/XML/1998/namespace"),
                    Some((_, l)) => (l.to_string(), ""),
                    None => (q.clone(), ""),
                };
                (q, local, uri.to_string())
            }
            XNode::Node(n) if self.is_element(n) => {
                let d = self.doc;
                (d.qualified_name(n), d.local_name(n).to_string(), d.ns_uri(n).unwrap_or("").to_string())
            }
            _ => (String::new(), String::new(), String::new()),
        }
    }

    /// A function's result; a string it made is counted (`len / 64 + 1`) here, for all of them.
    pub(crate) fn call(&mut self, name: &str, args: &[Expr], c: Ctx) -> R<XValue> {
        let v = self.call_inner(name, args, c)?;
        if let XValue::Str(s) = &v {
            self.charge(s.len())?;
        }
        Ok(v)
    }

    fn call_inner(&mut self, name: &str, args: &[Expr], c: Ctx) -> R<XValue> {
        Ok(match name {
            "last" => XValue::Num(c.size as f64),
            "position" => XValue::Num(c.pos as f64),
            "true" => XValue::Bool(true),
            "false" => XValue::Bool(false),
            "count" => XValue::Num(self.nodes(&args[0], c)?.len() as f64),
            "id" => XValue::Nodes(self.id(&args[0], c)?),
            "local-name" | "namespace-uri" | "name" => {
                let x = self.arg_node(args, c)?;
                let (q, l, u) = x.map(|x| self.names(x)).unwrap_or_default();
                XValue::Str(match name {
                    "name" => q,
                    "local-name" => l,
                    _ => u,
                })
            }
            "string" => XValue::Str(self.arg_string(args, 0, c)?),
            "concat" => {
                let mut out = String::new();
                for i in 0..args.len() {
                    out.push_str(&self.arg_string(args, i, c)?);
                    out = limit(out)?;
                }
                self.tick(out.len() as u64 / 64)?;
                XValue::Str(out)
            }
            "starts-with" | "contains" | "substring-before" | "substring-after" => {
                let s = self.arg_string(args, 0, c)?;
                let t = self.arg_string(args, 1, c)?;
                self.tick((s.len() + t.len()) as u64 / 64)?;
                match name {
                    "starts-with" => XValue::Bool(s.starts_with(&t)),
                    "contains" => XValue::Bool(s.contains(&t)),
                    "substring-before" => XValue::Str(s.find(&t).map_or(String::new(), |i| s[..i].to_string())),
                    _ => XValue::Str(s.find(&t).map_or(String::new(), |i| s[i + t.len()..].to_string())),
                }
            }
            "substring" => {
                let s = self.arg_string(args, 0, c)?;
                let start = round(self.arg_num(args, 1, c)?);
                let end = if args.len() > 2 { start + round(self.arg_num(args, 2, c)?) } else { f64::INFINITY };
                // characters at positions p (from 1) with start <= p < end
                let out: String = s.chars().enumerate().filter(|(i, _)| {
                    let p = (*i + 1) as f64;
                    p >= start && p < end
                }).map(|(_, ch)| ch).collect();
                XValue::Str(out)
            }
            "string-length" => XValue::Num(self.arg_string(args, 0, c)?.chars().count() as f64),
            "normalize-space" => {
                let s = self.arg_string(args, 0, c)?;
                XValue::Str(s.split(|ch| matches!(ch, ' ' | '\t' | '\n' | '\r')).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" "))
            }
            "translate" => {
                let s = self.arg_string(args, 0, c)?;
                let from: Vec<char> = self.arg_string(args, 1, c)?.chars().collect();
                let to: Vec<char> = self.arg_string(args, 2, c)?.chars().collect();
                self.tick((s.len() as u64 * (from.len() as u64 + 1)) / 64)?;
                let out: String = s.chars().filter_map(|ch| match from.iter().position(|&f| f == ch) {
                    Some(i) => to.get(i).copied(),
                    None => Some(ch),
                }).collect();
                XValue::Str(out)
            }
            "boolean" => {
                let v = self.eval(&args[0], c)?;
                XValue::Bool(self.boolean(v))
            }
            "not" => {
                let v = self.eval(&args[0], c)?;
                XValue::Bool(!self.boolean(v))
            }
            "lang" => {
                let want = self.arg_string(args, 0, c)?.to_ascii_lowercase();
                XValue::Bool(self.lang(c.node)?.is_some_and(|l| {
                    let l = l.to_ascii_lowercase();
                    l == want || (l.starts_with(&want) && l[want.len()..].starts_with('-'))
                }))
            }
            "number" => match args.first() {
                Some(e) => {
                    let v = self.eval(e, c)?;
                    XValue::Num(self.num(v)?)
                }
                None => XValue::Num(str_to_num(&self.string_of(c.node)?)),
            },
            "sum" => {
                let mut total = 0.0;
                for x in self.nodes(&args[0], c)? {
                    total += str_to_num(&self.string_of(x)?);
                }
                XValue::Num(total)
            }
            "floor" => XValue::Num(self.arg_num(args, 0, c)?.floor()),
            "ceiling" => XValue::Num(self.arg_num(args, 0, c)?.ceil()),
            "round" => XValue::Num(round(self.arg_num(args, 0, c)?)),
            _ => return Err(XError::Type(format!("unknown function {name}()"))),
        })
    }

    /// The nearest `xml:lang` or `lang` attribute at or above `x`.
    fn lang(&mut self, x: XNode) -> R<Option<String>> {
        let mut n = match x {
            XNode::Node(n) | XNode::Attr(n, _) => n,
        };
        let doc = self.doc;
        while n != NO_NODE {
            self.tick(1)?;
            if let Some(e) = doc.element(n) {
                for key in ["xml:lang", "lang"] {
                    if let Some(at) = e.attrs.iter().find(|a| a.name.as_str() == key) {
                        return Ok(Some(self.copied(&at.value)?));
                    }
                }
            }
            n = doc.parent(n);
        }
        Ok(None)
    }

    /// `id(...)`: the elements with these ids in the context node's tree, in document order.
    fn id(&mut self, arg: &Expr, c: Ctx) -> R<Vec<XNode>> {
        let words = match self.eval(arg, c)? {
            XValue::Nodes(v) => {
                let mut all = String::new();
                for x in v {
                    all.push_str(&self.string_of(x)?);
                    all.push(' ');
                    all = limit(all)?;
                }
                all
            }
            v => self.string(v)?,
        };
        let wanted: Vec<&str> = words.split_ascii_whitespace().collect();
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        let root = self.root_of(c.node);
        let doc = self.doc;
        // the first element with each id (several may share one)
        let mut first: std::collections::HashMap<&str, NodeId> = std::collections::HashMap::new();
        let mut seen = 0u64;
        for d in std::iter::once(root).chain(doc.descendants(root)) {
            seen += 1;
            if let Some(e) = doc.element(d) {
                if e.id != crate::atom::Atom::NONE {
                    first.entry(e.id.as_str()).or_insert(d);
                }
            }
        }
        self.tick(seen + wanted.len() as u64)?;
        let mut firsts: Vec<XNode> = wanted.iter().filter_map(|w| first.get(w).map(|&n| XNode::Node(n))).collect();
        firsts.truncate(MAX_NODES);
        self.sort(&mut firsts)?;
        Ok(firsts)
    }
}
