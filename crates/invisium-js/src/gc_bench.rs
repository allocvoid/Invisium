//! JS-SPEED-4: collector headroom benchmark. Allocation-heavy workloads; reports time, the
//! number of collections and the peak heap (largest heap total when a collection started, or
//! at the end). Run with:
//!   cargo test --release -p invisium-js --lib gc_bench -- --ignored --nocapture

use crate::runtime::{Limits, Runtime};
use std::time::Instant;

const WORKLOADS: &[(&str, &str)] = &[
    // short-lived garbage only: the live heap stays small
    ("garbage_only", "let s=0; for(let i=0;i<3000000;i++){ const o={x:i,y:[i,i+1],z:'k'}; s+=o.y[1]; } s"),
    // a live set that grows to ~100 MB while far more garbage is made (a startup that decodes data)
    ("growing_live", "const keep=[]; let s=0; for(let i=0;i<600000;i++){ const t={id:i,name:'n'+i,v:[i,i*2,i*3]}; if(i%2==0) keep.push(t); const g=JSON.stringify(t); s+=g.length; } s+keep.length"),
    // Map churn with string keys (chess-like decoding)
    ("map_churn", "let m=new Map(); let s=0; for(let i=0;i<2000000;i++){ m.set('k'+(i&65535), {i}); if((i&262143)==0) m=new Map(); s+=m.size; } s"),
    // JSON parse of ~1 MB, repeated
    ("json_churn", "const T=JSON.stringify(Array.from({length:12000},(_, i)=>({id:i,name:'item'+i,tags:['a','b'],v:i*1.5}))); let s=0; for(let k=0;k<30;k++){ s+=JSON.parse(T).length; } s"),
];

fn runtime() -> Runtime {
    Runtime::new(Limits { max_heap_bytes: 1 << 30, max_call_depth: 400, step_budget: u64::MAX / 4 })
}

fn run_one(name: &str, src: &str) {
    let mut best = f64::MAX;
    let (mut gcs, mut peak, mut end, mut work) = (0, 0, 0, 0);
    for _ in 0..3 {
        let mut rt = runtime();
        let t = Instant::now();
        rt.eval(src, "gc.js").expect("workload runs");
        best = best.min(t.elapsed().as_secs_f64());
        gcs = rt.gc_count;
        peak = rt.peak_heap.max(rt.total_heap());
        end = rt.total_heap();
        work = rt.gc_scanned;
    }
    let mb = |b: f64| b / 1048576.0;
    println!("{:<14} {:>9.1} {:>6} {:>10.1} {:>10.1} {:>10.0}", name, best * 1e3, gcs, mb(peak as f64), mb(end as f64), mb(work as f64));
}

#[test]
#[ignore]
fn gc_bench() {
    // "GC MB": the heap totals all collections started from, added up (their work)
    println!("{:<14} {:>9} {:>6} {:>10} {:>10} {:>10}", "workload", "ms", "GCs", "peak MB", "end MB", "GC MB");
    for (name, src) in WORKLOADS {
        run_one(name, src);
    }
    let bundle = crate::compile_bench::modules_source(4 << 20);
    let src = format!("{}\nfor (var k in __m) __m[k]({{}}, {{}}, __req);", bundle);
    run_one("bundle_4mb", &src);
}
