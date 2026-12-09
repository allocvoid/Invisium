//! The style sheets scripts see: `document.styleSheets`, `element.sheet`, rules, `insertRule`,
//! and which sheets a script may not read (`page_cssom.rs`, `31_cssom.js`).

use super::tests::T;
use crate::page::ResKind;

pub(super) fn run(t: &mut T, code: &str) -> Vec<String> {
    let before = t.log.len();
    t.p.eval(code);
    t.step(1.0);
    assert_eq!(t.errors(), Vec::<&String>::new(), "{:?}", t.log);
    t.log[before..].iter().filter_map(|l| l.strip_prefix("log: ")).map(str::to_string).collect()
}

/// Answer the page's stylesheet requests: `answer(url)` -> (css, final address) or None to fail.
pub(super) fn serve(t: &mut T, answer: &dyn Fn(&str) -> Option<(String, Option<String>)>) -> usize {
    let mut served = 0;
    for _ in 0..4 {
        let reqs: Vec<_> = t.p.take_requests().into_iter().filter(|r| r.kind == ResKind::Stylesheet).collect();
        if reqs.is_empty() {
            break;
        }
        for r in reqs {
            served += 1;
            match answer(&r.url) {
                Some((css, fin)) => t.p.stylesheet_loaded_at(r.id, &css, fin.as_deref()),
                None => t.p.resource_failed(r.id),
            }
        }
        t.step(1.0);
    }
    served
}

#[test]
fn inserted_rules_style_the_page_and_leave_the_text_alone() {
    let mut t = T::new("<!doctype html><style id=s>p { color: red }</style><p id=p>x</p><div id=d>y</div>");
    let out = run(
        &mut t,
        "var s = document.createElement('style'); document.head.appendChild(s);
         var sh = s.sheet;
         console.log(sh instanceof CSSStyleSheet, sh === s.sheet, sh.cssRules.length, s.textContent === '');
         console.log(sh.insertRule('#d { width: 123px }'), sh.insertRule('.z{}', 1));
         console.log(getComputedStyle(document.getElementById('d')).width, s.textContent === '', sh.cssRules.length, sh.cssRules[0].selectorText);
         sh.deleteRule(0);
         console.log(getComputedStyle(document.getElementById('d')).width !== '123px', sh.cssRules.length, sh.cssRules.item(0).cssText);
         var errs = [];
         try { sh.insertRule('#d {', 9); } catch (e) { errs.push(e.name); }
         try { sh.insertRule('not a rule;'); } catch (e) { errs.push(e.name); }
         try { sh.insertRule('a{} b{}'); } catch (e) { errs.push(e.name); }
         try { sh.deleteRule(5); } catch (e) { errs.push(e.name); }
         try { sh.insertRule('@import url(x.css);', 1); } catch (e) { errs.push(e.name); }
         console.log(errs.join(' '));
         // the element's own sheet: its rules are cut from its text
         var own = document.getElementById('s').sheet;
         own.insertRule('p { color: rgb(0, 128, 0) }', 1);
         console.log(own.cssRules.length, getComputedStyle(document.getElementById('p')).color, document.getElementById('s').textContent);",
    );
    assert_eq!(
        out,
        vec![
            "true true 0 true",
            "0 1",
            "123px true 2 #d",
            "true 1 .z { }",
            "IndexSizeError SyntaxError SyntaxError IndexSizeError HierarchyRequestError",
            "2 rgb(0, 128, 0) p { color: red }",
        ]
    );
    // a new text makes a new sheet: the edits are gone with the old one
    let out = run(
        &mut t,
        "var e = document.getElementById('s'), old = e.sheet;
         e.textContent = 'p { color: blue }';
         console.log(e.sheet !== old, old.ownerNode, e.sheet.cssRules.length, getComputedStyle(document.getElementById('p')).color);",
    );
    assert_eq!(out, vec!["true null 1 rgb(0, 0, 255)"]);
}

