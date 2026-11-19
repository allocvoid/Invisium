//! Lazy compilation, compiler side (JS-SPEED-5; overview in `lazy.rs`): deciding that a
//! function becomes a stub, its records, the scope-chain snapshot, and the first-call compile.

use crate::analyze::{analyze_tree, Captured, Memo, Refs};
use crate::ast::*;
use crate::bytecode::*;
use crate::compiler::*;
use crate::lazy::*;
use crate::parser::{ParseError, Parser};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

/// The lazy-compilation state of one compile.
pub struct LazyState {
    pub on: bool,
    /// Records made by this compile (frozen into `cell` at its end).
    recs: Vec<Rec>,
    pool: Vec<u32>,
    names: Vec<Box<str>>,
    name_ids: HashMap<Box<str>, u32>,
    cell: Option<Arc<OnceLock<LazySet>>>,
    /// Compiling a function on its first call: the records of the functions in it.
    pub src: Option<Arc<OnceLock<LazySet>>>,
    /// ... and the scopes around it (the first `nstubs` entries of `fns` stand for them).
    pub base: Option<Arc<ScopeChain>>,
    pub nstubs: usize,
    cache: Option<([usize; 4], Arc<ScopeChain>)>,
    /// Bumped on every change to the compiler's scopes (snapshot sharing).
    pub ver: usize,
    /// The next function compiled is called on the spot: compile it now.
    pub eager_next: bool,
}

impl Default for LazyState {
    fn default() -> Self {
        LazyState {
            on: enabled(),
            recs: Vec::new(),
            pool: Vec::new(),
            names: Vec::new(),
            name_ids: HashMap::new(),
            cell: None,
            src: None,
            base: None,
            nstubs: 0,
            cache: None,
            ver: 0,
            eager_next: false,
        }
    }
}

/// A function whose text is this short is compiled with the code around it: its stub and
/// record would cost about what its code costs, and a separate compile more.
/// (64 bytes; the lazy tests set 0 so that every function goes through the lazy path.)
pub static SMALL: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(64);

fn is_small(f: &Function) -> bool {
    f.reparse.end.saturating_sub(f.reparse.entry) < SMALL.load(std::sync::atomic::Ordering::Relaxed)
}

fn addr(f: &Function) -> usize {
    f as *const Function as usize
}

fn fn_info(f: &FnState) -> FnInfo {
    FnInfo {
        kind: f.kind,
        strict: f.strict,
        is_script: f.is_script,
        is_eval: f.is_eval,
        scopes: f
            .scopes
            .iter()
            .map(|s| ScopeInfo {
                bindings: s
                    .all_bindings()
                    .iter()
                    .filter_map(|b| match b.loc {
                        Loc::Env(slot) => Some((b.name.clone(), slot, crate::compile_eval::kind_code(b.kind))),
                        Loc::Local(_) => None,
                    })
                    .collect(),
                env: s.env,
                obj_slot: s.obj_slot,
                is_with: s.is_with,
            })
            .collect(),
    }
}

impl Compiler {
    /// Called first by `compile_function`: makes `f` a stub and returns its child index, or
    /// returns None when `f` is to be compiled now.
    pub(crate) fn lazy_function(&mut self, f: &Function, name_hint: &Option<Str16>) -> CResult<Option<u32>> {
        let eager = std::mem::take(&mut self.lazy.eager_next);
        if f.reparse.skipped {
            return self.stub_from_record(f, name_hint).map(Some);
        }
        if !self.lazy.on || eager || f.reparse.end == 0 || is_small(f) {
            return Ok(None);
        }
        let seen = {
            let me = &*self;
            crate::lazy_check::check(f, me.depth, DEPTH_LIMIT, &|n| !matches!(me.resolve(n), Ref::Global))
        };
        let Some(seen) = seen else { return Ok(None) };
        // the capture analysis of every function of the subtree
        let memo = std::mem::take(&mut self.refs_memo);
        let mut local: Option<(Refs, Memo)> = None;
        if memo.get(addr(f)).is_none() {
            local = Some(analyze_tree(&f.params, f.rest.as_ref(), &f.body));
        }
        let mut refs = Vec::with_capacity(seen.len());
        for (i, s) in seen.iter().enumerate() {
            let r = match &mut local {
                Some((root, _)) if i == 0 => Some(std::mem::take(root)),
                Some((_, m)) => m.get(addr(s.f)),
                None => memo.get(addr(s.f)),
            };
            match r {
                Some(r) => refs.push(r),
                None => {
                    self.refs_memo = memo;
                    return Ok(None);
                }
            }
        }
        self.refs_memo = memo;
        // (the stub `FuncCode` itself is not charged: compiled code is not charged either)
        let mut kept = std::mem::size_of::<LazyStub>() as u32;
        for (s, r) in seen.iter().zip(&refs) {
            kept += self.push_rec(s.f, r, s.depth, s.pife);
        }
        let cell = self.lazy.cell.get_or_insert_with(Default::default).clone();
        let length = Self::param_length(f);
        Ok(Some(self.make_stub(f, name_hint, length, cell, kept)))
    }

