//! Nesting so deep that a recursive walk would overflow the Rust stack (which ends the whole
//! browser, it is not a panic): 100,000 nested elements built by script, each kind of
//! container, laid out and painted on a thread with the stack a real page thread has.

use super::tests::T;

/// The stack of a page thread (`invisbrowser/src/pagethread.rs`, `PAGE_STACK`; workers use
/// the same size).
const PAGE_STACK: usize = 32 << 20;
const DEPTH: usize = 100_000;

/// Build the page with `script` in a thread of a page thread's stack size; it must log the
/// leaf's existence. Returns the console lines.
fn deep(script: &'static str) -> Vec<String> {
    deep_in(script, PAGE_STACK)
}

fn deep_in(script: &'static str, stack: usize) -> Vec<String> {
    std::thread::Builder::new()
        .stack_size(stack)
        .spawn(move || {
            let html = format!("<body style='margin:0'><script>var N={DEPTH};{script}</script>");
            let mut t = T::new(&html);
            // the deep tree is laid out and painted, and asking for geometry lays out again
            t.p.eval("var leaf=document.getElementById('leaf'); console.log(!!leaf, typeof leaf.getBoundingClientRect().top, document.body.scrollHeight >= 0);");
            t.step(0.0);
            t.p.invalidate();
            t.step(0.0);
            let _ = t.p.click(5.0, 5.0, false);
            t.log.clone()
        })
        .unwrap()
        .join()
        .expect("no stack overflow")
}

/// Nest N elements with `style` by script, innermost first (appending to a parent that is
/// itself deep costs a walk over its ancestors in every engine; built from the inside out it
/// is linear, and the result is the same tree).
fn by_script(style: &'static str) -> &'static str {
    // (leaked once per test: the script is a `'static` string)
    Box::leak(
        format!(
            "var t=document.createElement('{0}');t.id='leaf';t.textContent='leaf';var c=t;for(var i=0;i<N;i++){{var d=document.createElement('{0}');d.style.cssText='{1}';d.appendChild(c);c=d;}}document.body.appendChild(c);",
            if style.starts_with("inline") { "span" } else { "div" },
            style
        )
        .into_boxed_str(),
    )
}

fn check(log: Vec<String>) {
    assert!(log.iter().any(|l| l == "log: true number true"), "{log:?}");
    assert!(!log.iter().any(|l| l.starts_with("error")), "{log:?}");
}

#[test]
fn hundred_thousand_nested_blocks_built_by_script() {
    check(deep(by_script("")));
}

#[test]
fn hundred_thousand_nested_through_inner_html() {
    check(deep("document.body.innerHTML='<div>'.repeat(N)+'<span id=leaf>leaf</span>';"));
}

#[test]
fn hundred_thousand_nested_flex() {
    check(deep(by_script("display:flex")));
}

#[test]
fn hundred_thousand_nested_grid() {
    check(deep(by_script("display:grid")));
}

#[test]
fn hundred_thousand_nested_tables() {
    // each level a table inside the previous one's anonymous row and cell
    check(deep(by_script("display:table")));
}

#[test]
fn hundred_thousand_nested_inline() {
    check(deep(by_script("inline")));
}

#[test]
fn hundred_thousand_nested_floats() {
    check(deep(by_script("float:left")));
}

#[test]
fn hundred_thousand_nested_positioned_and_scrolling() {
    check(deep(by_script("position:absolute;overflow:auto")));
}

#[test]
fn the_worst_kind_fits_in_a_quarter_of_the_layout_stack() {
    // scripts may hold 16 of a page thread's 32 MB when they force a layout: the deepest
    // tree layout accepts (nested tables, three boxes per element) needs well under 4 MB
    check(deep_in(by_script("display:table"), 4 << 20));
    check(deep_in(by_script("display:flex;position:relative;overflow:auto"), 4 << 20));
}

#[test]
fn content_past_the_depth_limit_gets_no_box() {
    let log = std::thread::Builder::new()
        .stack_size(PAGE_STACK)
        .spawn(|| {
            let t = T::new(
                "<body style='margin:0'><script>var c=document.createElement('div');c.id='leaf';c.textContent='x';\
                 for(var i=0;i<3000;i++){var d=document.createElement('div');d.appendChild(c);c=d;}\
                 var s=document.createElement('div');s.textContent='y';document.body.appendChild(s);document.body.appendChild(c);\
                 console.log(document.getElementById('leaf').getBoundingClientRect().height, s.getBoundingClientRect().height > 0);</script>",
            );
            t.log.clone()
        })
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(log, vec!["log: 0 true"]);
}

