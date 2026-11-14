//! SPEED-1: the fast paths (inline caches, superinstructions, property-storage reuse) must not
//! change anything script can observe. Each test warms a site so the fast path is in use, then
//! breaks one of the assumptions it relies on and checks the generic result comes out.

use invisium_js::{Limits, Runtime, Value};

fn run(src: &str) -> String {
    let mut rt = Runtime::new(Limits::default());
    let v = rt.eval(src, "t.js").unwrap_or_else(|e| panic!("{}: {}", src, e));
    rt.to_string_lossy(v)
}

fn run_stress(src: &str) -> String {
    let mut rt = Runtime::new(Limits::default());
    rt.set_gc_stress(7);
    let v = rt.eval(src, "t.js").unwrap_or_else(|e| panic!("{}: {}", src, e));
    rt.to_string_lossy(v)
}

// ---- GetProp inline cache: every way a hint can go stale ----

#[test]
fn ic_own_property_deleted_falls_back_to_prototype() {
    let src = "function g(o){ return o.x; } const P={x:'proto'}; const o=Object.create(P); o.x='own';
               let r=[]; for(let i=0;i<5;i++) r.push(g(o)); delete o.x; r.push(g(o)); delete P.x; r.push(String(g(o))); r.join()";
    assert_eq!(run(src), "own,own,own,own,own,proto,undefined");
}

#[test]
fn ic_prototype_hit_then_shadowed_by_own_property() {
    let src = "class A{ m(){return 'A';} } function g(o){ return o.m(); } const a=new A(); let r=[];
               for(let i=0;i<5;i++) r.push(g(a)); a.m=()=>'own'; r.push(g(a)); r.join()";
    assert_eq!(run(src), "A,A,A,A,A,own");
}

#[test]
fn ic_prototype_swapped() {
    let src = "function g(o){ return o.v; } const o=Object.create({v:1}); let r=[];
               for(let i=0;i<5;i++) r.push(g(o)); Object.setPrototypeOf(o,{v:2}); r.push(g(o));
               Object.setPrototypeOf(o,null); r.push(String(g(o))); r.join()";
    assert_eq!(run(src), "1,1,1,1,1,2,undefined");
}

#[test]
fn ic_data_property_redefined_as_accessor() {
    let src = "function g(o){ return o.x; } const o={x:1}; let r=[]; for(let i=0;i<5;i++) r.push(g(o));
               let calls=0; Object.defineProperty(o,'x',{get(){ calls++; return 'got'; }});
               r.push(g(o)); r.push(g(o)); r.push(calls); r.join()";
    assert_eq!(run(src), "1,1,1,1,1,got,got,2");
}

#[test]
fn ic_property_reordered_by_delete_and_readd() {
    let src = "function g(o){ return o.b; } const o={a:1,b:2,c:3}; let r=[]; for(let i=0;i<5;i++) r.push(g(o));
               delete o.a; r.push(g(o)); o.a=9; delete o.b; o.b=7; r.push(g(o)); r.join()";
    assert_eq!(run(src), "2,2,2,2,2,2,7");
}

#[test]
fn ic_polymorphic_site_answers_each_layout() {
    let src = "function g(o){ return o.x; } const os=[{x:1},{y:0,x:2},{z:0,y:0,x:3},Object.create({x:4}),'abc',5];
               let r=[]; for(let i=0;i<24;i++) r.push(String(g(os[i%6]))); r.slice(0,6).join()+'|'+r.slice(18).join()";
    assert_eq!(run(src), "1,2,3,4,undefined,undefined|1,2,3,4,undefined,undefined");
}

#[test]
fn ic_proxy_inserted_into_chain_runs_its_trap() {
    let src = "function g(o){ return o.k; } const mid={}; const o=Object.create(mid); Object.setPrototypeOf(mid,{k:'base'});
               let r=[]; for(let i=0;i<5;i++) r.push(g(o));
               Object.setPrototypeOf(o,new Proxy(mid,{get(t,k,rcv){ return 'trap:'+String(k); }}));
               r.push(g(o)); r.join()";
    assert_eq!(run(src), "base,base,base,base,base,trap:k");
}

#[test]
fn ic_primitive_receivers_see_patched_prototypes() {
    let src = "function g(s){ return s.shout; } let r=[]; String.prototype.shout='a'; for(let i=0;i<5;i++) r.push(g('x'));
               String.prototype.shout='b'; r.push(g('x')); Object.defineProperty(String.prototype,'shout',{get(){ return typeof this; }});
               r.push(g('x')); delete String.prototype.shout; r.push(String(g('x'))); r.push((5).toFixed(1)); r.join()";
    assert_eq!(run(src), "a,a,a,a,a,b,object,undefined,5.0");
}

