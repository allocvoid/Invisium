//! A generator of large synthetic modules with the instruction mix compilers emit:
//! mostly locals, constants, loads and stores and integer arithmetic, with branches,
//! calls, a shadow stack pointer in a global, some i64 and f64 code. Every function
//! terminates on its own (loops are counted by reserved locals, calls go to lower
//! indices), so the module can be run; traps (an indirect call of the wrong type, a
//! stray address) are allowed.
#![allow(dead_code)]

use super::builder::*;

pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    /// True with probability `pct` percent.
    pub fn pct(&mut self, pct: u64) -> bool {
        self.below(100) < pct
    }
}

/// (params, results) of the generated module's types.
const TYPES: [(&[u8], &[u8]); 8] = [
    (&[], &[]),
    (&[I32], &[I32]),
    (&[I32, I32], &[I32]),
    (&[I32, I32, I32], &[]),
    (&[I32, I64], &[I64]),
    (&[F64, I32], &[F64]),
    (&[I32], &[]),
    (&[I32, I32, I32, I32], &[I32]),
];

/// Locals of the function being generated, by type; `sp` and `counters` are reserved.
struct Fun {
    i32s: Vec<u32>,
    i64s: Vec<u32>,
    f64s: Vec<u32>,
    sp: Option<u32>,
    counters: [u32; 3],
    index: u32,
    results: &'static [u8],
}

struct Gen<'a> {
    rng: Rng,
    types: &'a [u32],
    code: Vec<u8>,
    f: Fun,
}

