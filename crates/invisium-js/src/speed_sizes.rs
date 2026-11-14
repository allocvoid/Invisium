//! SPEED-1: the bytes-per-object report. Real sizes (not the heap-cap estimate): the object's
//! slot in the arena plus what its property map and element vector own.
//! Run: cargo test --release -p invisium-js --lib speed_sizes -- --nocapture

use crate::runtime::Runtime;
use crate::value::*;

fn real_bytes(rt: &Runtime, o: ObjId) -> usize {
    let obj = rt.obj(o);
    let mut n = std::mem::size_of::<Option<Object>>() + obj.props.footprint();
    if let ObjKind::Array(v) = &obj.kind {
        n += v.capacity() * std::mem::size_of::<Option<Value>>();
    }
    n
}

#[test]
fn bytes_per_object_report() {
    println!("size_of Value={} Prop={} Object={} Option<Object>={}", std::mem::size_of::<Value>(), std::mem::size_of::<Prop>(), std::mem::size_of::<Object>(), std::mem::size_of::<Option<Object>>());
    assert!(std::mem::size_of::<Value>() <= 16);
    let cases = [
        ("empty {}", "({})"),
        ("{x}", "({x:1})"),
        ("{x,y,z}", "({x:1,y:2,z:3})"),
        ("8 props", "({a:1,b:2,c:3,d:4,e:5,f:6,g:7,h:8})"),
        ("16 props", "({a:1,b:2,c:3,d:4,e:5,f:6,g:7,h:8,i:9,j:10,k:11,l:12,m:13,n:14,o:15,p:16})"),
        ("class inst 3 fields", "(class { constructor(){ this.x=1; this.y=2; this.z=3; } }, new (class { constructor(){ this.x=1; this.y=2; this.z=3; } })())"),
        ("array [1,2,3]", "[1,2,3]"),
        ("closure", "(function(a){ return a; })"),
    ];
    let mut rt = Runtime::new(Default::default());
    for (name, src) in cases {
        let v = rt.eval(src, "sizes.js").expect("evaluates");
        let Value::Object(o) = v else { panic!("{} is not an object", name) };
        println!("bytes {:<22} {:>5}", name, real_bytes(&rt, o));
    }
}

#[test]
fn dump_bench_bytecode() {
    let src = std::env::var("DUMP_SRC").unwrap_or_else(|_| "function run(n){ let s=0; for(let i=0;i<n;i++){ s=(s+i*3)%1000003; } return s; }".into());
    let c = crate::compile_source(&src, "d.js", false).expect("compiles");
    fn dump(f: &crate::bytecode::FuncCode, names: &[crate::ast::Str16]) {
        println!("== {} nlocals={}", String::from_utf16_lossy(&f.name), f.nlocals);
        for (i, op) in f.ops.iter().enumerate() {
            println!("{:4} {:?}", i, op);
        }
        let _ = names;
        for ch in &f.children {
            dump(ch, names);
        }
    }
    dump(&c.top, &c.names);
}

#[test]
#[ignore]
fn call_machinery_parts() {
    let mut rt = Runtime::new(Default::default());
    let f = rt.eval("(function(){})", "c.js").expect("fn");
    let Value::Object(fo) = f else { panic!() };
    let n = 2_000_000;
    for _ in 0..3 {
        let t = std::time::Instant::now();
        for _ in 0..n {
            let base = rt.stack.len();
            rt.stack.push(f);
            rt.push_frame(fo, Value::Undefined, Value::Undefined, base + 1, base, false).expect("push");
            let _ = rt.pop_frame(Value::Undefined, 0);
            rt.stack.truncate(base);
        }
        println!("push+pop frame: {:.1} ns", t.elapsed().as_nanos() as f64 / n as f64);
        let t = std::time::Instant::now();
        for _ in 0..n {
            let _ = rt.call(f, Value::Undefined, &[]);
        }
        println!("Runtime::call: {:.1} ns", t.elapsed().as_nanos() as f64 / n as f64);
    }
}