#[test]
fn ic_never_answers_length_or_index_keys() {
    let src = "function g(o){ return o.length; } const a=[1,2]; const o={length:'L'}; let r=[];
               for(let i=0;i<4;i++){ r.push(g(o)); r.push(g(a)); } a.push(3); r.push(g(a)); r.push(g('abcd')); r.join()";
    assert_eq!(run(src), "L,2,L,2,L,2,L,2,3,4");
}

#[test]
fn ic_hints_survive_collection_and_slot_reuse() {
    // objects die and their arena slots are reused by objects of other layouts under GC stress
    let src = "function g(o){ return o.x; } let s=0;
               for(let i=0;i<2000;i++){ const o = (i%3==0)?{x:i}:(i%3==1)?{q:1,x:i}:Object.create({x:i}); s+=g(o); }
               s";
    assert_eq!(run_stress(src), (0..2000).sum::<i32>().to_string());
}

#[test]
fn ic_is_per_runtime_when_a_script_is_shared() {
    let script = Runtime::compile("function g(o){ return o.x; } var out=[]; for(let i=0;i<5;i++) out.push(g(globalThis.src)); out.join()", "s.js").unwrap();
    let mut a = Runtime::new(Limits::default());
    a.eval("globalThis.src = {a:1, x:'A'}", "a.js").unwrap();
    let mut b = Runtime::new(Limits::default());
    b.eval("globalThis.src = Object.create({x:'B'})", "b.js").unwrap();
    let ra = a.run(&script).unwrap();
    let rb = b.run(&script).unwrap();
    assert_eq!(a.to_string_lossy(ra), "A,A,A,A,A");
    assert_eq!(b.to_string_lossy(rb), "B,B,B,B,B");
}

// ---- PutProp inline cache and the add-property path ----

#[test]
fn ic_put_respects_freeze_in_sloppy_and_strict_code() {
    let src = "function s(o,v){ o.x=v; } const o={x:0}; for(let i=0;i<5;i++) s(o,i); Object.freeze(o); s(o,99);
               function t(o,v){ 'use strict'; o.x=v; } let err='none'; try { t(o,5); } catch(e) { err=e.constructor.name; } o.x+','+err";
    assert_eq!(run(src), "4,TypeError");
}

#[test]
fn add_path_calls_a_setter_added_to_the_prototype_later() {
    let src = "function C(){ this.v=1; } let r=[]; for(let i=0;i<5;i++) r.push(Object.keys(new C()).join());
               let seen=0; Object.defineProperty(C.prototype,'v',{set(x){ seen=x; }, get(){ return 'g'; }});
               const c=new C(); r.push(Object.keys(c).length, seen, c.v); r.join()";
    assert_eq!(run(src), "v,v,v,v,v,0,1,g");
}

#[test]
fn add_path_respects_read_only_inherited_and_non_extensible() {
    let src = "const P={}; Object.defineProperty(P,'r',{value:'ro',writable:false});
               function put(o){ o.r='new'; o.n='n'; return o; } let r=[];
               for(let i=0;i<5;i++){ const o=put(Object.create(P)); r.push(o.r+o.n); }
               const ne=Object.preventExtensions(Object.create(P)); put(ne); r.push(String(ne.n));
               const sealed=Object.seal({}); put(sealed); r.push(String(sealed.n)); r.join()";
    assert_eq!(run(src), "ron,ron,ron,ron,ron,undefined,undefined");
}

#[test]
fn add_path_sends_proxy_prototypes_their_set_trap() {
    let src = "const log=[]; const proto=new Proxy({}, { set(t,k,v,rcv){ log.push(k); return true; } });
               function put(o){ o.z=1; } for(let i=0;i<3;i++) put({}); const o=Object.create(proto); put(o);
               log.join()+'|'+Object.keys(o).length";
    assert_eq!(run(src), "z|0");
}

#[test]
fn literal_define_with_duplicate_keys_and_proto() {
    let src = "function f(i){ return {a:i, b:2, a:3, __proto__:{p:'P'}}; } let r=[]; for(let i=0;i<4;i++){ const o=f(i); r.push(Object.keys(o).join('')+o.a+o.p); } r.join()";
    assert_eq!(run(src), "ab3P,ab3P,ab3P,ab3P");
}

// ---- superinstructions: their fallbacks behave like the ops they stand for ----

#[test]
fn fused_increment_on_non_numbers_and_bigints() {
    let src = "let a='5'; a++; let b=null; b--; let c=10n; c++; let d={valueOf(){ return 7; }}; d++; let e; e++;
               [typeof a, a, b, typeof c, String(c), d, String(e)].join()";
    assert_eq!(run(src), "number,6,-1,bigint,11,8,NaN");
}

#[test]
fn fused_increment_in_tdz_reports_the_right_line() {
    let mut rt = Runtime::new(Limits::default());
    let e = rt.eval("function f(){\n  x++;\n  let x = 1;\n}\nf();", "tdz.js").unwrap_err();
    assert_eq!(e.name, "ReferenceError");
    assert_eq!(e.line, 2);
}