impl Gen<'_> {
    fn op(&mut self, b: &[u8]) {
        self.code.extend_from_slice(b);
    }
    fn uleb(&mut self, x: u64) {
        self.code.extend(uleb(x));
    }
    fn pick(&mut self, v: &[u32]) -> u32 {
        v[self.rng.below(v.len() as u64) as usize]
    }
    fn local_get(&mut self, x: u32) {
        self.op(&[0x20]);
        self.uleb(u64::from(x));
    }
    fn i32_const(&mut self) {
        let r = self.rng.below(100);
        let x: i64 = match r {
            0..=59 => self.rng.below(64) as i64,
            60..=79 => self.rng.below(4096) as i64,
            80..=89 => -(self.rng.below(64) as i64) - 1,
            _ => (self.rng.next() as u32) as i32 as i64,
        };
        self.op(&[0x41]);
        self.code.extend(sleb(x));
    }
    /// A valid address: the shadow stack pointer or a masked value, with a static offset.
    fn addr(&mut self, depth: u32) -> u32 {
        match self.f.sp {
            Some(sp) if self.rng.pct(60) => self.local_get(sp),
            _ => {
                self.expr_i32(depth + 1);
                self.op(&[0x41, 0xF0, 0xFF, 0x03, 0x71]); // i32.const 0xFFF0; i32.and
            }
        }
        4 * self.rng.below(8) as u32
    }
    fn mem(&mut self, op: u8, align: u8, offset: u32) {
        self.op(&[op, align]);
        self.uleb(u64::from(offset));
    }
    fn expr_i32(&mut self, depth: u32) {
        let leaf = depth >= 3;
        match if leaf { self.rng.below(55) } else { self.rng.below(100) } {
            0..=34 => {
                let x = self.pick(&self.f.i32s.clone());
                self.local_get(x);
            }
            35..=54 => self.i32_const(),
            55..=69 => {
                self.expr_i32(depth + 1);
                self.expr_i32(depth + 1);
                let ops = [0x6A, 0x6A, 0x6A, 0x6B, 0x6C, 0x71, 0x72, 0x73, 0x74, 0x76, 0x75];
                let o = ops[self.rng.below(ops.len() as u64) as usize];
                self.op(&[o]);
            }
            70..=77 => {
                self.expr_i32(depth + 1);
                if self.rng.pct(25) {
                    self.op(&[0x45]); // eqz
                } else {
                    self.expr_i32(depth + 1);
                    let ops = [0x46, 0x47, 0x48, 0x49, 0x4A, 0x4C, 0x4F];
                    let o = ops[self.rng.below(ops.len() as u64) as usize];
                    self.op(&[o]);
                }
            }
            78..=89 => {
                let off = self.addr(depth);
                match self.rng.below(10) {
                    0 => self.mem(0x2D, 0, off), // i32.load8_u
                    1 => self.mem(0x2E, 1, off), // i32.load16_s
                    _ => self.mem(0x28, 2, off),
                }
            }
            90..=92 => {
                self.expr_i32(depth + 1);
                self.expr_i32(depth + 1);
                self.expr_i32(depth + 1);
                self.op(&[0x1B]);
            }
            93..=95 => self.op(&[0x23, 0]),
            96..=97 => {
                self.expr_i64(depth + 1);
                self.op(&[0xA7]); // i32.wrap_i64
            }
            _ => {
                self.expr_f64(depth + 1);
                self.op(&[0xFC, 2]); // i32.trunc_sat_f64_s
            }
        }
    }
    fn expr_i64(&mut self, depth: u32) {
        let leaf = depth >= 3;
        match if leaf { self.rng.below(50) } else { self.rng.below(100) } {
            0..=29 if !self.f.i64s.is_empty() => {
                let x = self.pick(&self.f.i64s.clone());
                self.local_get(x);
            }
            0..=49 => {
                let x = if self.rng.pct(70) { self.rng.below(1000) as i64 } else { self.rng.next() as i64 };
                self.op(&[0x42]);
                self.code.extend(sleb(x));
            }
            50..=74 => {
                self.expr_i64(depth + 1);
                self.expr_i64(depth + 1);
                let ops = [0x7C, 0x7D, 0x7E, 0x83, 0x84, 0x85, 0x86, 0x88];
                let o = ops[self.rng.below(ops.len() as u64) as usize];
                self.op(&[o]);
            }
            75..=89 => {
                self.expr_i32(depth + 1);
                let o = if self.rng.pct(50) { 0xAC } else { 0xAD };
                self.op(&[o]);
            }
            _ => {
                let off = self.addr(depth);
                self.mem(0x29, 3, off);
            }
        }
    }
    fn expr_f64(&mut self, depth: u32) {
        let leaf = depth >= 3;
        match if leaf { self.rng.below(50) } else { self.rng.below(100) } {
            0..=29 if !self.f.f64s.is_empty() => {
                let x = self.pick(&self.f.f64s.clone());
                self.local_get(x);
            }
            0..=49 => {
                let x = (self.rng.below(1 << 20) as f64) / 64.0;
                self.op(&[0x44]);
                self.op(&x.to_le_bytes());
            }
            50..=74 => {
                self.expr_f64(depth + 1);
                self.expr_f64(depth + 1);
                let ops = [0xA0, 0xA1, 0xA2, 0xA3];
                let o = ops[self.rng.below(4) as usize];
                self.op(&[o]);
            }
            75..=89 => {
                self.expr_i32(depth + 1);
                self.op(&[0xB7]); // f64.convert_i32_s
            }
            _ => {
                let off = self.addr(depth);
                self.mem(0x2B, 3, off);
            }
        }
    }
    fn value_of(&mut self, t: u8) {
        match t {
            I64 => self.expr_i64(1),
            F64 => self.expr_f64(1),
            _ => self.expr_i32(1),
        }
    }
    /// 1 to `max` statements.
    fn some(&mut self, max: u64, depth: u32) {
        let n = 1 + self.rng.below(max) as u32;
        self.stmts(n, depth);
    }
    fn stmts(&mut self, n: u32, depth: u32) {
        for _ in 0..n {
            self.stmt(depth);
        }
    }
    fn stmt(&mut self, depth: u32) {
        let nested = depth < 3;
        let r = self.rng.below(100);
        match r {
            0..=27 => {
                self.expr_i32(0);
                let x = self.pick(&self.f.i32s.clone());
                let tee = self.rng.pct(20);
                self.op(&[if tee { 0x22 } else { 0x21 }]);
                self.uleb(u64::from(x));
                if tee {
                    self.expr_i32(2);
                    self.op(&[0x6A, 0x1A]); // used once more, then dropped
                }
            }
            28..=41 => {
                let off = self.addr(0);
                match self.rng.below(10) {
                    0 => {
                        self.expr_i64(1);
                        self.mem(0x37, 3, off);
                    }
                    1 => {
                        self.expr_i32(1);
                        self.mem(0x3A, 0, off); // i32.store8
                    }
                    _ => {
                        self.expr_i32(1);
                        self.mem(0x36, 2, off);
                    }
                }
            }
            42..=50 if self.f.index > 0 => {
                let callee = self.rng.below(u64::from(self.f.index).min(5000)) as u32;
                let callee = self.f.index - 1 - callee;
                let (params, results) = TYPES[self.types[callee as usize] as usize];
                for p in params {
                    self.value_of(*p);
                }
                self.op(&[0x10]);
                self.uleb(u64::from(callee));
                for _ in results {
                    self.op(&[0x1A]);
                }
            }
            51..=59 if nested => {
                self.expr_i32(1);
                self.op(&[0x04, 0x40]);
                let n = 1 + self.rng.below(3) as u32;
                self.stmts(n, depth + 1);
                if self.rng.pct(40) {
                    self.op(&[0x05]);
                    self.some(2, depth + 1);
                }
                self.op(&[END]);
            }
            60..=65 if nested => {
                self.op(&[0x02, 0x40]);
                self.some(2, depth + 1);
                self.expr_i32(1);
                self.op(&[0x0D, 0]);
                self.some(2, depth + 1);
                self.op(&[END]);
            }
            66..=70 if nested => {
                let c = self.f.counters[depth as usize];
                let k = 1 + self.rng.below(4) as u8;
                self.op(&[0x41, k, 0x21]);
                self.uleb(u64::from(c));
                self.op(&[0x03, 0x40]);
                self.some(3, depth + 1);
                self.local_get(c);
                self.op(&[0x41, 1, 0x6B, 0x22]);
                self.uleb(u64::from(c));
                self.op(&[0x0D, 0, END]);
            }
            71..=75 => {
                self.expr_i64(0);
                if self.f.i64s.is_empty() {
                    self.op(&[0x1A]);
                } else {
                    let x = self.pick(&self.f.i64s.clone());
                    self.op(&[0x21]);
                    self.uleb(u64::from(x));
                }
            }
            76..=78 => {
                self.expr_f64(0);
                if self.f.f64s.is_empty() {
                    self.op(&[0x1A]);
                } else {
                    let x = self.pick(&self.f.f64s.clone());
                    self.op(&[0x21]);
                    self.uleb(u64::from(x));
                }
            }
            79..=81 if nested => {
                self.op(&[0x02, 0x40, 0x02, 0x40, 0x02, 0x40]);
                self.expr_i32(1);
                self.op(&[0x41, 3, 0x71, 0x0E, 3, 0, 1, 2, 2, END]);
                self.stmt(depth + 1);
                self.op(&[END]);
                self.stmt(depth + 1);
                self.op(&[END]);
            }
            82..=83 if self.f.index >= 8 => {
                // An indirect call of one of the first 8 functions, with its type.
                let k = self.rng.below(8) as usize;
                let t = self.types[k] as usize;
                for p in TYPES[t].0 {
                    self.value_of(*p);
                }
                self.op(&[0x41, k as u8, 0x11, t as u8, 0]);
                for _ in TYPES[t].1 {
                    self.op(&[0x1A]);
                }
            }
            84..=86 => {
                self.expr_i32(1);
                self.op(&[0x24, 1]);
            }
            87..=88 => {
                self.expr_i32(1);
                self.op(&[0x04, 0x40]);
                self.epilogue();
                for t in self.f.results {
                    self.value_of(*t);
                }
                self.op(&[0x0F, END]);
            }
            _ => {
                self.expr_i32(0);
                let x = self.pick(&self.f.i32s.clone());
                self.op(&[0x21]);
                self.uleb(u64::from(x));
            }
        }
    }
    fn epilogue(&mut self) {
        if let Some(sp) = self.f.sp {
            self.local_get(sp);
            self.op(&[0x41, 32, 0x6A, 0x24, 0]);
        }
    }
}

