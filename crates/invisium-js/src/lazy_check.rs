//! Lazy compilation: the load-time check (JS-SPEED-5). Every syntax error the parser can
//! report is reported at load because the whole text is parsed then. The compiler raises a
//! few early errors of its own: an undeclared private name, invalid assignment and update
//! targets, a duplicate `__proto__`, duplicate private names, an illegal break/continue target
//! and nesting deeper than it handles. This walk finds every function whose subtree COULD
//! raise one of those (it is conservative: a false alarm only means the function is compiled
//! at load as before), so a function it passes always compiles at its first call.
//!
//! One walk gives EVERY function of the subtree its verdict (a refused construct refuses the
//! functions around it, not its siblings), so a refused function's inner functions are not
//! walked again when the compiler reaches them (JS-SPEED-5 fix round, item 4).

use crate::ast::*;

/// A function of the checked subtree (pre-order).
pub struct Seen<'a> {
    pub f: &'a Function,
    /// Nesting depth of its own subtree.
    pub depth: u32,
    /// Never skipped on a re-read, compiled with the code around it: called where it is
    /// written (`(function(){...})()`), or inside a class field initialiser or static block
    /// at any depth (the compiler compiles those from a copy, analysed on its own).
    pub pife: bool,
    /// Something in its subtree may make the compiler refuse it: compiled at load.
    pub bad: bool,
    /// Index of its last descendant in the list (itself when it has none).
    pub last: usize,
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
    seen: Vec<Seen<'a>>,
    /// The functions being walked (indices into `seen`, innermost last).
    open: Vec<usize>,
    /// Deepest point inside the function being walked.
    sub_max: u32,
    /// The next function met is the callee of a call (see `called_on_the_spot`).
    pife_next: bool,
    /// Inside a class field initialiser (or computed field key) or static block.
    synth: u32,
}

/// Checks `f` (compiled at nesting depth `at`); `visible(#name)` tells whether a private name
/// is declared by a class around `f`. Returns every function of the subtree with its verdict.
pub fn check<'a>(f: &'a Function, at: u32, limit: u32, visible: &dyn Fn(&str) -> bool) -> Vec<Seen<'a>> {
    let mut ck = Ck { visible, classes: Vec::new(), ctls: Vec::new(), depth: at, limit, seen: Vec::new(), open: Vec::new(), sub_max: at, pife_next: false, synth: 0 };
    ck.func(f);
    ck.seen
}

impl<'a> Ck<'a, '_> {
    /// The innermost function being walked is refused (and so every one around it).
    fn fail(&mut self) {
        if let Some(&i) = self.open.last() {
            self.seen[i].bad = true;
        }
    }

    /// Steps one level deeper; false (and the functions around refused) past the limit,
    /// where the walk does not go on.
    fn enter(&mut self) -> bool {
        #[cfg(test)]
        VISITS.with(|v| v.set(v.get() + 1));
        self.depth += 1;
        if self.depth > self.sub_max {
            self.sub_max = self.depth;
        }
        if self.depth > self.limit {
            self.depth -= 1;
            self.fail();
            return false;
        }
        true
    }

    fn leave(&mut self) {
        self.depth -= 1;
    }

    fn private(&mut self, n: &str) {
        if self.classes.iter().any(|c| c.contains(&n)) {
            return;
        }
        if !(self.visible)(&format!("#{}", n)) {
            self.fail();
        }
    }

    fn func(&mut self, f: &'a Function) {
        let pife = std::mem::take(&mut self.pife_next) || self.synth > 0;
        if !self.enter() {
            return;
        }
        let i = self.seen.len();
        self.seen.push(Seen { f, depth: 0, pife, bad: false, last: i });
        self.open.push(i);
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
        self.open.pop();
        let last = self.seen.len() - 1;
        let s = &mut self.seen[i];
        s.depth = self.sub_max - start;
        s.last = last;
        let bad = s.bad;
        if bad {
            self.fail();
        }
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
                    self.fail();
                }
                names.push(n);
            }
        }
        self.classes.push(names);
        if let Some(f) = &c.ctor {
            self.func(f);
        }
        for m in &c.members {
            let synth = matches!(m.kind, MemberKind::Field(_) | MemberKind::StaticBlock(_));
            self.synth += synth as u32;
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
            self.synth -= synth as u32;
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
            _ => self.fail(),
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
                    _ => self.fail(),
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
            self.fail();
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
            self.fail();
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

#[cfg(test)]
thread_local! {
    /// Nodes the check walks visited on this thread (tests: one walk per subtree).
    pub static VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
