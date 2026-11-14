//! `WebAssembly` in pages, with modules assembled by hand here (no downloads).

use super::tests::T;

pub(super) const I32: u8 = 0x7f;
pub(super) const I64: u8 = 0x7e;
pub(super) const F32: u8 = 0x7d;
pub(super) const FUNCREF: u8 = 0x70;

pub(super) fn leb(mut v: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return out;
        }
        out.push(b | 0x80);
    }
}

pub(super) fn sleb(mut v: i64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if (v == 0 && b & 0x40 == 0) || (v == -1 && b & 0x40 != 0) {
            out.push(b);
            return out;
        }
        out.push(b | 0x80);
    }
}

pub(super) fn name(s: &str) -> Vec<u8> {
    let mut v = leb(s.len() as u64);
    v.extend_from_slice(s.as_bytes());
    v
}

pub(super) fn func_type(params: &[u8], results: &[u8]) -> Vec<u8> {
    let mut v = vec![0x60];
    v.extend(leb(params.len() as u64));
    v.extend_from_slice(params);
    v.extend(leb(results.len() as u64));
    v.extend_from_slice(results);
    v
}

/// A section: its id and its items (counted).
pub(super) fn sec(id: u8, items: Vec<Vec<u8>>) -> (u8, Vec<u8>) {
    let mut v = leb(items.len() as u64);
    for i in items {
        v.extend(i);
    }
    (id, v)
}

/// A function body: local declarations (count, type) and the code before the final `end`.
pub(super) fn body(locals: &[(u32, u8)], code: &[u8]) -> Vec<u8> {
    let mut b = leb(locals.len() as u64);
    for &(n, t) in locals {
        b.extend(leb(n as u64));
        b.push(t);
    }
    b.extend_from_slice(code);
    b.push(0x0b);
    let mut v = leb(b.len() as u64);
    v.extend(b);
    v
}

pub(super) fn export(n: &str, kind: u8, index: u32) -> Vec<u8> {
    let mut v = name(n);
    v.push(kind);
    v.extend(leb(index as u64));
    v
}

pub(super) fn import(m: &str, n: &str, desc: &[u8]) -> Vec<u8> {
    let mut v = name(m);
    v.extend(name(n));
    v.extend_from_slice(desc);
    v
}

pub(super) fn module(sections: Vec<(u8, Vec<u8>)>) -> Vec<u8> {
    let mut out = vec![0, 0x61, 0x73, 0x6d, 1, 0, 0, 0];
    for (id, content) in sections {
        out.push(id);
        out.extend(leb(content.len() as u64));
        out.extend(content);
    }
    out
}

/// The bytes as a script expression.
pub(super) fn js(bytes: &[u8]) -> String {
    let list: Vec<String> = bytes.iter().map(|b| b.to_string()).collect();
    format!("new Uint8Array([{}])", list.join(","))
}

/// Code: `i32.const v`.
pub(super) fn i32c(v: i32) -> Vec<u8> {
    let mut c = vec![0x41];
    c.extend(sleb(v as i64));
    c
}

pub(super) fn page(script: &str) -> T {
    T::new(&format!("<body><script>{script}</script>"))
}

/// `(func (export "add") (param i32 i32) (result i32) local.get 0 local.get 1 i32.add)` and an
/// i64 adder.
fn add_module() -> Vec<u8> {
    module(vec![
        sec(1, vec![func_type(&[I32, I32], &[I32]), func_type(&[I64, I64], &[I64])]),
        sec(3, vec![leb(0), leb(1)]),
        sec(7, vec![export("add", 0, 0), export("add64", 0, 1)]),
        sec(10, vec![body(&[], &[0x20, 0, 0x20, 1, 0x6a]), body(&[], &[0x20, 0, 0x20, 1, 0x7c])]),
    ])
}

