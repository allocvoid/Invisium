//! J-E: typed-array throughput, measured before and after shared buffers (run with
//! `--nocapture` to see the numbers).

use invisium_js::{Limits, Runtime, Value};
use std::time::{Duration, Instant};

fn best_of(src: &str, runs: u32) -> (Value, Duration) {
    let mut best = Duration::MAX;
    let mut out = Value::Undefined;
    for _ in 0..runs {
        let mut rt = Runtime::new(Limits { step_budget: u64::MAX / 4, ..Limits::default() });
        let t = Instant::now();
        out = rt.eval(src, "perf.js").expect("script runs");
        best = best.min(t.elapsed());
    }
    (out, best)
}

#[test]
fn typed_array_loops() {
    let cases = [
        ("u8 write+read 4M", "const a = new Uint8Array(1 << 20); let s = 0; for (let r = 0; r < 4; r++) { for (let i = 0; i < a.length; i++) a[i] = i; for (let i = 0; i < a.length; i++) s += a[i]; } s"),
        ("f64 write+read 4M", "const a = new Float64Array(1 << 20); let s = 0; for (let r = 0; r < 4; r++) { for (let i = 0; i < a.length; i++) a[i] = i * 0.5; for (let i = 0; i < a.length; i++) s += a[i]; } s"),
        ("DataView 1M", "const d = new DataView(new ArrayBuffer(1 << 20)); let s = 0; for (let i = 0; i < (1 << 20) - 4; i += 4) { d.setInt32(i, i, true); s += d.getInt32(i, true); } s"),
        ("sort+slice+set", "const a = new Float64Array(1 << 18); for (let i = 0; i < a.length; i++) a[i] = (i * 7919) % 1000; a.sort(); const b = a.slice(10); a.set(b.subarray(0, 1000)); a[5]"),
    ];
    for (name, src) in cases {
        let (v, d) = best_of(src, 3);
        eprintln!("THROUGHPUT {name}: {:?} (result {:?})", d, v);
        assert!(d < Duration::from_secs(20));
    }
}
