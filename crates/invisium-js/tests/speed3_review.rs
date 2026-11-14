//! Fixes from the review of SPEED-3: the setter side list, the iteration protocol seen by
//! the array shortcuts, `length` redefinition, and tests the review found missing.

use invisium_js::{Limits, Runtime};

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

// ---- 2: the setter side list stays bounded ----

#[test]
fn accessor_data_cycles_keep_the_setter_list_bounded() {
    let mut rt = Runtime::new(Limits::default());
    let cycle = "for (let i = 0; i < N; i++) { Object.defineProperty(o, 'x', { get(){}, set(v){}, configurable: true }); Object.defineProperty(o, 'x', { value: 1, configurable: true }); }";
    rt.eval(&format!("const o = {{}}; var N = 10; {}", cycle), "t.js").unwrap();
    rt.gc();
    let before = rt.heap_bytes();
    let v = rt.eval(&format!("N = 1000000; {} Object.defineProperty(o, 'y', {{ get(){{ return 'y'; }}, configurable: true }}); [o.x, o.y].join()", cycle), "t.js").unwrap();
    assert_eq!(rt.to_string_lossy(v), "1,y");
    rt.gc();
    let after = rt.heap_bytes();
    // (an unbounded list: 16 bytes a cycle, 16 MB; the object table's high-water mark from
    // the garbage of the loop is ~0.1 MB)
    assert!(after < before + (1 << 20), "heap grew from {} to {} bytes", before, after);
    // accessors and data properties mixed, removed and re-added, keep their setters straight
    both("const o = {}; const log = []; for (let i = 0; i < 50; i++) { const k = 'k' + (i % 7);
          Object.defineProperty(o, k, { get(){ return k; }, set(v){ log.push(k + v); }, configurable: true, enumerable: true });
          if (i % 3 === 0) Object.defineProperty(o, k, { value: i, writable: true, configurable: true });
          if (i % 5 === 0) delete o['k' + ((i + 1) % 7)]; }
          const before = Object.keys(o).map(k => k + '=' + o[k]).join();
          for (const k of Object.keys(o)) o[k] = '!'; [before, Object.keys(o).map(k => k + '=' + o[k]).join(), log.join()].join(' | ')",
         "k2=k2,k0=k0,k5=k5,k3=45,k1=k1,k6=48,k4=k4 | k2=k2,k0=k0,k5=k5,k3=!,k1=k1,k6=!,k4=k4 | k2!,k0!,k5!,k1!,k4!");
}

// ---- 3: the array shortcuts see the iteration protocol script can see ----

/// Warms the for-of, destructuring, rest and spread sites over arrays (in a function that
/// runs again after the protocol changed).
const WARM: &str = "function warm(){ var s=0; for (var i=0;i<50;i++){ for (const x of [1,2,3]) s+=x; const [p,q]=[i,1]; s+=p+q; s+=[...[1,2]].length; var [r,...t]=[1,2,3]; s+=t.length; } return s; } var w0=warm(); ";

fn cold_and_warm(src: &str, want: &str) {
    both(src, want);
    both(&format!("{}{}", WARM, src), want);
}

#[test]
fn array_shortcuts_call_a_replaced_next() {
    cold_and_warm("const AIP = Object.getPrototypeOf([][Symbol.iterator]()), o = AIP.next; let n = 0; AIP.next = function(){ n++; return o.call(this) }; for (const x of [1,2,3]); const [a] = [1]; [...[1,2]]; n", "8");
    both(&format!("{}{}", WARM, "const AIP = Object.getPrototypeOf([][Symbol.iterator]()), o = AIP.next; let n = 0; AIP.next = function(){ n++; return o.call(this) }; var w1=warm(); [n, w0===w1, Math.max(...[4,5]), [...new Set([...[1,2],2])].join(':')].join()"), "650,true,5,1:2");
    cold_and_warm("const AIP = Object.getPrototypeOf([][Symbol.iterator]()); AIP.next = () => ({done:true}); [[...[1,2]].length, Array.from([1,2]).length, (([a,b]) => String(a)+b)([1,2])].join()", "0,0,undefinedundefined");
}

