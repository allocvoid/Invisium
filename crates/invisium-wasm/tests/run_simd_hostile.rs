//! W4 part 6: the opcode table (every 0xFD sub-opcode accepted, refused as relaxed SIMD,
//! or malformed), every SIMD instruction run once, and mutated SIMD modules decoded,
//! instantiated and run under fuel without a panic or a hang.

mod builder;
use builder::run::*;
use builder::simd_corpus::{simd_loop_module, simd_module, simd_shape};
use builder::*;
use invisium_wasm::*;
use std::sync::Arc;

fn decode_sub(sub: u64) -> Result<Module, Error> {
    // The opcode alone, with whatever follows being an `end`: an accepted opcode then
    // fails type checking or reads past the body (Invalid or Malformed) but never as
    // Unsupported, and its acceptance is checked by `simd_module` below.
    let mut code = vec![0xFD];
    code.extend(uleb(sub));
    code.push(END);
    decode(&func_module_env(&[], &[], &code), &Limits::default())
}

#[test]
fn every_sub_opcode_is_classified() {
    let mut accepted = 0;
    for sub in (0..=0x1FFu64).chain([0x7FFF, 0xFFFF_FFFF]) {
        let r = decode_sub(sub);
        if (0x100..=0x113).contains(&sub) {
            let e = r.expect_err("relaxed");
            assert_eq!(e.kind, ErrorKind::Unsupported, "{sub:#x}");
            assert!(e.message.contains("relaxed SIMD"), "{}", e.message);
        } else if simd_shape(sub as u32).is_some() && sub <= 0xFF {
            accepted += 1;
            assert_ne!(r.map_err(|e| e.kind).err(), Some(ErrorKind::Unsupported), "{sub:#x}");
        } else {
            assert_eq!(r.map_err(|e| e.kind).err(), Some(ErrorKind::Malformed), "{sub:#x}");
        }
    }
    // The finished proposal has 236 opcodes in 0x00..=0xFF (20 numbers unused).
    assert_eq!(accepted, 236);
    // A sub-opcode LEB128 with too many bytes is malformed.
    let code = [0xFD, 0x80, 0x80, 0x80, 0x80, 0x10, END];
    let e = decode(&func_module_env(&[], &[], &code), &Limits::default()).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Malformed);
}

#[test]
fn every_simd_instruction_runs() {
    let (mut s, i) = instance(&simd_module());
    assert_eq!(call(&mut s, i, "simd", &[]), Ok(vec![]));
    // The loop module runs.
    let (mut s, i) = instance(&simd_loop_module());
    call(&mut s, i, "run", &[Value::I32(1000)]).unwrap();
    // Out of fuel inside a SIMD loop.
    s.set_fuel(Some(100));
    assert_eq!(call(&mut s, i, "run", &[Value::I32(1_000_000)]).unwrap_err().kind, TrapKind::OutOfFuel);
}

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

fn small_limits() -> Limits {
    Limits {
        max_module_bytes: 1 << 20,
        max_table_elems: 10_000,
        max_memory_pages: 16,
        max_function_body_bytes: 100_000,
        max_locals: 1_000,
        ..Limits::default()
    }
}

/// Instantiates (no imports) and calls every exported function with default arguments
/// under fuel; how many calls ran.
fn run_module(module: Module) -> usize {
    if !module.imports().is_empty() {
        return 0;
    }
    let module = Arc::new(module);
    let mut s = Store::new(small_limits());
    s.set_fuel(Some(20_000));
    let Ok(i) = s.instantiate(module.clone(), &[], &mut NoHost) else { return 0 };
    let mut calls = 0;
    for e in module.exports() {
        if let Some(Extern::Func(f)) = s.export(i, &e.name) {
            let args: Vec<Value> = s.func_type(f).params.iter().map(|t| Value::default_for(*t)).collect();
            s.set_fuel(Some(20_000));
            let _ = s.invoke(f, &args, &mut NoHost);
            calls += 1;
        }
    }
    calls
}

#[test]
fn mutated_simd_modules_run_without_panic_or_hang() {
    const CASES: usize = 100_000;
    let corpus = [simd_module(), simd_loop_module()];
    let limits = small_limits();
    let mut rng = Rng(0x005E_ED0F_51D0);
    let (mut decoded, mut calls) = (0usize, 0usize);
    for case in 0..CASES {
        let mut b = corpus[case % 2].clone();
        for _ in 0..1 + rng.below(3) {
            let i = 8 + rng.below(b.len() - 8);
            // Bytes that are SIMD opcodes, lane indices, alignments, value types.
            let picks = [0x00, 0x0B, 0x0C, 0x0D, 0x0F, 0x15, 0x1A, 0x1B, 0x54, 0x5B, 0x7B, 0x7F, 0xFD, 0x10, 0x20, 0xFF];
            match rng.below(4) {
                0 => b[i] ^= 1 << rng.below(8),
                1 => b[i] = rng.next() as u8,
                2 => b[i] = picks[rng.below(picks.len())],
                _ => {
                    // swap with a neighbour: reorders operands and immediates
                    let j = (i + 1).min(b.len() - 1);
                    b.swap(i, j);
                }
            }
        }
        let r = std::panic::catch_unwind(|| match decode(&b, &limits) {
            Ok(m) => (1, run_module(m)),
            Err(_) => (0, 0),
        });
        match r {
            Ok((d, c)) => {
                decoded += d;
                calls += c;
            }
            Err(_) => panic!("case {case}: panicked on {b:02x?}"),
        }
    }
    println!("SIMD run mutation: {CASES} cases, {decoded} decoded, {calls} calls");
    assert!(decoded > 5_000 && calls > 5_000, "decoded {decoded}, calls {calls}");
}
