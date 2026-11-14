//! J-E part A: ArrayBuffers over bytes the embedder also holds; direct access; detach.

use invisium_js::{Limits, Runtime, SharedBytes, Value};
use std::cell::RefCell;
use std::rc::Rc;

fn ev(rt: &mut Runtime, src: &str) -> Value {
    rt.eval(src, "t.js").unwrap_or_else(|e| panic!("{src}: {e:?}"))
}

fn s(rt: &mut Runtime, src: &str) -> String {
    let v = ev(rt, src);
    rt.to_string_lossy(v)
}

fn shared(n: usize) -> SharedBytes {
    Rc::new(RefCell::new((0..n).map(|i| i as u8).collect()))
}

fn setup(bytes: &SharedBytes) -> Runtime {
    let mut rt = Runtime::new(Limits::default());
    let b = rt.new_shared_array_buffer(bytes.clone());
    let g = rt.global();
    rt.set(g, "buf", b).unwrap();
    rt
}

#[test]
fn every_kind_and_data_view() {
    let bytes = shared(64);
    let mut rt = setup(&bytes);
    assert_eq!(s(&mut rt, "buf.byteLength"), "64");
    for kind in ["Int8", "Uint8", "Uint8Clamped", "Int16", "Uint16", "Int32", "Uint32", "Float32", "Float64", "BigInt64", "BigUint64"] {
        let one = if kind.starts_with("Big") { "1n" } else { "1" };
        let src = format!("(() => {{ const a = new {kind}Array(buf, 8, 2); a[1] = {one}; const b = new {kind}Array(buf); return [a.length, b.length, String(a[1]), a.byteOffset].join(); }})()");
        let out = s(&mut rt, &src);
        let sz: usize = match kind {
            "Int8" | "Uint8" | "Uint8Clamped" => 1,
            "Int16" | "Uint16" => 2,
            "Int32" | "Uint32" | "Float32" => 4,
            _ => 8,
        };
        assert_eq!(out, format!("2,{},1,8", 64 / sz), "{kind}");
        // the embedder sees the script's write
        let at = 8 + sz;
        let expect: Vec<u8> = match kind {
            "Float32" => 1f32.to_le_bytes().to_vec(),
            "Float64" => 1f64.to_le_bytes().to_vec(),
            _ => {
                let mut v = vec![0u8; sz];
                v[0] = 1;
                v
            }
        };
        assert_eq!(&bytes.borrow()[at..at + sz], &expect[..], "{kind}");
    }
    ev(&mut rt, "var dv = new DataView(buf, 4); dv.setUint32(0, 0xdeadbeef); dv.setFloat64(8, 2.5, true);");
    assert_eq!(&bytes.borrow()[4..8], &[0xde, 0xad, 0xbe, 0xef]);
    assert_eq!(&bytes.borrow()[12..20], &2.5f64.to_le_bytes());
    assert_eq!(s(&mut rt, "[dv.getUint32(0).toString(16), dv.getFloat64(8, true), dv.byteLength].join()"), "deadbeef,2.5,60");
}

