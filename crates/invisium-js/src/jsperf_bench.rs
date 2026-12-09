//! JSPERF benchmark set: page-like workloads, each timed whole (best of three fresh runtimes),
//! with the collector's share, the number of collections and the peak heap. Run with:
//!   cargo test --release -p invisium-js --lib jsperf_bench -- --ignored --nocapture
//! The non-ignored test runs every workload at a small size and checks its result.

use crate::runtime::{Limits, Runtime};
use crate::value::Value;
use std::time::Instant;

/// (name, source). Each source reads the global `N` (its size) and ends in a checkable number.
const WORKLOADS: &[(&str, &str, f64)] = &[
    ("props_rw", "let s=0; const os=[]; for(let i=0;i<64;i++) os.push({id:i,a:i,b:1,c:'x',d:null}); for(let k=0;k<N;k++){ const o=os[k&63]; o.a=o.a+o.b; s+=o.id+(o.d===null?1:0); } s", 3e6),
    ("calls_closures", "function mk(k){ return function(x){ return x+k; }; } const fs=[mk(1),mk(2),mk(3)]; function va(){ return arguments.length; } let s=0; for(let i=0;i<N;i++){ s=(fs[i%3](s)+va(i,i))&0xffff; s+=Math.max.apply(null,[i&3,1]); } s", 1e6),
    ("class_getters", "class A{ constructor(x){ this._x=x; } get x(){ return this._x; } set x(v){ this._x=v; } m(){ return this.x*2; } } class B extends A{ constructor(x){ super(x); this.y=1; } m(){ return super.m()+this.y; } } let s=0; for(let i=0;i<N;i++){ const b=new B(i&7); b.x=b.x+1; s+=b.m(); } s", 5e5),
    ("string_build", "let n=0; for(let i=0;i<N;i++){ let t=''; for(let j=0;j<8;j++) t+=`<li class=\"c${j}\">${i}</li>`; const p=[t,'x',String(i)].join('|'); n+=p.length+p.split('|').length+p.slice(3,9).toUpperCase().length; } n", 1e5),
    ("map_set", "const m=new Map(), st=new Set(); let s=0; for(let i=0;i<N;i++){ const k='k'+(i&4095); m.set(k,i); st.add(k); s+=(m.get('k'+((i*7)&4095))|0)&1; if(st.has(k)) s++; } s+m.size", 1e6),
    ("array_callbacks", "const A=Array.from({length:1000},(_, i)=>({v:(i*7919)%1000,k:'k'+i})); let s=0; for(let r=0;r<N/1000;r++){ s+=A.filter(o=>o.v&1).map(o=>o.v*2).reduce((a,b)=>a+b,0)&0xffff; s+=A.slice().sort((a,b)=>a.v-b.v)[0].v; s+=A.findIndex(o=>o.k==='k500'); s+=A.some(o=>o.v<0)?1:0; } s", 3e5),
    ("object_spread", "let s=0; const base={a:1,b:2,c:3,d:4,e:5}; for(let i=0;i<N;i++){ const o={...base,i}; const p=Object.assign({},o,{f:6}); s+=Object.keys(p).length+Object.entries(o).length; const {a,...rest}=p; s+=rest.i&1; } s", 2e5),
    ("json", "const O=Array.from({length:500},(_, i)=>({id:i,name:'item'+i,tags:['a','b'],v:i*1.5,ok:i%2==0,sub:{x:i}})); let s=0; for(let i=0;i<N;i++){ const t=JSON.stringify(O); s+=JSON.parse(t).length+t.length; } s", 40.0),
    ("regex_text", "const T='The quick brown fox, 12 jumps; over the lazy dog at 3:45pm on 2024-05-06. '.repeat(20); let s=0; for(let i=0;i<N;i++){ s+=T.replace(/\\d+/g,d=>d.length).length; s+=(T.match(/\\b\\w{5}\\b/g)||[]).length; s+=T.split(/[,;.]\\s*/).length; s+=/fox.*dog/.test(T)?1:0; s+=T.replace(/o/g,'0').indexOf('d0g'); } s", 300.0),
    ("await_chain", "var out=0; (async function(){ let s=0; for(let i=0;i<N;i++){ s+=await i; } out=s; })(); 0", 1e5),
    ("then_chain", "var out=0; let p=Promise.resolve(0); for(let i=0;i<N;i++){ p=p.then(v=>v+1); } p.then(v=>{ out=v; }); 0", 1e5),
    ("gc_live_heap", "const keep=[]; for(let i=0;i<200000;i++) keep.push({id:i,name:'n'+i,kids:[i,i+1],p:null}); let s=0; for(let i=0;i<N;i++){ const g={a:i,b:[i],c:{d:i}}; s+=g.b[0]&1; } s+keep.length", 3e6),
    ("typed_arrays", "const a=new Float32Array(4096), b=new Int32Array(4096); let s=0; for(let i=0;i<N;i++){ const j=i&4095; a[j]=a[(j+1)&4095]+0.5; b[j]=(b[j]+i)|0; s+=b[j]&1; } s", 3e6),
    ("vdom_like", "function h(t,p,...c){ return {type:t,props:p||{},children:c}; } function tree(d,w,k){ if(d===0) return h('span',{className:'leaf',key:k},'t'+k); const c=[]; for(let i=0;i<w;i++) c.push(tree(d-1,w,k*w+i)); return h('div',{className:'n'+d,id:'x'+k,style:{color:'red'}},...c); } function diff(a,b){ let n=0; if(a.type!==b.type) return 1; for(const k in b.props){ if(a.props[k]!==b.props[k]) n++; } const m=Math.max(a.children.length,b.children.length); for(let i=0;i<m;i++){ const x=a.children[i], y=b.children[i]; if(typeof x==='object'&&typeof y==='object') n+=diff(x,y); else if(x!==y) n++; } return n; } let s=0, prev=tree(4,5,0); for(let i=0;i<N;i++){ const next=tree(4,5,i&1); s+=diff(prev,next); prev=next; } s", 40.0),
];