#[test]
fn fused_assignment_in_tdz_and_to_const() {
    let src = "let r=[]; try { (function(){ y = 1; let y; })(); } catch(e) { r.push(e.name); }
               try { (function(){ const k=1; k=2; })(); } catch(e) { r.push(e.name); } r.join()";
    assert_eq!(run(src), "ReferenceError,TypeError");
}

#[test]
fn fused_compare_and_branch_with_conversions() {
    let src = "let calls=0; const lim={valueOf(){ calls++; return 3; }}; let n=0; for(let i=0;i<lim;i++) n++;
               let s=0; for(let w='a'; w<'aaaa'; w+='a') s++; let q=0; if (NaN === NaN) q=1; if (0 !== -0) q=2;
               let u=0; for(let i=0; i<=2; i++) if (i === 1) u++; let big=0; if (1n < 2) big=1;
               [n, calls, s, q, u, big].join()";
    assert_eq!(run(src), "3,4,3,0,1,1");
}

#[test]
fn jumps_into_the_middle_of_fused_sequences() {
    // `continue` / loop heads may land on ops a superinstruction covers
    let src = "let out=[]; let i=0; do { i++; if (i%2) continue; out.push(i); } while (i < 6);
               let j=10; while (j>5) { j--; } let k=0; for(;;){ k++; if(k>3) break; } out.join()+'|'+j+'|'+k";
    assert_eq!(run(src), "2,4,6|5|4");
}

#[test]
fn integer_remainder_fast_path_matches_float_semantics() {
    let src = "[7%3, -7%3, 7%-3, -0%5, 0%5, 5.5%2, 2**53%3, 1%0, Infinity%2, 3%Infinity, 9007199254740991%10].map(x => Object.is(x,-0)?'-0':String(x)).join()";
    assert_eq!(run(src), "1,-1,1,-0,0,1.5,2,NaN,NaN,3,1");
}

// ---- property storage reuse ----

#[test]
fn reused_property_storage_never_shows_old_properties() {
    let src = "let bad=0; for(let round=0; round<200; round++){ const tmp=[]; for(let i=0;i<50;i++) tmp.push({a:i,b:i,c:i,d:i,e:i,f:i,g:i,h:i,k:i});
               for(let i=0;i<50;i++){ const o={z:round}; if(Object.keys(o).join()!=='z'||o.a!==undefined) bad++; const p=new (class{constructor(){ this.q=1; }})(); if(Object.keys(p).join()!=='q') bad++; } }
               bad";
    assert_eq!(run_stress(src), "0");
}

#[test]
fn bench_style_numbers_are_unchanged() {
    // a mix of everything above, checked against values computed by hand
    let src = "class P{ constructor(x){ this.x=x; } get2(){ return this.x; } }
               function run(n){ let s=0; const p=new P(3); for(let i=0;i<n;i++){ s+=p.get2()+(i%7); const o={x:i}; s-=o.x; } return s; }
               run(1000)";
    let expected: i64 = (0..1000).map(|i| 3 + (i % 7) - i).sum();
    assert_eq!(run(src), expected.to_string());
    let _ = Value::Undefined;
}

// ---- review items (SPEED-1 review) ----

fn run_err(limits: Limits, src: &str) -> invisium_js::JsError {
    let mut rt = Runtime::new(limits);
    rt.eval(src, "t.js").expect_err("must stop")
}

#[test]
fn step_budget_stops_fused_compare_loops() {
    let small = || Limits { step_budget: 20_000, ..Limits::default() };
    for src in [
        "let i=0, n=10; while (i < n) {}",
        "let i=0; for(;;){}",
        "let i=0; for(;;){ if (i > 5) i--; }",
        "let i=0, n=10; do {} while (i < n);",
        "function f(){ let i=0, n=1; while (i !== n) {} } f()",
    ] {
        let e = run_err(small(), src);
        assert_eq!(e.kind, invisium_js::ErrorKind::StepBudget, "{}", src);
    }
}

#[test]
fn interrupt_stops_fused_compare_loops() {
    for src in ["let i=0, n=10; while (i < n) {}", "for(;;){}", "function f(){ let i=0; while (i <= 1) {} } f()"] {
        let mut rt = Runtime::new(Limits { step_budget: u64::MAX / 4, ..Limits::default() });
        let h = rt.interrupt_handle();
        let t = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(30));
            h.interrupt();
        });
        let e = rt.eval(src, "t.js").expect_err("interrupted");
        t.join().unwrap();
        assert_eq!(e.kind, invisium_js::ErrorKind::Interrupted, "{}", src);
        rt.clear_interrupt();
    }
}

