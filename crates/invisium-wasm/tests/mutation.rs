//! Seeded mutation test: valid modules with bytes flipped, replaced, inserted and deleted.
//! `decode` must return `Ok` or `Err` for every case and never panic.

mod builder;
use builder::corpus::corpus;
use invisium_wasm::*;

/// xorshift64*: deterministic, no dependency.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// Small bounds, so no mutated count can make the decoder allocate much.
fn small_limits() -> Limits {
    Limits {
        max_module_bytes: 1 << 20,
        max_types: 1_000,
        max_functions: 1_000,
        max_imports: 1_000,
        max_exports: 1_000,
        max_globals: 1_000,
        max_tables: 10,
        max_table_elems: 10_000,
        max_memory_pages: 16,
        max_data_segments: 1_000,
        max_elem_segments: 1_000,
        max_function_body_bytes: 100_000,
        max_locals: 1_000,
        max_params: 100,
        max_results: 100,
    }
}

fn mutate(rng: &mut Rng, b: &mut Vec<u8>) {
    let edits = 1 + rng.below(4);
    for _ in 0..edits {
        let len = b.len();
        match rng.below(7) {
            0 if len > 0 => {
                let i = rng.below(len);
                b[i] ^= 1 << rng.below(8);
            }
            1 if len > 0 => {
                let i = rng.below(len);
                b[i] = rng.next() as u8;
            }
            2 => {
                let i = rng.below(len + 1);
                b.insert(i, rng.next() as u8);
            }
            3 if len > 0 => {
                let i = rng.below(len);
                let n = 1 + rng.below(4.min(len - i));
                b.drain(i..i + n);
            }
            4 if len > 0 => {
                // An interesting byte: LEB continuation, section ids, end, prefixes.
                let picks = [0x80, 0xFF, 0x00, 0x0B, 0x7F, 0x40, 0xFC, 0x0F, 0x10, 0x01];
                let i = rng.below(len);
                b[i] = picks[rng.below(picks.len())];
            }
            5 if len > 1 => {
                // Duplicate a short slice somewhere else.
                let i = rng.below(len);
                let n = 1 + rng.below(8.min(len - i));
                let chunk: Vec<u8> = b[i..i + n].to_vec();
                let at = rng.below(b.len() + 1);
                b.splice(at..at, chunk);
            }
            _ if len > 8 => {
                b.truncate(8 + rng.below(len - 8));
            }
            _ => {}
        }
    }
}

#[test]
fn corpus_modules_are_valid() {
    for (i, m) in corpus().iter().enumerate() {
        if let Err(e) = decode(m, &small_limits()) {
            panic!("corpus module {i} is invalid: {e}");
        }
    }
}

#[test]
fn mutated_modules_never_panic() {
    const CASES: usize = 240_000;
    let corpus = corpus();
    let limits = small_limits();
    let mut rng = Rng(0x1234_5678_9ABC_DEF1);
    let (mut ok, mut err) = (0usize, 0usize);
    let mut kinds = [0usize; 4];
    for case in 0..CASES {
        let mut b = corpus[case % corpus.len()].clone();
        mutate(&mut rng, &mut b);
        let result = std::panic::catch_unwind(|| decode(&b, &limits));
        match result {
            Ok(Ok(_)) => ok += 1,
            Ok(Err(e)) => {
                err += 1;
                kinds[e.kind as usize] += 1;
                assert!(e.offset <= b.len(), "case {case}: offset {} past the end", e.offset);
            }
            Err(_) => panic!("case {case}: decode panicked on {b:02x?}"),
        }
    }
    assert_eq!(ok + err, CASES);
    println!("mutation cases: {CASES}, ok {ok}, err {err}, (malformed, invalid, limit, unsupported) {kinds:?}");
    assert!(err > CASES / 2, "most mutations should be rejected");
    assert!(ok > 0, "some mutations should stay valid");
    assert!(kinds[ErrorKind::Invalid as usize] >= 10_000, "the validator must see many cases: {kinds:?}");
}

/// The byte range of the code section's payload, if the module has one.
fn code_section(b: &[u8]) -> Option<std::ops::Range<usize>> {
    let mut i = 8;
    while i < b.len() {
        let id = b[i];
        i += 1;
        let (mut size, mut shift) = (0usize, 0);
        loop {
            let x = *b.get(i)?;
            i += 1;
            size |= ((x & 0x7F) as usize) << shift;
            shift += 7;
            if x & 0x80 == 0 {
                break;
            }
        }
        if id == 10 {
            return Some(i..i + size);
        }
        i += size;
    }
    None
}

#[test]
fn mutated_code_sections_never_panic() {
    // Bytes are only replaced inside the code section, so most cases reach the validator.
    const CASES: usize = 100_000;
    let corpus: Vec<(Vec<u8>, std::ops::Range<usize>)> = corpus()
        .into_iter()
        .filter_map(|m| code_section(&m).filter(|r| r.len() > 2).map(|r| (m, r)))
        .collect();
    assert!(!corpus.is_empty());
    let limits = small_limits();
    let mut rng = Rng(0x0BAD_C0DE_1234_5678);
    let mut kinds = [0usize; 4];
    let mut ok = 0usize;
    for case in 0..CASES {
        let (orig, range) = &corpus[case % corpus.len()];
        let mut b = orig.clone();
        for _ in 0..1 + rng.below(3) {
            let i = range.start + rng.below(range.len());
            let picks = [0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F, 0x10, 0x1A, 0x20, 0x41, 0x7F, 0x80, 0xFC];
            b[i] = match rng.below(3) {
                0 => b[i] ^ (1 << rng.below(8)),
                1 => rng.next() as u8,
                _ => picks[rng.below(picks.len())],
            };
        }
        match std::panic::catch_unwind(|| decode(&b, &limits)) {
            Ok(Ok(_)) => ok += 1,
            Ok(Err(e)) => kinds[e.kind as usize] += 1,
            Err(_) => panic!("case {case}: decode panicked on {b:02x?}"),
        }
    }
    println!("code mutation cases: {CASES}, ok {ok}, (malformed, invalid, limit, unsupported) {kinds:?}");
    assert!(kinds[ErrorKind::Invalid as usize] >= 10_000, "{kinds:?}");
}
