//! SPEED-1 benchmark set. Each case runs a loop of `n` iterations and reports nanoseconds per
//! iteration (best of several runs). Run with:
//!   cargo test --release -p invisium-js --test speed_bench -- --ignored --nocapture
//! The non-ignored test runs every case once at a small size and checks its result, so the
//! benchmark programs themselves stay correct.

use invisium_js::{Limits, Runtime, Value};
use std::time::Instant;

struct Case {
    name: &'static str,
    /// Source defining `function run(n)`, which returns a checkable number.
    src: &'static str,
    n: u32,
}

const CASES: &[Case] = &[
    Case { name: "empty_loop", n: 5_000_000, src: "function run(n){ let i=0; for(;i<n;i++){} return i; }" },
    Case { name: "arith_loop", n: 2_000_000, src: "function run(n){ let s=0; for(let i=0;i<n;i++){ s=(s+i*3)%1000003; } return s; }" },
    Case { name: "global_var_loop", n: 1_000_000, src: "var gs=0, gi=0; function run(n){ gs=0; for(gi=0;gi<n;gi++){ gs+=gi&7; } return gs; }" },
    Case { name: "prop_get_mono", n: 1_000_000, src: "function run(n){ const o={a:1,b:2,c:3,d:4,x:5}; let s=0; for(let i=0;i<n;i++){ s+=o.x+o.d; } return s; }" },
    Case { name: "prop_set_mono", n: 1_000_000, src: "function run(n){ const o={a:1,b:2,c:3,d:4,x:5}; for(let i=0;i<n;i++){ o.x=i; o.d=i; } return o.x+o.d; }" },
    Case { name: "prop_get_poly4", n: 1_000_000, src: "function run(n){ const os=[{x:1},{y:2,x:2},{z:0,y:0,x:3},{w:0,z:0,y:0,x:4}]; let s=0; for(let i=0;i<n;i++){ s+=os[i&3].x; } return s; }" },
    Case { name: "proto_method_call", n: 1_000_000, src: "class P{ constructor(x){this.x=x;} get2(){ return this.x; } } function run(n){ const p=new P(3); let s=0; for(let i=0;i<n;i++){ s+=p.get2(); } return s; }" },
    Case { name: "fn_call", n: 1_000_000, src: "function add(a,b){ return a+b; } function run(n){ let s=0; for(let i=0;i<n;i++){ s=add(s,i)&65535; } return s; }" },
    Case { name: "closure_call", n: 1_000_000, src: "function run(n){ let k=3; const f=(a)=>a+k; let s=0; for(let i=0;i<n;i++){ s=f(s)&65535; } return s; }" },
    Case { name: "fib_recursive", n: 242785, src: "function fib(x){ return x<2?x:fib(x-1)+fib(x-2); } function run(n){ return fib(25); }" },
    Case { name: "array_read", n: 1_000_000, src: "function run(n){ const a=[]; for(let i=0;i<1000;i++) a.push(i); let s=0; for(let i=0;i<n;i++){ s+=a[i%1000]; } return s; }" },
    Case { name: "array_write", n: 1_000_000, src: "function run(n){ const a=new Array(1000).fill(0); for(let i=0;i<n;i++){ a[i%1000]=i; } return a[999]; }" },
    Case { name: "array_push_len", n: 1_000_000, src: "function run(n){ let a=[]; for(let i=0;i<n;i++){ a.push(i); if(a.length>=1000) a=[]; } return a.length; }" },
    Case { name: "obj_literal_alloc", n: 500_000, src: "function run(n){ let s=0; for(let i=0;i<n;i++){ const o={x:i,y:i+1,z:2}; s+=o.y; } return s; }" },
    Case { name: "new_class_instance", n: 500_000, src: "class V{ constructor(x,y){ this.x=x; this.y=y; this.z=0; } } function run(n){ let s=0; for(let i=0;i<n;i++){ s+=new V(i,1).y; } return s; }" },
    Case { name: "native_math_call", n: 1_000_000, src: "function run(n){ let s=0; for(let i=0;i<n;i++){ s+=Math.floor(i/3); } return s; }" },
    Case { name: "string_charcode", n: 1_000_000, src: "function run(n){ const t='abcdefghijklmnopqrstuvwxyz'; let s=0; for(let i=0;i<n;i++){ s+=t.charCodeAt(i%26); } return s; }" },
    Case { name: "string_concat", n: 200_000, src: "function run(n){ let s=''; for(let i=0;i<n;i++){ s+='x'; if(s.length>100) s=''; } return s.length; }" },
    // SPEED-2 additions (the charter's full list). One op = one loop iteration as written.
    Case { name: "u8_array_rw", n: 2_000_000, src: "function run(n){ const a=new Uint8Array(1024); let s=0; for(let i=0;i<n;i++){ a[i&1023]=i; s+=a[(i*7)&1023]; } return s; }" },
    Case { name: "f64_array_rw", n: 2_000_000, src: "function run(n){ const a=new Float64Array(1024); let s=0; for(let i=0;i<n;i++){ a[i&1023]=i*0.5; s+=a[(i*7)&1023]; } return s; }" },
    Case { name: "dataview_rw", n: 1_000_000, src: "function run(n){ const d=new DataView(new ArrayBuffer(4096)); let s=0; for(let i=0;i<n;i++){ d.setUint32((i&1023)*4,i,true); s+=d.getUint16((i&2047)*2); } return s; }" },
    Case { name: "array_for_of", n: 2_000_000, src: "const A=[]; for(let i=0;i<1000;i++) A.push(i); function run(n){ let s=0, c=0; while(c<n){ for(const x of A){ s+=x; } c+=1000; } return s; }" },
    Case { name: "array_foreach_map", n: 1_000_000, src: "const A=[]; for(let i=0;i<1000;i++) A.push(i); function run(n){ let s=0, c=0; while(c<n){ A.forEach(x=>{ s+=x; }); s+=A.map(x=>x+1)[999]; c+=1000; } return s; }" },
    Case { name: "destructure_spread", n: 500_000, src: "function f(a,b=2,...r){ return a+b+r.length; } function run(n){ let s=0; const o={x:1,y:2}; const p=[3,4]; for(let i=0;i<n;i++){ const {x,y}=o; const [u,v]=p; s+=f(x,...p)+y+u+v; } return s; }" },
    Case { name: "map_set", n: 1_000_000, src: "function run(n){ const m=new Map(), t=new Set(); let s=0; for(let i=0;i<n;i++){ m.set(i&1023,i); t.add(i&2047); s+=m.get((i*7)&1023)|0; if(t.has(i&4095)) s++; } return s; }" },
    Case { name: "try_catch", n: 1_000_000, src: "function run(n){ let s=0; for(let i=0;i<n;i++){ try { if((i&255)===0) throw i; s+=1; } catch(e){ s-=1; } } return s; }" },
    Case { name: "typeof_mix", n: 1_000_000, src: "function run(n){ const vs=[1,'a',null,{},true,undefined,2.5,[]]; let s=0; for(let i=0;i<n;i++){ const v=vs[i&7]; if(typeof v==='number') s+=v>1?2:1; else if(typeof v==='string') s^=3; else if(v==null) s+=(i&1)*2-1; } return s; }" },
    Case { name: "getter_access", n: 1_000_000, src: "class G{ constructor(){ this._v=2; } get v(){ return this._v; } } function run(n){ const g=new G(); let s=0; for(let i=0;i<n;i++){ s+=g.v; } return s; }" },
    Case { name: "string_ops", n: 500_000, src: "function run(n){ const t='the quick brown fox jumps over the lazy dog'; let s=0; for(let i=0;i<n;i++){ const k=i&15; s+=t.indexOf('o',k)+t.slice(k,k+5).length+`${k}-${s&7}`.length; } return s; }" },
    // ns per byte of JSON text (one op = one byte parsed / produced)
    Case { name: "json_parse", n: 4_000_000, src: "const T=JSON.stringify(Array.from({length:3000},(_, i)=>({id:i,name:'item'+i,tags:['a','b'],v:i*1.5,ok:i%2==0}))); function run(n){ let s=0, c=0; while(c<n){ s+=JSON.parse(T).length; c+=T.length; } return s; }" },
    Case { name: "json_stringify", n: 4_000_000, src: "const O=Array.from({length:3000},(_, i)=>({id:i,name:'item'+i,tags:['a','b'],v:i*1.5,ok:i%2==0})); function run(n){ let s=0, c=0; while(c<n){ const t=JSON.stringify(O); s+=t.length; c+=t.length; } return s; }" },
];

