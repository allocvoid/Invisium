//! Deterministic fuzzing harness shared by the `tests_fuzz_*` targets: a seeded generator,
//! mutators for valid samples, and a runner that catches panics and slow inputs and prints
//! what is needed to replay them.
//!
//! Environment:
//! - `INVIS_FUZZ_ITERS`: iterations per cheap target (default: each target's own small count;
//!   expensive targets run a fixed fraction of it).
//! - `INVIS_FUZZ_SEED`: base seed (default 1).
//! - `INVIS_FUZZ_ONLY`: run only this iteration index (replay of a reported failure).

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, ReadBuf};

/// xorshift64* generator.
#[derive(Clone)]
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03 | 1)
    }
    pub(crate) fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    /// Uniform-ish in `0..n` (0 when `n` is 0).
    pub(crate) fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next() % n as u64) as usize
        }
    }
    /// True once in `n` times.
    pub(crate) fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }
    pub(crate) fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
    pub(crate) fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }
    /// A size biased towards small values but reaching `max`.
    pub(crate) fn size(&mut self, max: usize) -> usize {
        match self.below(4) {
            0 => self.below(4.min(max + 1)),
            1 => self.below(32.min(max + 1)),
            2 => self.below(512.min(max + 1)),
            _ => self.below(max + 1),
        }
    }
}

fn env_u64(name: &str) -> Option<u64> {
    std::env::var(name).ok()?.trim().parse().ok()
}

/// Iterations for a target whose default is `default`; `cost` divides the environment's
/// count for targets that are expensive per input (loopback sockets, connection tasks).
pub(crate) fn iters(default: u64, cost: u64) -> u64 {
    env_u64("INVIS_FUZZ_ITERS").map_or(default, |n| (n / cost.max(1)).max(1))
}

pub(crate) fn base_seed() -> u64 {
    env_u64("INVIS_FUZZ_SEED").unwrap_or(1)
}

/// Bytes that often matter to text parsers.
const SPECIAL: &[&[u8]] = &[
    b"\r\n", b"\n", b"\r", b"\0", b":", b";", b",", b"=", b"\"", b"\\", b"%", b"%00", b"%2e",
    b"/", b"..", b"#", b"?", b"@", b"[", b"]", b" ", b"\t", b"\xff", b"\x80", b"\xc3\xa9",
    b"\xe2\x80\xae", b"\xf0\x9f\x98\x80", b"'", b"*", b"0", b"-1", b"99999999999999999999",
];

/// Mutates valid samples. `lens` are values worth writing over a length field in addition to
/// 0, 1, max and max+1 of the field's width.
pub(crate) struct Mutator<'a> {
    pub(crate) lens: &'a [u64],
    /// Upper bound of the result (runs are cut to fit).
    pub(crate) max_len: usize,
}