/// A module of `n` functions (seeded), a memory, two globals (a shadow stack pointer and a
/// scratch value), and a funcref table exported as "t" holding every function in order.
pub fn large_module(n: u32, seed: u64) -> Vec<u8> {
    let mut m = M::new();
    for (p, r) in TYPES {
        m.ty(p, r);
    }
    let mut rng = Rng(seed | 1);
    let types: Vec<u32> = (0..n).map(|_| rng.below(TYPES.len() as u64) as u32).collect();
    m.memory(2, Some(16)).table(FUNCREF, n, None);
    m.global(I32, true, &[0x41, 0xC0, 0xA9, 0x07]) // 120_000
        .global(I32, true, &[0x41, 0]);
    m.export("t", 1, 0).export("m", 2, 0);
    let mut elem = vec![0x00, 0x41, 0x00, END];
    elem.extend(uleb(u64::from(n)));
    for i in 0..n {
        elem.extend(uleb(u64::from(i)));
    }
    m.elem(&elem);
    let mut g = Gen { rng, types: &types, code: Vec::new(), f: Fun { i32s: vec![], i64s: vec![], f64s: vec![], sp: None, counters: [0; 3], index: 0, results: &[] } };
    for i in 0..n {
        let (params, results) = TYPES[types[i as usize] as usize];
        let mut f = Fun { i32s: vec![], i64s: vec![], f64s: vec![], sp: None, counters: [0; 3], index: i, results };
        for (k, p) in params.iter().enumerate() {
            match *p {
                I64 => f.i64s.push(k as u32),
                F64 => f.f64s.push(k as u32),
                _ => f.i32s.push(k as u32),
            }
        }
        let mut next = params.len() as u32;
        let n_i32 = 2 + g.rng.below(6) as u32;
        let n_i64 = g.rng.below(3) as u32;
        let n_f64 = if g.rng.pct(20) { 1 + g.rng.below(2) as u32 } else { 0 };
        f.i32s.extend(next..next + n_i32);
        next += n_i32;
        let reserved = next; // sp, then three loop counters
        f.sp = Some(reserved);
        f.counters = [reserved + 1, reserved + 2, reserved + 3];
        next += 4;
        f.i64s.extend(next..next + n_i64);
        next += n_i64;
        f.f64s.extend(next..next + n_f64);
        let mut locals = vec![(n_i32 + 4, I32)];
        if n_i64 > 0 {
            locals.push((n_i64, I64));
        }
        if n_f64 > 0 {
            locals.push((n_f64, F64));
        }
        let prologue = g.rng.pct(50);
        if !prologue {
            f.sp = None;
        }
        g.f = f;
        g.code.clear();
        if prologue {
            g.op(&[0x23, 0, 0x41, 32, 0x6B, 0x22]);
            g.uleb(u64::from(reserved));
            g.op(&[0x24, 0]);
        }
        let stmts = match g.rng.below(10) {
            0..=3 => 1 + g.rng.below(3),
            4..=7 => 4 + g.rng.below(10),
            _ => 15 + g.rng.below(40),
        };
        g.stmts(stmts as u32, 0);
        g.epilogue();
        for t in results {
            g.value_of(*t);
        }
        g.op(&[END]);
        m.func(types[i as usize], &locals, &g.code);
    }
    m.build()
}