#[test]
fn array_shortcuts_respect_an_iterators_own_next_and_prototype() {
    cold_and_warm("const it = [1,2][Symbol.iterator](); it.next = () => ({done:true}); for (const x of it) throw 1; const it2=[3,4].values(); const r=[]; for (const x of it2) r.push(x); r.push([...[5,6]].length); r.join()", "3,4,2");
    cold_and_warm("var it=[1,2,3].values(); Object.setPrototypeOf(it, { next(){ return {done:false, value:'p'}; }, [Symbol.iterator](){ return this; } }); var r=[]; for (const x of it) { r.push(x); if (r.length>2) break; } r.join()", "p,p,p");
}

#[test]
fn array_shortcuts_close_through_an_inherited_return() {
    cold_and_warm("var leak, calls=0; Object.prototype.return = function(){ leak = this; calls++; return {}; }; const [a] = [1,2]; const n=leak.next(); const [b,c,d]=[1,2]; for (const x of [7,8]) break; delete Object.prototype.return; [a, n.value, n.done, calls, Object.prototype.toString.call(leak)].join()", "1,2,false,2,[object Array Iterator]");
    cold_and_warm("var log=[]; Object.defineProperty(Object.prototype,'return',{get(){ log.push('get'); return undefined; }, configurable:true}); const [a]=[1,2]; delete Object.prototype.return; [a, log.join()].join()", "1,get");
    cold_and_warm("const IP = Object.getPrototypeOf(Object.getPrototypeOf([][Symbol.iterator]())); var cnt=0; IP.return = function(){ cnt++; return {}; }; const [a]=[1,2]; for (const x of [1,2]) break; [...[1,2]]; cnt", "2");
    cold_and_warm("const AIP = Object.getPrototypeOf([][Symbol.iterator]()); Object.setPrototypeOf(AIP, { return(){ k++; return {}; }, __proto__: Object.getPrototypeOf(AIP) }); var k=0; const [a]=[1,2]; k", "1");
}

// ---- 5: tests the review found missing ----

#[test]
fn array_iteration_without_array_prototype_symbol_iterator() {
    cold_and_warm("var saved=Array.prototype[Symbol.iterator]; delete Array.prototype[Symbol.iterator]; var r=[]; try { for (const x of [1]) r.push(x); } catch (e) { r.push(e.constructor.name); } try { const [a]=[1]; } catch (e) { r.push(e.constructor.name); } try { [...[1]]; } catch (e) { r.push(e.constructor.name); } try { Math.max(...[1]); } catch (e) { r.push(e.constructor.name); } try { new Set([1]); } catch (e) { r.push(e.constructor.name); } r.push(Array.from([1,2]).length); Array.prototype[Symbol.iterator]=saved; r.push([...[1,2]].length); r.join()", "TypeError,TypeError,TypeError,TypeError,TypeError,2,2");
}

// ---- 4: redefining an array's `length` ----

#[test]
fn array_length_redefinition_keeps_read_only() {
    both("var r=[]; try { Object.defineProperty(Object.freeze([]), 'length', {writable: true}); r.push('no'); } catch (e) { r.push(e.name); }
          var b=[1,2,3]; Object.defineProperty(b,'length',{writable:false}); try { Object.defineProperty(b,'length',{writable:true}); r.push('no'); } catch (e) { r.push(e.name); }
          r.push(Reflect.defineProperty(b,'length',{writable:true}), Reflect.defineProperty(b,'length',{value:3}), Reflect.defineProperty(b,'length',{writable:false}));
          var a=[1,2,3]; Object.defineProperty(a,1,{value:2,configurable:false}); try { Object.defineProperty(a,'length',{value:0, writable:false}); r.push('no'); } catch (e) { r.push(e.name); }
          r.push(a.length, Object.getOwnPropertyDescriptor(a,'length').writable, a.join(':')); a.length=5; r.push(a.length); try { a.push(9); r.push('no'); } catch (e) { r.push(e.name); }
          var c=[1,2]; r.push(Reflect.defineProperty(c,'length',{value:1,writable:false}), c.length, Object.getOwnPropertyDescriptor(c,'length').writable);
          r.join()",
         "TypeError,TypeError,false,true,true,TypeError,2,false,1:2,2,TypeError,true,1,false");
}

