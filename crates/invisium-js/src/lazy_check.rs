//! Lazy compilation: the load-time check (JS-SPEED-5). Every syntax error the parser can
//! report is reported at load because the whole text is parsed then. The compiler raises a
//! few early errors of its own: an undeclared private name, invalid assignment and update
//! targets, a duplicate `__proto__`, duplicate private names, an illegal break/continue target
//! and nesting deeper than it handles. This walk finds every function subtree where one of
//! those COULD happen (it is conservative: a false alarm only means the function is compiled
//! at load as before), so a function it passes always compiles at its first call.
//!
//! The walk also lists the functions of the subtree (pre-order) with their nesting depth.

use crate::ast::*;

/// A function of the checked subtree and the nesting depth of its own subtree.
pub struct Seen<'a> {
    pub f: &'a Function,
    pub depth: u32,
    /// Called where it is written: `(function(){...})()`.
    pub pife: bool,
}

enum Ctl<'a> {
    Loop(Vec<&'a str>),
    Other(Vec<&'a str>),
    Switch,
}

struct Ck<'a, 'v> {
    visible: &'v dyn Fn(&str) -> bool,
    /// Private names declared by the classes around the current point (inside the subtree).
    classes: Vec<Vec<&'a str>>,
    /// Break / continue targets of each function being walked (innermost last).
    ctls: Vec<Vec<Ctl<'a>>>,
    depth: u32,
    limit: u32,
    bad: bool,
    seen: Vec<Seen<'a>>,
    /// Deepest point inside the function being walked.
    sub_max: u32,
    /// The next function met is the callee of a call (see `called_on_the_spot`).
    pife_next: bool,
}

/// Checks `f` (compiled at nesting depth `at`); `visible(#name)` tells whether a private name
/// is declared by a class around `f`. Returns the subtree's functions, or None when `f` must
/// be compiled at load.
pub fn check<'a>(f: &'a Function, at: u32, limit: u32, visible: &dyn Fn(&str) -> bool) -> Option<Vec<Seen<'a>>> {
    let mut ck = Ck { visible, classes: Vec::new(), ctls: Vec::new(), depth: at, limit, bad: false, seen: Vec::new(), sub_max: at, pife_next: false };
    ck.func(f);
    if ck.bad {
        None
    } else {
        Some(ck.seen)
    }
}

