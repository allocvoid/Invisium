//! Pre-compilation scans: which names nested functions reference (those bindings must live in
//! heap environments), pseudo-variable usage, and var/lexical declaration collection.

use crate::ast::*;
pub use crate::analyze_tree::{Captured, Memo};
use crate::analyze_tree::TreeBuild;
use std::borrow::Cow;

#[derive(Default)]
pub struct Refs {
    /// Every identifier mentioned inside a nested function or class.
    pub inner: Captured,
    /// `arguments` / `this` / `super()` used directly or through arrow functions only.
    pub uses_arguments: bool,
    pub arrow_uses_this: bool,
    /// A direct `eval(...)` call somewhere inside, nested functions included: every binding of
    /// this function must then be reachable by name (heap environments).
    pub has_eval: bool,
    /// A direct `eval(...)` call in this function's own body (it may declare `var`s here).
    pub direct_eval: bool,
    /// A direct `eval(...)` call that sees this function's `arguments` object.
    pub eval_uses_args: bool,
}

struct Walker<'r, 'a> {
    refs: &'r mut Refs,
    /// 0 = the function being analysed; >0 inside nested functions.
    depth: u32,
    /// Depth counting only non-arrow function boundaries.
    fn_depth: u32,
    /// One-pass mode (`analyze_tree`): the analysis of every function. `refs`, `depth` and
    /// `fn_depth` are then unused.
    tree: Option<TreeBuild<'a>>,
    /// Every function met (tests compare each one's result with `analyze`).
    #[cfg(test)]
    seen: Vec<&'a Function>,
}

pub fn analyze(params: &[Pattern], rest: Option<&Pattern>, body: &[Stmt]) -> Refs {
    let mut refs = Refs::default();
    let mut w = Walker {
        refs: &mut refs,
        depth: 0,
        fn_depth: 0,
        tree: None,
        #[cfg(test)]
        seen: Vec::new(),
    };
    for p in params {
        w.pattern(p);
    }
    if let Some(r) = rest {
        w.pattern(r);
    }
    for s in body {
        w.stmt(s);
    }
    refs
}

/// `analyze` of the given code and, in the same single pass, of every function nested in it:
/// the memo gives, for each nested `Function`'s address, what `analyze` of its parameters and
/// body gives (see `analyze_tree.rs`).
pub fn analyze_tree<'a>(params: &'a [Pattern], rest: Option<&'a Pattern>, body: &'a [Stmt]) -> (Refs, Memo) {
    let (r, m, _) = analyze_tree_seen(params, rest, body);
    (r, m)
}

pub(crate) fn analyze_tree_seen<'a>(params: &'a [Pattern], rest: Option<&'a Pattern>, body: &'a [Stmt]) -> (Refs, Memo, Vec<&'a Function>) {
    let mut unused = Refs::default();
    let mut w = Walker {
        refs: &mut unused,
        depth: 0,
        fn_depth: 0,
        tree: Some(TreeBuild::new()),
        #[cfg(test)]
        seen: Vec::new(),
    };
    for p in params {
        w.pattern(p);
    }
    if let Some(r) = rest {
        w.pattern(r);
    }
    for s in body {
        w.stmt(s);
    }
    let t = w.tree.take().expect("tree");
    #[cfg(test)]
    let seen = std::mem::take(&mut w.seen);
    #[cfg(not(test))]
    let seen = Vec::new();
    let (r, m) = t.finish();
    (r, m, seen)
}

impl<'r, 'a> Walker<'r, 'a> {
    fn name(&mut self, n: &'a str) {
        self.name_cow(Cow::Borrowed(n));
    }

    fn name_cow(&mut self, n: Cow<'a, str>) {
        if let Some(t) = &mut self.tree {
            t.name(n);
            return;
        }
        if self.depth > 0 {
            self.refs.inner.insert(n.to_string());
        }
        if n == "arguments" && self.fn_depth == 0 {
            self.refs.uses_arguments = true;
        }
    }

    /// `this`, `super.x`, `super[x]` or `super()`.
    fn uses_this(&mut self) {
        if let Some(t) = &mut self.tree {
            t.uses_this();
        } else if self.fn_depth == 0 && self.depth > 0 {
            self.refs.arrow_uses_this = true;
        }
    }