#[test]
fn ic_hit_at_depth_three_and_miss_at_depth_four() {
    let src = "function g(o){ return o.x; }
               const p3={x:'d3'}, p2=Object.create(p3), p1=Object.create(p2), o=Object.create(p1);
               const q4={x:'d4'}, q3=Object.create(q4), q2=Object.create(q3), q1=Object.create(q2), o4=Object.create(q1);
               let r=[]; for(let i=0;i<5;i++){ r.push(g(o)); }
               p3.x='d3b'; r.push(g(o)); p2.x='d2'; r.push(g(o)); delete p2.x; r.push(g(o));
               const h=(o)=>o.x; for(let i=0;i<5;i++) r.push(h(o4)); q4.x='d4b'; r.push(h(o4)); q2.x='q2'; r.push(h(o4));
               r.join()";
    assert_eq!(run(src), "d3,d3,d3,d3,d3,d3b,d2,d3b,d4,d4,d4,d4,d4,d4b,q2");
}

#[test]
fn warm_write_site_sees_read_only_and_accessor_redefinitions() {
    let src = "function s(o,v){ o.x=v; } function ss(o,v){ 'use strict'; o.x=v; }
               const o={x:0}, p={x:0}; for(let i=0;i<5;i++){ s(o,i); ss(p,i); }
               Object.defineProperty(o,'x',{writable:false}); Object.defineProperty(p,'x',{writable:false});
               s(o,99); let err='none'; try { ss(p,99); } catch(e){ err=e.constructor.name; }
               const a={x:0}; for(let i=0;i<5;i++) s(a,i); let seen=[];
               Object.defineProperty(a,'x',{set(v){ seen.push(v); }, get(){ return 'acc'; }}); s(a,7);
               [o.x, p.x, err, a.x, seen.join()].join()";
    assert_eq!(run(src), "4,4,TypeError,acc,7");
}

#[test]
fn warm_sites_with_arguments_typed_arrays_bound_functions() {
    let src = "function f(a,b){ const r=[]; for(let i=0;i<5;i++){ a=i; r.push(arguments[0]); } arguments[1]='z'; r.push(b); return r.join(); }
               function g(o,k){ return o[k]; } function put(o,k,v){ o[k]=v; }
               const arr=[1,2,3], ta=new Uint8Array(3), cl=new Uint8ClampedArray(2), f32=new Float32Array(2), big=new BigInt64Array(2);
               for(let i=0;i<20;i++){ g(arr,i%3); put(arr,i%3,i); g(ta,i%3); put(ta,i%3,i); }
               put(ta,0,256); put(ta,1,-1); put(ta,2,3.7); put(ta,3,9); put(ta,-1,9); put(ta,1.5,9); put(ta,'1',77);
               put(cl,0,300); put(cl,1,-4); put(f32,0,0.1); put(big,0,5n); put(big,1,-1n);
               const res=[f(1,2), [...ta].join(':'), String(g(ta,3)), String(g(ta,-1)), String(g(ta,1.5)), g(ta,'2'), String(g(ta,'-0')),
                          [...cl].join(':'), g(f32,0)===Math.fround(0.1), String(g(big,1)), typeof g(big,0)];
               const bound=function(x,y){ return this.k+x+y; }.bind({k:1},10); const holder={m:bound}; let s=0;
               for(let i=0;i<5;i++){ s+=bound(i); s+=holder.m(1); } res.push(s); res.join('|')";
    assert_eq!(run(src), "0,1,2,3,4,z|0:77:3|undefined|undefined|undefined|3|undefined|255:0|true|-1|bigint|125");
}

#[test]
fn warm_site_reads_module_namespace() {
    let mut rt = Runtime::new(Limits::default());
    rt.set_module_resolver(Box::new(|spec: &str, _r: &str| Some(format!("mem:/{}", spec.trim_start_matches("./")))));
    rt.eval("var out;", "s.js").unwrap();
    rt.add_module("mem:/a", "export let x = 1; export function bump(){ x++; }").unwrap();
    rt.add_module("mem:/main", "import * as ns from './a'; function g(o){ return o.x; } const r=[]; for(let i=0;i<5;i++) r.push(g(ns)); ns.bump(); r.push(g(ns)); r.push(String(g({x:'plain'}))); out=r.join();").unwrap();
    rt.run_module("mem:/main").unwrap();
    rt.run_jobs().unwrap();
    let v = rt.get(rt.global(), "out").unwrap();
    assert_eq!(rt.to_string_lossy(v), "1,1,1,1,1,2,plain");
}

#[test]
fn call_depth_overflow_and_unwinding_across_switched_frames() {
    let src = "function f(){ f(); } let r=[]; try { f(); } catch(e){ r.push(e instanceof RangeError); }
               function a(n){ if(n===0) throw new Error('deep'); return a(n-1)+1; }
               function mid(){ try { return a(50); } catch(e){ return 'caught:'+e.message; } finally { r.push('fin'); } }
               function outer(){ try { return mid(); } catch(e){ return 'wrong'; } }
               r.push(outer()); for(let i=0;i<3;i++){ try { f(); } catch(e){ r.push(e.name); } } r.join()";
    assert_eq!(run(src), "true,fin,caught:deep,RangeError,RangeError,RangeError");
}