#[test]
fn three_thousand_inserted_rules_cost_one_parse() {
    let mut t = T::new("<!doctype html><div id=d class=c2999>y</div>");
    let out = run(
        &mut t,
        "var s = document.createElement('style'); document.head.appendChild(s); var sh = s.sheet;
         var t0 = performance.now();
         for (var i = 0; i < 3000; i++) sh.insertRule('.c' + i + ' { margin-left: ' + i + 'px }', i);
         var ms = performance.now() - t0;
         console.log(ms, getComputedStyle(document.getElementById('d')).marginLeft, sh.cssRules.length, sh.cssRules[2999].selectorText);",
    );
    let parts: Vec<&str> = out[0].split(' ').collect();
    let ms: f64 = parts[0].parse().unwrap();
    eprintln!("3000 insertRule calls: {ms:.0} ms");
    assert_eq!(&parts[1..], ["2999px", "3000", ".c2999"]);
    // (quadratic, each call costing the whole sheet, this was seconds; debug builds included)
    assert!(ms < 600.0, "{ms} ms");
}

#[test]
fn document_style_sheets_lists_the_sheets_in_tree_order() {
    let mut t = T::new(
        "<!doctype html><head><style title=one media='screen and (min-width: 1px)'>.a{}</style>
         <link rel=stylesheet href=/s/a.css id=l><link rel=icon href=/i.png><link rel='alternate stylesheet' href=/alt.css>
         </head><body><p id=p>x</p><style id=last>p{color:rgb(0, 0, 7)}</style>",
    );
    let out = run(
        &mut t,
        "var L = document.styleSheets;
         console.log(L.length, L === document.styleSheets, L instanceof StyleSheetList, document.getElementById('l').sheet);",
    );
    // the link has not loaded: it has no sheet yet
    assert_eq!(out, vec!["2 true true null"]);
    serve(&mut t, &|u| Some(("p{background-color:rgb(3, 3, 3)}".to_string(), Some(u.to_string()))));
    let out = run(
        &mut t,
        "var L = document.styleSheets, a = L[0], l = L[1];
         console.log(L.length, a.ownerNode.tagName, a.href, a.title, a.media.mediaText, a.type, a.disabled);
         console.log(l.ownerNode.id, l.href, l.title, l === document.getElementById('l').sheet, L.item(2).ownerNode.id, L.item(9));
         var seen = []; for (var s of L) seen.push(s.ownerNode.tagName); console.log(seen.join());
         var p = document.getElementById('p');
         function look() { var c = getComputedStyle(p); return c.color + ' ' + c.backgroundColor; }
         console.log(look());
         L[2].disabled = true; l.disabled = true;
         console.log(look(), L[2].disabled, document.styleSheets.length);
         L[2].disabled = false;
         console.log(look());
         var x = document.createElement('style'); x.textContent = 'p{color:rgb(9, 9, 9)}'; document.body.appendChild(x);
         console.log(L[3].ownerNode === x, L.length, look());
         x.remove(); document.getElementById('last').remove();
         console.log(L.length, x.sheet);",
    );
    assert_eq!(
        out,
        vec![
            "3 STYLE null one screen and (min-width: 1px) text/css false",
            "l https://example.test/s/a.css null true last null",
            "STYLE,LINK,STYLE",
            "rgb(0, 0, 7) rgb(3, 3, 3)",
            "rgb(0, 0, 0) rgba(0, 0, 0, 0) true 3",
            "rgb(0, 0, 7) rgba(0, 0, 0, 0)",
            "true 4 rgb(9, 9, 9) rgba(0, 0, 0, 0)",
            "2 null",
        ]
    );
}

