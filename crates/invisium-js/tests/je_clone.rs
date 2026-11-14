//! J-E part B: structured clone between engines (`clone_out` / `clone_in`), transfer, the
//! host hook, and the C-part test of two runtimes on two threads exchanging values.

use invisium_js::{CloneData, CloneFailure, CloneHost, ErrorKind, JsError, Limits, Runtime, Value};
use std::sync::mpsc;

struct NoHost;
impl CloneHost for NoHost {
    fn write_host(&mut self, _: &mut Runtime, _: Value) -> Option<(u32, Vec<u8>)> {
        None
    }
    fn read_host(&mut self, _: &mut Runtime, _: u32, _: &[u8]) -> Result<Value, JsError> {
        Ok(Value::Undefined)
    }
}

fn ev(rt: &mut Runtime, src: &str) -> Value {
    rt.eval(src, "t.js").unwrap_or_else(|e| panic!("{src}: {e:?}"))
}

fn s(rt: &mut Runtime, src: &str) -> String {
    let v = ev(rt, src);
    rt.to_string_lossy(v)
}

fn out(rt: &mut Runtime, src: &str) -> CloneData {
    let v = ev(rt, src);
    rt.clone_out(v, &[], &mut NoHost).unwrap_or_else(|e| panic!("{src}: {e:?}"))
}

/// `make` builds the value in one runtime, `check` (with the copy as `c`) reads it in another.
const CASES: &[(&str, &str, &str)] = &[
    ("[1, 'two', null, undefined, true, -0, NaN, 12345678901234567890n]", "c.map(x => typeof x === 'bigint' ? x + 'n' : Object.is(x, -0) ? '-0' : String(x)).join()", "1,two,null,undefined,true,-0,NaN,12345678901234567890n"),
    ("[new Boolean(false), new Number(4), new String('ab'), Object(-5n)]", "c.map(x => typeof x + ':' + x.valueOf()).join()", "object:false,object:4,object:ab,object:-5"),
    ("({ d: new Date(86400000), bad: new Date(NaN), r: (() => { const r = /a(b)/giu; r.lastIndex = 4; return r; })() })", "[c.d instanceof Date, c.d.getTime(), c.bad.getTime(), c.r instanceof RegExp, c.r.source, c.r.flags, c.r.lastIndex, c.r.test('xAB')].join()", "true,86400000,NaN,true,a(b),giu,0,true"),
    ("(() => { const b = new ArrayBuffer(16); new Uint8Array(b).set([1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16]); return { b, u8: new Uint8Array(b, 4, 4), f32: new Float32Array(b, 8), dv: new DataView(b, 2, 6) }; })()", "[c.u8.buffer === c.b, c.f32.buffer === c.b, c.dv.buffer === c.b, c.u8.join(), c.f32.length, c.dv.byteOffset, c.dv.byteLength, c.dv.getUint8(0)].join()", "true,true,true,5,6,7,8,2,2,6,3"),
    ("['Int8','Uint8','Uint8Clamped','Int16','Uint16','Int32','Uint32','Float32','Float64','BigInt64','BigUint64'].map(k => { const a = new globalThis[k + 'Array'](3); a[1] = k.startsWith('Big') ? 7n : 7; return a; })", "c.map(a => a.constructor.name + a[1]).join()", "Int8Array7,Uint8Array7,Uint8ClampedArray7,Int16Array7,Uint16Array7,Int32Array7,Uint32Array7,Float32Array7,Float64Array7,BigInt64Array7,BigUint64Array7"),
    ("(() => { const k = { id: 1 }; const m = new Map([[k, 'v'], ['s', new Set([k, 2])]]); return { m, k }; })()", "[c.m.get(c.k), c.m.get('s').has(c.k), c.m.size, [...c.m.get('s')].length].join()", "v,true,2,2"),
    ("(() => { const a = [1, , 3]; a.extra = 'x'; a[10] = 'ten'; return a; })()", "[c.length, 1 in c, c[2], c.extra, c[10], Array.isArray(c), Object.keys(c).join('|')].join()", "11,false,3,x,ten,true,0|2|10|extra"),
    ("({ a: 1, get g() { return 'got'; }, [Symbol('s')]: 1, nested: { deep: [{ x: 'y' }] } })", "[c.a, c.g, Object.getOwnPropertyDescriptor(c, 'g').value, Object.getOwnPropertySymbols(c).length, c.nested.deep[0].x].join()", "1,got,got,0,y"),
    ("(() => { const e = new RangeError('bad', { cause: { code: 7 } }); const t = new TypeError('t'); t.name = 'Custom'; const n = new Error(); return [e, t, n]; })()", "[c[0] instanceof RangeError, c[0].name, c[0].message, c[0].cause.code, typeof c[0].stack, c[1].name, c[1] instanceof TypeError, 'message' in c[2], c[2].hasOwnProperty('message')].join()", "true,RangeError,bad,7,string,Error,false,true,false"),
    ("(() => { const o = { name: 'root' }; o.self = o; o.list = [o, o]; const m = new Map(); m.set(m, o); o.m = m; return o; })()", "[c.self === c, c.list[0] === c.list[1], c.list[0] === c, c.m.get(c.m) === c].join()", "true,true,true,true"),
];