#[test]
fn destructuring_defaults_that_throw_yield_or_await() {
    // the pattern's internal iterator is never seen again, and its slot reused safely
    both("var r=[]; for (var i=0;i<100;i++){ try { const [a = (()=>{ throw i; })(), b] = [undefined, i]; r.push('no'); } catch (e) { r.push(e); } finally { const [x,y]=[i,i+1]; r.push(x+y); } }
          var junk=[]; for (var j=0;j<300;j++) { const [p,q]=[{j},[j]]; junk.push(p.j+q[0]); } [r.length, r[0], r[1], r[198], r[199], junk[299]].join()",
         "200,0,1,99,199,598");
    both("function f(v){ try { const [[a = v.x.y], b] = [[undefined], 2]; return a+b; } catch (e) { return e.constructor.name; } finally { const [z] = [0]; } }
          var r=[]; for (var i=0;i<50;i++) r.push(f(i&1 ? {x:{y:i}} : {})); r.slice(0,4).join()",
         "TypeError,3,TypeError,5");
    both("function* g(k){ var log=[]; try { const [a = yield 'need'+k, b, ...c] = [undefined, k, k+1, k+2]; yield a+b+c.length; } finally { log.push('fin'); } return log.join(); }
          var gs=[]; for (var i=0;i<20;i++) { const it=g(i); it.next(); gs.push(it); }
          var out=[]; for (var i=0;i<20;i++) { const [u,v]=[i,i]; out.push(gs[i].next(u+v).value); } out.push(gs[3].return('r').value);
          var it2=g(9); it2.next(); out.push((function(){ try { it2.throw(new Error('t')); } catch(e) { return e.message; } })()); out.join()",
         "2,5,8,11,14,17,20,23,26,29,32,35,38,41,44,47,50,53,56,59,r,t");
    for stress in [0, 7] {
        let mut rt = Runtime::new(Limits::default());
        rt.set_gc_stress(stress);
        rt.eval("var R; (async function(){ const r=[]; async function f(k){ try { const [a = await Promise.resolve(k), b, ...c] = [undefined, k, 1, 2]; if (k===3) throw new Error('late'); return a+b+c.length; } catch (e) { return e.message; } finally { const [z]=[k]; r.push('f'+z); } }
                 const ps=[]; for (let i=0;i<6;i++) ps.push(f(i)); for (let i=0;i<50;i++) { const [x,y]=[i,[i]]; } const vs = await Promise.all(ps); R = vs.join() + '|' + r.join(); })();", "t.js").unwrap();
        rt.run_jobs().unwrap();
        let v = rt.eval("R", "t.js").unwrap();
        assert_eq!(rt.to_string_lossy(v), "2,4,6,late,10,12|f0,f1,f2,f3,f4,f5", "stress {}", stress);
    }
}

#[test]
fn destructuring_inside_native_callbacks() {
    both("var acc=[]; for (var i=0;i<30;i++) { var r=[[3,1],[1,2],[2,0]].sort(([a],[b]) => a-b).map(([x,...y]) => x+':'+y.length); var s=[[1,2],[3,4]].reduce((acc,[a,b]) => acc+a*b, 0);
          var t=Array.from([[1,2]], ([a,b]) => a-b); var u=JSON.parse('[[5,6]]', function(k,v){ if (k==='0' && Array.isArray(v)) { const [p,q]=v; return p*q; } return v; });
          var w=[]; new Map([[1,2],[3,4]]).forEach((v,k) => { const [x=k,y=v]=[]; w.push(x+y); });
          acc.push([[[1,2],[3,4]].map(([a,b]) => a+b).join(), r.join(), s, t[0], u[0], w.join()].join(' ')); } acc[0]+'|'+acc.every(x=>x===acc[0])",
         "3,7 1:1,2:1,3:1 14 -1 30 3,7|true");
}