#[test]
fn nested_native_reentry_with_pooled_arguments() {
    let src = "let s=0; for(let k=0;k<1000;k++){ const r=[1,2,3].map(x=>[4,5].map(y=>x*y)); s+=r.flat().reduce((a,b)=>a+b); } s";
    assert_eq!(run(src), "54000");
    assert_eq!(run_stress(src), "54000");
}

#[test]
fn getter_site_goes_megamorphic_and_stays_correct() {
    let src = "let n=0; const o={ get v(){ return ++n; } }; function g(o){ return o.v; } let s=0; for(let i=0;i<50;i++) s+=g(o);
               Object.defineProperty(o,'v',{value:1000}); s+=g(o); const arr=[1,2]; const h=(a)=>a.length; for(let i=0;i<5;i++) s+=h(arr); s";
    assert_eq!(run(src), (1275 + 1000 + 10).to_string());
}

// ---- SPEED-2: element fast paths (dense arrays, typed arrays) ----

#[test]
fn warm_array_element_sites_see_freeze_holes_accessors_and_shrinking() {
    let src = "function g(a,i){ return a[i]; } function p(a,i,v){ a[i]=v; } function ps(a,i,v){ 'use strict'; a[i]=v; }
               const a=[1,2,3]; for(let i=0;i<30;i++){ p(a,i%3,i); ps(a,i%3,i); g(a,i%3); }
               const r=[a.join(':')]; Array.prototype[1]='proto'; delete a[1]; r.push(g(a,1)); delete Array.prototype[1];
               a[1]=5; r.push(g(a,1)); p(a,1,0); r.push(g(a,1));
               a.length=1; r.push(String(g(a,2))); p(a,0,'w'); r.push(g(a,0));
               Object.freeze(a); p(a,0,'frozen'); r.push(g(a,0)); try { ps(a,0,'x'); r.push('no'); } catch(e){ r.push(e.name); }
               const s=[1,2]; for(let i=0;i<5;i++) p(s,0,i); Object.seal(s); p(s,0,'sealed'); p(s,5,'x'); r.push(s.join(':'));
               const v=[0,1]; for(let i=0;i<5;i++) g(v,-0); r.push(g(v,-0), String(g(v,-1)), String(g(v,0.5)), String(g(v,NaN)));
               r.join()";
    assert_eq!(run(src), "27:28:29,proto,5,0,undefined,w,w,TypeError,sealed:2,0,undefined,undefined,undefined");
}

#[test]
fn warm_typed_array_sites_convert_values_and_keys_like_the_generic_path() {
    let src = "function g(a,i){ return a[i]; } function p(a,i,v){ a[i]=v; }
               const t=new Int16Array(4), u=new Uint32Array(2), f=new Float32Array(2), c=new Uint8ClampedArray(3), b=new BigUint64Array(1);
               for(let i=0;i<30;i++){ p(t,i&3,i); g(t,i&3); p(u,i&1,i); p(f,i&1,i); p(c,i%3,i); }
               let calls=0; const tricky={ valueOf(){ calls++; return 40000; } };
               p(t,0,tricky); p(t,7,tricky); p(t,1,-32769); p(t,2,'12'); p(t,'3',2.9); p(u,0,-1); p(u,1,2**32+5); p(f,0,1e40); p(f,1,NaN);
               p(c,0,1.5); p(c,1,2.5); p(c,2,-0.5); p(b,0,2n**64n+3n);
               try { p(b,0,1); } catch(e){ calls+=e.name==='TypeError'?100:0; }
               [Array.from(t).join(':'), calls, Array.from(u).join(':'), Array.from(f).join(':'), Array.from(c).join(':'), String(g(b,0)),
                String(g(t,4)), String(g(t,'1')), String(g(t,'1.0')), String(g(t,Infinity))].join('|')";
    assert_eq!(run(src), "-25536:32767:12:2|102|4294967295:5|Infinity:NaN|2:2:0|3|undefined|32767|undefined|undefined");
}