impl Mutator<'_> {
    /// Applies 1..=4 mutations to `sample`; `other` is a second sample to splice from.
    pub(crate) fn mutate(&self, rng: &mut Rng, sample: &[u8], other: &[u8]) -> Vec<u8> {
        let mut v = sample.to_vec();
        for _ in 0..=rng.below(4) {
            self.once(rng, &mut v, other);
        }
        v.truncate(self.max_len);
        v
    }

    fn once(&self, rng: &mut Rng, v: &mut Vec<u8>, other: &[u8]) {
        let at = rng.below(v.len() + 1);
        match rng.below(11) {
            0 if !v.is_empty() => {
                let i = rng.below(v.len());
                v[i] ^= 1 << rng.below(8);
            }
            1 if !v.is_empty() => {
                let i = rng.below(v.len());
                v[i] = rng.next() as u8;
            }
            2 => v.truncate(at),
            3 if !v.is_empty() => {
                let end = (at + 1 + rng.size(64)).min(v.len());
                v.drain(at.min(end)..end);
            }
            4 if !v.is_empty() => {
                // Repeat a slice.
                let start = rng.below(v.len());
                let end = (start + 1 + rng.size(64)).min(v.len());
                let piece = v[start..end].to_vec();
                let most = if rng.one_in(8) { 2000 } else { 8 };
                let times = 1 + rng.size(most);
                let mut rep = Vec::with_capacity(piece.len() * times);
                for _ in 0..times {
                    rep.extend_from_slice(&piece);
                }
                rep.truncate(self.max_len);
                v.splice(start..start, rep);
            }
            5 if !other.is_empty() => {
                // Splice: this sample's head, the other sample's tail.
                let from = rng.below(other.len());
                v.truncate(at);
                v.extend_from_slice(&other[from..]);
            }
            6 if !v.is_empty() => self.length_field(rng, v),
            7 => {
                let most = if rng.one_in(4) { 70_000 } else { 300 };
                let run = 1 + rng.size(most);
                let b = *rng.pick(&[0u8, 0xff, b'a', b' ', b'0', b'\r', b'\n', b'%', 0x80, b';']);
                v.splice(at..at, std::iter::repeat_n(b, run.min(self.max_len)));
            }
            8 => {
                let s = *rng.pick(SPECIAL);
                v.splice(at..at, s.iter().copied());
            }
            9 => {
                let n = rng.size(16);
                let bytes = rng.bytes(n);
                v.splice(at..at, bytes);
            }
            _ if !v.is_empty() => {
                // Swap two bytes far apart.
                let (i, j) = (rng.below(v.len()), rng.below(v.len()));
                v.swap(i, j);
            }
            _ => {
                let n = 1 + rng.below(8);
                v.extend(rng.bytes(n));
            }
        }
    }

    /// Overwrites 1, 2, 3, 4 or 8 bytes (big-endian) with 0, 1, max, max+1 or a listed value.
    fn length_field(&self, rng: &mut Rng, v: &mut [u8]) {
        let width = *rng.pick(&[1usize, 2, 3, 4, 8]);
        if v.len() < width {
            return;
        }
        let at = rng.below(v.len() - width + 1);
        let max = if width == 8 { u64::MAX } else { (1u64 << (8 * width)) - 1 };
        let value = match rng.below(5) {
            0 => 0,
            1 => 1,
            2 => max,
            3 => max.wrapping_add(1) & max, // wraps to 0 in the field; max+1 of a narrower one
            _ if !self.lens.is_empty() => *rng.pick(self.lens),
            _ => max >> 1,
        };
        let bytes = value.to_be_bytes();
        v[at..at + width].copy_from_slice(&bytes[8 - width..]);
    }
}

/// Hex of at most the first 4 KiB of `b` (the length is printed too).
pub(crate) fn hex(b: &[u8]) -> String {
    let shown = &b[..b.len().min(4096)];
    let mut s: String = shown.iter().map(|x| format!("{x:02x}")).collect();
    if shown.len() < b.len() {
        s.push_str(&format!("... ({} bytes in all)", b.len()));
    }
    s
}

/// The default time bound for one input of `n` bytes: generous (debug build, busy machine);
/// it catches hangs and gross super-linear work on large inputs.
pub(crate) fn default_bound(n: usize) -> Duration {
    Duration::from_millis(1500) + Duration::from_micros(40) * n as u32
}

/// Runs `check` on `iters` inputs made by `gen`. Each iteration has its own generator seeded
/// from (base seed, target, index), so one failure can be replayed alone.
pub(crate) fn run(
    target: &str,
    default_iters: u64,
    cost: u64,
    mut gen: impl FnMut(&mut Rng) -> Vec<u8>,
    mut check: impl FnMut(&[u8]),
) {
    run_bounded(target, default_iters, cost, default_bound, &mut gen, &mut check);
}