#[test]
fn rules_show_their_parts_and_changes_through_them_restyle() {
    let mut t = T::new(
        "<!doctype html><style id=s>@charset \"utf-8\";
         @import url(/i.css) print;
         div>p,  span   + i { color: red; margin: 1px 2px }
         @media (min-width: 10px) { p { width: 5px } @supports (display: grid) { q {} } }
         @font-face { font-family: X; src: url(x.woff) }
         @keyframes spin { from { opacity: 0 } 50% { opacity: .5 } }
         @layer base { b {} }
         @page { margin: 1cm }
         </style><div><p id=p>x</p></div>",
    );
    serve(&mut t, &|u| Some((".imp { color: red }".to_string(), Some(u.to_string()))));
    let out = run(
        &mut t,
        "var r = document.getElementById('s').sheet.cssRules;
         console.log(r.length, Array.prototype.map.call(r, function (x) { return x.type + ':' + x.constructor.name; }).join(' '));
         var imp = r[0];
         console.log(imp instanceof CSSImportRule, imp.href, imp.media.mediaText, imp.styleSheet.parentStyleSheet === imp.parentStyleSheet, imp.styleSheet.ownerRule === imp, imp.styleSheet.ownerNode, imp.styleSheet.href, imp.styleSheet.cssRules[0].selectorText);
         var st = r[1];
         console.log(st.selectorText, '|', st.style.color, st.style.marginLeft, st.style.length, '|', st.cssText);
         var m = r[2];
         console.log(m.conditionText, m.media.mediaText, m.cssRules.length, m.cssRules[0].selectorText, m.cssRules[0].parentRule === m, m.cssRules[1].conditionText, m.cssRules[1].cssRules[0].selectorText);
         console.log(r[3].style.getPropertyValue('font-family'), r[4].name, r[4].cssRules.length, r[4].cssRules[1].keyText, r[4].findRule('from').style.opacity, r[5].name, r[6].type, r[6].cssText);
         var p = document.getElementById('p');
         console.log(getComputedStyle(p).width, getComputedStyle(p).color);
         st.style.color = 'rgb(1, 2, 3)';
         m.cssRules[0].style.setProperty('width', '8px');
         console.log(getComputedStyle(p).width, getComputedStyle(p).color, st.style.color);
         m.insertRule('p { height: 4px }', 1);
         console.log(getComputedStyle(p).height, m.cssRules.length);
         m.deleteRule(1);
         st.selectorText = 'b';
         console.log(getComputedStyle(p).height !== '4px', getComputedStyle(p).color, document.getElementById('s').sheet.cssRules[1].selectorText);",
    );
    assert_eq!(
        out,
        vec![
            "7 3:CSSImportRule 1:CSSStyleRule 4:CSSMediaRule 5:CSSFontFaceRule 7:CSSKeyframesRule 0:CSSLayerBlockRule 0:CSSRule",
            "true /i.css print true true null https://example.test/i.css .imp",
            "div > p, span + i | red 2px 5 | div > p, span + i { color: red; margin: 1px 2px; }",
            "(min-width: 10px) (min-width: 10px) 2 p true (display: grid) q",
            "X spin 2 50% 0 base 0 @page { margin: 1cm }",
            "5px rgb(255, 0, 0)",
            "8px rgb(1, 2, 3) rgb(1, 2, 3)",
            "4px 3",
            "true rgb(0, 0, 0) b",
        ]
    );
}

