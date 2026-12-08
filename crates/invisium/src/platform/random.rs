//! The operating system's cryptographic random generator: the one source for `crypto`
//! (`getRandomValues`, `randomUUID`, blob addresses, ...) and for the browser's per-run action
//! token. The standard library has no stable call for it, so this module makes the system call
//! itself: `BCryptGenRandom` with the system-preferred generator on Windows, `/dev/urandom`
//! elsewhere. There is no weaker fallback: on failure the caller gets `false` and must fail.

/// Fill `buf` with bytes from the operating system's generator. `false` if the system refused
/// (then the contents of `buf` are unspecified and must not be used).
pub fn fill(buf: &mut [u8]) -> bool {
    if buf.is_empty() {
        return true;
    }
    #[cfg(test)]
    if FAIL.with(|f| f.get()) {
        return false;
    }
    sys::fill(buf)
}

#[cfg(test)]
thread_local! {
    static FAIL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Tests only: make the generator fail on this thread (as if the system refused).
#[cfg(test)]
pub(crate) fn fail_on_this_thread(on: bool) {
    FAIL.with(|f| f.set(on));
}

/// `len` bytes from the operating system's generator, or `None` if the system refused.
pub fn bytes(len: usize) -> Option<Vec<u8>> {
    let mut out = vec![0u8; len];
    fill(&mut out).then_some(out)
}

#[cfg(windows)]
mod sys {
    /// `BCRYPT_USE_SYSTEM_PREFERRED_RNG`: no algorithm handle, the system's default generator.
    const SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;

    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptGenRandom(algorithm: *mut core::ffi::c_void, buffer: *mut u8, len: u32, flags: u32) -> i32;
    }

    pub(super) fn fill(buf: &mut [u8]) -> bool {
        // the length is a 32-bit count: larger buffers go in pieces
        buf.chunks_mut(u32::MAX as usize).all(|chunk| {
            // SAFETY: `chunk` is a valid, writable buffer of exactly `chunk.len()` bytes for the
            // whole call; a null algorithm handle is what the system-preferred flag requires.
            let status = unsafe { BCryptGenRandom(core::ptr::null_mut(), chunk.as_mut_ptr(), chunk.len() as u32, SYSTEM_PREFERRED_RNG) };
            status >= 0
        })
    }
}

#[cfg(not(windows))]
mod sys {
    pub(super) fn fill(buf: &mut [u8]) -> bool {
        use std::io::Read;
        std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(buf)).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_the_requested_length() {
        for len in [0usize, 1, 7, 16, 33, 65536] {
            let b = bytes(len).expect("the system generator answers");
            assert_eq!(b.len(), len);
        }
    }

    #[test]
    fn two_calls_differ() {
        let a = bytes(32).unwrap();
        let b = bytes(32).unwrap();
        assert_ne!(a, b);
        // 32 random bytes are never all zero (the buffer starts zeroed)
        assert!(a.iter().any(|&x| x != 0));
    }

    #[test]
    fn bytes_are_spread_over_the_range() {
        // 64 KiB: every byte value turns up (a stuck or narrow source would not)
        let b = bytes(65536).unwrap();
        let mut seen = [false; 256];
        for &x in &b {
            seen[x as usize] = true;
        }
        assert!(seen.iter().all(|&s| s));
    }
}

#[cfg(test)]
mod stretcher_tests {
    /// `crypto` used to stretch the standard library's hash keys; it now reads the system.
    #[test]
    fn crypto_no_longer_stretches_hash_keys() {
        let env = include_str!("../script/natives_env.rs");
        assert!(!env.contains(concat!("Random", "State")));
        assert!(env.contains("crate::platform::random::bytes"));
    }
}
