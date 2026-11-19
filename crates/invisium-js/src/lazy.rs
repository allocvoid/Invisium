//! Lazy compilation (JS-SPEED-5). At load the whole text is parsed (every parse-time syntax
//! error is reported then) and analysed, but a function body is compiled only on its first
//! call. What an uncompiled function keeps (see the notes in `progress-JS-SPEED-5.md`):
//! a stub `FuncCode` without ops, and a `Rec` saying where to read its text again, in which
//! parser context, what its capture analysis found and how deep it nests. The records of one
//! compile share one `LazySet`. Compiler side: `compile_lazy.rs`; check: `lazy_check.rs`.
//!
//! Switch: lazy compilation is OFF unless `INVISIUM_JS_LAZY=1` is set in the environment;
//! otherwise everything is compiled eagerly, as before.

use crate::ast::{FuncKind, Pos};
use crate::bytecode::FnInfo;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};

/// 0 = not decided yet, 1 = eager, 2 = lazy.
static MODE: AtomicU8 = AtomicU8::new(0);

/// Whether new compiles are lazy.
pub fn enabled() -> bool {
    match MODE.load(Ordering::Relaxed) {
        1 => false,
        2 => true,
        _ => {
            let lazy = std::env::var("INVISIUM_JS_LAZY").map(|v| v.trim() == "1").unwrap_or(false);
            MODE.store(if lazy { 2 } else { 1 }, Ordering::Relaxed);
            lazy
        }
    }
}

/// Benchmarks: force a mode for the whole process (None: back to the environment's).
#[allow(dead_code)]
pub fn set_mode(lazy: Option<bool>) {
    MODE.store(lazy.map_or(0, |l| if l { 2 } else { 1 }), Ordering::Relaxed);
}

/// Functions nesting deeper than this (checker units, from the compiler's depth at the
/// function) are compiled at load: the compiler's own limit and stack need stay as before.
pub const DEPTH_LIMIT: u32 = 1000;
/// A function at most this deep is compiled on the calling thread when enough native stack
/// is left (`INLINE_STACK`); deeper ones go to the compile helper with its large stack.
pub const INLINE_DEPTH: u32 = 64;
pub const INLINE_STACK: usize = 256 * 1024;

pub const F_ASYNC: u16 = 1;
pub const F_GEN: u16 = 2;
pub const F_STRICT: u16 = 4;
pub const F_NAMED: u16 = 8;
pub const F_ARGS: u16 = 16;
pub const F_ARROW_THIS: u16 = 32;
pub const F_HAS_EVAL: u16 = 64;
pub const F_DIRECT_EVAL: u16 = 128;
pub const F_EVAL_ARGS: u16 = 256;
pub const F_SELF: u16 = 512;
/// Called where it is written (`(function(){...})()`): never skipped on a re-read, and
/// compiled together with the function around it.
pub const F_NO_SKIP: u16 = 1024;

/// One function of a lazily compiled subtree.
#[derive(Clone, Copy, Debug)]
pub struct Rec {
    /// Byte offset of the parameter list's `(` (an arrow: its first token), and just past the
    /// function's text.
    pub entry: u32,
    pub end: u32,
    /// Line and column of `entry`.
    pub line: u32,
    pub col: u32,
    pub pos: Pos,
    pub length: u32,
    /// The names nested functions mention: `pool[inner_at..inner_at + inner_len]`.
    pub inner_at: u32,
    pub inner_len: u32,
    /// Parser context at `entry` (`Parser::ctx_bits`).
    pub ctx: u16,
    pub flags: u16,
    pub depth: u16,
    pub kind: u8,
}

impl Rec {
    pub fn has(&self, flag: u16) -> bool {
        self.flags & flag != 0
    }

    pub fn kind(&self) -> FuncKind {
        kind_of(self.kind)
    }
}

pub fn kind_code(k: FuncKind) -> u8 {
    match k {
        FuncKind::Normal => 0,
        FuncKind::Arrow => 1,
        FuncKind::Method => 2,
        FuncKind::Getter => 3,
        FuncKind::Setter => 4,
        FuncKind::BaseCtor => 5,
        FuncKind::DerivedCtor => 6,
        FuncKind::ClassInit => 7,
    }
}

pub fn kind_of(c: u8) -> FuncKind {
    match c {
        1 => FuncKind::Arrow,
        2 => FuncKind::Method,
        3 => FuncKind::Getter,
        4 => FuncKind::Setter,
        5 => FuncKind::BaseCtor,
        6 => FuncKind::DerivedCtor,
        7 => FuncKind::ClassInit,
        _ => FuncKind::Normal,
    }
}

