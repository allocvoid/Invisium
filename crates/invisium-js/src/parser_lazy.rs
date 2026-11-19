//! Lazy compilation, parser side (JS-SPEED-5): recording where a function can be read again,
//! reading one function again from its record, and skipping the text of the functions nested
//! in it (their records say where they end).

use crate::ast::*;
use crate::lazy::{Rec, F_ASYNC, F_GEN, F_NO_SKIP, F_STRICT};
use crate::parser::{FnCtx, PResult, Parser};

const MODULE: u16 = 1 << 7;

impl<'a> Parser<'a> {
    /// The parser context as bits (what a re-read needs to parse the same way).
    pub fn ctx_bits(&self) -> u16 {
        let c = self.ctx;
        let mut b = 0u16;
        for (i, on) in [c.in_function, c.strict, c.allow_super_call, c.allow_super_prop, c.in_async, c.in_gen, c.new_target_ok].into_iter().enumerate() {
            if on {
                b |= 1 << i;
            }
        }
        if self.module.is_some() {
            b |= MODULE;
        }
        b
    }

    pub fn set_ctx_bits(&mut self, b: u16) {
        let on = |i: u16| b & (1 << i) != 0;
        self.ctx = FnCtx { in_function: on(0), strict: on(1), allow_super_call: on(2), allow_super_prop: on(3), in_async: on(4), in_gen: on(5), new_target_ok: on(6) };
        if b & MODULE != 0 && self.module.is_none() {
            self.module = Some(ModuleInfo::default());
        }
    }

    /// Where the function whose text continues at the current token can be read again.
    pub fn reparse_entry(&self) -> Reparse {
        let p = self.pos();
        Reparse { entry: self.tok.start as u32, end: 0, line: p.line, col: p.col, ctx: self.ctx_bits(), skipped: false }
    }

    /// On a re-read: the record of a nested function (an arrow function when `arrow`) whose
    /// text starts at the current token.
    pub fn skippable(&self, arrow: bool) -> Option<Rec> {
        let (set, lo, hi) = self.skip?;
        let e = self.tok.start as u32;
        if e <= lo || e >= hi {
            return None;
        }
        let r = set.find(e)?;
        if (r.kind() == FuncKind::Arrow) != arrow || r.has(F_NO_SKIP) {
            return None;
        }
        Some(*r)
    }

    /// Jumps over the function `r` describes; returns a body-less stand-in for it.
    pub fn skip_function(&mut self, r: Rec, name: Option<String>, kind: FuncKind, start: usize, pos: Pos) -> PResult<Function> {
        self.lex.pos = r.end as usize;
        let next = self.lex.next_token();
        self.tok = self.lexed(next)?;
        self.prev_end = r.end as usize;
        Ok(Function {
            name,
            self_binding: false,
            params: Vec::new(),
            rest: None,
            body: Vec::new(),
            kind,
            is_async: r.has(F_ASYNC),
            is_gen: r.has(F_GEN),
            strict: r.has(F_STRICT),
            simple_params: true,
            pos,
            source: (start, r.end as usize),
            reparse: Reparse { entry: r.entry, end: r.end, line: r.line, col: r.col, ctx: r.ctx, skipped: true },
        })
    }

    /// `assign` on a re-read: an arrow function with a record is skipped.
    pub fn skip_arrow(&mut self) -> PResult<Option<Expr>> {
        let Some(r) = self.skippable(true) else { return Ok(None) };
        let (start, pos) = (self.tok.start, self.pos());
        let f = self.skip_function(r, None, FuncKind::Arrow, start, pos)?;
        Ok(Some(Expr::Function(Box::new(f))))
    }

    /// Reads the function `r` describes again; the parser stands at its entry. `start` is
    /// where its source text starts (for `toString`), `name` its name.
    pub fn reparse_root(&mut self, r: &Rec, name: Option<String>, start: usize) -> PResult<Function> {
        self.set_ctx_bits(r.ctx);
        let kind = r.kind();
        if kind != FuncKind::Arrow {
            return self.function_rest_ex(name, kind, (r.has(F_ASYNC), r.has(F_GEN)), start, r.pos);
        }
        let is_async = r.has(F_ASYNC);
        if is_async {
            self.advance()?;
        }
        let e = if self.is("(") {
            self.paren_or_arrow(start, r.pos, is_async)?
        } else {
            let ppos = self.pos();
            let n = self.ident_name()?;
            self.expect("=>")?;
            self.arrow_body(vec![Pattern::Ident(n, ppos)], None, start, r.pos, is_async)?
        };
        match e {
            Expr::Function(f) if f.kind == FuncKind::Arrow => Ok(*f),
            _ => Err(self.error("internal error: the text is not the arrow function compiled")),
        }
    }
}