    fn direct_eval_call(&mut self) {
        if let Some(t) = &mut self.tree {
            t.direct_eval();
            return;
        }
        self.refs.has_eval = true;
        if self.depth == 0 {
            self.refs.direct_eval = true;
        }
        if self.fn_depth == 0 {
            self.refs.eval_uses_args = true;
        }
    }

    fn func(&mut self, f: &'a Function) {
        let arrow = f.kind == FuncKind::Arrow;
        self.depth += 1;
        if !arrow {
            self.fn_depth += 1;
        }
        if let Some(t) = &mut self.tree {
            t.open(f as *const Function as usize, arrow);
            // the function's own name counts for the enclosing functions only
            if let Some(n) = &f.name {
                t.mention(Cow::Borrowed(n.as_str()));
            }
            #[cfg(test)]
            self.seen.push(f);
        } else if let Some(n) = &f.name {
            self.name(n);
        }
        for p in &f.params {
            self.pattern(p);
        }
        if let Some(r) = &f.rest {
            self.pattern(r);
        }
        for s in &f.body {
            self.stmt(s);
        }
        if let Some(t) = &mut self.tree {
            t.close();
        }
        if !arrow {
            self.fn_depth -= 1;
        }
        self.depth -= 1;
    }

    fn class(&mut self, c: &'a Class) {
        if let Some(n) = &c.name {
            self.name(n);
        }
        if let Some(e) = &c.extends {
            self.expr(e);
        }
        self.depth += 1;
        self.fn_depth += 1;
        if let Some(t) = &mut self.tree {
            t.open(0, false);
        }
        if let Some(f) = &c.ctor {
            self.func(f);
        }
        for m in &c.members {
            if let PropName::Private(n) = &m.key {
                // the hidden class-scope bindings of a private member (see `class_named`)
                for suffix in ["", ":m", ":g", ":s"] {
                    self.name_cow(Cow::Owned(format!("#{}{}", n, suffix)));
                }
            }
            self.prop_name(&m.key);
            match &m.kind {
                MemberKind::Method(f) | MemberKind::Get(f) | MemberKind::Set(f) => self.func(f),
                MemberKind::Field(Some(e)) => self.expr(e),
                MemberKind::Field(None) => {}
                MemberKind::StaticBlock(b) => b.iter().for_each(|s| self.stmt(s)),
            }
        }
        if let Some(t) = &mut self.tree {
            t.close();
        }
        self.fn_depth -= 1;
        self.depth -= 1;
    }

    fn prop_name(&mut self, k: &'a PropName) {
        if let PropName::Computed(e) = k {
            self.expr(e);
        }
    }

    fn pattern(&mut self, p: &'a Pattern) {
        match p {
            Pattern::Ident(n, _) => self.name(n),
            Pattern::Expr(e) => self.expr(e),
            Pattern::Object { props, rest } => {
                for (k, v) in props {
                    self.prop_name(k);
                    self.pattern(v);
                }
                if let Some(r) = rest {
                    self.pattern(r);
                }
            }
            Pattern::Array { elems, rest } => {
                for e in elems.iter().flatten() {
                    self.pattern(e);
                }
                if let Some(r) = rest {
                    self.pattern(r);
                }
            }
            Pattern::Default(p, d) => {
                self.pattern(p);
                self.expr(d);
            }
        }
    }

    fn items(&mut self, items: &'a [ArrayItem]) {
        for it in items {
            match it {
                ArrayItem::Hole => {}
                ArrayItem::Expr(e) | ArrayItem::Spread(e) => self.expr(e),
            }
        }
    }

    fn template(&mut self, t: &'a TemplateParts) {
        t.exprs.iter().for_each(|e| self.expr(e));
    }