#[test]
fn both_directions_and_fixed_length() {
    let bytes = shared(16);
    let mut rt = setup(&bytes);
    ev(&mut rt, "var u = new Uint8Array(buf);");
    bytes.borrow_mut()[3] = 200;
    assert_eq!(s(&mut rt, "u[3]"), "200");
    ev(&mut rt, "u[4] = 77; u.set([9, 8], 10); u.subarray(12, 14).fill(5);");
    assert_eq!(&bytes.borrow()[10..14], &[9, 8, 5, 5]);
    assert_eq!(bytes.borrow()[4], 77);
    // slice, sort, copyWithin, Array methods
    assert_eq!(s(&mut rt, "Array.from(new Uint8Array(buf.slice(2, 6))).join()"), "2,200,77,5");
    ev(&mut rt, "new Uint8Array(buf, 0, 4).sort().reverse(); u.copyWithin(14, 0, 2);");
    assert_eq!(&bytes.borrow()[0..4], &[200, 2, 1, 0]);
    assert_eq!(&bytes.borrow()[14..16], &[200, 2]);
    assert_eq!(s(&mut rt, "u.indexOf(77) + ',' + u.includes(200) + ',' + u.map(x => x & 1).join('')"), "4,true,0010110101101100");
    // the embedder grows the Vec: byteLength stays
    bytes.borrow_mut().extend_from_slice(&[1; 16]);
    assert_eq!(s(&mut rt, "buf.byteLength + ',' + u.length + ',' + new Uint8Array(buf).length"), "16,16,16");
    // with_bytes / with_bytes_mut on the buffer and a view window
    let buf = ev(&mut rt, "buf");
    let u = ev(&mut rt, "new Uint16Array(buf, 2, 3)");
    assert_eq!(rt.with_bytes(buf, |b| b.len()), Some(16));
    assert_eq!(rt.with_bytes(u, |b| b.to_vec()), Some(bytes.borrow()[2..8].to_vec()));
    rt.with_bytes_mut(u, |b| b.fill(0xab)).unwrap();
    assert_eq!(&bytes.borrow()[1..9], &[2, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 8]);
    assert_eq!(rt.with_bytes(Value::Number(1.0), |b| b.len()), None);
}

#[test]
fn shortened_vec_never_panics() {
    let bytes = shared(32);
    let mut rt = setup(&bytes);
    ev(&mut rt, "var u = new Uint8Array(buf); var f = new Float64Array(buf); var dv = new DataView(buf);");
    bytes.borrow_mut().truncate(10);
    assert_eq!(s(&mut rt, "[buf.byteLength, u.length, u[5], u[20], f[1], f[2], dv.getUint8(5), dv.getUint8(20)].join()"), "32,32,5,,,,5,0");
    ev(&mut rt, "u[25] = 1; u[3] = 99; f[3] = 1; dv.setUint32(28, 7); u.fill(4, 8); u.set([1,2,3], 20); u.copyWithin(0, 16);");
    assert_eq!(bytes.borrow().len(), 10);
    assert_eq!(s(&mut rt, "new Uint8Array(buf.slice(6, 14)).join()"), "6,7,4,4,0,0,0,0");
    assert_eq!(&bytes.borrow()[..], &[0, 1, 2, 99, 4, 5, 6, 7, 4, 4]);
    ev(&mut rt, "u.sort(); u.reverse(); f.sort(); f.slice(1); u.subarray(5).slice(); JSON.stringify(u); [...u]; u.lastIndexOf(4);");
    assert_eq!(bytes.borrow().len(), 10);
    let u = ev(&mut rt, "u");
    assert_eq!(rt.with_bytes(u, |b| b.len()), Some(10));
    let w = ev(&mut rt, "new Uint8Array(buf, 20, 4)");
    assert_eq!(rt.with_bytes(w, |b| b.len()), Some(0));
    bytes.borrow_mut().clear();
    assert_eq!(s(&mut rt, "[u[0], dv.getInt8(0), u.join('').length]"), ",0,0");
}

#[test]
fn held_borrow_behaves_as_detached() {
    let bytes = shared(8);
    let mut rt = setup(&bytes);
    ev(&mut rt, "var u = new Uint8Array(buf);");
    let held = bytes.borrow_mut();
    assert_eq!(s(&mut rt, "[buf.byteLength, u.length, u[1], (u[1] = 5, u[1])].join()"), "0,0,,");
    let buf = ev(&mut rt, "buf");
    assert_eq!(rt.with_bytes(buf, |b| b.len()), None);
    drop(held);
    assert_eq!(s(&mut rt, "[buf.byteLength, u.length, u[1]].join()"), "8,8,1");
}

