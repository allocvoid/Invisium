//! SPEED-3: review items of SPEED-2 (array index attributes, the browser-style global, gaps in
//! the fast-path tests) and the semantics of every SPEED-3 fast path. Each fast-path test warms
//! a site first, then breaks the assumption the fast path relies on.

use invisium_js::{ErrorKind, Limits, Runtime, Value};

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

fn both(src: &str, want: &str) {
    assert_eq!(run(src), want, "{}", src);
    assert_eq!(run_stress(src), want, "(gc stress) {}", src);
}

// ---- R1: attributes of array indices ----

#[test]
fn array_index_getter_is_called() {
    both("var a=[1]; Object.defineProperty(a,0,{get(){return 9}}); a[0]", "9");
    // also on a hole and past the end (length follows)
    both("var a=[1,,3]; var n=0; Object.defineProperty(a,1,{get(){n++; return 'h'}}); Object.defineProperty(a,5,{get(){return 'e'}, enumerable:true});
          [a[1], a[5], a.length, n].join()", "h,e,6,1");
}

#[test]
fn array_index_read_only_rejects_writes() {
    both("var a=[1]; Object.defineProperty(a,0,{value:2,writable:false}); a[0]=3; a[0]", "2");
    both("var a=[1]; Object.defineProperty(a,0,{value:2,writable:false});
          (function(){'use strict'; try { a[0]=3; return 'no'; } catch(e) { return e instanceof TypeError; } })() + ',' + a[0]", "true,2");
    // Array methods that write through [[Set]] throw on it
    both("var a=[1,2]; Object.defineProperty(a,0,{writable:false}); try { a.reverse(); 'no' } catch(e) { e.name + ',' + a.join() }", "TypeError,1,2");
}

#[test]
fn array_index_setter_is_called() {
    both("var a=[1,2], log=[]; Object.defineProperty(a,1,{get(){return 'g'}, set(v){log.push(v)}});
          a[1]=5; a[1]=6; [a[1], log.join(':'), a.length].join()", "g,5:6,2");
}

#[test]
fn array_index_non_enumerable_is_skipped_by_enumeration() {
    both("var a=[1,2,3]; Object.defineProperty(a,1,{enumerable:false}); var f=[]; for (var k in a) f.push(k);
          [Object.keys(a).join(), f.join(), JSON.stringify(a), a[1], a.length, Object.getOwnPropertyNames(a).join()].join('|')",
         "0,2|0,2|[1,2,3]|2|3|0,1,2,length");
}

#[test]
fn array_index_non_configurable_cannot_be_deleted() {
    both("var a=[1,2]; Object.defineProperty(a,0,{configurable:false}); [delete a[0], a[0], 0 in a, delete a[1], 1 in a].join()",
         "false,1,true,true,false");
    both("var a=[1]; Object.defineProperty(a,0,{configurable:false});
          (function(){'use strict'; try { delete a[0]; return 'no'; } catch(e) { return e.name; } })()", "TypeError");
    // a non-configurable index cannot be turned into an accessor or made configurable again
    both("var a=[1]; Object.defineProperty(a,0,{configurable:false}); var r=[];
          try { Object.defineProperty(a,0,{get(){}}); r.push('no'); } catch(e) { r.push(e.name); }
          try { Object.defineProperty(a,0,{configurable:true}); r.push('no'); } catch(e) { r.push(e.name); }
          Object.defineProperty(a,0,{value:4}); r.push(a[0]); r.join()", "TypeError,TypeError,4");
}

#[test]
fn array_index_descriptors() {
    both("var a=[5,6]; Object.defineProperty(a,0,{writable:false}); var d=Object.getOwnPropertyDescriptor(a,0);
          var e=Object.getOwnPropertyDescriptor(a,1);
          [d.value,d.writable,d.enumerable,d.configurable,e.value,e.writable,e.enumerable,e.configurable].join()",
         "5,false,true,true,6,true,true,true");
    both("var a=[]; Object.defineProperty(a,0,{get(){return 1}, configurable:true}); var d=Object.getOwnPropertyDescriptor(a,0);
          [typeof d.get, typeof d.set, d.enumerable, d.configurable, 'value' in d, a.length].join()",
         "function,undefined,false,true,false,1");
    // turned back into a plain data element
    both("var a=[1]; Object.defineProperty(a,0,{get(){return 2}, configurable:true}); Object.defineProperty(a,0,{value:3, writable:true, enumerable:true});
          var d=Object.getOwnPropertyDescriptor(a,0); a[0]=4; [a[0], d.writable, d.enumerable, d.configurable].join()", "4,true,true,true");
}

#[test]
fn array_freeze_and_seal_then_define() {
    both("var a=[1,2]; Object.freeze(a); var r=[];
          try { Object.defineProperty(a,0,{value:5}); r.push('no'); } catch(e) { r.push(e.name); }
          Object.defineProperty(a,0,{value:1}); r.push(a[0]);
          try { Object.defineProperty(a,5,{value:1}); r.push('no'); } catch(e) { r.push(e.name); }
          a[0]=9; r.push(a[0], a.length, Object.isFrozen(a)); r.join()", "TypeError,1,TypeError,1,2,true");
    both("var s=[1]; Object.seal(s); var r=[]; Object.defineProperty(s,0,{value:7}); r.push(s[0]);
          Object.defineProperty(s,0,{writable:false}); s[0]=8; r.push(s[0]);
          try { Object.defineProperty(s,0,{get(){}}); r.push('no'); } catch(e) { r.push(e.name); }
          r.push(Object.isSealed(s), Object.isFrozen(s), Object.getOwnPropertyDescriptor(s,0).writable); r.join()",
         "7,7,TypeError,true,false,false");
    // freezing an array with an accessor index freezes that index too
    both("var a=[1,2]; Object.defineProperty(a,1,{get(){return 5}, configurable:true}); Object.freeze(a);
          var d=Object.getOwnPropertyDescriptor(a,1); [a[1], d.configurable, Object.isFrozen(a), delete a[1]].join()", "5,false,true,false");
    // a non-writable length (no freeze) refuses growth but not element writes
    both("var a=[1,2]; Object.defineProperty(a,'length',{writable:false}); a[0]=7; a[2]=3; var r=[a[0], a.length];
          try { a.push(1); r.push('no'); } catch(e) { r.push(e.name); }
          r.push(Object.getOwnPropertyDescriptor(a,0).writable, Object.isFrozen(a)); r.join()", "7,2,TypeError,true,false");
}

#[test]
fn array_length_shrink_stops_at_non_configurable_element() {
    both("var a=[1,2,3,4]; Object.defineProperty(a,1,{configurable:false}); a.length=0; [a.length, a.join('|')].join()", "2,1|2");
    both("var a=[1,2,3,4]; Object.defineProperty(a,1,{configurable:false});
          (function(){'use strict'; try { a.length=0; return 'no'; } catch(e) { return e.name + a.length; } })()", "TypeError2");
    both("var a=[1,2,3,4]; Object.defineProperty(a,3,{get(){return 1}, configurable:true}); Object.defineProperty(a,1,{configurable:false});
          a.length=0; [a.length, 3 in a, 2 in a].join()", "2,false,false");
    both("var s=[1,2,3]; Object.seal(s); s.length=1; [s.length, s.join()].join('|')", "3|1,2,3");
    both("var a=[1,2,3]; Object.defineProperty(a,2,{configurable:false}); try { Object.defineProperty(a,'length',{value:1}); 'no' } catch(e) { e.name + a.length }",
         "TypeError3");
}

#[test]
fn arguments_index_accessors() {
    both("function f(x){ Object.defineProperty(arguments,0,{get(){return 'g'}}); return arguments[0] + x; } f('a')", "ga");
    both("function f(x){ 'use strict'; Object.defineProperty(arguments,0,{get(){return 'g'}}); return arguments[0] + x; } f('a')", "ga");
    // warm reads of a mapped index, then an accessor ends the aliasing
    both("function f(x){ var r=[]; for (var i=0;i<20;i++) r.push(arguments[0]); x='p'; r=[arguments[0]];
          Object.defineProperty(arguments,0,{get(){return 'g'}, set(v){ r.push('set'+v); }});
          arguments[0]=1; x='q'; r.push(arguments[0], x); return r.join(); } f('a')", "p,set1,g,q");
}

#[test]
fn warm_element_sites_see_index_attributes() {
    both("function rd(a,i){ return a[i]; } function wr(a,i,v){ a[i]=v; }
          var a=[1,2,3]; for (var k=0;k<50;k++) { rd(a,0); rd(a,1); wr(a,0,1); wr(a,1,2); }
          var log=[]; Object.defineProperty(a,0,{get(){return 'G'}, set(v){log.push(v)}, configurable:true});
          wr(a,0,'w'); var r=[rd(a,0), log.join(), rd(a,1)];
          Object.defineProperty(a,1,{value:'ro', writable:false}); wr(a,1,'x'); r.push(rd(a,1));
          for (var k=0;k<5;k++) { a[2]=k; } r.push(a[2]); r.join()", "G,w,2,ro,4");
    // the loop's own fused sites
    both("var a=[0,0,0,0]; var s=0; for (var i=0;i<4;i++) { a[i]=i; s+=a[i]; }
          Object.defineProperty(a,2,{get(){return 100}}); for (var i=0;i<4;i++) { a[i]=i; s+=a[i]; } s", "110");
    // array built-ins see the accessor
    both("var a=[1,2]; Object.defineProperty(a,0,{get(){return 7}, enumerable:true, configurable:true});
          [a.map(x=>x).join(), [...a].join(), a.slice().join(), a.indexOf(7), Array.from(a).join(), a.concat([3]).join(), Object.keys(a).join(),
           JSON.stringify(a), structuredClone(a).join()].join('|')",
         "7,2|7,2|7,2|0|7,2|7,2,3|0,1|[7,2]|7,2");
    // pop/shift/push leave the fast paths for such an array and keep the order of operations
    both("var a=[1,2,3]; Object.defineProperty(a,2,{get(){return 'x'}, configurable:true}); var p=a.pop(); a.push(9); a.unshift(0);
          [p, a.join(), a.length, a.shift(), a.join()].join('|')", "x|0,1,2,9|4|0|1,2,9");
}

// ---- R2: global names on a browser-style global (an ordinary object whose prototype chain
// holds the Window methods, with accessors such as `document` on it) ----

const WINDOW_SETUP: &str = "function W(){} W.prototype.ael=function(){ return 'proto'; }; Object.setPrototypeOf(globalThis, W.prototype);
    var D={x:1}; Object.defineProperty(globalThis,'doc',{get(){ return this===globalThis ? D : null; }, configurable:true});";

#[test]
fn global_hint_through_the_global_prototype_chain() {
    both(&format!("{WINDOW_SETUP} function f(){{ return ael(); }} var r=[]; for (var i=0;i<5;i++) r.push(f());
          W.prototype.ael=function(){{ return 'patched'; }}; r.push(f());
          globalThis.ael=function(){{ return 'own'; }}; r.push(f());
          delete globalThis.ael; r.push(f());
          Object.defineProperty(W.prototype,'ael',{{get(){{ return function(){{ return 'getter'; }}; }}, configurable:true}}); r.push(f());
          delete W.prototype.ael; r.push(typeof ael); try {{ f(); }} catch(e) {{ r.push(e.name); }}
          W.prototype.ael=function(){{ return 'back'; }}; r.push(f());
          Object.setPrototypeOf(globalThis, {{ael(){{ return 'swapped'; }}}}); r.push(f());
          Object.setPrototypeOf(globalThis, new Proxy({{}}, {{has(t,k){{ return k==='ael'; }}, get(t,k){{ return k==='ael' ? function(){{ return 'trap'; }} : undefined; }}}})); r.push(f());
          r.join()"),
         "proto,proto,proto,proto,proto,patched,own,patched,getter,undefined,ReferenceError,back,swapped,trap");
}

#[test]
fn global_accessors_get_the_global_as_this_on_warm_sites() {
    both(&format!("{WINDOW_SETUP} function f(){{ return doc && doc.x; }} var r=[]; for (var i=0;i<5;i++) r.push(f());
          Object.defineProperty(globalThis,'doc',{{value:{{x:2}}, writable:true}}); r.push(f()); doc={{x:3}}; r.push(f()); r.join()"),
         "1,1,1,1,1,2,3");
}

#[test]
fn global_chain_hint_is_shadowed_by_a_later_lexical_binding() {
    let mut rt = Runtime::new(Limits::default());
    rt.eval(&format!("{WINDOW_SETUP} function f(){{ return ael(); }} var r=[]; for (var i=0;i<5;i++) r.push(f());"), "a.js").unwrap();
    rt.eval("let ael = function(){ return 'lexical'; }; r.push(f());", "b.js").unwrap();
    let v = rt.eval("r.join()", "c.js").unwrap();
    assert_eq!(rt.to_string_lossy(v), "proto,proto,proto,proto,proto,lexical");
}

// ---- R3: gaps in the tests of the SPEED-2 fast paths ----

#[test]
fn builtins_with_more_than_six_arguments() {
    both("var a=[]; [Math.max(1,2,3,4,5,6,7,8), Math.max.apply(null,[1,2,3,4,5,6,7,9]), Reflect.apply(Math.max,null,[3,1,4,1,5,9,2,6,10]),
          Math.max.bind(null,1,2,3,4)(5,6,7,11), Array.prototype.push.call(a,1,2,3,4,5,6,7,8), a.join(''), String.fromCharCode(97,98,99,100,101,102,103,104),
          Array.of(1,2,3,4,5,6,7).length, [0].concat(1,2,3,4,5,6,7,8).length, Math.hypot.apply(null,[0,0,0,0,0,0,3,4])].join()",
         "8,9,10,11,8,12345678,abcdefgh,7,9,5");
    // an embedder native receives every argument too
    let mut rt = Runtime::new(Limits::default());
    let f = rt.function("count", 0, std::rc::Rc::new(|_rt: &mut Runtime, _this: Value, args: &[Value]| {
        let mut s = 0.0;
        for a in args {
            if let Value::Number(n) = a {
                s += n;
            }
        }
        Ok(Value::Number(args.len() as f64 * 1000.0 + s))
    }));
    let g = rt.global();
    rt.set(g, "count", f).unwrap();
    let v = rt.eval("[count(1,2,3,4,5,6,7,8), count.apply(null,[1,1,1,1,1,1,1]), Reflect.apply(count,null,[1,2,3,4,5,6,7,8,9]), count.bind(null,1,1,1)(1,1,1,1,1)].join()", "t.js").unwrap();
    assert_eq!(rt.to_string_lossy(v), "8036,7007,9045,8008");
}

#[test]
fn an_abort_inside_a_builtin_callback_is_not_caught() {
    for src in [
        "try { [1,2,3].map(() => { for(;;); }); } catch(e) { 'caught' }",
        "try { [3,1,2].sort(() => { for(;;); }); } catch(e) { 'caught' }",
        "try { JSON.parse('[1]', () => { for(;;); }); } catch(e) { 'caught' } finally { 'fin' }",
        "try { new Map([[1,1]]).forEach(() => { while(true){} }); } catch(e) { 'caught' }",
    ] {
        let mut rt = Runtime::new(Limits { step_budget: 200_000, ..Limits::default() });
        let e = rt.eval(src, "t.js").expect_err(src);
        assert_eq!(e.kind, ErrorKind::StepBudget, "{}", src);
    }
    let mut rt = Runtime::new(Limits { step_budget: u64::MAX / 4, ..Limits::default() });
    let h = rt.interrupt_handle();
    let t = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(30));
        h.interrupt();
    });
    let e = rt.eval("try { [1,2,3].forEach(() => { for(;;); }); } catch(e) { 'caught' }", "t.js").expect_err("interrupted");
    t.join().unwrap();
    assert_eq!(e.kind, ErrorKind::Interrupted);
}

#[test]
fn warm_element_sites_with_indexed_accessors_or_a_proxy_on_the_prototype() {
    both("function rd(a,i){ return a[i]; } function wr(a,i,v){ a[i]=v; }
          var a=[1,2,3]; for (var k=0;k<50;k++) { rd(a,k%3); wr(a,k%3,k); }
          var log=[]; Object.defineProperty(Array.prototype, 5, {get(){ return 'pg'; }, set(v){ log.push(v); }, configurable:true});
          var b=[1,2,3]; b.length=8; var r=[rd(b,5)]; wr(b,5,'x'); r.push(log.join(), b.hasOwnProperty(5), rd(b,5));
          wr(a,1,'y'); r.push(rd(a,1), log.length); delete Array.prototype[5];
          var c=[1,,3]; var P=new Proxy([], {get(t,k,rc){ return k==='1' ? 'trap' : Reflect.get(t,k,rc); }, set(t,k,v){ log.push('set'+k); return true; }});
          Object.setPrototypeOf(c, P); r.push(rd(c,1), rd(c,0)); wr(c,1,'z'); r.push(log.join(), c.hasOwnProperty(1)); r.join('|')",
         "pg|x|false|pg|y|1|trap|1|x,set1|false");
}

#[test]
fn warm_typed_array_site_written_with_an_object_that_detaches_the_buffer() {
    let mut rt = Runtime::new(Limits::default());
    let detach = rt.function("detach", 1, std::rc::Rc::new(|rt: &mut Runtime, _this: Value, args: &[Value]| {
        rt.detach_array_buffer(args[0]);
        Ok(Value::Undefined)
    }));
    let g = rt.global();
    rt.set(g, "detach", detach).unwrap();
    let src = "function wr(a,i,v){ a[i]=v; } var t=new Uint8Array(8); for (var i=0;i<100;i++) wr(t,i&7,i);
               var calls=0; var o={valueOf(){ calls++; detach(t.buffer); return 5; }};
               wr(t,0,o); var r=[calls, t.length, String(t[0]), t.byteLength];
               var f=new Float64Array(4); for (var i=0;i<100;i++) f[i&3]=i*0.5;
               f[1]={valueOf(){ detach(f.buffer); return 1; }}; r.push(f.length, String(f[1])); r.join()";
    let v = rt.eval(src, "t.js").unwrap();
    assert_eq!(rt.to_string_lossy(v), "1,0,undefined,0,0,undefined");
}

#[test]
fn typeof_of_callable_proxies_and_host_objects() {
    both("var vs=[new Proxy(function(){}, {}), new Proxy({}, {}), new Proxy(class{}, {}), Proxy.revocable(function(){}, {}).proxy];
          var r=[]; for (var i=0;i<20;i++) r.push(typeof vs[i&3]); r.slice(0,4).join()+'|'+(typeof new Proxy(()=>1,{}) === 'function')",
         "function,object,function,function|true");
    let mut rt = Runtime::new(Limits::default());
    fn hget(_rt: &mut Runtime, _id: u64, _key: &str) -> Result<Option<Value>, invisium_js::Thrown> {
        Ok(None)
    }
    fn hset(_rt: &mut Runtime, _id: u64, _key: &str, _v: Value) -> Result<bool, invisium_js::Thrown> {
        Ok(false)
    }
    let c = rt.register_host_class(invisium_js::HostClass { name: "Node", get: hget, set: hset });
    let h = rt.host_object(c, 7);
    let g = rt.global();
    rt.set(g, "node", h).unwrap();
    let v = rt.eval("var r=[]; for (var i=0;i<20;i++) r.push(typeof node); r[0] + ',' + r[19] + ',' + (typeof node === 'object')", "t.js").unwrap();
    assert_eq!(rt.to_string_lossy(v), "object,object,true");
    assert_eq!(rt.type_of(h), "object");
}

#[test]
fn compound_assignment_where_reading_the_right_side_throws() {
    both("var r=[]; function thrower(){ throw 'E'; } var o={get g(){ throw 'G'; }};
          (function(){ let x=1; for (var i=0;i<20;i++) x+=1; try { x += thrower(); } catch(e) { r.push(e, x); }
            try { x -= o.g; } catch(e) { r.push(e, x); }
            try { x *= y; } catch(e) { r.push(e.name, x); } let y=2; })();
          var gx=1; try { gx += nope; } catch(e) { r.push(e.name, gx); }
          var oo={p:1}; try { oo.p += thrower(); } catch(e) { r.push(oo.p); }
          var arr=[1]; try { arr[0] |= o.g; } catch(e) { r.push(arr[0]); } r.join()",
         "E,21,G,21,ReferenceError,21,ReferenceError,1,1,1");
}

#[test]
fn fused_sequences_inside_a_generator_across_yield() {
    both("function* g(){ let s=0, i=0; while (i < (yield s)) { s += i * 2; i++; } let t=0; for (let k=0;k<3;k++) { t = t + (yield k) * k; } return s + ':' + t; }
          var it=g(), r=[]; r.push(it.next().value); r.push(it.next(3).value); r.push(it.next(3).value); r.push(it.next(3).value); r.push(it.next(0).value);
          r.push(it.next(10).value, it.next(10).value, it.next(10).value); r.join()",
         "0,0,2,6,0,1,2,6:30");
}

#[test]
fn warm_global_sites_after_freezing_the_global_object() {
    both("var gv=1; function rd(){ return gv; } function wr(v){ gv=v; } function swr(v){ 'use strict'; gv=v; }
          for (var i=0;i<20;i++) { wr(i); rd(); swr(i); } Object.freeze(globalThis); wr(100); let r=[rd()];
          try { swr(5); r.push('no'); } catch(e) { r.push(e.name); } r.push(rd(), Object.isFrozen(globalThis)); r.join()",
         "19,TypeError,19,true");
}

// ---- SPEED-3 step 2: iteration, destructuring and spread without temporary objects ----

#[test]
fn destructuring_frees_only_its_own_array_iterator() {
    // an array iterator handed out to script and returned by a custom iterable stays usable
    both("const it=[1,2,3][Symbol.iterator](); const obj={[Symbol.iterator](){ return it; }}; var r=[];
          for (var i=0;i<3;i++) { const [x]=obj; r.push(x); } const n=it.next(); r.push(n.value, n.done); r.join()", "1,2,3,,true");
    both("var r=[]; for (var i=0;i<200;i++) { const [a,b]=[i,i+1]; const [c,[d,e]]=[a,[b,a]]; r.push(a+b+c+d+e); } r[0]+','+r[199]+','+r.length", "2,997,200");
    both("function* g(){ try { yield 1; yield 2; } finally { log.push('closed'); } } var log=[]; const [a]=g(); log.push(a); log.join()", "closed,1");
}

#[test]
fn array_destructuring_steps_like_the_iterator_protocol() {
    // exhausted once means exhausted: elements pushed later are not seen
    both("var arr=[1]; var [a, b=(arr.push(9,10),5), c]=arr; [a,b,String(c),arr.length].join()", "1,5,undefined,3");
    // holes read through the prototype, getters run in order
    both("Array.prototype[1]='P'; var log=[]; var arr=[1,,3]; Object.defineProperty(arr,2,{get(){ log.push('g'); return 'G'; }});
          var [a,b,c,d]=arr; var [x,...rest]=arr; delete Array.prototype[1]; [a,b,c,String(d),x,rest.join(':'),log.join()].join()", "1,P,G,undefined,1,P:G,g,g");
    // an own Symbol.iterator is used
    both("var arr=[1,2]; arr[Symbol.iterator]=function*(){ yield 'own'; }; var [a,b]=arr; var r=[...arr]; [a,String(b),r.join()].join()", "own,undefined,own");
    both("var [a,...r]=[1,2,3,4]; var [,...s]=[5]; [a,r.join(''),s.length].join()", "1,234,0");
}

#[test]
fn spread_calls_take_the_arguments_of_any_iterable() {
    both("function f(){ return Array.prototype.join.call(arguments,':'); } Array.prototype[1]='P';
          var r=[f(...[1,,3]), f(0,...[1,2],...'ab'), f(...new Set([7,8])), f(...(function*(){ yield 1; yield 2; })())];
          delete Array.prototype[1]; var a=[1,2]; a[Symbol.iterator]=function*(){ yield 'it'; }; r.push(f(...a), Math.max(...[1,5,3]), new Array(...[1,2,3]).length);
          r.join('|')", "1:P:3|0:1:2:a:b|7:8|1:2|it|5|3");
    // many calls (the argument arrays are freed as they are used) under collection stress
    both("function g(a,b,c){ return a+b+(c||0); } var s=0, p=[1,2]; for (var i=0;i<500;i++) { s+=g(...p); s+=g(i,...p); var o={f:g}; s+=o.f(...p,3); } s", "130750");
    both("function k(a,...r){ return r.length+(r[0]||0); } var s=0; for (var i=0;i<100;i++) s+=k(i,i,2); s+','+k(1)", "5150,0");
}

#[test]
fn for_of_over_arrays_sees_changes_made_by_the_body() {
    both("var a=[1,2,3], r=[]; for (const x of a) { r.push(x); if (x===1) a.push(4); if (x===3) a.length=3; } r.join()", "1,2,3");
    both("var a=[1,2], r=[]; for (const x of a) { r.push(x); if (a.length<5) a.push(x*10); } r.join()", "1,2,10,20,100");
    both("Array.prototype[1]='P'; var r=[]; for (const x of [1,,3]) r.push(x); delete Array.prototype[1]; r.join()", "1,P,3");
    both("var a=[1,2,3], it=a.values(), r=[]; for (const x of it) { r.push(x); break; } r.push(it.next().value); r.join()", "1,2");
}

// ---- SPEED-3 step 3: ropes for string concatenation ----

#[test]
fn ropes_read_like_flat_strings() {
    both("var s=''; for (var i=0;i<300;i++) s+='ab'+(i%10); var t='';
          for (var i=0;i<300;i++) t=t+'ab'+(i%10);
          var m=new Map([[s,1]]); var o={}; o[s]=2;
          [s.length, s===t, m.get(t), o[t], s.charCodeAt(299), s.slice(3,9), s.indexOf('ab9'), s<t+'a', JSON.stringify(s).length, (s+s).length, typeof s,
           s.split('ab').length, s.at(-1), [...s.slice(0,3)].join('|'), String(s.length===t.length)].join()",
         "900,true,1,2,57,ab1ab2,27,true,902,1800,string,301,9,a|b|0,true");
    // deep chains (a long `+=` loop) are flattened without recursion
    assert_eq!(run("var s=''; for (var i=0;i<200000;i++) s+='x'; [s.length, s.charCodeAt(199999), s.lastIndexOf('x')].join()"), "200000,120,199999");
    both("var s=''; for (var i=0;i<3000;i++) s+='x'; [s.length, s.charCodeAt(2999), s.lastIndexOf('x')].join()", "3000,120,2999");
    // the parts of a rope stay alive across collections until it is flat
    both("var parts=[]; for (var k=0;k<50;k++) { var s='start'; for (var i=0;i<40;i++) { s=s+String.fromCharCode(97+i%26)+i; } parts.push(s); }
          var junk=[]; for (var i=0;i<2000;i++) junk.push({i:i, t:'v'+i});
          parts[49].slice(0,12)+','+parts[0].length+','+parts.every(p=>p===parts[0])", "starta0b1c2d,115,true");
    // a rope used as a property key, in a template, compared, hashed by a Set
    both("var k=''; for (var i=0;i<40;i++) k+='key'; var o={}; o[k]=1; var set=new Set([k, k+'']); [Object.keys(o)[0]===k, set.size, `${k}`.length, k.localeCompare(k), k in o].join()",
         "true,1,120,0,true");
}

#[test]
fn ropes_keep_the_heap_limit() {
    // doubling a string still runs into the heap limit
    let mut rt = Runtime::new(Limits { max_heap_bytes: 8 << 20, ..Limits::default() });
    let e = rt.eval("let s='x'.repeat(1000); for(;;) s = s + s;", "t.js").expect_err("must stop");
    assert!(e.kind == ErrorKind::OutOfMemory || e.message.contains("Invalid string length"), "{:?}", e);
    // many short-lived flattened ropes over one big string: collected, no error
    let mut rt = Runtime::new(Limits { max_heap_bytes: 16 << 20, ..Limits::default() });
    let v = rt.eval("const big='a'.repeat(1<<20); let n=0; for (let i=0;i<300;i++) { const r=big+'x'+i; n+=r.charCodeAt(r.length-1); } n", "t.js").unwrap();
    assert_eq!(rt.to_string_lossy(v), "15750");
    // the same ropes kept alive: their flat texts count against the limit
    let mut rt = Runtime::new(Limits { max_heap_bytes: 16 << 20, ..Limits::default() });
    let e = rt.eval("const big='a'.repeat(1<<20); const keep=[]; for (let i=0;i<300;i++) { const r=big+'x'+i; r.charCodeAt(5); keep.push(r); }", "t.js").expect_err("over the limit");
    assert_eq!(e.kind, ErrorKind::OutOfMemory, "{:?}", e);
}

#[test]
fn a_long_append_loop_does_not_keep_a_node_per_append() {
    let mut rt = Runtime::new(Limits { max_heap_bytes: 24 << 20, ..Limits::default() });
    let v = rt.eval("var s=''; for (var i=0;i<1000000;i++) s+=String.fromCharCode(97+i%26); s.length+','+s.charCodeAt(999999)", "t.js").unwrap();
    assert_eq!(rt.to_string_lossy(v), "1000000,110");
    rt.gc();
    assert!(rt.heap_bytes() < 6 << 20, "heap after collection: {}", rt.heap_bytes());
}

// ---- SPEED-3 step 4: two-entry inline caches ----

#[test]
fn two_entry_read_sites_follow_both_layouts_and_their_changes() {
    both("function g(o){ return o.x; } var a={x:'a'}, b={y:0,x:'b'}, r=[]; for (var i=0;i<20;i++) r.push(g(i&1?b:a));
          r=[r.slice(0,4).join('')]; delete a.x; a.x='A2'; b.x='B2'; r.push(g(a), g(b));
          Object.defineProperty(b,'x',{get(){ return 'getter'; }}); r.push(g(b), g(a));
          var c=Object.create({x:'proto'}); r.push(g(c), g(a)); var d={p:1,q:2,x:'d'}; r.push(g(d), g(c), g(a), g(b)); r.join()",
         "abab,A2,B2,getter,A2,proto,A2,d,proto,A2,getter");
    // receivers fused with the read (`this.x`, local `o.x`) use the same slots
    both("class P{ constructor(k){ if (k) this.pad=0; this.v=k; } get2(){ return this.v; } } var ps=[new P(0), new P(1)], s=0;
          for (var i=0;i<40;i++) s+=ps[i&1].get2(); Object.defineProperty(ps[1],'v',{value:100}); s+=ps[1].get2()+ps[0].get2(); s", "120");
}

#[test]
fn two_entry_write_sites_respect_attributes() {
    both("function w(o,v){ o.x=v; } var a={x:0}, b={y:0,x:0}; for (var i=0;i<20;i++) w(i&1?b:a,i);
          var r=[a.x,b.x]; Object.defineProperty(a,'x',{writable:false}); w(a,'no'); w(b,'yes'); r.push(a.x,b.x);
          Object.freeze(b); w(b,'frozen'); r.push(b.x); var c={z:1,y:0,x:0}; w(c,'c'); r.push(c.x);
          function sw(o,v){ 'use strict'; o.x=v; } var e={x:0}, f={q:0,x:0}; for (var i=0;i<20;i++) sw(i&1?e:f,i);
          Object.defineProperty(f,'x',{writable:false}); try { sw(f,1); r.push('no'); } catch(err) { r.push(err.name); } sw(e,'e'); r.push(e.x); r.join()",
         "18,19,18,yes,yes,c,TypeError,e");
}
