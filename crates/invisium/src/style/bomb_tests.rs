//! Hostile stylesheets that must stay cheap: `var()` expansion bombs, deep CSS nesting,
//! `&` multipliers and nested `:has()`. Each test finishes fast and allocates little.

use super::*;
use crate::html;

fn styles(html_src: &str, css: &str) -> (Document, StyleStore) {
    let doc = html::parse(html_src, false);
    let mut stylist = Stylist::new();
    let resolve = |u: &str| Some(u.to_string());
    stylist.add_sheet(Rc::new(parse_stylesheet(css, Origin::Author, &resolve)), MediaQueryList::default());
    let input = StyleInput {
        doc: &doc,
        env: MediaEnv { width: 1000.0, height: 800.0, dark: false },
        hover: &[],
        active: &[],
        focus: NO_NODE,
        target: NO_NODE,
        resolve: &resolve,
        scripting: false,
        animated: None,
    };
    let store = stylist.compute(&input);
    (doc, store)
}

fn longest_var(vars: &Option<Rc<VarMap>>) -> usize {
    let mut m = vars.as_deref();
    let mut longest = 0;
    while let Some(cur) = m {
        for (_, v) in &cur.own {
            longest = longest.max(v.len());
        }
        m = cur.parent.as_deref();
    }
    longest
}

#[test]
fn var_doubling_chain_in_one_element_is_invalid() {
    let mut css = format!(".x {{ --a0: {};", "a".repeat(1024));
    for n in 1..=24 {
        css.push_str(&format!(" --a{n}: var(--a{p}) var(--a{p});", p = n - 1));
    }
    css.push_str(" width: var(--a24); font-family: var(--a24) }");
    let (doc, st) = styles("<div id=x class=x></div>", &css);
    let x = st.get(doc.element_by_id("x")).unwrap();
    assert_eq!(x.width, Size::Auto);
    assert!(longest_var(&x.vars) <= MAX_VAR_VALUE_LEN);
}

#[test]
fn var_doubling_chain_across_forty_nested_elements_stays_capped() {
    let mut css = format!("#d0 {{ --a0: {} }}", "a".repeat(1024));
    let mut html_src = String::new();
    for n in 1..40 {
        css.push_str(&format!(" #d{n} {{ --a{n}: var(--a{p}) var(--a{p}) }}", p = n - 1));
    }
    css.push_str(" #d39 { width: var(--a39) }");
    for n in 0..40 {
        html_src.push_str(&format!("<div id=d{n}>"));
    }
    let (doc, st) = styles(&html_src, &css);
    for n in 0..40 {
        let d = st.get(doc.element_by_id(&format!("d{n}"))).unwrap();
        assert!(longest_var(&d.vars) <= MAX_VAR_VALUE_LEN, "level {n}");
    }
    let last = st.get(doc.element_by_id("d39")).unwrap();
    assert_eq!(last.width, Size::Auto);
}

#[test]
fn a_normal_var_chain_twenty_deep_and_a_large_custom_property_still_work() {
    let mut css = String::from(".x { --v0: 7px;");
    for n in 1..=20 {
        css.push_str(&format!(" --v{n}: var(--v{p});", p = n - 1));
    }
    css.push_str(&format!(" --big: {}; width: var(--v20) }}", "b".repeat(100 * 1024)));
    let (doc, st) = styles("<div id=x class=x></div>", &css);
    let x = st.get(doc.element_by_id("x")).unwrap();
    assert_eq!(x.width, Size::Px(7.0));
    let big = x.vars.as_ref().unwrap().get(Atom::new("--big")).unwrap();
    assert_eq!(big.len(), 100 * 1024);
}

fn style_rules(css: &str) -> usize {
    let resolve = |u: &str| Some(u.to_string());
    parse_stylesheet(css, Origin::Author, &resolve).rules.iter().filter(|r| matches!(r, Rule::Style(_))).count()
}

#[test]
fn hundred_thousand_nested_rules_parse_and_the_first_32_levels_apply() {
    use crate::css::limits::MAX_NESTING_DEPTH;
    let levels = 100_000;
    let mut css = String::with_capacity(levels * 20);
    for _ in 0..levels {
        css.push_str("div{width:1px;");
    }
    css.push_str(&"}".repeat(levels));
    assert_eq!(style_rules(&css), MAX_NESTING_DEPTH as usize);
    // @media / @supports / @layer blocks nested in each other
    let mut css = String::new();
    for k in 0..levels {
        css.push_str(["@media all{", "@supports (display:block){", "@layer x{"][k % 3]);
    }
    css.push_str(&"}".repeat(levels));
    style_rules(&css);
    // selectors nested in selectors
    let sel = format!("{}a{}{{color:red}}", ":is(".repeat(levels), ")".repeat(levels));
    assert!(style_rules(&sel) <= 1); // `:is()` is forgiving: the over-deep inner part is dropped
}

#[test]
fn ampersand_multiplier_is_refused() {
    let amps = "& & & & & & & & & &";
    let levels = 12;
    let mut css = String::from("a{color:red;");
    for _ in 0..levels {
        css.push_str(amps);
        css.push_str("{color:red;");
    }
    css.push_str(&"}".repeat(levels + 1));
    // the first levels fit; a level that would pass MAX_SELECTOR_NODES drops with all below it
    let n = style_rules(&css);
    assert!(n >= 2 && n < levels + 1, "{n}");
}

#[test]
fn nested_has_is_invalid_and_plain_has_works() {
    assert_eq!(style_rules(".a:has(.b:has(.c)){color:red}"), 0);
    let (doc, st) = styles(
        "<div id=a><img></div><div id=b><span></span></div>",
        "div:has(> img){width:5px}",
    );
    assert_eq!(st.get(doc.element_by_id("a")).unwrap().width, Size::Px(5.0));
    assert_eq!(st.get(doc.element_by_id("b")).unwrap().width, Size::Auto);
}

#[test]
fn ordinary_nesting_still_works() {
    let (doc, st) = styles(
        "<div class=a id=a></div><div class=b><div class=a id=c></div></div>",
        ".a { width: 3px; &:hover { width: 4px } .b & { width: 6px } }",
    );
    assert_eq!(st.get(doc.element_by_id("a")).unwrap().width, Size::Px(3.0));
    assert_eq!(st.get(doc.element_by_id("c")).unwrap().width, Size::Px(6.0));
}

#[test]
fn fifty_thousand_nested_media_blocks_parse_without_overflow() {
    let levels = 50_000;
    let css = format!("{}a{{width:1px}}{}", "@media (x){".repeat(levels), "}".repeat(levels));
    style_rules(&css);
    let css = format!("{}a{{width:1px}}{}", "@media all{".repeat(levels), "}".repeat(levels));
    style_rules(&css);
}

#[test]
fn fifty_thousand_nested_calcs_are_an_invalid_value() {
    let levels = 50_000;
    for f in ["calc(", "min(", "max(", "("] {
        let css = format!(".x{{width:{}1px{}}}", f.repeat(levels), ")".repeat(levels));
        let (doc, st) = styles("<div id=x class=x></div>", &css);
        assert_eq!(st.get(doc.element_by_id("x")).unwrap().width, Size::Auto, "{f}");
    }
    // ordinary nesting still works
    let (doc, st) = styles("<div id=x class=x></div>", ".x{width:calc(calc(calc(2px + 3px)))}");
    assert_eq!(st.get(doc.element_by_id("x")).unwrap().width, Size::Px(5.0));
}