#[test]
fn warm_typed_array_site_sees_detach_and_a_view_outgrowing_its_buffer() {
    let mut rt = Runtime::new(Limits::default());
    let detach = rt.function("detach", 1, std::rc::Rc::new(|rt: &mut Runtime, _this: Value, args: &[Value]| {
        rt.detach_array_buffer(args[0]);
        Ok(Value::Undefined)
    }));
    let g = rt.global();
    rt.set(g, "detach", detach).unwrap();
    let src = "function g(a,i){ return a[i]; } function p(a,i,v){ a[i]=v; }
               const buf=new ArrayBuffer(16), t=new Float64Array(buf, 8, 1), d=new Uint8Array(buf,0,8);
               for(let i=0;i<30;i++){ p(t,0,i); g(t,0); p(d,i&7,i); }
               const r=[g(t,0), d[3]]; detach(buf); p(t,0,7); p(d,0,1); r.push(String(g(t,0)), String(g(d,0)), t.length, d.length); r.join()";
    let v = rt.eval(src, "t.js").unwrap();
    assert_eq!(rt.to_string_lossy(v), "29,27,undefined,undefined,0,0");
}

#[test]
fn warm_typed_array_site_on_an_embedder_buffer_that_shrinks_or_is_borrowed() {
    let mut rt = Runtime::new(Limits::default());
    let bytes: invisium_js::SharedBytes = std::rc::Rc::new(std::cell::RefCell::new(vec![0u8; 8]));
    let buf = rt.new_shared_array_buffer(bytes.clone());
    let g = rt.global();
    rt.set(g, "sb", buf).unwrap();
    rt.eval("var t=new Uint8Array(sb); function g(i){ return String(t[i]); } function p(i,v){ t[i]=v; } for(let i=0;i<40;i++){ p(i&7,i); g(i&7); }", "a.js").unwrap();
    let call = |rt: &mut Runtime, src: &str| {
        let v = rt.eval(src, "b.js").unwrap();
        rt.to_string_lossy(v)
    };
    assert_eq!(call(&mut rt, "[g(0),g(7)].join()"), "32,39");
    bytes.borrow_mut().truncate(4); // the embedder's Vec shrinks below the recorded length
    assert_eq!(call(&mut rt, "p(6,1); p(1,99); [g(1),g(6),g(3)].join()"), "99,undefined,35");
    let held = bytes.borrow_mut(); // the embedder holds the bytes: script sees none, writes drop
    let r = call(&mut rt, "p(0,5); [g(0),g(1)].join()");
    drop(held);
    assert_eq!(r, "undefined,undefined");
    assert_eq!(call(&mut rt, "g(0)"), "32");
}

// ---- SPEED-2: local/constant operand superinstructions ----

#[test]
fn local_operand_arithmetic_falls_back_for_every_non_number() {
    let src = "function f(a,b){ let x=a, y=b; return [x+y, x-y, x*3, x%y, x&y, x<<1, x>>>0, 2-x, x/2].map(String).join(' '); }
               function h(a,b){ let x=a, y=b; return String(x*y+x%y-(x>>y)); } for(let i=1;i<20;i++) h(i,2);
               let r=[]; for(let i=0;i<20;i++) f(i,3); let calls=0; const o={ valueOf(){ calls++; return 6; } };
               r.push(f(5,3), f('5',3), f(5,'3'), f(o,3), h(5n,3n), f(undefined,null), f(NaN,-0), f(-0,0), f(2**32+1,1));
               r.push(calls); try { f(1n,1); } catch(e){ r.push(e.name); } r.join('|')";
    assert_eq!(
        run(src),
        "8 2 15 2 1 10 5 -3 2.5|53 2 15 2 1 10 5 -3 2.5|53 2 15 2 1 10 5 -3 2.5|9 3 18 0 2 12 6 -4 3|17|NaN NaN NaN NaN 0 0 0 NaN NaN|NaN NaN NaN NaN 0 0 0 NaN NaN|0 0 0 NaN 0 0 0 2 0|4294967298 4294967296 12884901891 0 1 2 1 -4294967295 2147483648.5|9|TypeError",
    );
}

#[test]
fn local_operand_compare_and_branch_falls_back_and_keeps_tdz() {
    let src = "function c(a,b){ let n=0; let x=a, y=b; if(x<y) n|=1; if(x>=y) n|=2; if(x===y) n|=4; if(x!==y) n|=8; if(x<=1) n|=16; if(x>1) n|=32; return n; }
               let r=[]; for(let i=0;i<20;i++) c(i,10); r.push(c(1,2), c('10','9'), c('10',9), c(NaN,NaN), c(-0,0), c(1n,2), c(null,undefined), c({valueOf(){ return 0; }},1));
               function tdz(){ let s=0; for(let i=0;i<3;i++){ if(i<2){ s+=i; } else { s+=later; } } let later=1; return s; }
               try { tdz(); r.push('no'); } catch(e){ r.push(e.name); }
               function tdz2(){ let x=1; let y=x+z; let z=2; return y; } try { tdz2(); r.push('no'); } catch(e){ r.push(e.name); }
               r.join()";
    assert_eq!(run(src), "25,41,42,8,22,25,24,25,ReferenceError,ReferenceError");
}

// ---- SPEED-2: global variable hints ----

