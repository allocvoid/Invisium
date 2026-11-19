//! A work counter for the linear-time tests: the tree builder and the entity decoder add the
//! length of every list they scan (`tick`), so a test can prove linearity by counting instead
//! of timing. Outside `cfg(test)` `tick` is empty and compiles away.

#[cfg(test)]
thread_local! {
    static WORK: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[inline(always)]
pub fn tick(_n: usize) {
    #[cfg(test)]
    WORK.with(|w| w.set(w.get() + _n as u64));
}

/// The work counted on this thread so far.
#[cfg(test)]
pub fn work() -> u64 {
    WORK.with(|w| w.get())
}