pub(crate) fn run_bounded(
    target: &str,
    default_iters: u64,
    cost: u64,
    bound: fn(usize) -> Duration,
    gen: &mut dyn FnMut(&mut Rng) -> Vec<u8>,
    check: &mut dyn FnMut(&[u8]),
) {
    let n = iters(default_iters, cost);
    let seed = base_seed();
    let only = env_u64("INVIS_FUZZ_ONLY");
    let tag = target.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
    let mut failures = Vec::new();
    let started = Instant::now();
    for i in 0..n {
        if only.is_some_and(|o| o != i) {
            continue;
        }
        let mut rng = Rng::new(seed ^ tag ^ i.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let input = gen(&mut rng);
        let t = Instant::now();
        let r = catch_unwind(AssertUnwindSafe(|| check(&input)));
        let took = t.elapsed();
        let what = match r {
            Err(e) => {
                let msg = e
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_default();
                Some(format!("panic: {msg}"))
            }
            Ok(()) if took > bound(input.len()) => Some(format!("slow: {took:?} for {} bytes", input.len())),
            Ok(()) => None,
        };
        if let Some(what) = what {
            eprintln!(
                "FUZZ FAILURE {target}: {what}\n  replay: INVIS_FUZZ_SEED={seed} INVIS_FUZZ_ONLY={i}\n  input: {}",
                hex(&input)
            );
            failures.push(format!("{target} #{i}: {what}"));
            if failures.len() >= 5 {
                break;
            }
        }
    }
    eprintln!("fuzz {target}: {n} iterations, seed {seed}, {:?}", started.elapsed());
    assert!(failures.is_empty(), "{} failure(s): {:#?}", failures.len(), failures);
}

/// An in-memory `AsyncRead` that hands out its bytes in pieces of the given sizes (cycled),
/// so readers see every way a stream can be cut.
pub(crate) struct Pieces {
    data: Vec<u8>,
    pos: usize,
    sizes: Vec<usize>,
    turn: usize,
}

impl Pieces {
    /// `knob` (taken from the input, so a replay cuts the same way) picks the piece sizes.
    pub(crate) fn new(data: Vec<u8>, knob: u8) -> Pieces {
        let rng = &mut Rng::new(u64::from(knob));
        let sizes = match knob % 3 {
            0 => vec![usize::MAX],
            1 => vec![1],
            _ => (0..8).map(|_| 1 + rng.size(20_000)).collect(),
        };
        Pieces { data, pos: 0, sizes, turn: 0 }
    }
}

impl AsyncRead for Pieces {
    fn poll_read(mut self: Pin<&mut Self>, _: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        let me = &mut *self;
        let size = me.sizes[me.turn % me.sizes.len()];
        me.turn += 1;
        let n = size.min(buf.remaining()).min(me.data.len() - me.pos);
        buf.put_slice(&me.data[me.pos..me.pos + n]);
        me.pos += n;
        Poll::Ready(Ok(()))
    }
}

/// Writes are accepted and dropped (proxy handshakes write before they read).
impl tokio::io::AsyncWrite for Pieces {
    fn poll_write(self: Pin<&mut Self>, _: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        Poll::Ready(Ok(buf.len()))
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// A current-thread runtime with timers, for driving in-memory async readers.
pub(crate) fn local_rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
}

/// Times `f` on inputs of size `n` and `8n`, best of three, and fails when the larger one
/// costs more than `ratio` times the smaller (linear work gives about 8).
pub(crate) fn assert_scales(what: &str, n: usize, ratio: f64, mut f: impl FnMut(usize)) {
    let mut best = |size: usize| {
        (0..5)
            .map(|_| {
                let t = Instant::now();
                f(size);
                t.elapsed()
            })
            .min()
            .unwrap_or_default()
            .max(Duration::from_micros(50))
    };
    // Up to three measurements: other tests share the machine, and a real super-linear cost
    // fails every one.
    let mut last = String::new();
    for _ in 0..3 {
        let small = best(n);
        let large = best(8 * n);
        let r = large.as_secs_f64() / small.as_secs_f64();
        if r <= ratio {
            return;
        }
        last = format!("{what}: {n} -> {small:?}, {} -> {large:?} (x{r:.1}, limit x{ratio})", 8 * n);
    }
    panic!("{last}");
}

#[test]
fn harness_mutator_stays_in_bounds_and_is_deterministic() {
    let m = Mutator { lens: &[16_384, 16_385], max_len: 4096 };
    let sample = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello".to_vec();
    let a: Vec<Vec<u8>> = (0..200).map(|i| m.mutate(&mut Rng::new(i), &sample, b"other")).collect();
    let b: Vec<Vec<u8>> = (0..200).map(|i| m.mutate(&mut Rng::new(i), &sample, b"other")).collect();
    assert_eq!(a, b);
    assert!(a.iter().all(|v| v.len() <= 4096));
    assert!(a.iter().any(|v| v != &sample));
}