/// An array with an accessor at 1 (enumerable) and a hidden data value at 3: both live in the
/// property map, their element slots holes.
const MK: &str = "function mk(){ var a=[1,2,3,4,5]; var n=0; Object.defineProperty(a,1,{get(){ n++; return 'G'; }, set(v){ a.setlog.push(v); }, enumerable:true, configurable:true}); Object.defineProperty(a,3,{value:'H', writable:true, enumerable:false, configurable:true}); a.setlog=[]; a.reads=()=>n; return a; } ";

#[test]
fn arrays_with_index_attributes_through_builtins() {
    let cases = [
        ("var a=mk(); var removed=a.splice(1,2,'x'); [removed.join(':'), a.join(':'), a.length, a.setlog.join(':'), Object.keys(a).join(':')].join(' ')", "G:3 1:G:H:5 4 x 0:1:2:setlog:reads"),
        ("var a=mk(); var b=a.splice(0,0,'z'); [a.join(':'), a.setlog.join(':'), a.length].join(' ')", "z:G:G:3:H:5 1 6"),
        ("var a=mk(); a.sort((x,y)=> String(y).localeCompare(String(x))); [a.join(':'), a.setlog.join(':'), Object.keys(a).join(':')].join(' ')", "H:G:5:3:1 G 0:1:2:4:setlog:reads"),
        ("var a=mk(); var c=[0].concat(a,[9]); [c.join(':'), c.length, Object.keys(c).length, typeof Object.getOwnPropertyDescriptor(c,2).get, a.reads()].join(' ')", "0:1:G:3:H:5:9 7 7 undefined 1"),
        ("var a=mk(); var f=[[0],a,[[7]]].flat(); var f2=[a].flat(); [f.join(':'), f.length, f2.join(':'), a.reads()].join(' ')", "0:1:G:3:H:5:7 7 1:G:3:H:5 2"),
        ("var a=mk(); var o=Object.assign({}, a); var t=Object.assign([9,9,9,9,9,9], a); [Object.keys(o).join(':'), o[1], o[3], t.join(':'), a.setlog.length].join(' ')", "0:1:2:4:setlog:reads G  1:G:3:9:5:9 0"),
    ];
    for (src, want) in cases {
        both(&format!("{}{}", MK, src), want);
    }
    both("var n=0; var a=[1,2,3,4,5]; Object.defineProperty(a,1,{get(){ n++; return 'G'; }, enumerable:true, configurable:true}); Object.defineProperty(a,3,{value:'H', writable:false, enumerable:false, configurable:true});
          Object.defineProperty(a,4,{value:{k:5}, writable:false, enumerable:true, configurable:false}); var s=structuredClone(a);
          [Array.isArray(s), s.join(':'), Object.keys(s).join(':'), typeof Object.getOwnPropertyDescriptor(s,1).get, Object.getOwnPropertyDescriptor(s,4).writable, s[4].k, s[4]!==a[4], s.length, n].join(' ')",
         "true 1:G:3::[object Object] 0:1:2:4 undefined true 5 true 5 1");
    both("var a=[1,2,3]; Object.defineProperty(a,1,{value:'R', writable:false, enumerable:true, configurable:true}); var r=[]; try { a.splice(0,1); r.push('no'); } catch(e) { r.push(e.name); } r.push(a.join(':'));
          var b=[3,1,2]; Object.defineProperty(b,0,{value:3, writable:false, enumerable:true, configurable:false}); try { b.sort(); r.push('no'); } catch(e) { r.push(e.name); } r.push(b.join(':')); r.join(' ')",
         "TypeError R:R:3 TypeError 3:1:2");
}

#[test]
fn a_million_node_right_deep_rope_chain() {
    assert_eq!(
        run("var s=''; for (var i=0;i<1000000;i++) s=String.fromCharCode(97+i%26)+s; var t=s+'!'; [s.length, s.charCodeAt(0), s.charCodeAt(999999), s.indexOf('zyx'), t.slice(-3), s===t.slice(0,-1)].join()"),
        "1000000,110,97,14,ba!,true"
    );
}