    fn param_length(f: &Function) -> u32 {
        f.params.iter().take_while(|p| !matches!(p, Pattern::Default(..))).count() as u32
    }

    /// Adds the record of `g`; returns the bytes it keeps.
    fn push_rec(&mut self, g: &Function, r: &Refs, depth: u32, pife: bool) -> u32 {
        let at = self.lazy.pool.len() as u32;
        let lz = &mut self.lazy;
        r.inner.for_each_name(|n| {
            let id = match lz.name_ids.get(n) {
                Some(&id) => id,
                None => {
                    let id = lz.names.len() as u32;
                    lz.names.push(n.into());
                    lz.name_ids.insert(n.into(), id);
                    id
                }
            };
            lz.pool.push(id);
        });
        let inner_len = lz.pool.len() as u32 - at;
        let mut flags = 0;
        for (on, bit) in [
            (g.is_async, F_ASYNC),
            (g.is_gen, F_GEN),
            (g.strict, F_STRICT),
            (g.name.is_some(), F_NAMED),
            (r.uses_arguments, F_ARGS),
            (r.arrow_uses_this, F_ARROW_THIS),
            (r.has_eval, F_HAS_EVAL),
            (r.direct_eval, F_DIRECT_EVAL),
            (r.eval_uses_args, F_EVAL_ARGS),
            (g.self_binding, F_SELF),
            (pife || is_small(g), F_NO_SKIP),
        ] {
            if on {
                flags |= bit;
            }
        }
        let p = g.reparse;
        lz.recs.push(Rec {
            entry: p.entry,
            end: p.end,
            line: p.line,
            col: p.col,
            pos: g.pos,
            length: Self::param_length(g),
            inner_at: at,
            inner_len,
            ctx: p.ctx,
            flags,
            depth: depth.min(u16::MAX as u32) as u16,
            kind: kind_code(g.kind),
        });
        (std::mem::size_of::<Rec>() as u32) + 4 * inner_len
    }

    /// A stub for a function whose text was skipped on a re-read (it has a record).
    fn stub_from_record(&mut self, f: &Function, name_hint: &Option<Str16>) -> CResult<u32> {
        let internal = || ParseError { message: "internal error: lost lazy record".into(), line: f.pos.line, column: f.pos.col };
        let set = self.lazy.src.clone().ok_or_else(internal)?;
        let rec = *set.get().and_then(|s| s.find(f.reparse.entry)).ok_or_else(internal)?;
        let kept = (std::mem::size_of::<LazyStub>() + std::mem::size_of::<Rec>()) as u32 + 4 * rec.inner_len;
        Ok(self.make_stub(f, name_hint, rec.length, set, kept))
    }

    /// The capture analysis of a function read again in full on a re-read (one called on the
    /// spot, or the function being compiled), from its record.
    pub(crate) fn lazy_refs(&self, f: &Function) -> Option<Refs> {
        let set = self.lazy.src.as_ref()?.get()?;
        let r = set.find(f.reparse.entry).filter(|_| f.reparse.end != 0)?;
        let mut inner = Captured::default();
        set.inner(r).for_each(|n| inner.insert(n.to_string()));
        Some(Refs {
            inner,
            uses_arguments: r.has(F_ARGS),
            arrow_uses_this: r.has(F_ARROW_THIS),
            has_eval: r.has(F_HAS_EVAL),
            direct_eval: r.has(F_DIRECT_EVAL),
            eval_uses_args: r.has(F_EVAL_ARGS),
        })
    }

    fn make_stub(&mut self, f: &Function, name_hint: &Option<Str16>, length: u32, set: Arc<OnceLock<LazySet>>, kept: u32) -> u32 {
        let chain = self.chain();
        let name = match (&f.name, name_hint) {
            (Some(n), _) => s16(n),
            (None, Some(h)) => h.clone(),
            (None, None) => Vec::new(),
        };
        let code = FuncCode {
            name,
            ops: Vec::new(),
            children: Vec::new(),
            templates: Vec::new(),
            lines: Vec::new(),
            nlocals: 0,
            length,
            kind: f.kind,
            is_async: f.is_async,
            is_gen: f.is_gen,
            strict: f.strict,
            source: self.source.clone(),
            source_range: f.source,
            script: self.script.clone(),
            descs: Vec::new(),
            dyn_refs: Vec::new(),
            eval_scopes: Vec::new(),
            dynamic: self.dynamic,
            source_charge: self.source_charge,
            lazy: Some(Box::new(LazyStub { set, entry: f.reparse.entry, chain, kept })),
        };
        let parent = self.f();
        parent.children.push(Arc::new(code));
        parent.children.len() as u32 - 1
    }

