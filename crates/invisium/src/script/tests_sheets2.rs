//! Style sheets scripts see, continued: imports across edits, rules left open, redirects,
//! imports that fail, opaque origins and the smaller rules of `31_cssom.js`.

use super::tests::T;
use super::tests_sheets::{run, serve};

/// Serve every sheet from where it was asked, with these texts (by address suffix).
fn texts(table: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<(String, Option<String>)> {
    move |u: &str| table.iter().find(|(k, _)| u.ends_with(k)).map(|(_, css)| (css.to_string(), Some(u.to_string())))
}

#[test]
fn edits_keep_the_imports_they_had() {
    let mut t = T::new(
        "<!doctype html><style id=s>@import url(/i.css); .s {}</style>
         <link rel=stylesheet href=/l.css id=l><script>var loads = 0; document.getElementById('l').addEventListener('load', function () { loads++; });</script>
         <p id=p>x</p><q id=q>y</q>",
    );
    let table: &'static [(&str, &str)] = &[("/i.css", "p { color: rgb(1, 2, 3) }"), ("/l.css", "@import url(/j.css); .l {}"), ("/j.css", "q { color: rgb(4, 5, 6) }")];
    assert_eq!(serve(&mut t, &texts(table)), 3);
    for round in 0..10 {
        run(
            &mut t,
            &format!(
                "var a = document.getElementById('s').sheet, b = document.getElementById('l').sheet;
                 for (var i = 0; i < 10; i++) {{ a.insertRule('.a{round}x' + i + ' {{}}', a.cssRules.length); b.insertRule('.b{round}x' + i + ' {{}}', b.cssRules.length); }}"
            ),
        );
        // (every round is a style pass of its own)
        assert_eq!(serve(&mut t, &texts(table)), 0, "round {round} asked for the imports again");
    }
    let out = run(
        &mut t,
        "var a = document.getElementById('s').sheet, b = document.getElementById('l').sheet;
         console.log(a.cssRules.length, b.cssRules.length, loads, getComputedStyle(document.getElementById('p')).color, getComputedStyle(document.getElementById('q')).color,
           a.cssRules[0].styleSheet.cssRules[0].selectorText, b.cssRules[0].styleSheet.cssRules[0].selectorText);",
    );
    assert_eq!(out, vec!["102 102 1 rgb(1, 2, 3) rgb(4, 5, 6) p q"]);
}

#[test]
fn a_rule_left_open_does_not_swallow_the_rules_after_it() {
    let mut t = T::new("<!doctype html><style id=s>#p { color: rgb(0, 9, 0) }</style><style id=t>#q { width: 1px</style><p id=p>x</p><q id=q>y</q>");
    let out = run(
        &mut t,
        "var s = document.getElementById('s').sheet;
         s.insertRule('.a { color: red', 0);
         s.insertRule('p{content:\"x}', 0);
         s.insertRule('p{x:y /* }', 0);
         var t = document.getElementById('t').sheet;
         t.insertRule('#q { color: rgb(0, 0, 9) }', 1);
         console.log(s.cssRules.length, getComputedStyle(document.getElementById('p')).color, t.cssRules.length, getComputedStyle(document.getElementById('q')).color);
         console.log(s.cssRules[2].selectorText, t.cssRules[0].selectorText);",
    );
    assert_eq!(out, vec!["4 rgb(0, 9, 0) 2 rgb(0, 0, 9)", ".a #q"]);
    // what is kept is each rule closed
    assert_eq!(crate::page::cssom::close_open("p{x:y /* }"), "p{x:y /* }*/}");
    assert_eq!(crate::page::cssom::close_open("p{content:\"x}"), "p{content:\"x}\"}");
    assert_eq!(crate::page::cssom::close_open(".a:not(.b { c: d"), ".a:not(.b { c: d})");
    assert_eq!(crate::page::cssom::close_open("p { }"), "p { }");
}

#[test]
fn redirects_and_failed_imports_tell_nothing_about_another_site() {
    let mut t = T::new(
        "<!doctype html><link rel=stylesheet href=https://cdn.other.test/r.css id=r>
         <style id=s>@import url(https://cdn.other.test/gone.css); @import url(/gone.css); @import url(https://cdn.other.test/ok.css); @import url(/later.css);</style>",
    );
    serve(&mut t, &|u: &str| match u {
        // another site's address that redirected here is still the other site's sheet
        "https://cdn.other.test/r.css" => Some(("p{}".to_string(), Some("https://example.test/r.css".to_string()))),
        "https://cdn.other.test/ok.css" => Some(("p{}".to_string(), Some(u.to_string()))),
        _ => None,
    });
    let out = run(
        &mut t,
        "function rules(s) { try { return s.cssRules.length; } catch (e) { return e.name; } }
         var r = document.getElementById('s').sheet.cssRules;
         console.log(rules(document.getElementById('r').sheet), rules(r[0].styleSheet), rules(r[1].styleSheet), rules(r[2].styleSheet));",
    );
    assert_eq!(out, vec!["SecurityError SecurityError 0 SecurityError"]);
}

#[test]
fn an_import_read_before_it_loads_shows_its_rules_once_it_has() {
    let mut t = T::new("<!doctype html><style id=s>@import foo; @import url(/later.css);</style>");
    let out = run(&mut t, "var imp = document.getElementById('s').sheet.cssRules[1]; console.log(imp.styleSheet.cssRules.length);");
    assert_eq!(out, vec!["0"]);
    serve(&mut t, &texts(&[("/later.css", ".later {}")]));
    // (the unusable `@import foo` counts as an import for scripts and for the engine alike)
    let out = run(&mut t, "console.log(imp.styleSheet.cssRules.length, imp.styleSheet.cssRules[0].selectorText);");
    assert_eq!(out, vec!["1 .later"]);
}

#[test]
fn imports_added_by_script_nested_imports_and_where_import_is_refused() {
    let mut t = T::new("<!doctype html><style id=s>@import url(/a.css); @media screen { p {} }</style><p id=p>x</p>");
    serve(&mut t, &texts(&[("/a.css", "@import url(/b.css); .a {}"), ("/b.css", ".b {}")]));
    let out = run(
        &mut t,
        "var s = document.getElementById('s').sheet;
         console.log(s.cssRules[0].styleSheet.cssRules[0].styleSheet.cssRules[0].selectorText, s.cssRules[0].styleSheet.cssRules[0].styleSheet.parentStyleSheet === s.cssRules[0].styleSheet);
         s.insertRule('@import url(/k.css);', 0);
         var errs = [];
         try { s.cssRules[2].insertRule('@import url(/m.css);', 0); } catch (e) { errs.push(e.name); }
         var c = new CSSStyleSheet();
         try { c.insertRule('@import url(/n.css);'); } catch (e) { errs.push(e.name); }
         console.log(errs.join(' '), s.cssRules[2].cssRules.length, c.cssRules.length);",
    );
    assert_eq!(out, vec![".b true", "SyntaxError SyntaxError 1 0"]);
    let mut asked = Vec::new();
    for r in t.p.take_requests() {
        asked.push(r.url.clone());
        t.p.stylesheet_loaded_at(r.id, "p { color: rgb(7, 7, 7) }", Some(&r.url));
    }
    // only the import a script may add was fetched
    assert_eq!(asked, vec!["https://example.test/k.css"]);
    t.step(2.0);
    let out = run(&mut t, "var s = document.getElementById('s').sheet; console.log(getComputedStyle(document.getElementById('p')).color, s.cssRules[0].styleSheet.cssRules.length);");
    assert_eq!(out, vec!["rgb(7, 7, 7) 1"]);
}

#[test]
fn disabled_belongs_to_one_sheet() {
    let mut t = T::new("<!doctype html><link rel=stylesheet href=/a.css id=l><div id=h></div><p id=p>x</p>");
    let table: &'static [(&str, &str)] = &[("/a.css", "p { color: rgb(1, 1, 1) }"), ("/b.css", "p { color: rgb(2, 2, 2) }")];
    serve(&mut t, &texts(table));
    run(&mut t, "var l = document.getElementById('l'); l.sheet.disabled = true; l.href = '/b.css';");
    serve(&mut t, &texts(table));
    let out = run(
        &mut t,
        "var l = document.getElementById('l');
         console.log(l.sheet.disabled, getComputedStyle(document.getElementById('p')).color);
         var root = document.getElementById('h').attachShadow({ mode: 'open' });
         root.innerHTML = '<i id=i>x</i>';
         var c = new CSSStyleSheet(); c.replaceSync('i { color: rgb(3, 3, 3) }'); c.disabled = true;
         root.adoptedStyleSheets = [c];
         console.log(getComputedStyle(root.getElementById('i')).color, c.disabled);",
    );
    assert_eq!(out, vec!["false rgb(2, 2, 2)", "rgb(0, 0, 0) true"]);
}

#[test]
fn writing_through_a_rule_leaves_strings_as_they_were() {
    let mut t = T::new("<!doctype html><style id=s>p::before { content: \"a  /* b */  c\" } [title=\"x  y\"] {}</style><p>x</p>");
    let out = run(
        &mut t,
        "var r = document.getElementById('s').sheet.cssRules;
         r[0].style.color = 'red';
         console.log(r[0].style.getPropertyValue('content'), '|', r[1].selectorText);",
    );
    assert_eq!(out, vec!["\"a  /* b */  c\" | [title=\"x  y\"]"]);
}

#[test]
fn shadow_trees_list_their_own_sheets() {
    let mut t = T::new("<!doctype html><style>b {}</style><div id=h></div>");
    let out = run(
        &mut t,
        "var root = document.getElementById('h').attachShadow({ mode: 'open' });
         root.innerHTML = '<style>i { color: rgb(0, 0, 1) }</style><i id=i>x</i>';
         var L = root.styleSheets;
         L[0].insertRule('i { color: rgb(0, 0, 2) }', 1);
         console.log(L.length, document.styleSheets.length, L[0].ownerNode.parentNode === root, getComputedStyle(root.getElementById('i')).color);",
    );
    assert_eq!(out, vec!["1 1 true rgb(0, 0, 2)"]);
}

#[test]
fn a_document_of_no_origin_reads_no_linked_sheet() {
    // (a `data:` document's origin is opaque: no address shares it, its own included)
    let mut t = T::at("data:text/html,x", "<!doctype html><link rel=stylesheet href=https://example.test/a.css id=l><style id=s>p {}</style>");
    serve(&mut t, &|u: &str| Some(("p {}".to_string(), Some(u.to_string()))));
    let out = run(
        &mut t,
        "var r = []; try { document.getElementById('l').sheet.cssRules; } catch (e) { r.push(e.name); }
         console.log(r.join(), document.getElementById('s').sheet.cssRules.length);",
    );
    assert_eq!(out, vec!["SecurityError 1"]);
}

#[test]
fn a_removed_link_frees_its_text_at_once() {
    let mut t = T::new("<!doctype html><link rel=stylesheet href=/a.css id=l>");
    serve(&mut t, &texts(&[("/a.css", "p { color: red }")]));
    assert!(t.p.script_sheet_text_bytes() > 0);
    t.p.eval("document.getElementById('l').remove();");
    // (before any style pass)
    assert_eq!(t.p.script_sheet_text_bytes(), 0);
}