    fn expr(&mut self, e: &'a Expr) {
        match e {
            Expr::Num(_) | Expr::BigInt(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Null | Expr::Regex(..) | Expr::NewTarget => {}
            Expr::This => self.uses_this(),
            Expr::SuperCall(args, _) => {
                self.uses_this();
                self.items(args);
            }
            Expr::Template(t) => self.template(t),
            Expr::Tagged(tag, t, _) => {
                self.expr(tag);
                self.template(t);
            }
            Expr::Ident(n, _) => self.name(n),
            Expr::Array(items) => self.items(items),
            Expr::Object(props) => {
                for p in props {
                    match p {
                        ObjProp::Init(k, v) => {
                            self.prop_name(k);
                            self.expr(v);
                        }
                        ObjProp::Shorthand(n, _) => self.name(n),
                        ObjProp::CoverInit(n, d) => {
                            self.name(n);
                            self.expr(d);
                        }
                        ObjProp::Method(k, f) | ObjProp::Get(k, f) | ObjProp::Set(k, f) => {
                            self.prop_name(k);
                            self.func(f);
                        }
                        ObjProp::Spread(e) => self.expr(e),
                    }
                }
            }
            Expr::Function(f) => self.func(f),
            Expr::Class(c) => self.class(c),
            Expr::Unary(_, a, _) => self.expr(a),
            Expr::Update { target, .. } => self.expr(target),
            Expr::Binary(_, a, b, _) | Expr::Logical(_, a, b) => {
                self.expr(a);
                self.expr(b);
            }
            Expr::Assign(_, p, v, _) => {
                self.pattern(p);
                self.expr(v);
            }
            Expr::Cond(a, b, c) => {
                self.expr(a);
                self.expr(b);
                self.expr(c);
            }
            Expr::Call { callee, args, .. } => {
                if matches!(&**callee, Expr::Ident(n, _) if n == "eval") {
                    self.direct_eval_call();
                }
                self.expr(callee);
                self.items(args);
            }
            Expr::New { callee, args, .. } => {
                self.expr(callee);
                self.items(args);
            }
            Expr::Member { obj, .. } => self.expr(obj),
            Expr::PrivateMember { obj, name, .. } => {
                self.expr(obj);
                self.name_cow(Cow::Owned(format!("#{}", name)));
            }
            Expr::PrivateIn(name, e, _) => {
                self.name_cow(Cow::Owned(format!("#{}", name)));
                self.expr(e);
            }
            Expr::PrivateDefine { name, value, .. } => {
                self.name_cow(Cow::Owned(format!("#{}", name)));
                self.expr(value);
            }
            Expr::Index { obj, index, .. } => {
                self.expr(obj);
                self.expr(index);
            }
            Expr::SuperMember(..) => self.uses_this(),
            Expr::SuperIndex(i, _) => {
                self.uses_this();
                self.expr(i)
            }
            Expr::OptChain(e) | Expr::Paren(e) | Expr::Await(e) => self.expr(e),
            Expr::Yield(e, _) => {
                if let Some(e) = e {
                    self.expr(e)
                }
            }
            Expr::Seq(v) => v.iter().for_each(|e| self.expr(e)),
        }
    }

    fn decls(&mut self, d: &'a [(Pattern, Option<Expr>)]) {
        for (p, i) in d {
            self.pattern(p);
            if let Some(i) = i {
                self.expr(i);
            }
        }
    }

    fn head(&mut self, h: &'a ForHead) {
        match h {
            ForHead::Var(_, p) | ForHead::Pattern(p) => self.pattern(p),
        }
    }

    fn stmt(&mut self, s: &'a Stmt) {
        match &s.kind {
            StmtKind::Expr(e) | StmtKind::Throw(e) => self.expr(e),
            StmtKind::Var(_, d) => self.decls(d),
            StmtKind::Func(f) => {
                if let Some(n) = &f.name {
                    self.name(n);
                }
                self.func(f)
            }
            StmtKind::Class(c) => self.class(c),
            StmtKind::Return(e) => {
                if let Some(e) = e {
                    self.expr(e)
                }
            }
            StmtKind::If(t, a, b) => {
                self.expr(t);
                self.stmt(a);
                if let Some(b) = b {
                    self.stmt(b);
                }
            }
            StmtKind::Block(b) => b.iter().for_each(|s| self.stmt(s)),
            StmtKind::For { init, test, update, body } => {
                match init {
                    Some(ForInit::Var(_, d)) => self.decls(d),
                    Some(ForInit::Expr(e)) => self.expr(e),
                    None => {}
                }
                if let Some(t) = test {
                    self.expr(t);
                }
                if let Some(u) = update {
                    self.expr(u);
                }
                self.stmt(body);
            }
            StmtKind::ForIn(h, e, b) | StmtKind::ForOf(h, e, b) | StmtKind::ForAwait(h, e, b) => {
                self.head(h);
                self.expr(e);
                self.stmt(b);
            }
            StmtKind::While(e, b) | StmtKind::DoWhile(b, e) => {
                self.expr(e);
                self.stmt(b);
            }
            StmtKind::Try { block, param, handler, finalizer } => {
                block.iter().for_each(|s| self.stmt(s));
                if let Some(p) = param {
                    self.pattern(p);
                }
                if let Some(h) = handler {
                    h.iter().for_each(|s| self.stmt(s));
                }
                if let Some(f) = finalizer {
                    f.iter().for_each(|s| self.stmt(s));
                }
            }
            StmtKind::Switch(d, cases) => {
                self.expr(d);
                for c in cases {
                    if let Some(t) = &c.test {
                        self.expr(t);
                    }
                    c.body.iter().for_each(|s| self.stmt(s));
                }
            }
            StmtKind::Labeled(_, b) => self.stmt(b),
            StmtKind::With(e, b) => {
                self.expr(e);
                self.stmt(b);
            }
            StmtKind::Break(_) | StmtKind::Continue(_) | StmtKind::Empty | StmtKind::Debugger => {}
        }
    }
}

pub fn pattern_names(p: &Pattern, out: &mut Vec<String>) {
    match p {
        Pattern::Ident(n, _) => out.push(n.clone()),
        Pattern::Expr(_) => {}
        Pattern::Object { props, rest } => {
            props.iter().for_each(|(_, v)| pattern_names(v, out));
            if let Some(r) = rest {
                pattern_names(r, out);
            }
        }
        Pattern::Array { elems, rest } => {
            elems.iter().flatten().for_each(|e| pattern_names(e, out));
            if let Some(r) = rest {
                pattern_names(r, out);
            }
        }
        Pattern::Default(p, _) => pattern_names(p, out),
    }
}

/// Names of plain function declarations nested in blocks of these statements: in sloppy code
/// they are also `var`s of the enclosing function (Annex B.3.3).
pub fn block_func_names(stmts: &[Stmt], out: &mut Vec<String>) {
    stmts.iter().for_each(|s| block_funcs_stmt(s, false, out));
}

fn block_funcs_stmt(s: &Stmt, nested: bool, out: &mut Vec<String>) {
    let all = |list: &[Stmt], out: &mut Vec<String>| list.iter().for_each(|s| block_funcs_stmt(s, true, out));
    match &s.kind {
        StmtKind::Func(f) => {
            if let (true, Some(n), false, false) = (nested, &f.name, f.is_async, f.is_gen) {
                if !out.contains(n) {
                    out.push(n.clone());
                }
            }
        }
        StmtKind::If(_, a, b) => {
            block_funcs_stmt(a, true, out);
            if let Some(b) = b {
                block_funcs_stmt(b, true, out);
            }
        }
        StmtKind::Block(b) => all(b, out),
        StmtKind::For { body, .. } => block_funcs_stmt(body, true, out),
        StmtKind::ForIn(_, _, b) | StmtKind::ForOf(_, _, b) | StmtKind::ForAwait(_, _, b) => block_funcs_stmt(b, true, out),
        StmtKind::While(_, b) | StmtKind::DoWhile(b, _) | StmtKind::With(_, b) => block_funcs_stmt(b, true, out),
        StmtKind::Labeled(_, b) => block_funcs_stmt(b, nested, out),
        StmtKind::Try { block, handler, finalizer, .. } => {
            all(block, out);
            if let Some(h) = handler {
                all(h, out);
            }
            if let Some(f) = finalizer {
                all(f, out);
            }
        }
        StmtKind::Switch(_, cases) => cases.iter().for_each(|c| all(&c.body, out)),
        _ => {}
    }
}

/// `var` names declared anywhere in these statements (not inside nested functions).
pub fn var_names(stmts: &[Stmt], out: &mut Vec<String>) {
    for s in stmts {
        var_names_stmt(s, out);
    }
}

fn var_names_stmt(s: &Stmt, out: &mut Vec<String>) {
    match &s.kind {
        StmtKind::Var(VarKind::Var, d) => d.iter().for_each(|(p, _)| pattern_names(p, out)),
        StmtKind::If(_, a, b) => {
            var_names_stmt(a, out);
            if let Some(b) = b {
                var_names_stmt(b, out);
            }
        }
        StmtKind::Block(b) => var_names(b, out),
        StmtKind::For { init, body, .. } => {
            if let Some(ForInit::Var(VarKind::Var, d)) = init {
                d.iter().for_each(|(p, _)| pattern_names(p, out));
            }
            var_names_stmt(body, out);
        }
        StmtKind::ForIn(h, _, b) | StmtKind::ForOf(h, _, b) | StmtKind::ForAwait(h, _, b) => {
            if let ForHead::Var(VarKind::Var, p) = h {
                pattern_names(p, out);
            }
            var_names_stmt(b, out);
        }
        StmtKind::While(_, b) | StmtKind::DoWhile(b, _) | StmtKind::Labeled(_, b) | StmtKind::With(_, b) => var_names_stmt(b, out),
        StmtKind::Try { block, handler, finalizer, .. } => {
            var_names(block, out);
            if let Some(h) = handler {
                var_names(h, out);
            }
            if let Some(f) = finalizer {
                var_names(f, out);
            }
        }
        StmtKind::Switch(_, cases) => cases.iter().for_each(|c| var_names(&c.body, out)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn same(a: &Refs, b: &Refs) -> bool {
        a.inner.names() == b.inner.names()
            && a.uses_arguments == b.uses_arguments
            && a.arrow_uses_this == b.arrow_uses_this
            && a.has_eval == b.has_eval
            && a.direct_eval == b.direct_eval
            && a.eval_uses_args == b.eval_uses_args
    }

    /// The one-pass analysis gives every function exactly what analysing it alone gives.
    #[test]
    fn tree_analysis_matches_per_function_analysis() {
        let sources = [
            "var a = 1; function f(x, y = a) { var z = () => arguments[0] + this.q + x; return function g() { return z + y + g; }; }",
            "function outer() { const h = () => () => eval('x'); class K extends (function base() { return this; }) { #p = 1; static [arguments.length] = 2; m() { return this.#p + super.m(); } static { this.s = outer; } } return K; }",
            "function arguments() {} (function arguments() { return arguments; }); var o = { m() { return () => this; }, get g() { return eval; }, [k]: () => arguments };",
            "function d() { class C extends B { #q; constructor() { super(); () => super.x; } static t(o) { return #q in o; } } return C; } try { throw 1 } catch ({ e = () => e2 }) { for (const [a] of b) { with (o) { f(a); } } }",
            "async function* ag(a, ...r) { for await (const x of a) { yield* r; } label: { break label; } switch (a) { case 1: function inner() { return ag; } } }",
            "x => y => z => eval(x + y + z); (function() { return () => { return () => arguments; }; })",
        ];
        for src in sources {
            let prog = crate::parser::parse_program(src).unwrap_or_else(|e| panic!("{}: {}", src, e.message));
            let (root, memo, seen) = analyze_tree_seen(&[], None, &prog.body);
            assert!(same(&root, &analyze(&[], None, &prog.body)), "root of {}", src);
            assert!(!seen.is_empty());
            assert!(seen.iter().all(|f| memo.get(*f as *const Function as usize).is_some()));
            for f in seen {
                let want = analyze(&f.params, f.rest.as_ref(), &f.body);
                let got = &memo.get(f as *const Function as usize).expect("analysed");
                assert!(same(got, &want), "function {:?} of {}: inner {:?} vs {:?}", f.name, src, got.inner.names(), want.inner.names());
            }
        }
    }
}
