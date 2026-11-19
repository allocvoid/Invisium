//! JSFIX item 1, module code: contextual keywords as import / export names and bindings;
//! `await` and `yield` are reserved in modules (strict, top-level await).

use invisium_js::{Limits, Runtime};
use std::collections::HashMap;

/// Runs module `main.js` of `files`; the result is `out` or the error name.
fn run(files: &[(&str, &str)]) -> String {
    let mut rt = Runtime::new(Limits::default());
    rt.set_module_resolver(Box::new(|spec: &str, _r: &str| Some(format!("mem:/{}", spec.trim_start_matches("./")))));
    rt.eval("var out;", "setup.js").expect("setup");
    let files: HashMap<String, String> = files.iter().map(|(n, s)| (format!("mem:/{}", n), s.to_string())).collect();
    let mut todo = vec!["mem:/main.js".to_string()];
    while let Some(u) = todo.pop() {
        if rt.has_module(&u) {
            continue;
        }
        let Some(src) = files.get(&u) else { continue };
        match rt.add_module(&u, src) {
            Ok(more) => todo.extend(more),
            Err(e) => return e.name,
        }
    }
    if let Err(e) = rt.run_module("mem:/main.js").and_then(|_| rt.run_jobs().map(|_| invisium_js::Value::Undefined)) {
        return e.name;
    }
    match rt.eval("String(out)", "read.js") {
        Ok(v) => rt.to_string_lossy(v),
        Err(e) => e.name,
    }
}

const SE: &str = "SyntaxError";

#[test]
fn contextual_names_in_import_and_export() {
    let a = "export let of = 1; export const async = 2; export function get() { return 3 } export class set { } export { of as from, async as as, get as target }; export default 9;";
    let cases: &[(&str, &str)] = &[
        ("import { of, async, get, set } from './a.js'; out = [of, async, get(), typeof set].join();", "1,2,3,function"),
        ("import { from, as, target } from './a.js'; out = [from, as, target()].join();", "1,2,3"),
        ("import of from './a.js'; out = of;", "9"),
        ("import async from './a.js'; out = async;", "9"),
        ("import { of as async, async as of } from './a.js'; out = [async, of].join();", "1,2"),
        ("import * as of from './a.js'; out = of.of;", "1"),
        ("import of, { async } from './a.js'; out = of + async;", "11"),
        ("import { default as of } from './a.js'; out = of;", "9"),
        ("import { of } from './a.js'; export { of }; export { of as async, of as from }; out = of;", "1"),
        ("export let of = 1; export var async = 2, get = 3; out = of + async + get;", "6"),
        ("let\nof = 4; export { of }; out = of;", "4"),
        ("export { x as of, x as yield, x as await, x as class } ; var x = 1; out = x;", "1"),
        ("var of = 1, async = 2, get = 3, set = 4, from = 5, as = 6, target = 7, meta = 8, accessor = 9, using = 10; out = [of, async, get, set, from, as, target, meta, accessor, using].join();", "1,2,3,4,5,6,7,8,9,10"),
        ("var f = async => async + 1; out = f(1);", "2"),
        ("for (let of of [1, 2]) out = of;", "2"),
        ("out = import.meta === undefined ? 'x' : typeof import.meta;", "object"),
        ("out = typeof new.target;", SE),
        // reserved in modules
        ("var await = 1;", SE),
        ("let await = 1;", SE),
        ("function await() {}", SE),
        ("var yield = 1;", SE),
        ("var let = 1;", SE),
        ("var static = 1;", SE),
        ("import { await } from './a.js';", SE),
        ("import { yield } from './a.js';", SE),
        ("import await from './a.js';", SE),
        ("import { of as await } from './a.js';", SE),
        ("var x = 1; export { await };", SE),
        ("function f() { var await; }", SE),
        ("let let = 1;", SE),
    ];
    let mut failed = 0;
    for (src, want) in cases {
        let got = run(&[("a.js", a), ("main.js", src)]);
        if got != *want {
            failed += 1;
            eprintln!("FAIL: {:?}\n   want: {:?}\n    got: {:?}", src, want, got);
        }
    }
    assert_eq!(failed, 0);
}