#[test]
fn detach_ordinary_and_shared() {
    let mut rt = Runtime::new(Limits::default());
    let b = ev(&mut rt, "var ab = new ArrayBuffer(8); var u = new Uint8Array(ab); u[0] = 42; var dv = new DataView(ab); ab");
    let ptr = rt.with_bytes(b, |x| x.as_ptr() as usize).unwrap();
    let got = rt.detach_array_buffer(b).expect("own bytes back");
    assert_eq!(got.as_ptr() as usize, ptr, "the bytes moved, not copied");
    assert_eq!(got[0], 42);
    assert!(rt.is_detached(b));
    assert_eq!(rt.detach_array_buffer(b), None, "twice is fine");
    assert_eq!(rt.with_bytes(b, |x| x.len()), None);
    assert_eq!(s(&mut rt, "[ab.byteLength, ab.detached, u.length, u.byteLength, u.byteOffset, u[0]].join()"), "0,true,0,0,0,");
    for bad in ["ab.slice(0)", "dv.getUint8(0)", "dv.byteLength", "new DataView(ab)", "new Uint8Array(ab)", "u.subarray(0)", "u.set([1])", "u.slice()"] {
        let e = rt.eval(bad, "t.js").expect_err(bad);
        assert_eq!(e.name, "TypeError", "{bad}");
    }
    assert_eq!(s(&mut rt, "u[0] = 5; String(u[0])"), "undefined");

    let bytes = shared(4);
    let sb = rt.new_shared_array_buffer(bytes.clone());
    assert_eq!(rt.detach_array_buffer(sb), None);
    assert!(rt.is_detached(sb));
    assert_eq!(bytes.borrow().len(), 4, "the embedder still holds its bytes");
    assert_eq!(rt.detach_array_buffer(Value::Null), None);
}

/// Buffers detached by script in the middle of an operation (`detach` transfers through
/// structuredClone, the only way script can detach).
#[test]
fn detached_mid_operation() {
    let mut rt = Runtime::new(Limits::default());
    ev(&mut rt, "function detach(b) { structuredClone(b, { transfer: [b] }); } function arg(b, n) { return { valueOf() { detach(b); return n; } }; }");
    let cases = [
        ("var b = new ArrayBuffer(8); b.slice(arg(b, 0), 4)", "TypeError"),
        ("var u = new Uint8Array(8); u.fill(arg(u.buffer, 1))", "TypeError"),
        ("var u = new Uint8Array(8); u.fill(1, arg(u.buffer, 0))", "TypeError"),
        ("var u = new Uint8Array(8); u.set([1, 2], arg(u.buffer, 0))", "TypeError"),
        ("var u = new Uint8Array(8); u.set([arg(u.buffer, 1), 2]); u.length", "ok"),
        ("var u = new Uint8Array(8); var s = new Uint8Array(2); detach(s.buffer); u.set(s)", "TypeError"),
        ("var u = new Uint8Array(8); u.slice(arg(u.buffer, 0), 4)", "TypeError"),
        ("var u = new Uint8Array(8); u.subarray(arg(u.buffer, 0), 4)", "TypeError"),
        ("var u = new Uint8Array(8); u.copyWithin(arg(u.buffer, 0), 4)", "TypeError"),
        ("var u = new Uint8Array(8); var it = u.values(); it.next(); detach(u.buffer); it.next()", "TypeError"),
        ("var u = new Uint8Array([3, 1, 2]); var first = true; u.sort((x, y) => { if (first) { first = false; detach(u.buffer); } return x - y; }); u.length", "ok"),
        ("var f = new Float64Array([3, 1, 2]); f.sort((x, y) => { if (!f.buffer.detached) detach(f.buffer); return y - x; }); [f.length, f[0]].join()", "ok"),
        ("var d = new DataView(new ArrayBuffer(8)); d.setUint8(arg(d.buffer, 0), 1)", "TypeError"),
        ("var d = new DataView(new ArrayBuffer(8)); d.getUint8(arg(d.buffer, 0))", "TypeError"),
    ];
    for (src, want) in cases {
        let got = match rt.eval(src, "t.js") {
            Ok(_) => "ok".to_string(),
            Err(e) => e.name,
        };
        assert_eq!(got, want, "{src}");
    }
    // fill converts its value once, then writes everywhere
    assert_eq!(s(&mut rt, "var calls = 0; var w = new Uint8Array(4); w.fill({ valueOf() { calls++; return 7; } }); calls + ':' + w.join()"), "1:7,7,7,7");
    assert_eq!(s(&mut rt, "var bb = new BigInt64Array(2); bb.fill(5n); bb.join()"), "5,5");
}