#[test]
#[ignore]
fn call_machinery_split() {
    let mut rt = Runtime::new(Default::default());
    let f = rt.eval("(function(){})", "c.js").expect("fn");
    let Value::Object(fo) = f else { panic!() };
    let n = 2_000_000u32;
    let time = |name: &str, rt: &mut Runtime, body: &mut dyn FnMut(&mut Runtime)| {
        let mut best = f64::MAX;
        for _ in 0..3 {
            let t = std::time::Instant::now();
            for _ in 0..n {
                body(rt);
            }
            best = best.min(t.elapsed().as_nanos() as f64 / n as f64);
        }
        println!("{:<24} {:.1} ns", name, best);
    };
    time("safepoint_keeping", &mut rt, &mut |rt| {
        let _ = rt.safepoint_keeping([f, Value::Undefined, Value::Undefined]);
    });
    time("closure_data+clones", &mut rt, &mut |rt| {
        let c = rt.closure_data(fo).expect("c");
        let code = c.code.clone();
        std::hint::black_box(code);
    });
    time("locals resize+trunc", &mut rt, &mut |rt| {
        let b = rt.locals.len();
        rt.locals.resize(b + 2, None);
        rt.locals.truncate(b);
    });
    let c = rt.closure_data(fo).expect("c");
    let code = c.code.clone();
    time("frames push+trunc", &mut rt, &mut |rt| {
        rt.frames.push(crate::vm::Frame {
            code: code.clone(), pc: 0, locals_base: 0, args_base: 0, argc: 0, ret_sp: 0, env: None,
            this: Value::Undefined, new_target: Value::Undefined, callee: Some(fo), home: None, ctor_callee: Some(fo),
            construct: false, coro: None, ret_val: Value::Undefined,
        });
        let l = rt.frames.len() - 1;
        rt.frames.truncate(l);
    });
    time("frames push+pop", &mut rt, &mut |rt| {
        rt.frames.push(crate::vm::Frame {
            code: code.clone(), pc: 0, locals_base: 0, args_base: 0, argc: 0, ret_sp: 0, env: None,
            this: Value::Undefined, new_target: Value::Undefined, callee: Some(fo), home: None, ctor_callee: Some(fo),
            construct: false, coro: None, ret_val: Value::Undefined,
        });
        std::hint::black_box(rt.frames.pop());
    });
    time("rc clone+drop", &mut rt, &mut |_rt| {
        let c = code.clone();
        std::hint::black_box(&c);
    });
    let mut fv: Vec<(Value, Value)> = Vec::with_capacity(8);
    time("16B push+trunc", &mut rt, &mut |_rt| {
        fv.push((f, f));
        std::hint::black_box(&fv);
        fv.truncate(0);
    });
    let floor = rt.eval("Math.floor", "m.js").expect("floor");
    let Value::Object(fl) = floor else { panic!() };
    let nf = match &rt.obj(fl).kind { ObjKind::Function(d) => match &**d { FuncData::Builtin { f, .. } => *f, _ => panic!() }, _ => panic!() };
    let args = [Value::Number(3.5)];
    time("call_builtin floor", &mut rt, &mut |rt| {
        std::hint::black_box(rt.call_builtin(nf, Value::Undefined, &args, Value::Undefined).ok());
    });
    time("nf direct", &mut rt, &mut |rt| {
        std::hint::black_box(nf(rt, Value::Undefined, &args).ok());
    });
    time("invoke floor", &mut rt, &mut |rt| {
        let base = rt.stack.len();
        rt.stack.push(floor);
        rt.stack.push(Value::Number(3.5));
        std::hint::black_box(rt.invoke(floor, Value::Undefined, base + 1, base).ok());
        rt.stack.truncate(base);
    });
    let mut xv = 0.37f64;
    time("f64::floor", &mut rt, &mut |_rt| {
        xv += 1.25;
        std::hint::black_box(std::hint::black_box(xv).floor());
    });
    time("cast floor", &mut rt, &mut |_rt| {
        xv += 1.25;
        let x = std::hint::black_box(xv);
        let t = (x as i64 as f64).copysign(x);
        std::hint::black_box(if t > x { t - 1.0 } else { t });
    });
    println!("size_of Frame = {}", std::mem::size_of::<crate::vm::Frame>());
}

