//! A small fuzzer of our own (no dependencies) for the parsers of untrusted input.
//!
//! `invisium-fuzz run <target> <seconds> [first-seed]` runs the target in a child process (so a
//! stack overflow or an abort does not end the run), restarts the child after each crash and
//! prints one line per finding with its reproducer (target + seed).
//! `invisium-fuzz repro <target> <seed> [out-file]` rebuilds that input, writes it to the file
//! and runs it in this process (the panic message and location show).
//! `invisium-fuzz list` lists the targets.

mod targets;

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const STACK: usize = 32 << 20; // the page thread's stack size
const HANG_MS: u64 = 3000;
const MAX_LEN: usize = 1 << 16;

pub struct Rng(u64);
impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03)
    }
    pub fn next(&mut self) -> u64 {
        // splitmix64
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    pub fn below(&mut self, n: usize) -> usize {
        if n == 0 { 0 } else { (self.next() % n as u64) as usize }
    }
}

/// Build the input for `seed`: a sample, then 1..=8 mutations.
pub fn make_input(t: &targets::Target, seed: u64) -> Vec<u8> {
    let mut r = Rng::new(seed);
    let samples = (t.samples)();
    let dict = (t.dict)();
    let mut v: Vec<u8> = samples[r.below(samples.len())].to_vec();
    let n = 1 + r.below(8);
    for _ in 0..n {
        mutate(&mut v, &mut r, &samples, &dict);
        if v.len() > MAX_LEN { v.truncate(MAX_LEN); }
    }
    v
}

fn mutate(v: &mut Vec<u8>, r: &mut Rng, samples: &[&[u8]], dict: &[&[u8]]) {
    let len = v.len();
    let pos = r.below(len + 1);
    match r.below(11) {
        0 if len > 0 => { let p = r.below(len); v[p] ^= 1 << r.below(8); }
        1 if len > 0 => { let p = r.below(len); v[p] = r.next() as u8; }
        2 if len > 0 => {
            // interesting bytes
            const I: [u8; 10] = [0, 0xff, 0x7f, 0x80, 1, 0xfe, b'<', b'{', b'(', b'"'];
            let p = r.below(len); v[p] = I[r.below(I.len())];
        }
        3 if len > 0 => { let a = r.below(len); let b = (a + 1 + r.below(64)).min(len); v.drain(a..b); }
        4 if len > 0 => {
            // duplicate a chunk, possibly many times (nesting bombs)
            let a = r.below(len); let b = (a + 1 + r.below(32)).min(len);
            let chunk = v[a..b].to_vec();
            let times = if r.below(4) == 0 { 1 + r.below(2000) } else { 1 + r.below(4) };
            let mut ins = Vec::new();
            for _ in 0..times { ins.extend_from_slice(&chunk); if ins.len() > MAX_LEN { break; } }
            v.splice(pos.min(v.len())..pos.min(v.len()), ins);
        }
        5 | 6 if !dict.is_empty() => {
            let tok = dict[r.below(dict.len())];
            let times = if r.below(6) == 0 { 1 + r.below(500) } else { 1 };
            let mut ins = Vec::new();
            for _ in 0..times { ins.extend_from_slice(tok); }
            v.splice(pos..pos, ins);
        }
        7 => {
            // splice from another sample
            let s = samples[r.below(samples.len())];
            if !s.is_empty() {
                let a = r.below(s.len()); let b = (a + 1 + r.below(s.len() - a)).min(s.len());
                v.splice(pos..pos, s[a..b].iter().copied());
            }
        }
        8 if len > 0 => v.truncate(r.below(len)),
        9 => { let b = r.next() as u8; let n = 1 + r.below(16); v.splice(pos..pos, std::iter::repeat(b).take(n)); }
        _ if len >= 4 => {
            // overwrite with an interesting integer (sizes, counts)
            const N: [u32; 8] = [0, 1, 0x7f, 0x80, 0xffff, 0x7fff_ffff, 0xffff_ffff, 0x8000_0000];
            let p = r.below(len - 3); let x = N[r.below(N.len())];
            let bytes = if r.below(2) == 0 { x.to_le_bytes() } else { x.to_be_bytes() };
            v[p..p + 4].copy_from_slice(&bytes);
        }
        _ => v.push(r.next() as u8),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(|s| s.as_str()) {
        Some("list") => for t in targets::all() { println!("{}", t.name); },
        Some("run") => run_parent(&args[2], args[3].parse().unwrap(), args.get(4).map(|s| s.parse().unwrap()).unwrap_or(1)),
        Some("child") => run_child(&args[2], args[3].parse().unwrap()),
        Some("repro") => {
            let t = targets::find(&args[2]);
            let seed: u64 = args[3].parse().unwrap();
            let input = make_input(&t, seed);
            if let Some(out) = args.get(4) { std::fs::write(out, &input).unwrap(); }
            eprintln!("input {} bytes", input.len());
            let f = t.run;
            std::thread::Builder::new().stack_size(STACK).spawn(move || f(&input)).unwrap().join().ok();
        }
        Some("file") => {
            // run a target on a file's bytes and print the time it took
            let t = targets::find(&args[2]);
            let input = std::fs::read(&args[3]).unwrap();
            let f = t.run;
            let at = Instant::now();
            std::thread::Builder::new().stack_size(STACK).spawn(move || f(&input)).unwrap().join().ok();
            eprintln!("took {} ms", at.elapsed().as_millis());
        }
        _ => eprintln!("usage: invisium-fuzz list | run <target> <seconds> [seed] | repro <target> <seed> [out]"),
    }
}

/// Child: run seeds from `first` on, one line "S <seed>" before each; "P <seed> <loc> <msg>" on panic.
fn run_child(name: &str, first: u64) {
    let t = targets::find(name);
    let started = Arc::new(AtomicU64::new(0)); // ms since base of current input start, 0 = idle
    let cur = Arc::new(AtomicU64::new(0));
    let base = Instant::now();
    {
        let started = started.clone();
        let cur = cur.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(100));
            let s = started.load(Ordering::SeqCst);
            if s != 0 && (base.elapsed().as_millis() as u64).saturating_sub(s) > HANG_MS {
                println!("H {} over {} ms", cur.load(Ordering::SeqCst), HANG_MS);
                std::io::stdout().flush().ok();
                std::process::exit(3);
            }
        });
    }
    let loc = Arc::new(std::sync::Mutex::new(String::new()));
    {
        let loc = loc.clone();
        std::panic::set_hook(Box::new(move |info| {
            let l = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
            let msg = if let Some(s) = info.payload().downcast_ref::<&str>() { s.to_string() }
                else if let Some(s) = info.payload().downcast_ref::<String>() { s.clone() } else { String::new() };
            *loc.lock().unwrap() = format!("{} {}", l, msg.replace('\n', " "));
        }));
    }
    std::thread::Builder::new().stack_size(STACK).spawn(move || {
        let out = std::io::stdout();
        let mut seed = first;
        loop {
            let input = make_input(&t, seed);
            { let mut o = out.lock(); writeln!(o, "S {}", seed).ok(); o.flush().ok(); }
            cur.store(seed, Ordering::SeqCst);
            started.store((base.elapsed().as_millis() as u64).max(1), Ordering::SeqCst);
            let f = t.run;
            let res = std::panic::catch_unwind(move || f(&input));
            started.store(0, Ordering::SeqCst);
            if res.is_err() {
                let l = loc.lock().unwrap().clone();
                let mut o = out.lock(); writeln!(o, "P {} {}", seed, l).ok(); o.flush().ok();
            }
            seed += 1;
        }
    }).unwrap().join().ok();
}