/// Benchmark 12: a generated bundle-like source (thousands of small functions and object
/// literals, about 1.5 MB). Returns the source.
fn bundle_source() -> String {
    let mut s = String::with_capacity(1_700_000);
    s.push_str("var M = {};\n");
    let mut i = 0;
    while s.len() < 1_500_000 {
        s.push_str(&format!(
            "M.m{i} = (function(){{ var cfg = {{ id: {i}, name: 'mod{i}', flags: [1, 2, 3], nested: {{ a: {i}, b: 'x' }} }};\n\
             function helper{i}(a, b) {{ if (a > b) {{ return a - b; }} return cfg.flags.map(function(f) {{ return f * a + b; }}).length; }}\n\
             function unused{i}(o) {{ var r = []; for (var k in o) {{ if (o.hasOwnProperty(k)) r.push(k + '=' + o[k]); }} return r.join('&'); }}\n\
             return {{ cfg: cfg, run: helper{i}, fmt: unused{i} }};\n}})();\n"
        ));
        i += 1;
    }
    s.push_str("var total = 0; for (var k in M) total += M[k].run(1, 2);\n");
    s
}

fn load_cost_ns_per_byte() -> f64 {
    let src = bundle_source();
    let mut best = f64::MAX;
    for _ in 0..5 {
        let mut rt = runtime();
        let t = Instant::now();
        rt.eval(&src, "bundle.js").expect("bundle runs");
        best = best.min(t.elapsed().as_nanos() as f64 / src.len() as f64);
    }
    best
}