impl<'a> Ck<'a, '_> {
    fn enter(&mut self) -> bool {
        self.depth += 1;
        if self.depth > self.sub_max {
            self.sub_max = self.depth;
        }
        if self.depth > self.limit {
            self.bad = true;
        }
        !self.bad
    }

    fn leave(&mut self) {
        self.depth -= 1;
    }

    fn private(&mut self, n: &str) {
        if self.classes.iter().any(|c| c.contains(&n)) {
            return;
        }
        if !(self.visible)(&format!("#{}", n)) {
            self.bad = true;
        }
    }

    fn func(&mut self, f: &'a Function) {
        if !self.enter() {
            return;
        }
        let i = self.seen.len();
        let pife = std::mem::take(&mut self.pife_next);
        self.seen.push(Seen { f, depth: 0, pife });
        let (start, saved) = (self.depth, self.sub_max);
        self.sub_max = self.depth;
        self.ctls.push(Vec::new());
        for p in &f.params {
            self.pattern(p);
        }
        if let Some(r) = &f.rest {
            self.pattern(r);
        }
        self.stmts(&f.body);
        self.ctls.pop();
        self.seen[i].depth = self.sub_max - start;
        self.sub_max = self.sub_max.max(saved);
        self.leave();
    }

    fn class(&mut self, c: &'a Class) {
        if let Some(e) = &c.extends {
            self.expr(e);
        }
        let mut names: Vec<&'a str> = Vec::new();
        for m in &c.members {
            if let PropName::Private(n) = &m.key {
                if names.contains(&n.as_str()) {
                    // a getter / setter pair is legal: the compiler decides
                    self.bad = true;
                }
                names.push(n);
            }
        }
        self.classes.push(names);
        if let Some(f) = &c.ctor {
            self.func(f);
        }
        for m in &c.members {
            self.prop_name(&m.key);
            match &m.kind {
                MemberKind::Method(f) | MemberKind::Get(f) | MemberKind::Set(f) => self.func(f),
                MemberKind::Field(Some(e)) => self.expr(e),
                MemberKind::Field(None) => {}
                MemberKind::StaticBlock(b) => {
                    self.ctls.push(Vec::new());
                    self.stmts(b);
                    self.ctls.pop();
                }
            }
        }
        self.classes.pop();
    }

    fn prop_name(&mut self, k: &'a PropName) {
        if let PropName::Computed(e) = k {
            self.expr(e);
        }
    }

    fn items(&mut self, items: &'a [ArrayItem]) {
        for it in items {
            if let ArrayItem::Expr(e) | ArrayItem::Spread(e) = it {
                self.expr(e);
            }
        }
    }

    /// A target of `=` (also inside destructuring).
    fn pattern(&mut self, p: &'a Pattern) {
        if !self.enter() {
            return;
        }
        match p {
            Pattern::Ident(..) => {}
            Pattern::Expr(e) => self.simple_target(e),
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
                elems.iter().flatten().for_each(|e| self.pattern(e));
                if let Some(r) = rest {
                    self.pattern(r);
                }
            }
            Pattern::Default(t, v) => {
                self.pattern(t);
                self.expr(v);
            }
        }
        self.leave();
    }

    /// A member-like target: anything else may be refused by the compiler.
    fn simple_target(&mut self, e: &'a Expr) {
        match e {
            Expr::Member { obj, .. } => self.expr(obj),
            Expr::Index { obj, index, .. } => {
                self.expr(obj);
                self.expr(index);
            }
            Expr::PrivateMember { obj, name, .. } => {
                self.private(name);
                self.expr(obj);
            }
            _ => self.bad = true,
        }
    }

    fn expr(&mut self, e: &'a Expr) {
        if !self.enter() {
            return;
        }
        match e {
            Expr::Num(_) | Expr::BigInt(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Null | Expr::Regex(..) | Expr::NewTarget => {}
            Expr::Ident(..) | Expr::This | Expr::SuperMember(..) => {}
            Expr::Template(t) => t.exprs.iter().for_each(|x| self.expr(x)),
            Expr::Tagged(tag, t, _) => {
                self.expr(tag);
                t.exprs.iter().for_each(|x| self.expr(x));
            }
            Expr::Array(items) | Expr::SuperCall(items, _) => self.items(items),
            Expr::Object(props) => self.object(props),
            Expr::Function(f) => self.func(f),
            Expr::Class(c) => self.class(c),
            Expr::Unary(_, a, _) | Expr::OptChain(a) | Expr::Paren(a) | Expr::Await(a) | Expr::SuperIndex(a, _) => self.expr(a),
            Expr::Update { target, .. } => match &**target {
                Expr::Ident(..) => {}
                t => self.simple_target(t),
            },
            Expr::Binary(_, a, b, _) | Expr::Logical(_, a, b) => {
                self.expr(a);
                self.expr(b);
            }
            Expr::Assign(op, target, value, _) => {
                match (op, &**target) {
                    (AssignOp::Assign, t) => self.pattern(t),
                    (_, Pattern::Ident(..)) => {}
                    (_, Pattern::Expr(t)) => self.simple_target(t),
                    _ => self.bad = true,
                }
                self.expr(value);
            }
            Expr::Cond(a, b, c) => {
                self.expr(a);
                self.expr(b);
                self.expr(c);
            }
            Expr::Call { callee, args, .. } | Expr::New { callee, args, .. } => {
                self.pife_next = matches!(e, Expr::Call { .. }) && called_on_the_spot(callee);
                self.expr(callee);
                self.items(args);
            }
            Expr::Member { obj, .. } => self.expr(obj),
            Expr::Index { obj, index, .. } => {
                self.expr(obj);
                self.expr(index);
            }
            Expr::Seq(list) => list.iter().for_each(|x| self.expr(x)),
            Expr::PrivateMember { obj, name, .. } => {
                self.private(name);
                self.expr(obj);
            }
            Expr::PrivateIn(name, obj, _) => {
                self.private(name);
                self.expr(obj);
            }
            Expr::PrivateDefine { name, value, .. } => {
                self.private(name);
                self.expr(value);
            }
            Expr::Yield(a, _) => {
                if let Some(a) = a {
                    self.expr(a);
                }
            }
        }
        self.leave();
    }

    fn object(&mut self, props: &'a [ObjProp]) {
        let proto = |p: &ObjProp| match p {
            ObjProp::Init(PropName::Ident(s), _) => s == "__proto__",
            ObjProp::Init(PropName::Str(s), _) => String::from_utf16_lossy(s) == "__proto__",
            _ => false,
        };
        if props.iter().filter(|p| proto(p)).count() > 1 {
            self.bad = true;
        }
        for p in props {
            match p {
                ObjProp::Init(k, v) => {
                    self.prop_name(k);
                    self.expr(v);
                }
                ObjProp::Shorthand(..) => {}
                ObjProp::CoverInit(_, v) | ObjProp::Spread(v) => self.expr(v),
                ObjProp::Method(k, f) | ObjProp::Get(k, f) | ObjProp::Set(k, f) => {
                    self.prop_name(k);
                    self.func(f);
                }
            }
        }
    }

    fn stmts(&mut self, list: &'a [Stmt]) {
        for s in list {
            if self.bad {
                return;
            }
            self.stmt(s, Vec::new());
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

    fn in_ctl(&mut self, c: Ctl<'a>, body: impl FnOnce(&mut Self)) {
        if let Some(f) = self.ctls.last_mut() {
            f.push(c);
        }
        body(self);
        if let Some(f) = self.ctls.last_mut() {
            f.pop();
        }
    }

    /// `labels`: the labels written directly before this statement.
    fn stmt(&mut self, s: &'a Stmt, labels: Vec<&'a str>) {
        if !self.enter() {
            return;
        }
        let is_loop = matches!(s.kind, StmtKind::For { .. } | StmtKind::ForIn(..) | StmtKind::ForOf(..) | StmtKind::ForAwait(..) | StmtKind::While(..) | StmtKind::DoWhile(..));
        match &s.kind {
            StmtKind::Labeled(l, b) => {
                let mut labels = labels;
                labels.push(l);
                self.stmt(b, labels);
            }
            _ if is_loop => self.in_ctl(Ctl::Loop(labels), |me| me.stmt_inner(s)),
            _ if !labels.is_empty() => self.in_ctl(Ctl::Other(labels), |me| me.stmt_inner(s)),
            _ => self.stmt_inner(s),
        }
        self.leave();
    }

    fn jump(&mut self, label: Option<&str>, is_break: bool) {
        let ok = self.ctls.last().is_some_and(|cs| {
            cs.iter().any(|c| match (c, label) {
                (Ctl::Loop(ls), Some(l)) => ls.contains(&l),
                (Ctl::Other(ls), Some(l)) => is_break && ls.contains(&l),
                (Ctl::Switch, Some(_)) => false,
                (Ctl::Loop(_), None) => true,
                (Ctl::Switch, None) => is_break,
                (Ctl::Other(_), None) => false,
            })
        });
        if !ok {
            self.bad = true;
        }
    }

    fn stmt_inner(&mut self, s: &'a Stmt) {
        match &s.kind {
            StmtKind::Expr(e) | StmtKind::Throw(e) => self.expr(e),
            StmtKind::Var(_, d) => self.decls(d),
            StmtKind::Func(f) => self.func(f),
            StmtKind::Class(c) => self.class(c),
            StmtKind::Return(e) => {
                if let Some(e) = e {
                    self.expr(e);
                }
            }
            StmtKind::If(t, a, b) => {
                self.expr(t);
                self.stmt(a, Vec::new());
                if let Some(b) = b {
                    self.stmt(b, Vec::new());
                }
            }
            StmtKind::Block(b) => self.stmts(b),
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
                self.stmt(body, Vec::new());
            }
            StmtKind::ForIn(h, e, b) | StmtKind::ForOf(h, e, b) | StmtKind::ForAwait(h, e, b) => {
                self.head(h);
                self.expr(e);
                self.stmt(b, Vec::new());
            }
            StmtKind::While(e, b) | StmtKind::DoWhile(b, e) => {
                self.expr(e);
                self.stmt(b, Vec::new());
            }
            StmtKind::Try { block, param, handler, finalizer } => {
                self.stmts(block);
                if let Some(p) = param {
                    self.pattern(p);
                }
                if let Some(h) = handler {
                    self.stmts(h);
                }
                if let Some(f) = finalizer {
                    self.stmts(f);
                }
            }
            StmtKind::Switch(d, cases) => {
                self.expr(d);
                self.in_ctl(Ctl::Switch, |me| {
                    for c in cases {
                        if let Some(t) = &c.test {
                            me.expr(t);
                        }
                        me.stmts(&c.body);
                    }
                });
            }
            StmtKind::Labeled(_, b) => self.stmt(b, Vec::new()),
            StmtKind::With(e, b) => {
                self.expr(e);
                self.stmt(b, Vec::new());
            }
            StmtKind::Break(l) => self.jump(l.as_deref(), true),
            StmtKind::Continue(l) => self.jump(l.as_deref(), false),
            StmtKind::Empty | StmtKind::Debugger => {}
        }
    }
}

/// A call's callee that is a function written right there: `(function(){...})()`,
/// `(() => {...})()`, `(function(){...}).call(this)`. Such a function runs at once: it is
/// compiled with the code around it.
pub fn called_on_the_spot(callee: &Expr) -> bool {
    let bare = |e: &Expr| match e {
        Expr::Paren(inner) => matches!(&**inner, Expr::Function(_)),
        Expr::Function(_) => true,
        _ => false,
    };
    match callee {
        Expr::Member { obj, name, .. } => (name == "call" || name == "apply") && bare(obj),
        e => bare(e),
    }
}
