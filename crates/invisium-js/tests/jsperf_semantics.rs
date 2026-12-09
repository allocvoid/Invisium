//! JSPERF: the semantic corners the JSPERF speed-ups touch (for-in key collection, own-key
//! order, small index keys, number and punctuator lexing, the parser's one-token lookahead,
//! syntax trees freed after the compile result is handed back). Each case is (source,
//! expected); `out` is read after the job queue is drained. An uncaught error renders as
//! `<ErrorName>!`.

use invisium_js::{Limits, Runtime};

fn run(src: &str) -> String {
    let mut rt = Runtime::new(Limits::default());
    let fail = |e: invisium_js::JsError| format!("{}!", if e.name.is_empty() { "Thrown".to_string() } else { e.name });
    if let Err(e) = rt.eval(src, "case.js") {
        return fail(e);
    }
    if let Err(e) = rt.run_jobs() {
        return fail(e);
    }
    match rt.eval("String(typeof out === 'function' ? out() : out)", "read.js") {
        Ok(v) => rt.to_string_lossy(v),
        Err(e) => fail(e),
    }
}

fn check(cases: &[(&str, &str)]) {
    let mut failed = Vec::new();
    for (src, want) in cases {
        let got = run(src);
        if got != *want {
            failed.push(format!("{src}\n  want {want}\n  got  {got}"));
        }
    }
    assert!(failed.is_empty(), "{} of {} failed:\n{}", failed.len(), cases.len(), failed.join("\n"));
}

#[test]
fn for_in_keys() {
    check(&[
        // keys added to Object.prototype later are seen (it is not skipped when it has some)
        ("var o={a:1}; Object.prototype.zz=2; var r=[]; for(var k in o) r.push(k); delete Object.prototype.zz; var out=r.join()", "a,zz"),
        ("Object.defineProperty(Object.prototype,'hid',{value:1,enumerable:false,configurable:true}); var r=[]; for(var k in {b:1}) r.push(k); delete Object.prototype.hid; var out=r.join()", "b"),
        // a null-prototype object at the end of the chain gives its keys
        ("var p=Object.create(null); p.x=1; p.y=2; var o=Object.create(p); o.a=0; var r=[]; for(var k in o) r.push(k); var out=r.join()", "a,x,y"),
        ("var p=Object.create(null); var r=[]; for(var k in p) r.push(k); var out=r.length", "0"),
        // a non-enumerable own key shadows an enumerable inherited one
        ("var p={s:1,t:2}; var o=Object.create(p); Object.defineProperty(o,'s',{value:3,enumerable:false}); var r=[]; for(var k in o) r.push(k); var out=r.join()", "t"),
        // duplicates across the chain are listed once, integer keys first
        ("var p={b:1,2:1,a:1}; var o=Object.create(p); o.a=2; o[1]=0; var r=[]; for(var k in o) r.push(k); var out=r.join()", "1,a,2,b"),
        // a proxy on the chain is still asked
        ("var log=[]; var px=new Proxy({q:1},{ownKeys(t){ log.push('keys'); return Reflect.ownKeys(t); }}); var o=Object.create(px); o.m=1; var r=[]; for(var k in o) r.push(k); var out=r.join()+'|'+log.join()", "m,q|keys"),
        // keys deleted during the loop are skipped, added ones are not visited
        ("var o={a:1,b:2,c:3}; var r=[]; for(var k in o){ r.push(k); delete o.b; o.d=4; } var out=r.join()", "a,c"),
        ("var r=[]; for(var k in 'ab') r.push(k); for(var k in [7,8]) r.push(k); var out=r.join()", "0,1,0,1"),
        ("var r=[]; for(var k in null) r.push(k); for(var k in undefined) r.push(k); var out=r.length", "0"),
    ]);
}