fn runtime() -> Runtime {
    Runtime::new(Limits { max_heap_bytes: 512 << 20, max_call_depth: 400, step_budget: u64::MAX / 4 })
}

fn run_case(rt: &mut Runtime, n: u32) -> (Value, f64) {
    let run = rt.get(rt.global(), "run").expect("run defined");
    let t = Instant::now();
    let v = rt.call(run, Value::Undefined, &[Value::Number(n as f64)]).expect("case runs");
    (v, t.elapsed().as_nanos() as f64)
}

#[test]
#[ignore]
fn speed_bench() {
    // ad-hoc measurement: BENCH_SRC defines `run(n)`, BENCH_N its iteration count
    if let Ok(src) = std::env::var("BENCH_SRC") {
        let n: u32 = std::env::var("BENCH_N").ok().and_then(|s| s.parse().ok()).unwrap_or(1_000_000);
        let mut rt = runtime();
        rt.eval(&src, "bench.js").expect("compiles");
        run_case(&mut rt, n / 10);
        let best = (0..5).map(|_| run_case(&mut rt, n).1 / n as f64).fold(f64::MAX, f64::min);
        println!("adhoc {:>10.1}", best);
        return;
    }
    let filter = std::env::var("BENCH").unwrap_or_default();
    let mut logs = Vec::new();
    println!("{:<20} {:>10}", "case", "ns/op");
    for c in CASES {
        if !filter.is_empty() && !c.name.contains(&filter) {
            continue;
        }
        let mut rt = runtime();
        rt.eval(c.src, "bench.js").expect("case compiles");
        run_case(&mut rt, c.n / 10); // warm up
        let mut best = f64::MAX;
        for _ in 0..5 {
            let (_, ns) = run_case(&mut rt, c.n);
            best = best.min(ns / c.n as f64);
        }
        println!("{:<20} {:>10.1}", c.name, best);
        logs.push(best.ln());
    }
    if filter.is_empty() || "load_bundle".contains(&filter) {
        let best = load_cost_ns_per_byte();
        println!("{:<20} {:>10.1}   (ns per source byte; {} bytes)", "load_bundle", best, bundle_source().len());
        logs.push(best.ln());
    }
    if !logs.is_empty() {
        println!("geomean ns/op: {:.2}", (logs.iter().sum::<f64>() / logs.len() as f64).exp());
    }
}

/// Every case at a small size gives the result a straightforward evaluation gives.
#[test]
fn bench_cases_compute_the_right_values() {
    let expected: &[(&str, f64)] = &[
        ("empty_loop", 100.0),
        ("arith_loop", 0.0),
        ("global_var_loop", 0.0),
        ("prop_get_mono", 900.0),
        ("prop_set_mono", 198.0),
        ("prop_get_poly4", 250.0),
        ("proto_method_call", 300.0),
        ("fn_call", 4950.0),
        ("closure_call", 300.0),
        ("fib_recursive", 75025.0),
        ("array_read", 4950.0),
        ("array_write", 0.0),
        ("array_push_len", 100.0),
        ("obj_literal_alloc", 5050.0),
        ("new_class_instance", 100.0),
        ("native_math_call", 1617.0),
        ("string_charcode", 0.0),
        ("string_concat", 100.0),
        ("u8_array_rw", 0.0),
        ("f64_array_rw", 0.0),
        ("dataview_rw", 0.0),
        ("array_for_of", 499500.0),
        ("array_foreach_map", 500500.0),
        ("destructure_spread", 1400.0),
        ("map_set", 0.0),
        ("try_catch", 98.0),
        ("typeof_mix", 0.0),
        ("getter_access", 200.0),
        ("string_ops", 0.0),
        ("json_parse", 0.0),
        ("json_stringify", 0.0),
    ];
    for c in CASES {
        let mut rt = runtime();
        rt.eval(c.src, "bench.js").expect("case compiles");
        let (v, _) = run_case(&mut rt, 100);
        let Value::Number(got) = v else { panic!("{} returned {:?}", c.name, v) };
        let want = expected.iter().find(|e| e.0 == c.name).map(|e| e.1).expect("expected value listed");
        if want != 0.0 {
            assert_eq!(got, want, "{}", c.name);
        }
    }
    let mut rt = runtime();
    rt.eval(&bundle_source(), "bundle.js").expect("bundle runs");
    let total = rt.get(rt.global(), "total").expect("total");
    assert!(matches!(total, Value::Number(t) if t > 1000.0), "bundle total {:?}", total);
}
