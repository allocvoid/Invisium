//! JSPERF: what DOM calls from script cost (the glue between the script engine and the
//! document). Ignored by default:
//!   cargo test -p invisium --release --lib jsperf_dom -- --ignored --nocapture
//! Each case is timed by the page itself with `performance.now()`; the best of three pages
//! counts. The non-ignored test runs the cases once at a small size and checks the results.

use crate::script::tests::T;

/// (name, script body using `N` and `root`, the value it leaves in `r`).
const CASES: &[(&str, &str)] = &[
    ("create_append", "for (var i = 0; i < N; i++) { var e = document.createElement('div'); e.className = 'c' + (i & 7); root.appendChild(e); } r = root.children.length;"),
    ("set_get_attr", "var e = root.firstElementChild; for (var i = 0; i < N; i++) { e.setAttribute('data-k', 'v' + (i & 15)); r += e.getAttribute('data-k').length; }"),
    ("style_write_read", "var e = root.firstElementChild; for (var i = 0; i < N; i++) { e.style.width = (i & 63) + 'px'; r += e.style.width.length; }"),
    ("query_children", "for (var i = 0; i < N / 100; i++) { r += root.querySelectorAll('.c3').length + root.children.length; }"),
    ("text_content", "var e = root.firstElementChild; for (var i = 0; i < N; i++) { e.textContent = 't' + i; r += e.textContent.length; }"),
    ("listeners_dispatch", "var e = root.firstElementChild; var h = function () { r++; }; for (var i = 0; i < N / 10; i++) { e.addEventListener('x', h); e.dispatchEvent(new Event('x')); e.removeEventListener('x', h); }"),
];

/// Runs every case at size `n` on a fresh page; (name, ms, r) per case.
fn run_page(n: u32) -> Vec<(String, f64, String)> {
    let mut src = format!("<div id=root></div><script>var N = {n}, root = document.getElementById('root');\n");
    for (name, body) in CASES {
        src.push_str(&format!(
            "(function () {{ var r = 0; var t = performance.now(); {body} console.log('{name} ' + (performance.now() - t).toFixed(1) + ' ' + r); }})();\n"
        ));
    }
    src.push_str("</script>");
    let t = T::new(&src);
    assert!(t.errors().is_empty(), "{:?}", t.errors());
    t.logs()
        .iter()
        .filter_map(|l| {
            let mut p = l.split(' ');
            Some((p.next()?.to_string(), p.next()?.parse().ok()?, p.next()?.to_string()))
        })
        .collect()
}

#[test]
#[ignore]
fn jsperf_dom_bench() {
    let mut best: Vec<(String, f64)> = Vec::new();
    for _ in 0..3 {
        for (name, ms, _) in run_page(5000) {
            match best.iter_mut().find(|b| b.0 == name) {
                Some(b) => b.1 = b.1.min(ms),
                None => best.push((name, ms)),
            }
        }
    }
    for (name, ms) in best {
        println!("{name:<20} {ms:>8.1} ms  ({:.2} us per op)", ms * 1000.0 / 5000.0);
    }
}

#[test]
fn jsperf_dom_cases_run() {
    let rows = run_page(100);
    let got: Vec<(&str, &str)> = rows.iter().map(|(n, _, r)| (n.as_str(), r.as_str())).collect();
    assert_eq!(
        got,
        vec![("create_append", "100"), ("set_get_attr", "236"), ("style_write_read", "380"), ("query_children", "113"), ("text_content", "290"), ("listeners_dispatch", "10")]
    );
}
