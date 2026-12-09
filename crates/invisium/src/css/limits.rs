//! Hard limits that keep hostile stylesheets from overflowing the stack or exhausting memory:
//! a page is not sandboxed, so either would abort every tab.

use super::selector::{Pseudo, Selector};
use std::cell::Cell;

/// Deepest nesting of style rules and block at-rules (`@media`, `@supports`, `@layer`) the parser
/// follows. Deeper rules are dropped whole; their text is skipped without recursing.
pub const MAX_NESTING_DEPTH: u32 = 32;
/// Deepest nesting of selectors inside selectors (`:is(:not(:is(...)))`).
pub const MAX_SELECTOR_DEPTH: u32 = 32;
/// Most compounds one complex selector may hold once `&` and implicit nesting are substituted.
/// Above it the selector is invalid, which drops its rule (and the rules nested in it).
pub const MAX_SELECTOR_NODES: usize = 4096;
/// Most elements one `:has()` match may visit; when it runs out the `:has()` does not match.
pub const MAX_HAS_STEPS: usize = 100_000;

/// Deepest nesting of `calc()`, `min()`, `max()`, `clamp()` and parentheses in one value.
pub const MAX_CALC_DEPTH: u32 = 64;

thread_local! {
    static SELECTOR_DEPTH: Cell<u32> = const { Cell::new(0) };
    static HAS_DEPTH: Cell<u32> = const { Cell::new(0) };
    static CALC_DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// Held while one calc sum is parsed; `None` when nested deeper than `MAX_CALC_DEPTH`.
pub struct CalcDepth(());

impl CalcDepth {
    pub fn enter() -> Option<CalcDepth> {
        let d = CALC_DEPTH.with(|c| c.get());
        if d >= MAX_CALC_DEPTH {
            return None;
        }
        CALC_DEPTH.with(|c| c.set(d + 1));
        Some(CalcDepth(()))
    }
}

impl Drop for CalcDepth {
    fn drop(&mut self) {
        CALC_DEPTH.with(|c| c.set(c.get() - 1));
    }
}

/// Held while one selector is parsed; `None` when the selectors are nested too deep.
pub struct SelectorDepth(());

impl SelectorDepth {
    pub fn enter() -> Option<SelectorDepth> {
        let d = SELECTOR_DEPTH.with(|c| c.get());
        if d >= MAX_SELECTOR_DEPTH {
            return None;
        }
        SELECTOR_DEPTH.with(|c| c.set(d + 1));
        Some(SelectorDepth(()))
    }
}

impl Drop for SelectorDepth {
    fn drop(&mut self) {
        SELECTOR_DEPTH.with(|c| c.set(c.get() - 1));
    }
}

/// Held while the argument of a `:has()` is parsed; `None` inside another `:has()`, where the
/// specification makes `:has()` invalid.
pub struct InHas(());

impl InHas {
    pub fn enter() -> Option<InHas> {
        if HAS_DEPTH.with(|c| c.get()) > 0 {
            return None;
        }
        HAS_DEPTH.with(|c| c.set(1));
        Some(InHas(()))
    }
}

impl Drop for InHas {
    fn drop(&mut self) {
        HAS_DEPTH.with(|c| c.set(0));
    }
}

/// Compounds in a selector, the ones inside its pseudo-class arguments included. Stops counting
/// once past `MAX_SELECTOR_NODES`.
pub fn selector_nodes(s: &Selector) -> usize {
    let mut n = 0;
    count(s, &mut n);
    n
}

pub fn list_nodes(list: &[Selector]) -> usize {
    let mut n = 0;
    for s in list {
        count(s, &mut n);
        if n > MAX_SELECTOR_NODES {
            break;
        }
    }
    n
}

fn count(s: &Selector, n: &mut usize) {
    for c in &s.compounds {
        *n += 1;
        if *n > MAX_SELECTOR_NODES {
            return;
        }
        for p in &c.pseudos {
            match p {
                Pseudo::Not(l) | Pseudo::Is(l) | Pseudo::Where(l) | Pseudo::Host(Some(l)) | Pseudo::HostContext(l) => {
                    for x in l {
                        count(x, n);
                    }
                }
                Pseudo::Has(l) => {
                    for (_, x) in l {
                        count(x, n);
                    }
                }
                _ => {}
            }
            if *n > MAX_SELECTOR_NODES {
                return;
            }
        }
    }
}
