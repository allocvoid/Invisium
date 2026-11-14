//! A small test-only WebAssembly binary builder: LEB128, sections, bodies, and a corpus of
//! valid modules shared by the other tests and the mutation test.
#![allow(dead_code)]

pub const I32: u8 = 0x7F;
pub const I64: u8 = 0x7E;
pub const F32: u8 = 0x7D;
pub const F64: u8 = 0x7C;
pub const FUNCREF: u8 = 0x70;
pub const EXTERNREF: u8 = 0x6F;
pub const V128: u8 = 0x7B;
pub const END: u8 = 0x0B;

pub fn uleb(mut v: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let b = (v & 0x7F) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return out;
        }
        out.push(b | 0x80);
    }
}

pub fn sleb(mut v: i64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let b = (v & 0x7F) as u8;
        v >>= 7;
        let done = (v == 0 && b & 0x40 == 0) || (v == -1 && b & 0x40 != 0);
        if done {
            out.push(b);
            return out;
        }
        out.push(b | 0x80);
    }
}

pub fn name(s: &str) -> Vec<u8> {
    let mut v = uleb(s.len() as u64);
    v.extend_from_slice(s.as_bytes());
    v
}

/// `count` followed by the concatenated items.
pub fn vec_of(items: &[Vec<u8>]) -> Vec<u8> {
    let mut v = uleb(items.len() as u64);
    for i in items {
        v.extend_from_slice(i);
    }
    v
}

pub fn section(id: u8, payload: &[u8]) -> Vec<u8> {
    let mut v = vec![id];
    v.extend(uleb(payload.len() as u64));
    v.extend_from_slice(payload);
    v
}

pub fn header() -> Vec<u8> {
    b"\0asm\x01\0\0\0".to_vec()
}

/// A module from raw sections, in the order given.
pub fn raw(sections: &[(u8, Vec<u8>)]) -> Vec<u8> {
    let mut v = header();
    for (id, p) in sections {
        v.extend(section(*id, p));
    }
    v
}

pub fn i32_const(x: i32) -> Vec<u8> {
    let mut v = vec![0x41];
    v.extend(sleb(x as i64));
    v
}

/// A constant expression: the instruction bytes plus `end`.
pub fn expr(instr: &[u8]) -> Vec<u8> {
    let mut v = instr.to_vec();
    v.push(END);
    v
}

/// Builds modules with the sections in canonical order.
#[derive(Default, Clone)]
pub struct M {
    pub types: Vec<Vec<u8>>,
    pub imports: Vec<Vec<u8>>,
    pub funcs: Vec<u32>,
    pub tables: Vec<Vec<u8>>,
    pub mems: Vec<Vec<u8>>,
    pub globals: Vec<Vec<u8>>,
    pub exports: Vec<Vec<u8>>,
    pub start: Option<u32>,
    pub elems: Vec<Vec<u8>>,
    pub datacount: Option<u32>,
    pub codes: Vec<Vec<u8>>,
    pub datas: Vec<Vec<u8>>,
}

fn limits(min: u32, max: Option<u32>) -> Vec<u8> {
    match max {
        None => {
            let mut v = vec![0];
            v.extend(uleb(min as u64));
            v
        }
        Some(m) => {
            let mut v = vec![1];
            v.extend(uleb(min as u64));
            v.extend(uleb(m as u64));
            v
        }
    }
}