fn runtime() -> Runtime {
    Runtime::new(Limits { max_heap_bytes: 1 << 30, max_call_depth: 400, step_budget: u64::MAX / 4 })
}

struct Run {
    ms: f64,
    gc_ms: f64,
    gcs: u64,
    peak: usize,
    result: f64,
}

fn run_one(src: &str, n: f64) -> Run {
    let mut rt = runtime();
    rt.set_profile(true);
    let full = format!("var N={n};\n{src}");
    let t = Instant::now();
    let v = rt.eval(&full, "jsperf.js").expect("workload runs");
    rt.run_jobs().expect("jobs run");
    let ms = t.elapsed().as_secs_f64() * 1e3;
    let gc_ms = rt.take_profile().iter().filter(|r| r.what == "[garbage collection]").map(|r| r.ms).sum();
    let mut result = match v {
        Value::Number(x) => x,
        _ => f64::NAN,
    };
    if src.starts_with("var out") {
        let g = rt.global();
        result = match rt.get(g, "out") {
            Ok(Value::Number(x)) => x,
            _ => f64::NAN,
        };
    }
    Run { ms, gc_ms, gcs: rt.gc_count, peak: rt.peak_heap.max(rt.total_heap()), result }
}

#[test]
#[ignore]
fn jsperf_bench() {
    println!("{:<16} {:>9} {:>8} {:>6} {:>9}", "workload", "ms", "gc ms", "GCs", "peak MB");
    let mut logsum = 0.0;
    for (name, src, n) in WORKLOADS {
        let mut best: Option<Run> = None;
        for _ in 0..3 {
            let r = run_one(src, *n);
            if best.as_ref().is_none_or(|b| r.ms < b.ms) {
                best = Some(r);
            }
        }
        let b = best.unwrap();
        logsum += b.ms.ln();
        println!("{:<16} {:>9.1} {:>8.1} {:>6} {:>9.1}", name, b.ms, b.gc_ms, b.gcs, b.peak as f64 / 1048576.0);
    }
    println!("geomean ms: {:.1}", (logsum / WORKLOADS.len() as f64).exp());
}

/// One-off timing of `JSPERF_SRC` (sized by `JSPERF_N`), for narrowing a slow workload down.
#[test]
#[ignore]
fn jsperf_one() {
    let Ok(src) = std::env::var("JSPERF_SRC") else { return };
    let n: f64 = std::env::var("JSPERF_N").ok().and_then(|s| s.parse().ok()).unwrap_or(1e6);
    for _ in 0..3 {
        let r = run_one(&src, n);
        println!("{:>9.1} ms  gc {:>7.1} ms  {:>4} GCs  peak {:>6.1} MB  = {}", r.ms, r.gc_ms, r.gcs, r.peak as f64 / 1048576.0, r.result);
    }
}

#[test]
fn jsperf_workloads_compute_the_right_values() {
    // small sizes; the values the engine computed before JSPERF (await / then: by hand)
    let expect: &[(&str, f64)] = &[
        ("props_rw", 2746.0),
        ("calls_closures", 574.0),
        ("class_getters", 984.0),
        ("string_build", 18910.0),
        ("map_set", 200.0),
        ("array_callbacks", 41748.0),
        ("object_spread", 1350.0),
        ("json", 80694.0),
        ("regex_text", 3014.0),
        ("await_chain", 4950.0),
        ("then_chain", 100.0),
        ("gc_live_heap", 200050.0),
        ("typed_arrays", 50.0),
        ("vdom_like", 1718.0),
    ];
    for (name, src, _) in WORKLOADS {
        let n = if name.starts_with("json") || name.starts_with("regex") || name.starts_with("vdom") { 2.0 } else { 100.0 };
        let r = run_one(src, n);
        assert!(r.result.is_finite(), "{name}: {}", r.result);
        let want = expect.iter().find(|(k, _)| k == name).map(|(_, w)| *w);
        assert_eq!(Some(r.result), want, "{name}");
    }
}

/// What a page waits for when it loads a 2 MB bundle-shaped script: parse and compile (the
/// syntax tree is freed after the result is handed back). Best of five, a pause between.
#[test]
#[ignore]
fn jsperf_compile_wait() {
    for (name, src) in [("flat", crate::compile_bench::flat_source(2 << 20)), ("modules", crate::compile_bench::modules_source(2 << 20))] {
        let mut best = f64::MAX;
        for _ in 0..5 {
            std::thread::sleep(std::time::Duration::from_millis(300));
            let t = Instant::now();
            let c = crate::compile_source(&src, "bench.js", false).expect("compiles");
            best = best.min(t.elapsed().as_secs_f64() * 1e3);
            drop(c);
        }
        // as it was: the tree freed before the result is handed back
        let mut sync = f64::MAX;
        for _ in 0..5 {
            std::thread::sleep(std::time::Duration::from_millis(300));
            let chars: std::sync::Arc<str> = std::sync::Arc::from(src.as_str());
            let t = Instant::now();
            let c = crate::compile_thread::run(move || {
                let prog = crate::parser::parse_program(&chars)?;
                crate::compiler::compile_program(&prog, chars.clone(), "bench.js", false)
            })
            .expect("compiles");
            sync = sync.min(t.elapsed().as_secs_f64() * 1e3);
            drop(c);
        }
        println!("compile wait {name:<8} {best:>8.1} ms   (freeing the tree first: {sync:.1} ms)");
    }
}
