//! Ropes and the heap limit (SPEED-3 review): a live rope's text is accounted before it is
//! built, so a script cannot make the process hold much more than the heap limit in string
//! text. One test in its own binary, so the process peak below is this test's alone.

use invisium_js::{ErrorKind, Limits, Runtime};

/// Peak resident memory of this process in bytes (None where it cannot be read).
fn peak_rss() -> Option<u64> {
    #[cfg(windows)]
    {
        let pid = std::process::id().to_string();
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &format!("(Get-Process -Id {}).PeakWorkingSet64", pid)])
            .output()
            .ok()?;
        String::from_utf8_lossy(&out.stdout).trim().parse().ok()
    }
    #[cfg(not(windows))]
    {
        let s = std::fs::read_to_string("/proc/self/status").ok()?;
        let line = s.lines().find(|l| l.starts_with("VmHWM:"))?;
        let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
        Some(kb * 1024)
    }
}

const LIMIT: usize = 16 << 20;

fn rt() -> Runtime {
    Runtime::new(Limits { max_heap_bytes: LIMIT, ..Limits::default() })
}

fn oom(src: &str) {
    let e = rt().eval(src, "t.js").expect_err(src);
    assert_eq!(e.kind, ErrorKind::OutOfMemory, "{}: {:?}", src, e);
}

#[test]
fn rope_text_never_takes_the_process_past_the_heap_limit() {
    let base = peak_rss();
    // many live ropes over one big string, never read: the collector counts their texts first
    oom("const big = 'x'.repeat(1<<20); const a = []; for(;;) a.push(big + a.length);");
    oom("const big = 'x'.repeat(5000); const a = []; for(;;) a.push(big + a.length);");
    // ... and the same ropes read one by one as they are made
    oom("const big = 'x'.repeat(1<<20); const a = []; for(;;) { const r = big + a.length; r.charCodeAt(9); a.push(r); }");

    // built without a collection (fewer nodes than one takes), never read, then a forced one
    let mut r = rt();
    let v = r.eval("const big = 'x'.repeat(1<<20); const a = []; for (let i = 0; i < 3000; i++) a.push(big + i); a.length", "t.js").unwrap();
    assert_eq!(r.to_string_lossy(v), "3000");
    r.gc();
    assert!(r.heap_bytes() > LIMIT, "the pending texts are counted: {}", r.heap_bytes());
    // reading them now: refused at the limit, the out-of-memory abort, no wrong result
    let e = r.eval("let n = 0; for (const s of a) n += s.charCodeAt(5); n", "t.js").expect_err("over the limit");
    assert_eq!(e.kind, ErrorKind::OutOfMemory, "{:?}", e);
    let e = r.eval("a[7].charCodeAt(5)", "t.js").expect_err("no safepoint before the end");
    assert_eq!(e.kind, ErrorKind::OutOfMemory, "{:?}", e);
    drop(r);
    // the same ropes read with no collection in between
    oom("const big = 'x'.repeat(1<<20); const a = []; for (let i = 0; i < 3000; i++) a.push(big + i); let n = 0; for (const s of a) n += s.charCodeAt(5); n");

    // doubling still stops at the limit
    let e = rt().eval("let s = 'x'.repeat(1000); for(;;) s = s + s;", "t.js").expect_err("must stop");
    assert!(e.kind == ErrorKind::OutOfMemory || e.message.contains("Invalid string length"), "{:?}", e);

    // ordinary rope use: a 1 MB string from small pieces, then used
    let mut r = rt();
    let v = r
        .eval("let s = ''; for (let i = 0; i < 100000; i++) s += 'abcdefghi' + (i % 10); [s.length, s.charCodeAt(999999), s.indexOf('i9a'), s.slice(-3)].join()", "t.js")
        .unwrap();
    assert_eq!(r.to_string_lossy(v), "1000000,57,98,hi9");
    drop(r);

    if let (Some(b), Some(p)) = (base, peak_rss()) {
        let grew = p.saturating_sub(b);
        assert!(grew < 6 * LIMIT as u64, "process peak grew by {} bytes under a {} byte heap limit", grew, LIMIT);
        println!("peak grew by {} MB", grew >> 20);
    }
}