#[test]
fn sheets_from_another_origin_keep_their_rules_to_themselves() {
    let mut t = T::new(
        "<!doctype html><link rel=stylesheet href=https://cdn.other.test/x.css id=x>
         <link rel=stylesheet href=/same.css id=same><link rel=stylesheet href=/moved.css id=moved>
         <link rel=stylesheet href=/unsaid.css id=unsaid><p id=p>x</p>",
    );
    serve(&mut t, &|u| {
        let css = "p { width: 11px }".to_string();
        Some(match u {
            // a same-origin address that redirected elsewhere is another origin's sheet
            "https://example.test/moved.css" => (css, Some("https://cdn.other.test/moved.css".to_string())),
            // (an embedder that does not say where it came from: refused)
            "https://example.test/unsaid.css" => (css, None),
            "https://example.test/same.css" => ("@import url(https://cdn.other.test/i.css); p { height: 2px }".to_string(), Some(u.to_string())),
            _ => (css, Some(u.to_string())),
        })
    });
    let out = run(
        &mut t,
        "function probe(s) {
           var r = [];
           try { r.push(s.cssRules.length); } catch (e) { r.push(e.name); }
           try { r.push(s.rules.length); } catch (e) { r.push(e.name); }
           try { s.insertRule('p { color: red }', 0); r.push('inserted'); } catch (e) { r.push(e.name); }
           try { s.deleteRule(0); r.push('deleted'); } catch (e) { r.push(e.name); }
           return r.join(' ');
         }
         var L = document.styleSheets;
         console.log(L.length, L[0].href, L[0].ownerNode.id, probe(L[0]));
         console.log(probe(document.getElementById('moved').sheet), probe(document.getElementById('unsaid').sheet));
         var same = document.getElementById('same').sheet;
         console.log(same.cssRules.length, same.cssRules[0].href);
         try { same.cssRules[0].styleSheet.cssRules; } catch (e) { console.log('import', e.name, same.cssRules[0].styleSheet.href); }
         console.log(getComputedStyle(document.getElementById('p')).width, getComputedStyle(document.getElementById('p')).color);",
    );
    assert_eq!(
        out,
        vec![
            "4 https://cdn.other.test/x.css x SecurityError SecurityError SecurityError SecurityError",
            "SecurityError SecurityError SecurityError SecurityError SecurityError SecurityError SecurityError SecurityError",
            "2 https://cdn.other.test/i.css",
            "import SecurityError https://cdn.other.test/i.css",
            // the refused sheets still style the page; none of the refused edits did anything
            "11px rgb(0, 0, 0)",
        ]
    );
    // their text is not kept: only a sheet scripts may read costs its text
    let x = t.p.document().element_by_id("x");
    assert!(t.p.cssom.link_src.get(&x).is_some_and(|s| s.text.is_none()));
}

#[test]
fn a_page_that_never_asks_keeps_nothing() {
    let mut t = T::new("<!doctype html><style>p{width:3px}</style><style>@media print { p {} }</style><p>x</p>");
    t.step(2.0);
    assert!(t.p.cssom.edited.is_empty() && t.p.cssom.link_src.is_empty() && t.p.cssom.import_src.is_empty() && t.p.cssom.disabled.is_empty());
    // and a page without scripts keeps no sheet text, wherever it came from
    let cfg = crate::page::PageConfig::default();
    let mut p = crate::page::Page::new("https://example.test/", "<link rel=stylesheet href=/a.css>", super::tests::join(), (800.0, 600.0), cfg);
    let r = p.take_requests().into_iter().find(|r| r.kind == ResKind::Stylesheet).unwrap();
    p.stylesheet_loaded_at(r.id, "p{}", Some("https://example.test/a.css"));
    assert!(p.cssom.link_src.is_empty());
}

#[test]
fn constructed_sheets_take_inserted_rules() {
    let mut t = T::new("<!doctype html><div id=h></div>");
    let out = run(
        &mut t,
        "var host = document.getElementById('h'), root = host.attachShadow({ mode: 'open' });
         root.innerHTML = '<i id=i>x</i><style>i { width: 1px }</style>';
         var s = new CSSStyleSheet();
         s.replaceSync('i { display: block; height: 5px }');
         root.adoptedStyleSheets = [s];
         var i = root.getElementById('i');
         s.insertRule('i { height: 9px }', 1);
         console.log(getComputedStyle(i).height, s.cssRules.length, s.ownerNode, s.href, root.styleSheets.length, root.styleSheets[0].cssRules[0].selectorText, document.styleSheets.length);
         s.deleteRule(1); s.cssRules[0].style.height = '6px';
         console.log(getComputedStyle(i).height, s.cssRules[0].cssText);
         s.disabled = true;
         console.log(getComputedStyle(i).display, s.disabled);
         try { root.styleSheets[0].replaceSync('x{}'); } catch (e) { console.log(e.name); }",
    );
    assert_eq!(out, vec!["9px 2 null null 1 i 0", "6px i { display: block; height: 6px; }", "inline true", "NotAllowedError"]);
}
