//! Lazy compilation, runtime side (JS-SPEED-5): the first call of an uncompiled function
//! compiles it (`compile_lazy::compile_stub`) and the closure then points at the result.

use crate::rtcode::Code;
use crate::runtime::*;
use crate::value::*;
use std::rc::Rc;

impl Runtime {
    /// The compiled code of `stub`, the code of closure `fobj`; compiles it on first use.
    pub(crate) fn lazy_code(&mut self, fobj: ObjId, stub: Rc<Code>) -> JsResult<Rc<Code>> {
        let done = match stub.compiled.get() {
            Some(d) => d.clone(),
            None => {
                let room = self.native_stack_budget.saturating_sub(self.stack_base.abs_diff(crate::vm::stack_addr()));
                let t = self.profile_clock();
                let compiled = crate::compile_lazy_code(&stub.f, room);
                self.profile_compile(t, false);
                let script = match compiled {
                    Ok(s) => s,
                    Err(e) => return Err(Exc::Throw(self.make_error("SyntaxError", &e.message))),
                };
                let atoms: Rc<[Atom]> = script.names.iter().map(|n| self.intern16(n)).collect::<Vec<Atom>>().into();
                let d = Code::new(script.top, atoms);
                let _ = stub.compiled.set(d.clone());
                d
            }
        };
        if let Some(c) = self.closure_mut(fobj) {
            c.code = done.clone();
        }
        Ok(done)
    }
}
