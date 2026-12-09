//! Typed-array `set` and `sort` stay inside the heap cap and keep their results.

use invisium_js::{ErrorKind, Limits, Runtime};

fn small(cap: usize) -> Runtime {
    Runtime::new(Limits { max_heap_bytes: cap, ..Limits::default() })
}

fn run(src: &str) -> String {
    let mut rt = Runtime::new(Limits::default());
    let v = rt.eval(src, "t.js").unwrap_or_else(|e| panic!("{src}: {e:?}"));
    rt.to_string_lossy(v)
}

/// The script either finishes with "RangeError" (caught) or stops out of memory.
fn refused(rt: &mut Runtime, src: &str) {
    let wrapped = format!("try {{ {src}; 'done' }} catch (e) {{ e.name }}");
    match rt.eval(&wrapped, "t.js") {
        Ok(v) => assert_eq!(rt.to_string_lossy(v), "RangeError", "{src}"),
        Err(e) => assert_eq!(e.kind, ErrorKind::OutOfMemory, "{src}: {e:?}"),
    }
}

#[test]
fn set_from_a_huge_array_like_makes_no_value_list() {
    // the old code built a 16-bytes-per-element list (64 MB here) before the first store
    let mut rt = small(12 << 20);
    let v = rt.eval("const a = new Uint8Array(4e6).fill(7); a.set({length: 4e6}); a[0]+','+a[3999999]", "t.js").unwrap();
    assert_eq!(rt.to_string_lossy(v), "0,0");
    let mut rt = small(12 << 20);
    let v = rt.eval("const b = new Uint8Array(4e6); b.set(new Uint8Array(4e6).fill(3)); b[3999999]", "t.js").unwrap();
    assert_eq!(rt.to_string_lossy(v), "3");
}

#[test]
fn set_still_gives_the_right_results() {
    assert_eq!(run("const a=new Uint8Array(5); a.set(new Uint8Array([1,2,3]),1); a.join()"), "0,1,2,3,0");
    assert_eq!(run("const a=new Int16Array(4); a.set(new Float64Array([1.7,-2.2,70000])); a.join()"), "1,-2,4464,0");
    assert_eq!(run("const a=new Float32Array(3); a.set([1.5,'2',null]); a.join()"), "1.5,2,0");
    assert_eq!(run("const a=new BigInt64Array(2); a.set(new BigUint64Array([2n**64n-1n, 5n])); a.join()"), "-1,5");
    assert_eq!(run("try { new Uint8Array(2).set(new BigInt64Array(1)); 'no' } catch (e) { e.name }"), "TypeError");
    // array-like with getters: read in index order, interleaved with the stores
    assert_eq!(run("const log=[]; const a=new Uint8Array(3); const s={length:3, get 0(){log.push(0); return 1}, get 1(){log.push(1+'/'+a[0]); return 2}, get 2(){log.push(2); return 3}}; a.set(s); log.join()+'|'+a.join()"), "0,1/1,2|1,2,3");
    // a getter that detaches the target: later stores are dropped, no panic
    assert_eq!(run("const a=new Uint8Array(4); const s={length:4, get 0(){return 1}, get 1(){ if (typeof structuredClone==='function') structuredClone(0,{transfer:[a.buffer]}); return 2}, 2:3, 3:4}; a.set(s); 'ok'"), "ok");
    // overlapping source and target, same type and another type
    assert_eq!(run("const b=new ArrayBuffer(8); const u=new Uint8Array(b); u.set([1,2,3,4,5,6,7,8]); u.set(u.subarray(0,4),2); u.join()"), "1,2,1,2,3,4,7,8");
    assert_eq!(run("const b=new ArrayBuffer(8); const u=new Uint8Array(b); u.set([1,2,3,4,0,0,0,0]); const w=new Uint16Array(b,0,2); u.set(w,4); u.join()"), "1,2,3,4,1,3,0,0");
    assert_eq!(run("try { new Uint8Array(2).set([1,2,3]); 'no' } catch (e) { e.name }"), "RangeError");
}

#[test]
fn sort_of_a_large_array_stays_in_the_cap() {
    // 8-bit kinds sort in place: a 6 MB array sorts under an 8 MB cap
    let mut rt = small(8 << 20);
    let v = rt.eval("const a = new Uint8Array(6e6); a[5]=9; a[7]=3; a.sort(); a[5999999]+','+a[5999998]+','+a[0]", "t.js").unwrap();
    assert_eq!(rt.to_string_lossy(v), "9,3,0");
    // wider kinds: the temporary list is charged first
    let mut rt = small(6 << 20);
    refused(&mut rt, "new Float64Array(5e5).sort()");
    let mut rt = small(6 << 20);
    refused(&mut rt, "new BigInt64Array(4e5).sort()");
}

#[test]
fn sort_still_gives_the_right_results() {
    assert_eq!(run("new Int8Array([5,-3,127,-128,0,-1]).sort().join()"), "-128,-3,-1,0,5,127");
    assert_eq!(run("new Uint8Array([5,3,255,0,128]).sort().join()"), "0,3,5,128,255");
    assert_eq!(run("new Uint8ClampedArray([5,3,255,0]).sort().join()"), "0,3,5,255");
    assert_eq!(run("new Int16Array([300,-300,0]).sort().join()"), "-300,0,300");
    assert_eq!(run("new Uint16Array([65535,1,0]).sort().join()"), "0,1,65535");
    assert_eq!(run("new Int32Array([2,-2147483648,7]).sort().join()"), "-2147483648,2,7");
    assert_eq!(run("new Uint32Array([4294967295,0,9]).sort().join()"), "0,9,4294967295");
    assert_eq!(run("const f=new Float64Array([NaN,1,-0,0,-Infinity,Infinity]).sort(); [...f].map(x=>Object.is(x,-0)?'-0':String(x)).join()"), "-Infinity,-0,0,1,Infinity,NaN");
    assert_eq!(run("const f=new Float32Array([NaN,0,-0,-1.5]).sort(); [...f].map(x=>Object.is(x,-0)?'-0':String(x)).join()"), "-1.5,-0,0,NaN");
    assert_eq!(run("new BigInt64Array([5n,-(2n**63n),0n]).sort().join()"), "-9223372036854775808,0,5");
    assert_eq!(run("new BigUint64Array([2n**64n-1n,0n,7n]).sort().join()"), "0,7,18446744073709551615");
    assert_eq!(run("new Uint8Array([1,2,3]).subarray(1).sort((a,b)=>b-a).join()"), "3,2");
}