/// Parent: keep a child running for `secs`, restart after a crash, report each distinct finding.
fn run_parent(name: &str, secs: u64, first: u64) {
    let exe = std::env::current_exe().unwrap();
    let log = std::env::var("INVIS_FUZZ_LOG").ok();
    let end = Instant::now() + Duration::from_secs(secs);
    let mut seed = first;
    let mut seen = std::collections::HashSet::new();
    let mut runs = 0u64;
    let report = |line: String, seen: &mut std::collections::HashSet<String>, key: String| {
        if !seen.insert(key) { return; }
        println!("{}", line);
        if let Some(p) = &log {
            if let Ok(mut f) = std::fs::OpenOptions::new().append(true).create(true).open(p) {
                writeln!(f, "- {}", line).ok();
            }
        }
    };
    while Instant::now() < end {
        let mut child = Command::new(&exe).args(["child", name, &seed.to_string()])
            .stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let stdout = child.stdout.take().unwrap();
        let mut last = seed;
        let mut ended_by_hang = false;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || { for l in BufReader::new(stdout).lines() { if tx.send(l).is_err() { break; } } });
        loop {
            if Instant::now() >= end { break; }
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(Ok(l)) => {
                    if let Some(s) = l.strip_prefix("S ") { last = s.parse().unwrap_or(last); runs += 1; }
                    else if let Some(rest) = l.strip_prefix("P ") {
                        let (sd, msg) = rest.split_once(' ').unwrap_or((rest, ""));
                        let key = msg.split(' ').next().unwrap_or("").to_string();
                        report(format!("PANIC target={} seed={} at {}  (repro: invisium-fuzz repro {} {})", name, sd, msg, name, sd), &mut seen, key);
                    } else if let Some(rest) = l.strip_prefix("H ") {
                        let sd = rest.split(' ').next().unwrap_or("");
                        let hangs = seen.iter().filter(|k| k.starts_with("hang")).count();
                        let key = format!("hang{}", if hangs < 3 { sd.to_string() } else { "x".into() });
                        report(format!("HANG target={} seed={} {} (repro: invisium-fuzz repro {} {})", name, sd, rest, name, sd), &mut seen, key);
                        ended_by_hang = true;
                    }
                }
                Ok(Err(_)) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(_) => {}
            }
        }
        let _ = child.kill();
        let status = child.wait().ok();
        if Instant::now() >= end { break; }
        if !ended_by_hang {
            let code = status.and_then(|s| s.code());
            report(format!("CRASH target={} seed={} exit={:?} (stack overflow or abort) (repro: invisium-fuzz repro {} {})", name, last, code, name, last), &mut seen, format!("crash{:?}", code));
        }
        seed = last + 1;
    }
    println!("DONE target={} inputs={} next-seed={}", name, runs, seed);
}