#[test]
fn round_trips_within_and_between_runtimes() {
    let mut a = Runtime::new(Limits::default());
    let mut b = Runtime::new(Limits::default());
    for (make, check, want) in CASES {
        // within one runtime through script's structuredClone
        let same = s(&mut a, &format!("(() => {{ const c = structuredClone({make}); return {check}; }})()"));
        assert_eq!(&same, want, "structuredClone: {make}");
        // between two runtimes
        let data = out(&mut a, make);
        assert!(data.byte_size() > 0);
        let v = b.clone_in(data, &mut NoHost).unwrap();
        let g = b.global();
        b.set(g, "c", v).unwrap();
        assert_eq!(&s(&mut b, check), want, "between runtimes: {make}");
    }
}

#[test]
fn transfer_moves_and_detaches() {
    let mut a = Runtime::new(Limits::default());
    let mut b = Runtime::new(Limits::default());
    let v = ev(&mut a, "var ab = new ArrayBuffer(1024); var u = new Uint8Array(ab); u[7] = 99; var msg = { u, ab, again: ab }; msg");
    let ab = ev(&mut a, "ab");
    let ptr = a.with_bytes(ab, |x| x.as_ptr() as usize).unwrap();
    let data = a.clone_out(v, &[ab], &mut NoHost).unwrap();
    assert!(a.is_detached(ab));
    assert_eq!(s(&mut a, "[ab.byteLength, u.length, ab.detached].join()"), "0,0,true");
    let c = b.clone_in(data, &mut NoHost).unwrap();
    let g = b.global();
    b.set(g, "c", c).unwrap();
    assert_eq!(s(&mut b, "[c.ab.byteLength, c.u[7], c.u.buffer === c.ab, c.again === c.ab].join()"), "1024,99,true,true");
    let nab = ev(&mut b, "c.ab");
    assert_eq!(b.with_bytes(nab, |x| x.as_ptr() as usize), Some(ptr), "the very same Vec");
    // script transfer
    assert_eq!(s(&mut b, "var t = new ArrayBuffer(8); var k = structuredClone({ t }, { transfer: [t] }); [t.byteLength, k.t.byteLength].join()"), "0,8");
}

