//! XPath 1.0 expressions: the lexer (with the standard's rules that tell `*` and `div` the
//! operators from a name test and an element named `div`) and a recursive-descent parser into
//! [`Expr`]. Evaluation is in `xpath.rs`.
//!
//! Bounds: an expression is at most [`MAX_EXPR_LEN`] bytes and nests at most [`MAX_DEPTH`]
//! levels (parentheses, predicates, function arguments, unary minus), so a hostile expression
//! cannot exhaust the stack. A chain of operators of one precedence (`a or b or c ...`, as
//! generated expressions write) is one flat [`Expr::Chain`], parsed and evaluated in a loop,
//! so its length is bounded only by the expression's.

/// Longest expression accepted (bytes).
pub(crate) const MAX_EXPR_LEN: usize = 64 * 1024;
/// Deepest nesting accepted (parentheses, predicates, function arguments, unary minus).
pub(crate) const MAX_DEPTH: usize = 64;
const NEST: usize = 1;

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    LParen, RParen, LBrack, RBrack, Dot, DotDot, At, Comma, ColonColon,
    Slash, DSlash, Pipe, Plus, Minus, Eq, Ne, Lt, Le, Gt, Ge,
    Mul, And, Or, Mod, Div,
    Lit(String),
    Num(f64),
    Var(String),
    Func(String),
    NodeType(String),
    Axis(String),
    /// prefix, local name (`None`: `*`)
    Name(Option<String>, Option<String>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Axis {
    Ancestor, AncestorOrSelf, Attribute, Child, Descendant, DescendantOrSelf,
    Following, FollowingSibling, Namespace, Parent, Preceding, PrecedingSibling, SelfAxis,
}

impl Axis {
    pub(crate) fn reverse(self) -> bool {
        matches!(self, Axis::Ancestor | Axis::AncestorOrSelf | Axis::Preceding | Axis::PrecedingSibling)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Test {
    /// `*`, `prefix:*`, `name`, `prefix:name`
    Name { prefix: Option<String>, local: Option<String> },
    Node,
    Text,
    Comment,
    /// `processing-instruction()`: the engine's documents hold none
    Pi,
}

#[derive(Clone, Debug)]
pub(crate) struct Step {
    pub axis: Axis,
    pub test: Test,
    pub preds: Vec<Expr>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Op {
    Or, And, Eq, Ne, Lt, Le, Gt, Ge, Add, Sub, Mul, Div, Mod, Union,
}

#[derive(Clone, Debug)]
pub(crate) enum Expr {
    /// `first op1 e1 op2 e2 ...`, left to right (one precedence level)
    Chain(Box<Expr>, Vec<(Op, Expr)>),
    Neg(Box<Expr>),
    Lit(String),
    Num(f64),
    Var(String),
    Func(String, Vec<Expr>),
    /// a primary expression with predicates
    Filter(Box<Expr>, Vec<Expr>),
    /// `start` is `None` for a path from the context node, `Some(None)` from the root and
    /// `Some(Some(e))` from what `e` gives
    Path(Option<Option<Box<Expr>>>, Vec<Step>),
}

fn is_name_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || (c as u32) > 0x7f
}
fn is_name_char(c: char) -> bool {
    is_name_start(c) || c.is_ascii_digit() || c == '.' || c == '-' || (c as u32) == 0xb7
}

/// The lexer: raw tokens, then the standard's disambiguation (section 3.7).
fn lex(src: &str) -> Result<Vec<Tok>, String> {
    let cs: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut out: Vec<Tok> = Vec::new();
    let next_non_ws = |mut j: usize| {
        while j < cs.len() && cs[j].is_whitespace() {
            j += 1;
        }
        j
    };
    while i < cs.len() {
        let c = cs[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        // (an operator may follow: `*` is multiplication and a name is an operator name)
        let operand_before = matches!(out.last(), Some(t) if !matches!(t, Tok::At | Tok::ColonColon | Tok::LParen | Tok::LBrack | Tok::Comma
            | Tok::Slash | Tok::DSlash | Tok::Pipe | Tok::Plus | Tok::Minus | Tok::Eq | Tok::Ne | Tok::Lt | Tok::Le | Tok::Gt | Tok::Ge
            | Tok::Mul | Tok::And | Tok::Or | Tok::Mod | Tok::Div));
        let two = |a: char, b: char| c == a && cs.get(i + 1) == Some(&b);
        let (tok, len) = match c {
            '(' => (Tok::LParen, 1),
            ')' => (Tok::RParen, 1),
            '[' => (Tok::LBrack, 1),
            ']' => (Tok::RBrack, 1),
            '@' => (Tok::At, 1),
            ',' => (Tok::Comma, 1),
            '|' => (Tok::Pipe, 1),
            '+' => (Tok::Plus, 1),
            '-' => (Tok::Minus, 1),
            '=' => (Tok::Eq, 1),
            _ if two(':', ':') => (Tok::ColonColon, 2),
            _ if two('/', '/') => (Tok::DSlash, 2),
            '/' => (Tok::Slash, 1),
            _ if two('!', '=') => (Tok::Ne, 2),
            _ if two('<', '=') => (Tok::Le, 2),
            _ if two('>', '=') => (Tok::Ge, 2),
            '<' => (Tok::Lt, 1),
            '>' => (Tok::Gt, 1),
            _ if two('.', '.') => (Tok::DotDot, 2),
            '.' if !cs.get(i + 1).is_some_and(|d| d.is_ascii_digit()) => (Tok::Dot, 1),
            '*' if operand_before => (Tok::Mul, 1),
            '*' => (Tok::Name(None, None), 1),
            '"' | '\'' => {
                let end = cs[i + 1..].iter().position(|&d| d == c).ok_or("unterminated string")?;
                (Tok::Lit(cs[i + 1..i + 1 + end].iter().collect()), end + 2)
            }
            '0'..='9' | '.' => {
                let mut j = i;
                while j < cs.len() && cs[j].is_ascii_digit() {
                    j += 1;
                }
                if j < cs.len() && cs[j] == '.' {
                    j += 1;
                    while j < cs.len() && cs[j].is_ascii_digit() {
                        j += 1;
                    }
                }
                let s: String = cs[i..j].iter().collect();
                (Tok::Num(s.parse::<f64>().map_err(|_| "bad number")?), j - i)
            }
            '$' => {
                let (name, len) = qname(&cs, i + 1).ok_or("bad variable name")?;
                (Tok::Var(name), len + 1)
            }
            _ if is_name_start(c) => {
                let mut j = i;
                while j < cs.len() && is_name_char(cs[j]) {
                    j += 1;
                }
                let first: String = cs[i..j].iter().collect();
                if operand_before {
                    let t = match first.as_str() {
                        "and" => Tok::And,
                        "or" => Tok::Or,
                        "mod" => Tok::Mod,
                        "div" => Tok::Div,
                        _ => return Err(format!("unexpected name '{first}'")),
                    };
                    (t, j - i)
                } else if cs.get(j) == Some(&':') && cs.get(j + 1) != Some(&':') {
                    // prefix:local or prefix:*
                    if cs.get(j + 1) == Some(&'*') {
                        (Tok::Name(Some(first), None), j + 2 - i)
                    } else {
                        let (whole, len) = qname(&cs, i).ok_or("bad qualified name")?;
                        let k = next_non_ws(i + len);
                        if cs.get(k) == Some(&'(') {
                            (Tok::Func(whole), len)
                        } else {
                            let (p, l) = whole.split_once(':').unwrap_or(("", &whole));
                            (Tok::Name(Some(p.to_string()), Some(l.to_string())), len)
                        }
                    }
                } else {
                    let k = next_non_ws(j);
                    if cs.get(k) == Some(&'(') {
                        if matches!(first.as_str(), "comment" | "text" | "processing-instruction" | "node") {
                            (Tok::NodeType(first), j - i)
                        } else {
                            (Tok::Func(first), j - i)
                        }
                    } else if cs.get(k) == Some(&':') && cs.get(k + 1) == Some(&':') {
                        (Tok::Axis(first), j - i)
                    } else {
                        (Tok::Name(None, Some(first)), j - i)
                    }
                }
            }
            _ => return Err(format!("unexpected character '{c}'")),
        };
        out.push(tok);
        i += len;
    }
    Ok(out)
}

/// A QName at `i`: (`prefix:local` or `local`, its length in chars).
fn qname(cs: &[char], i: usize) -> Option<(String, usize)> {
    let name_at = |j: usize| -> usize {
        if j >= cs.len() || !is_name_start(cs[j]) {
            return 0;
        }
        let mut k = j;
        while k < cs.len() && is_name_char(cs[k]) {
            k += 1;
        }
        k - j
    };
    let a = name_at(i);
    if a == 0 {
        return None;
    }
    let mut len = a;
    if cs.get(i + a) == Some(&':') && cs.get(i + a + 1) != Some(&':') {
        let b = name_at(i + a + 1);
        if b == 0 {
            return None;
        }
        len += 1 + b;
    }
    Some((cs[i..i + len].iter().collect(), len))
}

struct Parser {
    toks: Vec<Tok>,
    at: usize,
    depth: usize,
}

type PRes<T> = Result<T, String>;

/// Parse an expression. Errors are messages for a `SyntaxError`.
pub(crate) fn parse(src: &str) -> PRes<Expr> {
    if src.len() > MAX_EXPR_LEN {
        return Err("expression too long".into());
    }
    let toks = lex(src)?;
    let mut p = Parser { toks, at: 0, depth: 0 };
    let e = p.or()?;
    if p.at != p.toks.len() {
        return Err("unexpected token after the expression".into());
    }
    Ok(e)
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.at)
    }
    fn eat(&mut self, t: &Tok) -> bool {
        if self.peek() == Some(t) {
            self.at += 1;
            true
        } else {
            false
        }
    }
    fn expect(&mut self, t: &Tok) -> PRes<()> {
        if self.eat(t) {
            Ok(())
        } else {
            Err(format!("expected {t:?}"))
        }
    }
    fn deeper(&mut self) -> PRes<()> {
        self.depth += NEST;
        if self.depth > MAX_DEPTH {
            return Err("expression nested too deeply".into());
        }
        Ok(())
    }

    fn binary(&mut self, next: fn(&mut Parser) -> PRes<Expr>, ops: &[(Tok, Op)]) -> PRes<Expr> {
        let first = next(self)?;
        let mut rest = Vec::new();
        'outer: loop {
            for (t, op) in ops {
                if self.eat(t) {
                    rest.push((*op, next(self)?));
                    continue 'outer;
                }
            }
            return Ok(if rest.is_empty() { first } else { Expr::Chain(Box::new(first), rest) });
        }
    }
    fn or(&mut self) -> PRes<Expr> {
        self.deeper()?;
        let e = self.binary(Parser::and, &[(Tok::Or, Op::Or)]);
        self.depth -= NEST;
        e
    }
    fn and(&mut self) -> PRes<Expr> {
        self.binary(Parser::equality, &[(Tok::And, Op::And)])
    }
    fn equality(&mut self) -> PRes<Expr> {
        self.binary(Parser::relational, &[(Tok::Eq, Op::Eq), (Tok::Ne, Op::Ne)])
    }
    fn relational(&mut self) -> PRes<Expr> {
        self.binary(Parser::additive, &[(Tok::Lt, Op::Lt), (Tok::Le, Op::Le), (Tok::Gt, Op::Gt), (Tok::Ge, Op::Ge)])
    }
    fn additive(&mut self) -> PRes<Expr> {
        self.binary(Parser::multiplicative, &[(Tok::Plus, Op::Add), (Tok::Minus, Op::Sub)])
    }
    fn multiplicative(&mut self) -> PRes<Expr> {
        self.binary(Parser::unary, &[(Tok::Mul, Op::Mul), (Tok::Div, Op::Div), (Tok::Mod, Op::Mod)])
    }
    fn unary(&mut self) -> PRes<Expr> {
        if self.eat(&Tok::Minus) {
            self.deeper()?;
            let e = self.unary()?;
            self.depth -= NEST;
            return Ok(Expr::Neg(Box::new(e)));
        }
        self.binary(Parser::path, &[(Tok::Pipe, Op::Union)])
    }

    fn path(&mut self) -> PRes<Expr> {
        match self.peek() {
            Some(Tok::Slash) => {
                self.at += 1;
                // `/` alone is the root; a step may follow
                let steps = if self.starts_step() { self.relative(Vec::new())? } else { Vec::new() };
                Ok(Expr::Path(Some(None), steps))
            }
            Some(Tok::DSlash) => {
                self.at += 1;
                let steps = self.relative(vec![dos()])?;
                Ok(Expr::Path(Some(None), steps))
            }
            Some(Tok::Lit(_) | Tok::Num(_) | Tok::Var(_) | Tok::Func(_) | Tok::LParen) => {
                let primary = self.primary()?;
                let preds = self.predicates()?;
                let filter = if preds.is_empty() { primary } else { Expr::Filter(Box::new(primary), preds) };
                let first = match self.peek() {
                    Some(Tok::Slash) => Vec::new(),
                    Some(Tok::DSlash) => vec![dos()],
                    _ => return Ok(filter),
                };
                self.at += 1;
                let steps = self.relative(first)?;
                Ok(Expr::Path(Some(Some(Box::new(filter))), steps))
            }
            _ => {
                let steps = self.relative(Vec::new())?;
                Ok(Expr::Path(None, steps))
            }
        }
    }

    fn starts_step(&self) -> bool {
        matches!(self.peek(), Some(Tok::Dot | Tok::DotDot | Tok::At | Tok::Axis(_) | Tok::NodeType(_) | Tok::Name(..)))
    }

    /// Steps separated by `/` and `//`, appended to `steps`.
    fn relative(&mut self, mut steps: Vec<Step>) -> PRes<Vec<Step>> {
        loop {
            steps.push(self.step()?);
            if self.eat(&Tok::Slash) {
                continue;
            }
            if self.eat(&Tok::DSlash) {
                steps.push(dos());
                continue;
            }
            return Ok(steps);
        }
    }

    fn step(&mut self) -> PRes<Step> {
        if self.eat(&Tok::Dot) {
            return Ok(Step { axis: Axis::SelfAxis, test: Test::Node, preds: Vec::new() });
        }
        if self.eat(&Tok::DotDot) {
            return Ok(Step { axis: Axis::Parent, test: Test::Node, preds: Vec::new() });
        }
        let axis = if self.eat(&Tok::At) {
            Axis::Attribute
        } else if let Some(Tok::Axis(name)) = self.peek().cloned() {
            self.at += 1;
            self.expect(&Tok::ColonColon)?;
            axis_named(&name).ok_or_else(|| format!("unknown axis '{name}'"))?
        } else {
            Axis::Child
        };
        let test = match self.peek().cloned() {
            Some(Tok::Name(prefix, local)) => {
                self.at += 1;
                Test::Name { prefix, local }
            }
            Some(Tok::NodeType(kind)) => {
                self.at += 1;
                self.expect(&Tok::LParen)?;
                if kind == "processing-instruction" {
                    if let Some(Tok::Lit(_)) = self.peek() {
                        self.at += 1;
                    }
                }
                self.expect(&Tok::RParen)?;
                match kind.as_str() {
                    "node" => Test::Node,
                    "text" => Test::Text,
                    "comment" => Test::Comment,
                    _ => Test::Pi,
                }
            }
            _ => return Err("expected a node test".into()),
        };
        let preds = self.predicates()?;
        Ok(Step { axis, test, preds })
    }

    fn predicates(&mut self) -> PRes<Vec<Expr>> {
        let mut out = Vec::new();
        while self.eat(&Tok::LBrack) {
            out.push(self.or()?);
            self.expect(&Tok::RBrack)?;
        }
        Ok(out)
    }

    fn primary(&mut self) -> PRes<Expr> {
        match self.peek().cloned() {
            Some(Tok::Lit(s)) => {
                self.at += 1;
                Ok(Expr::Lit(s))
            }
            Some(Tok::Num(n)) => {
                self.at += 1;
                Ok(Expr::Num(n))
            }
            Some(Tok::Var(v)) => {
                self.at += 1;
                Ok(Expr::Var(v))
            }
            Some(Tok::LParen) => {
                self.at += 1;
                let e = self.or()?;
                self.expect(&Tok::RParen)?;
                Ok(e)
            }
            Some(Tok::Func(name)) => {
                self.at += 1;
                self.expect(&Tok::LParen)?;
                let mut args = Vec::new();
                if !self.eat(&Tok::RParen) {
                    loop {
                        args.push(self.or()?);
                        if self.eat(&Tok::Comma) {
                            continue;
                        }
                        self.expect(&Tok::RParen)?;
                        break;
                    }
                }
                check_function(&name, args.len())?;
                Ok(Expr::Func(name, args))
            }
            _ => Err("expected an expression".into()),
        }
    }
}

fn dos() -> Step {
    Step { axis: Axis::DescendantOrSelf, test: Test::Node, preds: Vec::new() }
}

fn axis_named(s: &str) -> Option<Axis> {
    Some(match s {
        "ancestor" => Axis::Ancestor,
        "ancestor-or-self" => Axis::AncestorOrSelf,
        "attribute" => Axis::Attribute,
        "child" => Axis::Child,
        "descendant" => Axis::Descendant,
        "descendant-or-self" => Axis::DescendantOrSelf,
        "following" => Axis::Following,
        "following-sibling" => Axis::FollowingSibling,
        "namespace" => Axis::Namespace,
        "parent" => Axis::Parent,
        "preceding" => Axis::Preceding,
        "preceding-sibling" => Axis::PrecedingSibling,
        "self" => Axis::SelfAxis,
        _ => return None,
    })
}

/// The core function library: a name it does not have, or the wrong number of arguments, is
/// an error when the expression is made (as in other browsers).
fn check_function(name: &str, n: usize) -> PRes<()> {
    let (lo, hi) = match name {
        "last" | "position" | "true" | "false" => (0, 0),
        "count" | "id" | "not" | "boolean" | "lang" | "sum" | "floor" | "ceiling" | "round" => (1, 1),
        "local-name" | "namespace-uri" | "name" | "string" | "string-length" | "normalize-space" | "number" => (0, 1),
        "starts-with" | "contains" | "substring-before" | "substring-after" => (2, 2),
        "substring" => (2, 3),
        "translate" => (3, 3),
        "concat" => (2, usize::MAX),
        _ => return Err(format!("unknown function '{name}'")),
    };
    if n < lo || n > hi {
        return Err(format!("wrong number of arguments to {name}()"));
    }
    Ok(())
}

/// The namespace prefixes `e` uses in name tests (to be resolved before evaluation).
pub(crate) fn prefixes(e: &Expr, out: &mut Vec<String>) {
    match e {
        Expr::Chain(a, rest) => {
            prefixes(a, out);
            rest.iter().for_each(|(_, b)| prefixes(b, out));
        }
        Expr::Neg(a) => prefixes(a, out),
        Expr::Lit(_) | Expr::Num(_) | Expr::Var(_) => {}
        Expr::Func(_, args) => args.iter().for_each(|a| prefixes(a, out)),
        Expr::Filter(p, preds) => {
            prefixes(p, out);
            preds.iter().for_each(|a| prefixes(a, out));
        }
        Expr::Path(start, steps) => {
            if let Some(Some(s)) = start {
                prefixes(s, out);
            }
            for st in steps {
                if let Test::Name { prefix: Some(p), .. } = &st.test {
                    if !out.iter().any(|q| q == p) {
                        out.push(p.clone());
                    }
                }
                st.preds.iter().for_each(|a| prefixes(a, out));
            }
        }
    }
}