    /// The scopes around the current point; shared while they do not change.
    fn chain(&mut self) -> Arc<ScopeChain> {
        let key = [
            self.lazy.ver,
            self.fns.len(),
            self.fns.iter().map(|f| f.scopes.len()).sum(),
            self.fns.last().and_then(|f| f.scopes.last()).map_or(0, |s| s.bindings.len()),
        ];
        if let Some((k, c)) = &self.lazy.cache {
            if *k == key {
                return c.clone();
            }
        }
        let fns = self.fns[self.lazy.nstubs.min(self.fns.len())..].iter().map(fn_info).collect();
        let c = Arc::new(ScopeChain { up: self.lazy.base.clone(), fns, frozen: OnceLock::new() });
        self.lazy.cache = Some((key, c.clone()));
        c
    }

    /// An enclosing function of a lazily compiled one, for name resolution only (as
    /// `push_stub` for direct eval, with the scopes shared instead of copied).
    fn push_frozen(&mut self, info: &FnInfo, scopes: &[Arc<Frozen>]) {
        self.new_fn(info.kind, info.strict, Default::default(), info.is_script);
        let f = self.f();
        f.capture_all = true;
        f.is_eval = info.is_eval;
        for (s, fz) in info.scopes.iter().zip(scopes) {
            f.scopes.push(Scope { env: s.env, obj_slot: s.obj_slot, is_with: s.is_with, frozen: Some(fz.clone()), ..Default::default() });
        }
        self.dyn_count += info.scopes.iter().filter(|s| s.obj_slot.is_some()).count() as u32;
    }

    /// At the end of a compile: the records become readable by the stubs made.
    pub(crate) fn freeze_lazy(&mut self) {
        let Some(cell) = self.lazy.cell.take() else { return };
        let mut recs = std::mem::take(&mut self.lazy.recs);
        recs.sort_unstable_by_key(|r| r.entry);
        let set = LazySet { recs, pool: std::mem::take(&mut self.lazy.pool), names: std::mem::take(&mut self.lazy.names) };
        let _ = cell.set(set);
    }
}

/// The nesting depth recorded for a stub (None: not a stub).
pub fn stub_depth(stub: &FuncCode) -> Option<u32> {
    let lz = stub.lazy.as_ref()?;
    Some(lz.set.get()?.find(lz.entry)?.depth as u32)
}

/// Compiles a stub's function (its first call). The result's `top` is the function.
pub fn compile_stub(stub: &FuncCode) -> Result<CompiledScript, ParseError> {
    let internal = |m: &str| ParseError { message: format!("internal error: {}", m), line: 0, column: 0 };
    let lz = stub.lazy.as_ref().ok_or_else(|| internal("not a lazy function"))?;
    let set = lz.set.get().ok_or_else(|| internal("lazy records missing"))?;
    let rec = *set.find(lz.entry).ok_or_else(|| internal("lazy record missing"))?;
    let src: &str = &stub.source;
    let mut p = Parser::new_at(src, rec.entry as usize, rec.end as usize, rec.line, rec.col)?;
    p.skip = Some((set, rec.entry, rec.end));
    let name = if rec.has(F_NAMED) { Some(String::from_utf16_lossy(&stub.name)) } else { None };
    let mut f = p.reparse_root(&rec, name, stub.source_range.0)?;
    drop(p);
    f.source = stub.source_range;
    f.self_binding = rec.has(F_SELF);
    f.pos = rec.pos;
    let mut c = Compiler {
        fns: Vec::new(),
        names: Vec::new(),
        name_map: HashMap::new(),
        source: stub.source.clone(),
        script: stub.script.clone(),
        depth: 0,
        dyn_count: 0,
        dynamic: stub.dynamic,
        refs_memo: Default::default(),
        source_charge: stub.source_charge,
        lazy: Default::default(),
    };
    c.lazy.on = true;
    c.lazy.src = Some(lz.set.clone());
    c.lazy.base = Some(lz.chain.clone());
    let mut chain = Vec::new();
    let mut at = Some(&lz.chain);
    while let Some(ch) = at {
        chain.push(ch);
        at = ch.up.as_ref();
    }
    for ch in chain.iter().rev() {
        for (info, scopes) in ch.fns.iter().zip(ch.frozen()) {
            c.push_frozen(info, scopes);
        }
    }
    if c.fns.is_empty() {
        return Err(internal("lazy scope chain empty"));
    }
    c.lazy.nstubs = c.fns.len();
    c.lazy.eager_next = true;
    let i = c.compile_function(&f, Some(stub.name.clone()))?;
    let code = c.f().children.remove(i as usize);
    c.freeze_lazy();
    Ok(CompiledScript { names: c.names, top: code })
}