#[test]
fn not_clonable_and_nothing_detached() {
    let mut a = Runtime::new(Limits::default());
    let host_class = a.register_plain_host_class("Blob");
    let host = a.host_object(host_class, 1);
    let g = a.global();
    a.set(g, "hostObj", host).unwrap();
    for (src, what) in [
        ("() => 1", "function"),
        ("Symbol('s')", "Symbol"),
        ("({ f() {} })", "function"),
        ("new Proxy({}, {})", "Proxy"),
        ("new WeakMap()", "WeakMap"),
        ("new WeakSet()", "WeakSet"),
        ("Promise.resolve(1)", "Promise"),
        ("(function* () {})()", "generator"),
        ("new WeakRef({})", "WeakRef"),
        ("Object(Symbol())", "Symbol"),
        ("hostObj", "Blob"),
    ] {
        let v = ev(&mut a, &format!("var keep = new ArrayBuffer(4); [keep, {src}]"));
        let keep = ev(&mut a, "keep");
        match a.clone_out(v, &[keep], &mut NoHost) {
            Err(CloneFailure::NotClonable(m)) => assert!(m.contains(what), "{src}: {m}"),
            other => panic!("{src}: {other:?}"),
        }
        assert!(!a.is_detached(keep), "{src}: detached after a failure");
        let e = a.eval(&format!("structuredClone({src})"), "t.js").unwrap_err();
        assert_eq!(e.name, "DataCloneError", "{src}");
    }
    // bad transfer lists
    let v = ev(&mut a, "var x = new ArrayBuffer(4); var y = new ArrayBuffer(4); [x, y]");
    let (x, y) = (ev(&mut a, "x"), ev(&mut a, "y"));
    let shared = a.new_shared_array_buffer(std::rc::Rc::new(std::cell::RefCell::new(vec![1, 2])));
    let u8 = ev(&mut a, "new Uint8Array(4)");
    for list in [vec![x, u8], vec![x, x], vec![y, shared], vec![x, Value::Number(1.0)]] {
        assert!(matches!(a.clone_out(v, &list, &mut NoHost), Err(CloneFailure::NotClonable(_))));
        assert!(!a.is_detached(x) && !a.is_detached(y));
    }
    a.detach_array_buffer(y);
    assert!(matches!(a.clone_out(v, &[x, y], &mut NoHost), Err(CloneFailure::NotClonable(_))), "detached in the graph / list");
    assert!(!a.is_detached(x));
    // a shared buffer clones by copy
    let d = a.clone_out(shared, &[], &mut NoHost).unwrap();
    let c = a.clone_in(d, &mut NoHost).unwrap();
    assert_eq!(a.with_bytes(c, |b| b.to_vec()), Some(vec![1, 2]));
    // a getter that throws: Thrown, and nothing detached
    let v = ev(&mut a, "var z = new ArrayBuffer(2); ({ z, get boom() { throw new EvalError('getter'); } })");
    let z = ev(&mut a, "z");
    match a.clone_out(v, &[z], &mut NoHost) {
        Err(CloneFailure::Thrown(e)) => assert_eq!((e.kind, e.name.as_str(), e.message.as_str()), (ErrorKind::Thrown, "EvalError", "getter")),
        other => panic!("{other:?}"),
    }
    assert!(!a.is_detached(z));
    // the size bound
    a.set_max_clone_bytes(1000);
    let big = ev(&mut a, "new ArrayBuffer(2000)");
    assert!(matches!(a.clone_out(big, &[], &mut NoHost), Err(CloneFailure::NotClonable(m)) if m.contains("too large")));
    assert_eq!(a.eval("structuredClone(new ArrayBuffer(2000))", "t.js").unwrap_err().name, "DataCloneError");
}

/// Nesting past the depth cap (20,000) fails cleanly as a stack overflow, even a million deep;
/// the runtime stays usable and a nesting below the cap clones.
#[test]
fn deep_nesting_fails_cleanly_at_the_depth_cap() {
    let mut a = Runtime::new(Limits { max_heap_bytes: 1 << 30, ..Limits::default() });
    let v = ev(&mut a, "var a = []; for (var i = 0; i < 1000000; i++) a = [a]; a");
    match a.clone_out(v, &[], &mut NoHost) {
        Err(CloneFailure::Thrown(e)) => assert_eq!(e.kind, ErrorKind::StackOverflow),
        other => panic!("{other:?}"),
    }
    // in script it is the usual (catchable) stack-overflow RangeError
    assert_eq!(s(&mut a, "try { structuredClone(a); 'cloned' } catch (e) { e.name }"), "RangeError");
    let v = ev(&mut a, "var b = []; for (var i = 0; i < 10000; i++) b = [b, { i }]; b");
    let d = a.clone_out(v, &[], &mut NoHost).unwrap();
    let c = a.clone_in(d, &mut NoHost).unwrap();
    let g = a.global();
    a.set(g, "c", c).unwrap();
    assert_eq!(s(&mut a, "var n = 0; while (c.length) { c = c[0]; n++; } n"), "10000");
}

/// Arrays are stored densely here: an array of length 2^32-1 cannot be made under the heap
/// limit (a clean out-of-memory). A long, nearly empty array clones quickly, length kept.
#[test]
fn long_sparse_arrays() {
    let mut a = Runtime::new(Limits::default());
    let e = a.eval("var big = [1]; big.length = 2 ** 32 - 1; big", "t.js").unwrap_err();
    assert_eq!(e.kind, ErrorKind::OutOfMemory);
    let t = std::time::Instant::now();
    let v = ev(&mut a, "var sp = ['x']; sp.length = 2 ** 20; sp");
    let d = a.clone_out(v, &[], &mut NoHost).unwrap();
    let c = a.clone_in(d, &mut NoHost).unwrap();
    let g = a.global();
    a.set(g, "c", c).unwrap();
    assert_eq!(s(&mut a, "[c.length, c[0], 1 in c, structuredClone(sp).length].join()"), "1048576,x,false,1048576");
    assert!(t.elapsed() < std::time::Duration::from_secs(2), "{:?}", t.elapsed());
}