/// The records of one compile, sorted by `entry` (a function's subtree is then the records
/// whose entry lies inside its text).
#[derive(Debug, Default)]
pub struct LazySet {
    pub recs: Vec<Rec>,
    pub pool: Vec<u32>,
    pub names: Vec<Box<str>>,
}

impl LazySet {
    pub fn find(&self, entry: u32) -> Option<&Rec> {
        let i = self.recs.binary_search_by_key(&entry, |r| r.entry).ok()?;
        self.recs.get(i)
    }

    pub fn inner(&self, r: &Rec) -> impl Iterator<Item = &str> {
        let at = r.inner_at as usize;
        let ids = self.pool.get(at..at + r.inner_len as usize).unwrap_or(&[]);
        ids.iter().map(|&i| &*self.names[i as usize])
    }
}

/// The enclosing scopes of an uncompiled function, as the compiler saw them where it would
/// have compiled it (heap bindings only, as for direct `eval`; see `snapshot_scopes`).
#[derive(Debug)]
pub struct ScopeChain {
    pub up: Option<Arc<ScopeChain>>,
    pub fns: Vec<FnInfo>,
}

/// What an uncompiled function's `FuncCode` carries.
#[derive(Debug)]
pub struct LazyStub {
    pub set: Arc<OnceLock<LazySet>>,
    pub entry: u32,
    pub chain: Arc<ScopeChain>,
}

/// One scope of a `ScopeChain` in the compiler's own form, built once and shared by every
/// function compiled under it (a big bundle scope is then not copied per compile).
pub struct Frozen {
    pub bindings: Vec<crate::compiler::Binding>,
    index: Option<std::collections::HashMap<Box<str>, u32>>,
}

impl std::fmt::Debug for Frozen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Frozen({} bindings)", self.bindings.len())
    }
}

impl Frozen {
    pub fn new(s: &crate::bytecode::ScopeInfo) -> Self {
        use crate::compiler::{Binding, Loc};
        let bindings: Vec<Binding> = s.bindings.iter().map(|(n, slot, k)| Binding { name: n.clone(), loc: Loc::Env(*slot), kind: crate::compile_eval::code_kind(*k) }).collect();
        let index = (bindings.len() > 12).then(|| bindings.iter().enumerate().map(|(i, b)| (Box::<str>::from(b.name.as_str()), i as u32)).collect());
        Frozen { bindings, index }
    }

    pub fn find(&self, name: &str) -> Option<&crate::compiler::Binding> {
        match &self.index {
            Some(ix) => ix.get(name).map(|&i| &self.bindings[i as usize]),
            None => self.bindings.iter().rev().find(|b| b.name == name),
        }
    }
}


/// Counts what uncompiled functions keep, each thing once however many closures share it:
/// a stub's own data, a compile's record set, a scope-chain node, a scope snapshot.
#[derive(Default)]
pub struct KeptCount {
    seen: std::collections::HashSet<usize>,
}

impl KeptCount {
    fn first<T>(&mut self, p: *const T) -> bool {
        self.seen.insert(p as usize)
    }

    /// The bytes not counted yet that the stub `code` (a `FuncCode` with `lazy`) keeps.
    pub fn charge(&mut self, code: &crate::bytecode::FuncCode) -> usize {
        let Some(lz) = &code.lazy else { return 0 };
        if !self.first(code) {
            return 0;
        }
        let mut n = std::mem::size_of::<LazyStub>();
        if self.first(Arc::as_ptr(&lz.set)) {
            if let Some(s) = lz.set.get() {
                n += s.recs.capacity() * std::mem::size_of::<Rec>() + s.pool.capacity() * 4 + s.names.iter().map(|x| 16 + x.len()).sum::<usize>();
            }
        }
        let mut at = Some(&lz.chain);
        while let Some(c) = at {
            if !self.first(Arc::as_ptr(c)) {
                break;
            }
            n += std::mem::size_of::<ScopeChain>() + c.fns.len() * std::mem::size_of::<FnInfo>();
            for f in &c.fns {
                n += f.scopes.len() * 8;
                for s in &f.scopes {
                    if self.first(Arc::as_ptr(s)) {
                        n += std::mem::size_of::<crate::bytecode::ScopeInfo>() + s.bindings.iter().map(|b| 32 + b.0.len()).sum::<usize>();
                        // the compiler's form, once made, holds the bindings again plus an index
                        if let Some(fz) = s.frozen.get() {
                            n += fz.bindings.len() * 48 + if fz.bindings.len() > 12 { fz.bindings.len() * 40 } else { 0 };
                        }
                    }
                }
            }
            at = c.up.as_ref();
        }
        n
    }
}