#[test]
fn own_key_order_and_index_keys() {
    check(&[
        ("var o={b:1,a:2}; o[10]=0; o[2]=0; o[Symbol.iterator]=0; o.c=3; var out=Object.keys(o).join()+'|'+Reflect.ownKeys(o).length", "2,10,b,a,c|6"),
        ("var o={}; o[1023]=1; o[1024]=2; o[0]=3; o[4294967294]=4; o[4294967295]=5; var out=Object.keys(o).join()", "0,1023,1024,4294967294,4294967295"),
        ("var o={}; o[-0]=1; o[1.5]=2; var out=Object.keys(o).join()+'|'+o['0']+o[0]", "0,1.5|11"),
        ("function f(a,b){ return Object.keys(arguments).join()+'|'+arguments.length+'|'+arguments[1]; } var out=f(5,6,7)", "0,1,2|3|6"),
        ("function f(a){ arguments[0]=9; return a; } var out=f(1)", "9"),
        ("function f(a){ 'use strict'; arguments[0]=9; return a; } var out=f(1)", "1"),
        ("var a=[1,,3]; a.x=1; var out=Object.keys(a).join()+'|'+Object.getOwnPropertyNames(a).join()", "0,2,x|0,2,length,x"),
        ("var out=Object.getOwnPropertyNames('hi').join()", "0,1,length"),
        ("var o={a:1}; Object.defineProperty(o,'h',{value:1,enumerable:false}); var out=Object.keys(o).join()+'|'+Object.getOwnPropertyNames(o).join()", "a|a,h"),
        ("class C{ #p=1; q=2; } var out=Reflect.ownKeys(new C()).join()", "q"),
    ]);
}

#[test]
fn number_and_punctuator_lexing() {
    check(&[
        ("var out=[0, 7, 10, 123456789012345, 1234567890123456, 12345678901234567, 9007199254740993].join()", "0,7,10,123456789012345,1234567890123456,12345678901234568,9007199254740992"),
        ("var out=[1e3, 1.5, 5..toString(), .5, 1_000, 0x1F, 0o17, 0b11, 1E-2].join()", "1000,1.5,5,0.5,1000,31,15,3,0.01"),
        ("var out=String(010)+','+String(08)+','+String(09.5)", "8,8,9.5"),
        ("var out=typeof 12n+(12n+1n)", "bigint13"),
        ("3in []", "SyntaxError!"),
        ("1_", "SyntaxError!"),
        ("var out=1\u{00e9}", "SyntaxError!"),
        ("'use strict'; var out=010", "SyntaxError!"),
        ("var a=[1,2]; var o={k:(a[0]),m:[a[1]]}; var out=''+(o.k+o.m[0])+(~1)+(true?1:2)", "3-21"),
        ("var x=4, g=2; var out=x/g/1+','+'a/b'.split(/\\//).length", "2,2"),
    ]);
}

#[test]
fn parser_lookahead() {
    check(&[
        ("var out=(x => x*2)(3)+[1,2].map(y=>y+1).join()", "62,3"),
        ("var out=0; a: for(var i=0;i<3;i++){ for(;;){ out++; continue a; } }", "3"),
        ("var a=6, b=2, g=3; var out=a\n/b/g", "1"),
        ("var out; async function f(){ return 1; } f().then(v=>{ out=v; })", "1"),
        ("var async=5; var out=async", "5"),
        ("var out; var f=async x=>x+1; f(1).then(v=>{ out=v; })", "2"),
        ("let [p,q]=[1,2]; var out=p+q", "3"),
        ("var let_=1; var o={get:1,set:2,static:3}; var out=o.get+o.set+o.static", "6"),
        ("var out=(function(){ yield: 1; return typeof yield; })()", "undefined"),
        ("class K{ static m(){ return 1; } get g(){ return 2; } } var out=K.m()+new K().g", "3"),
        ("var f=x =>\n x+1; var out=f(1)", "2"),
        ("var x; x\n=> 1", "SyntaxError!"),
    ]);
}

#[test]
fn compiles_back_to_back_after_the_tree_is_freed_later() {
    // the syntax tree of each compile is freed on the helper after the result was handed back;
    // compiles that follow at once, eval and Function included, are unaffected
    let mut rt = Runtime::new(Limits::default());
    let big: String = (0..2000).map(|i| format!("function f{i}(a){{ return a+{i}; }}\n")).collect();
    for round in 0..5 {
        rt.eval(&big, "big.js").expect("compiles");
        let v = rt.eval(&format!("f1999({round}) + eval('f1(1)') + Function('return 2')()"), "use.js").expect("runs");
        assert_eq!(rt.to_string_lossy(v), format!("{}", 1999 + round + 2 + 2));
    }
    assert!(rt.eval("function (", "bad.js").is_err());
    let v = rt.eval("f0(0)", "after.js").expect("runs");
    assert_eq!(rt.to_string_lossy(v), "0");
}