#[test]
fn warm_global_sites_see_lexical_shadowing_from_a_later_script() {
    let mut rt = Runtime::new(Limits::default());
    let ev = |rt: &mut Runtime, s: &str| {
        let v = rt.eval(s, "g.js").unwrap_or_else(|e| panic!("{}: {}", s, e));
        rt.to_string_lossy(v)
    };
    ev(&mut rt, "globalThis.gy = 1; globalThis.gz = 1; function rd(){ return gy; } function wr(v){ gy = v; } function rz(){ return typeof gz === 'undefined' ? 'u' : gz; }
                 for (let i = 0; i < 20; i++) { wr(i); rd(); rz(); }");
    assert_eq!(ev(&mut rt, "rd()"), "19");
    ev(&mut rt, "let gy = 'lex';");
    assert_eq!(ev(&mut rt, "wr('w'); [rd(), globalThis.gy].join()"), "w,19");
    // a hint whose property is deleted, shadowed while absent, then re-added
    ev(&mut rt, "delete globalThis.gz; const gz = 'const'; globalThis.gz = 'prop';");
    assert_eq!(ev(&mut rt, "[rz(), globalThis.gz].join()"), "const,prop");
}

#[test]
fn warm_global_sites_see_redefinition_deletion_and_reordering() {
    let src = "var a1=1, a2=2, a3=3; function r(){ return a3; } function w(v){ a3=v; } function ws(v){ 'use strict'; a3=v; }
               for(let i=0;i<20;i++){ w(i); ws(i); r(); } const out=[r()];
               globalThis.b9=0; delete globalThis.a1; out.push(r());
               Object.defineProperty(globalThis,'a3',{writable:false}); w(5); out.push(r()); try { ws(6); out.push('no'); } catch(e){ out.push(e.name); }
               let n=0; Object.defineProperty(globalThis,'a2',{get(){ n++; return 'acc'; }, set(v){ n+=10; }});
               function r2(){ return a2; } function w2(v){ a2=v; } for(let i=0;i<5;i++){ r2(); w2(i); } out.push(r2(), n);
               out.join()";
    // `var` globals are not configurable: redefinition to an accessor throws, so check that too
    let src2 = "globalThis.c1 = 1; function rc(){ return c1; } function wc(v){ c1 = v; } for(let i=0;i<20;i++){ wc(i); rc(); }
                let n=0; Object.defineProperty(globalThis,'c1',{get(){ n++; return 'acc'; }, set(v){ n+=10; }, configurable:true});
                wc(1); const out=[rc(), n]; delete globalThis.c1; let err=''; try { rc(); } catch(e){ err=e.name; } out.push(err); wc(7); out.push(rc()); out.join()";
    let mut rt = Runtime::new(Limits::default());
    let e = rt.eval(src, "t.js").expect_err("defineProperty on a non-configurable var");
    assert_eq!(e.name, "TypeError");
    let v = rt.eval("[r(), a3].join()", "t2.js").unwrap();
    assert_eq!(rt.to_string_lossy(v), "19,19");
    assert_eq!(run(src2), "acc,11,ReferenceError,7");
}

#[test]
fn typeof_atoms_compare_equal_to_built_strings() {
    let src = "const vs=[1,'s',null,undefined,true,Symbol(),2n,{},[],function(){},class{},new Proxy(function(){},{}),new Proxy({},{}),(()=>1).bind(null)];
               let r=[]; for(let k=0;k<10;k++){ r=vs.map(v=>typeof v); } const num='num'+'ber', obj=['ob','ject'].join('');
               r.join()+'|'+vs.filter(v=>typeof v===num).length+','+vs.filter(v=>typeof v===obj).length+','+vs.filter(v=>typeof v=='function').length";
    assert_eq!(run(src), "number,string,object,undefined,boolean,symbol,bigint,object,object,function,function,function,object,function|1,4,4");
}

// ---- SPEED-2: receiver, element and assignment superinstructions ----

#[test]
fn fused_local_property_reads_fall_back_on_misses_and_errors() {
    let src = "function g(o){ return o.x + o.y; } function m(o){ return o.f(2); } class C{ constructor(){ this.v=3; } get(){ return this.v * 2; } }
               const c=new C(); let r=[]; const a={x:1,y:2,f(k){ return k+1; }};
               for(let i=0;i<20;i++){ g(a); m(a); c.get(); }
               r.push(g(a), m(a), c.get()); r.push(g({y:1,x:'s'})); r.push(String(g({})));
               a.f=function(k){ return this===a ? 'this-ok' : 'bad'; }; r.push(m(a));
               Object.defineProperty(a,'x',{get(){ return 10; }}); r.push(g(a));
               c.v='q'; r.push(String(c.get())); Object.defineProperty(C.prototype,'v',{get(){ return 7; }}); delete c.v; r.push(c.get());
               try { g(undefined); } catch(e){ r.push(e.constructor.name + ':' + /reading 'x'/.test(e.message)); }
               try { m({}); } catch(e){ r.push(e.name); }
               function t(){ const v = o.x; let o = {x:1}; return v; } try { t(); } catch(e){ r.push(e.name); }
               r.join()";
    assert_eq!(run(src), "3,3,6,s1,NaN,this-ok,12,NaN,14,TypeError:true,TypeError,ReferenceError");
}

#[test]
fn fused_element_reads_and_compound_assignment_fall_back() {
    let src = "function sum(a,n){ let s=0; for(let i=0;i<n;i++){ s+=a[i]; } return s; }
               function cat(a,n){ let s=''; for(let i=0;i<n;i++){ s+=a[i]; } return s; }
               const arr=[1,2,3,4]; for(let k=0;k<20;k++) sum(arr,4); let r=[sum(arr,4), sum(arr,6), sum([1,,3],3), sum('1234',4), cat([1,2],2), cat('ab',3)];
               Array.prototype[1]=10; r.push(sum([1,,3],3)); delete Array.prototype[1];
               r.push(sum(new Float32Array([0.5,1.5]),2), sum({0:5,1:6},2));
               function bits(n){ let x=0; for(let i=0;i<n;i++){ x|=i; x^=1; x<<=1; x-=1; x%=1000; } return x; } r.push(bits(10));
               function big(n){ let x=1n; for(let i=0;i<n;i++){ x*=2n; } return String(x); } r.push(big(10));
               let late=0; function tdz(){ let q=1; q+=late; return q; } r.push(tdz());
               r.join()";
    assert_eq!(run(src), "10,NaN,NaN,01234,12,abundefined,14,2,11,-525,1024,1");
}

// ---- SPEED-2: number-to-string, concatenation, `length` ----

#[test]
fn integer_to_string_fast_path_matches_the_general_formatter() {
    let src = "const xs=[0,-0,1,9,10,1023,1024,-1,-1024,123456789,2**53-1,-(2**53-1),2**53,2**53+2,1e21,123e18,0.5,-1.5,1e-7,NaN,Infinity,-Infinity,4294967296];
               let r=[]; for(let k=0;k<3;k++){ r=xs.map(x=>String(x)+'|'+`${x}`+'|'+(x+'')); } r.join(' ')";
    let want = "0|0|0 0|0|0 1|1|1 9|9|9 10|10|10 1023|1023|1023 1024|1024|1024 -1|-1|-1 -1024|-1024|-1024 123456789|123456789|123456789 9007199254740991|9007199254740991|9007199254740991 -9007199254740991|-9007199254740991|-9007199254740991 9007199254740992|9007199254740992|9007199254740992 9007199254740994|9007199254740994|9007199254740994 1e+21|1e+21|1e+21 123000000000000000000|123000000000000000000|123000000000000000000 0.5|0.5|0.5 -1.5|-1.5|-1.5 1e-7|1e-7|1e-7 NaN|NaN|NaN Infinity|Infinity|Infinity -Infinity|-Infinity|-Infinity 4294967296|4294967296|4294967296";
    assert_eq!(run(src), want);
    // number keys made by the fast path name the same properties as literal keys
    assert_eq!(run("const o={'5':'a','1500':'b'}; [o[2+3], o[String(1500)], o[`${1500}`], (7).toString()+(1023).toString()].join()"), "a,b,b,71023");
}

#[test]
fn length_fast_path_only_for_strings_and_arrays() {
    let src = "function L(x){ return x.length; } let r=[]; const a=[1,2,3]; for(let i=0;i<20;i++){ L('abc'); L(a); }
               r.push(L('abcd'), L(''), L('\u{1F600}'), L(a)); a.length=10; r.push(L(a)); a.push(1); r.push(L(a)); a.length=0; r.push(L(a));
               r.push(L(new String('xy')), L({length:'own'}), L(function(p,q){}), L(new Uint8Array(5)), String(L({})), String(L(5)));
               class B extends Array{} const b=new B(); b.push(1,2); r.push(L(b));
               const p=new Proxy([1,2],{ get(t,k){ return k==='length' ? 'trap' : t[k]; } }); r.push(L(p));
               String.prototype.len2=1; r.push(L('q')); try { L(null); } catch(e){ r.push(e.name); } r.join()";
    assert_eq!(run(src), "4,0,2,3,10,11,0,2,own,2,5,undefined,undefined,2,trap,1,TypeError");
}

#[test]
fn concatenation_results_stay_independent() {
    let src = "let s='ab'; const keep=[]; for(let i=0;i<50;i++){ s+=i; keep.push(s); } keep[3]+'|'+keep[3].length+'|'+s.length+'|'+(keep[10]===s.slice(0,keep[10].length))";
    assert_eq!(run_stress(src), "ab0123|6|92|true");
}