impl M {
    pub fn new() -> M {
        M::default()
    }
    pub fn ty(&mut self, params: &[u8], results: &[u8]) -> u32 {
        let mut v = vec![0x60];
        v.extend(uleb(params.len() as u64));
        v.extend_from_slice(params);
        v.extend(uleb(results.len() as u64));
        v.extend_from_slice(results);
        self.types.push(v);
        self.types.len() as u32 - 1
    }
    pub fn import(&mut self, module: &str, field: &str, desc: &[u8]) -> &mut M {
        let mut v = name(module);
        v.extend(name(field));
        v.extend_from_slice(desc);
        self.imports.push(v);
        self
    }
    pub fn import_func(&mut self, ty: u32) -> &mut M {
        let mut d = vec![0x00];
        d.extend(uleb(ty as u64));
        self.import("env", "f", &d)
    }
    pub fn import_global(&mut self, t: u8, mutable: bool) -> &mut M {
        self.import("env", "g", &[0x03, t, mutable as u8])
    }
    /// A defined function with locals `(count, type)` and code (which must end in `end`).
    pub fn func(&mut self, ty: u32, locals: &[(u32, u8)], code: &[u8]) -> &mut M {
        self.funcs.push(ty);
        let mut body = uleb(locals.len() as u64);
        for (n, t) in locals {
            body.extend(uleb(*n as u64));
            body.push(*t);
        }
        body.extend_from_slice(code);
        let mut v = uleb(body.len() as u64);
        v.extend(body);
        self.codes.push(v);
        self
    }
    pub fn memory(&mut self, min: u32, max: Option<u32>) -> &mut M {
        self.mems.push(limits(min, max));
        self
    }
    pub fn table(&mut self, elem: u8, min: u32, max: Option<u32>) -> &mut M {
        let mut v = vec![elem];
        v.extend(limits(min, max));
        self.tables.push(v);
        self
    }
    pub fn global(&mut self, t: u8, mutable: bool, init: &[u8]) -> &mut M {
        let mut v = vec![t, mutable as u8];
        v.extend(expr(init));
        self.globals.push(v);
        self
    }
    pub fn export(&mut self, n: &str, kind: u8, idx: u32) -> &mut M {
        let mut v = name(n);
        v.push(kind);
        v.extend(uleb(idx as u64));
        self.exports.push(v);
        self
    }
    pub fn elem(&mut self, raw: &[u8]) -> &mut M {
        self.elems.push(raw.to_vec());
        self
    }
    pub fn data(&mut self, raw: &[u8]) -> &mut M {
        self.datas.push(raw.to_vec());
        self
    }
    pub fn build(&self) -> Vec<u8> {
        fn add(s: &mut Vec<(u8, Vec<u8>)>, id: u8, items: &[Vec<u8>]) {
            if !items.is_empty() {
                s.push((id, vec_of(items)));
            }
        }
        let mut s: Vec<(u8, Vec<u8>)> = Vec::new();
        add(&mut s, 1, &self.types);
        add(&mut s, 2, &self.imports);
        let funcs: Vec<Vec<u8>> = self.funcs.iter().map(|f| uleb(*f as u64)).collect();
        add(&mut s, 3, &funcs);
        add(&mut s, 4, &self.tables);
        add(&mut s, 5, &self.mems);
        add(&mut s, 6, &self.globals);
        add(&mut s, 7, &self.exports);
        if let Some(st) = self.start {
            s.push((8, uleb(st as u64)));
        }
        add(&mut s, 9, &self.elems);
        if let Some(n) = self.datacount {
            s.push((12, uleb(n as u64)));
        }
        add(&mut s, 10, &self.codes);
        add(&mut s, 11, &self.datas);
        raw(&s)
    }
}

/// One function of type `params -> results` with the given locals and code.
pub fn func_module(params: &[u8], results: &[u8], locals: &[(u32, u8)], code: &[u8]) -> Vec<u8> {
    let mut m = M::new();
    let t = m.ty(params, results);
    m.func(t, locals, code);
    m.build()
}

/// Like `func_module`, with a memory of one page and a funcref table of 10 elements.
pub fn func_module_env(params: &[u8], results: &[u8], code: &[u8]) -> Vec<u8> {
    let mut m = M::new();
    let t = m.ty(params, results);
    m.memory(1, None).table(FUNCREF, 10, None).func(t, &[], code);
    m.build()
}

pub mod corpus;
pub mod simd_corpus;
pub mod run;