#[test]
fn shared_buffer_in_use_is_not_clonable() {
    let mut a = Runtime::new(Limits::default());
    let bytes = std::rc::Rc::new(std::cell::RefCell::new(vec![1u8, 2, 3, 4]));
    let sb = a.new_shared_array_buffer(bytes.clone());
    let g = a.global();
    a.set(g, "sb", sb).unwrap();
    let view = ev(&mut a, "new Uint16Array(sb)");
    let held = bytes.borrow_mut();
    for v in [sb, view] {
        match a.clone_out(v, &[], &mut NoHost) {
            Err(CloneFailure::NotClonable(m)) => assert!(m.contains("in use"), "{m}"),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(a.eval("structuredClone(sb)", "t.js").unwrap_err().name, "DataCloneError");
    drop(held);
    let d = a.clone_out(view, &[], &mut NoHost).unwrap();
    let c = a.clone_in(d, &mut NoHost).unwrap();
    assert_eq!(a.with_bytes(c, |b| b.to_vec()), Some(vec![1, 2, 3, 4]));
    let copy = ev(&mut a, "structuredClone(sb)");
    assert!(!a.is_shared_array_buffer(copy), "copied into an ordinary buffer");
}

/// A host that clones `Blob` wrappers by their id.
struct BlobHost {
    class: invisium_js::ClassId,
}
impl CloneHost for BlobHost {
    fn write_host(&mut self, rt: &mut Runtime, obj: Value) -> Option<(u32, Vec<u8>)> {
        let (c, id) = rt.host_id(obj)?;
        (c == self.class).then(|| (7, id.to_le_bytes().to_vec()))
    }
    fn read_host(&mut self, rt: &mut Runtime, tag: u32, data: &[u8]) -> Result<Value, JsError> {
        assert_eq!(tag, 7);
        let mut b = [0u8; 8];
        b.copy_from_slice(data);
        Ok(rt.host_object(self.class, u64::from_le_bytes(b) + 100))
    }
}

#[test]
fn host_hook_both_ways() {
    let mut a = Runtime::new(Limits::default());
    let class = a.register_plain_host_class("Blob");
    let blob = a.host_object(class, 5);
    let g = a.global();
    a.set(g, "blob", blob).unwrap();
    let v = ev(&mut a, "({ list: [blob, blob], n: 1 })");
    let mut host = BlobHost { class };
    let d = a.clone_out(v, &[], &mut host).unwrap();
    let c = a.clone_in(d, &mut host).unwrap();
    a.set(g, "c", c).unwrap();
    assert_eq!(s(&mut a, "c.list[0] === c.list[1]"), "true");
    let first = ev(&mut a, "c.list[0]");
    assert_eq!(a.host_id(first), Some((class, 105)));
    // script's structuredClone with the hook installed
    assert_eq!(a.eval("structuredClone(blob)", "t.js").unwrap_err().name, "DataCloneError");
    a.set_clone_host(Some(Box::new(BlobHost { class })));
    let r = ev(&mut a, "structuredClone([blob])[0]");
    assert_eq!(a.host_id(r), Some((class, 105)));
}

#[test]
fn two_threads_exchange_values() {
    let (to_b, from_a) = mpsc::channel::<CloneData>();
    let (to_a, from_b) = mpsc::channel::<CloneData>();
    let tb = std::thread::spawn(move || {
        let mut rt = Runtime::new(Limits::default());
        let g = rt.global();
        for _ in 0..3 {
            let d = from_a.recv().unwrap();
            let v = rt.clone_in(d, &mut NoHost).unwrap();
            rt.set(g, "m", v).unwrap();
            let reply = ev(&mut rt, "new Uint8Array(m.buf).forEach((x, i, a) => a[i] = x * 2); ({ seen: m.text + '!', buf: m.buf, when: new Date(m.n) })");
            let buf = ev(&mut rt, "m.buf");
            let d = rt.clone_out(reply, &[buf], &mut NoHost).unwrap();
            assert!(rt.is_detached(buf));
            to_a.send(d).unwrap();
        }
    });
    let mut rt = Runtime::new(Limits::default());
    let g = rt.global();
    for n in 0..3 {
        let v = ev(&mut rt, &format!("var buf = new Uint8Array([1, 2, {n}]).buffer; ({{ text: 'hi{n}', buf, n: {n} }})"));
        let buf = ev(&mut rt, "buf");
        to_b.send(rt.clone_out(v, &[buf], &mut NoHost).unwrap()).unwrap();
        let back = rt.clone_in(from_b.recv().unwrap(), &mut NoHost).unwrap();
        rt.set(g, "r", back).unwrap();
        assert_eq!(s(&mut rt, "[r.seen, new Uint8Array(r.buf).join(' '), r.when.getTime(), buf.byteLength].join()"), format!("hi{n}!,2 4 {},{n},0", 2 * n));
    }
    tb.join().unwrap();
}