#[test]
fn add_validate_compile_errors_and_descriptors() {
    let add = js(&add_module());
    let mut t = page(&format!(
        "var bytes = {add};
        console.log('validate ' + WebAssembly.validate(bytes) + ' ' + WebAssembly.validate(new Uint8Array([0, 97, 115, 109, 2, 0, 0, 0])));
        var m = new WebAssembly.Module(bytes);
        var i = new WebAssembly.Instance(m);
        var e = i.exports;
        console.log('add ' + e.add(2, 40) + ' ' + e.add(0x7fffffff, 1) + ' ' + e.add('3', {{ valueOf: function () {{ return 4; }} }}) + ' ' + e.add(1.9, -0.9));
        console.log('fn ' + typeof e.add + ' ' + e.add.length + ' ' + e.add.name + ' ' + (e.add === i.exports.add) + ' ' + (Object.getPrototypeOf(e) === null) + ' ' + Object.isFrozen(e));
        console.log('exports ' + JSON.stringify(WebAssembly.Module.exports(m)) + ' imports ' + JSON.stringify(WebAssembly.Module.imports(m)) + ' custom ' + WebAssembly.Module.customSections(m, 'x').length);
        try {{ new WebAssembly.Module(new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0, 1, 5, 1, 0x60, 0, 0])); }} catch (x) {{
            console.log('compile ' + (x instanceof WebAssembly.CompileError) + ' ' + x.name + ' ' + /@\\+\\d+/.test(x.message) + ' ' + (x instanceof Error));
        }}
        try {{ new WebAssembly.Module(5); }} catch (x) {{ console.log('not bytes ' + x.name); }}
        try {{ new e.add(); }} catch (x) {{ console.log('not a constructor ' + x.name); }}
        console.log(String(WebAssembly) + ' ' + Object.prototype.toString.call(m) + ' ' + String(i));
        WebAssembly.compile(bytes).then(function (mod) {{ console.log('compiled ' + (mod instanceof WebAssembly.Module)); }});
        WebAssembly.instantiate(bytes).then(function (r) {{ console.log('instantiated ' + r.instance.exports.add(1, 2) + ' ' + (r.module instanceof WebAssembly.Module)); }});
        WebAssembly.instantiate(m).then(function (inst) {{ console.log('from module ' + (inst instanceof WebAssembly.Instance)); }});
        WebAssembly.compile(new Uint8Array([1, 2, 3])).catch(function (x) {{ console.log('rejected ' + x.name); }});
        console.log('sync end');"
    ));
    t.step(10.0);
    assert_eq!(t.errors(), Vec::<&String>::new(), "{:?}", t.log);
    let logs = t.logs();
    assert_eq!(
        logs,
        vec![
            "validate true false",
            "add 42 -2147483648 7 1",
            "fn function 2 0 true true true",
            r#"exports [{"name":"add","kind":"function"},{"name":"add64","kind":"function"}] imports [] custom 0"#,
            "compile true CompileError true true",
            "not bytes TypeError",
            "not a constructor TypeError",
            "[object WebAssembly] [object WebAssembly.Module] [object WebAssembly.Instance]",
            "sync end",
            "compiled true",
            "instantiated 3 true",
            "from module true",
            "rejected CompileError",
        ]
    );
}

#[test]
fn i64_values_are_bigints_at_the_edges() {
    let add = js(&add_module());
    let mut t = page(&format!(
        "var e = new WebAssembly.Instance(new WebAssembly.Module({add})).exports;
        var max = 2n ** 63n - 1n;
        console.log(String(e.add64(max, 0n)) + ' ' + String(e.add64(max, 1n)) + ' ' + String(e.add64(-(2n ** 63n), -1n)));
        console.log(String(e.add64(2n ** 64n + 5n, 0n)) + ' ' + String(e.add64(1n, 2n)) + ' ' + typeof e.add64(1n, 2n) + ' ' + String(e.add64(true, '41')));
        try {{ e.add64(1, 2n); }} catch (x) {{ console.log('number for i64 ' + x.name); }}"
    ));
    t.step(1.0);
    assert_eq!(t.errors(), Vec::<&String>::new(), "{:?}", t.log);
    assert_eq!(
        t.logs(),
        vec![
            "9223372036854775807 -9223372036854775808 9223372036854775807",
            "5 3 bigint 42",
            "number for i64 TypeError",
        ]
    );
}
