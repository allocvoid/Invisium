//! A runtime's instance of a compiled function. `FuncCode` is immutable and may be shared
//! between threads (`Script`); `Code` wraps it with what belongs to one runtime: a cheap
//! non-atomic handle for frames and closures, and the instances of its nested functions.

use crate::bytecode::FuncCode;
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

pub struct Code {
    pub f: Arc<FuncCode>,
    /// The script's names as atoms of this runtime (shared by every function of the script).
    pub atoms: Rc<[crate::value::Atom]>,
    /// Instances of `f.children`, made on first use.
    kids: RefCell<Vec<Option<Rc<Code>>>>,
    /// Inline caches, one per op, made when the code first runs (see `ic.rs`).
    ics: OnceCell<Box<[Cell<u32>]>>,
    /// The function's name as an atom of this runtime, once interned.
    pub name_atom: Cell<Option<crate::value::Atom>>,
    /// A lazily compiled function (`f.lazy`): its compiled code, made on the first call.
    pub compiled: OnceCell<Rc<Code>>,
}

impl Code {
    pub fn new(f: Arc<FuncCode>, atoms: Rc<[crate::value::Atom]>) -> Rc<Code> {
        Rc::new(Code { f, atoms, kids: RefCell::new(Vec::new()), ics: OnceCell::new(), name_atom: Cell::new(None), compiled: OnceCell::new() })
    }

    /// The inline-cache slots, indexed by pc.
    #[inline]
    pub fn ics(&self) -> &[Cell<u32>] {
        self.ics.get_or_init(|| (0..self.f.ops.len()).map(|_| Cell::new(0)).collect())
    }

    /// The instance of nested function `i`.
    pub fn child(&self, i: usize) -> Option<Rc<Code>> {
        let mut kids = self.kids.borrow_mut();
        if let Some(Some(k)) = kids.get(i) {
            return Some(k.clone());
        }
        let f = self.f.children.get(i)?.clone();
        if kids.len() < self.f.children.len() {
            kids.resize(self.f.children.len(), None);
        }
        let k = Code::new(f, self.atoms.clone());
        kids[i] = Some(k.clone());
        Some(k)
    }
}

impl std::ops::Deref for Code {
    type Target = FuncCode;
    #[inline]
    fn deref(&self) -> &FuncCode {
        &self.f
    }
}
