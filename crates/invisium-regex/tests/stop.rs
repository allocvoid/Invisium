//! A match can be abandoned from another thread (`Regex::exec_stoppable`).

use invisium_regex::{ExecError, Flags, Regex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// `(a+)+$` against a's followed by a `b` backtracks exponentially: without a stop it would
/// run until the step budget (here: effectively never) is spent.
fn catastrophic() -> (Regex, Vec<u16>) {
    let re = Regex::new(&units("^(a+)+$"), Flags::parse("").unwrap()).unwrap();
    let mut text = units(&"a".repeat(48));
    text.push(b'b' as u16);
    (re, text)
}

#[test]
fn a_flag_set_from_another_thread_ends_the_match_quickly() {
    let (re, text) = catastrophic();
    let stop = Arc::new(AtomicBool::new(false));
    let setter = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            stop.store(true, Ordering::Relaxed);
            Instant::now()
        })
    };
    let mut steps = u64::MAX;
    let r = re.exec_stoppable(&text, 0, &mut steps, &stop);
    let ended = Instant::now();
    let set_at = setter.join().unwrap();
    assert_eq!(r, Err(ExecError::Interrupted));
    // Only a does-not-hang guard: scheduling on a loaded machine can delay the end by tens
    // of milliseconds. The step bound is pinned by the next test.
    assert!(ended.saturating_duration_since(set_at) < Duration::from_secs(1), "stopped {:?} after the flag", ended.saturating_duration_since(set_at));
    // what was spent stays charged, and the budget was not zeroed
    assert!(steps < u64::MAX && steps > 0);
}

#[test]
fn a_flag_already_set_stops_within_one_look_interval() {
    let (re, text) = catastrophic();
    let stop = AtomicBool::new(true);
    let mut steps = 1_000_000u64;
    assert_eq!(re.exec_stoppable(&text, 0, &mut steps, &stop), Err(ExecError::Interrupted));
    assert!(1_000_000 - steps <= 2 * 4096, "spent {} steps before looking", 1_000_000 - steps);
}

#[test]
fn a_flag_that_is_never_set_changes_nothing() {
    let stop = AtomicBool::new(false);
    for (pattern, flags, text) in [
        (r"(\d+)-(\d+)", "", "tel 555-0199 ext"),
        ("a*b", "", &"a".repeat(20_000)[..]),
        ("(?<=x)y+", "g", "xyyy xy"),
        ("[\u{1F600}-\u{1F64F}]+", "u", "ok \u{1F600}\u{1F601}"),
        ("^$", "m", "one\n\ntwo"),
    ] {
        let re = Regex::new(&units(pattern), Flags::parse(flags).unwrap()).unwrap();
        let text = units(text);
        let (mut a, mut b) = (10_000_000u64, 10_000_000u64);
        let plain = re.exec(&text, 0, &mut a);
        let stoppable = re.exec_stoppable(&text, 0, &mut b, &stop);
        assert_eq!(plain, stoppable, "{pattern}");
        assert_eq!(a, b, "{pattern}: the same steps are charged");
    }
}

#[test]
fn the_step_limit_still_wins_when_it_comes_first() {
    let (re, text) = catastrophic();
    let stop = AtomicBool::new(false);
    let mut steps = 3_000u64;
    assert_eq!(re.exec_stoppable(&text, 0, &mut steps, &stop), Err(ExecError::StepLimit));
    assert_eq!(steps, 0);
}

/// Patterns that start with a long literal against megabytes of `a`, where the literal's
/// first unit occurs at every position. The prefilter keeps at most 64 units of a literal:
/// `a{63}b` fails inside the prefilter's comparison at every position (64 units each), and
/// 100,000 `a` and a `b` passes the prefilter and fails in the matcher. Both are charged.
fn long_literals() -> Vec<(String, Regex)> {
    ["a".repeat(63) + "b", "a".repeat(100_000) + "b"]
        .into_iter()
        .map(|p| {
            let re = Regex::new(&units(&p), Flags::parse("").unwrap()).unwrap();
            (format!("{}..({} units)", &p[..8], p.len()), re)
        })
        .collect()
}

fn many_a() -> Vec<u16> {
    vec![b'a' as u16; 4_000_000]
}

#[test]
fn failed_literal_comparisons_are_charged() {
    let text = many_a();
    for (name, re) in long_literals() {
        let started = Instant::now();
        let mut steps = 10_000_000u64;
        assert_eq!(re.exec(&text, 0, &mut steps), Err(ExecError::StepLimit), "{name}");
        assert_eq!(steps, 0, "{name}");
        assert!(started.elapsed() < Duration::from_millis(500), "{name} took {:?}", started.elapsed());
    }
}

#[test]
fn a_flag_already_set_stops_a_literal_scan() {
    let text = many_a();
    for (name, re) in long_literals() {
        let stop = AtomicBool::new(true);
        let started = Instant::now();
        let mut steps = u64::MAX;
        assert_eq!(re.exec_stoppable(&text, 0, &mut steps, &stop), Err(ExecError::Interrupted), "{name}");
        // the flag is looked at once the first 4,096 steps are spent
        assert!(u64::MAX - steps <= 4096 + 64, "{name} spent {} steps", u64::MAX - steps);
        assert!(started.elapsed() < Duration::from_millis(500), "{name} took {:?}", started.elapsed());
    }
}

/// Matches `pattern` against `text` with the flag already set; the match would succeed
/// otherwise, and only one charge in it is large enough to reach the next look at the flag.
fn stopped_on_the_large_charge(pattern: &str, text: &str, most: u64) {
    let re = Regex::new(&units(pattern), Flags::parse("").unwrap()).unwrap();
    let text = units(text);
    let mut steps = u64::MAX;
    assert!(re.exec(&text, 0, &mut steps).unwrap().is_some(), "/{pattern}/ matches without a stop");
    let stop = AtomicBool::new(true);
    let mut steps = u64::MAX;
    assert_eq!(re.exec_stoppable(&text, 0, &mut steps, &stop), Err(ExecError::Interrupted), "/{pattern}/");
    assert!(u64::MAX - steps <= most, "/{pattern}/ spent {} steps", u64::MAX - steps);
}

#[test]
fn a_stop_is_seen_on_one_large_loop_charge() {
    // `a*` charges the whole run of 1,000,000 characters at once
    stopped_on_the_large_charge("^a*$", &"a".repeat(1_000_000), 1_000_000 + 16);
}

#[test]
fn a_stop_is_seen_on_one_large_backreference_charge() {
    // `a+` spends 3,000 steps (less than one look interval); the backreference's 3,000
    // reach past the look and are the charge that sees the flag
    let text = format!("{}b{}", "a".repeat(3_000), "a".repeat(3_000));
    stopped_on_the_large_charge(r"^(a+)b\1", &text, 6_000 + 32);
}
