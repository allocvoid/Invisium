//! `document.evaluate` and XPath 1.0 (`xpath.rs`, `natives_xpath.rs`, `js/49_xpath.js`).

use super::tests::T;

fn ok(t: &T) {
    assert_eq!(t.errors(), Vec::<&String>::new(), "{:?}", t.log);
}

const DOC: &str = r#"<html lang="en-GB"><head><link rel="stylesheet" href="/a.css"><meta itemprop="config" content="/data?x=1"></head>
<body><h1 id="top">Title</h1><ul id="list"><li class="a">one</li><li>two</li><li data-x="7">three</li><li data-x="5"> four  </li></ul>
<p id="p1">alpha <b>beta</b></p><!--note--><p id="p2" lang="fr">gamma</p><svg><rect width="3"/></svg>
<script>"#;

fn run(script: &str) -> T {
    let mut t = T::new(&format!("{DOC}{script}</script></body></html>"));
    t.step(1.0);
    t
}

#[test]
fn a_head_element_found_by_two_attributes() {
    // the shape of query a map site makes at start-up (an element of the head picked by two
    // attribute tests, the first match asked for)
    let t = run(r#"var a = document.evaluate("//meta[@itemprop='config' and @content]", document.head, null, XPathResult.FIRST_ORDERED_NODE_TYPE, null).singleNodeValue;
        console.log(a && a.getAttribute('content'));
        console.log(typeof XPathResult + ' ' + XPathResult.ORDERED_NODE_SNAPSHOT_TYPE + ' ' + document.evaluate('//nothing', document, null, 9, null).singleNodeValue);"#);
    ok(&t);
    assert_eq!(t.logs(), vec!["/data?x=1", "function 7 null"]);
}

#[test]
fn axes_predicates_and_document_order() {
    let t = run(r#"function snap(x, ctx) {
          var r = document.evaluate(x, ctx || document, null, XPathResult.ORDERED_NODE_SNAPSHOT_TYPE, null), out = [];
          for (var i = 0; i < r.snapshotLength; i++) { var s = r.snapshotItem(i); out.push(s.nodeType === 1 ? s.localName + (s.id ? '#' + s.id : '') : (s.value !== undefined && s.ownerElement ? '@' + s.name + '=' + s.value : s.nodeValue)); }
          return out.join(',');
        }
        var two = document.querySelectorAll('li')[1];
        console.log(snap('//li[position() > 1 and not(@class)]/text()'));
        console.log(snap('//li[last()]') + ' ' + snap('(//li)[2]') + ' ' + snap('//ul/li[2]/text()'));
        console.log(snap('ancestor::*', two) + ' ' + snap('preceding-sibling::li[1]', two) + ' ' + snap('following-sibling::*[1]', two));
        console.log(snap('//p | //h1') + ' ' + snap('//b/following::*') + ' ' + snap('//b/preceding::li[1]'));
        console.log(snap('//@data-x') + ' ' + snap('//li[@data-x > 6]') + ' ' + snap('..', two) + ' ' + snap('//comment()'));
        console.log(snap('//DIV') + '|' + snap('//LI[1]') + '|' + snap('//svg') + '|' + snap('//*[@width]'));
        console.log(snap('/html/body/*[self::h1 or self::ul]') + ' ' + snap('id("p2 top")'));"#);
    ok(&t);
    assert_eq!(
        t.logs(),
        vec![
            "two,three, four  ",
            "li li two",
            "html,body,ul#list li li",
            "h1#top,p#p1,p#p2 p#p2,svg,rect,script li",
            "@data-x=7,@data-x=5 li ul#list note",
            // (an unprefixed name test matches HTML elements only, whatever the case)
            "|li||rect",
            "h1#top,ul#list h1#top,p#p2",
        ]
    );
}

#[test]
fn result_types_and_functions() {
    let t = run(r#"function v(x, type, ctx) {
          var r = document.evaluate(x, ctx || document, null, type || 0, null);
          return r.resultType === 1 ? r.numberValue : r.resultType === 2 ? JSON.stringify(r.stringValue) : r.resultType === 3 ? r.booleanValue : 'nodes';
        }
        console.log([v('count(//li)'), v('sum(//@data-x)'), v('//li[3]/@data-x', 1), v('//h1', 2), v('//h2', 3), v('//li', 0)].join(' '));
        console.log([v('concat("a", 1, true())'), v('substring("12345", 1.5, 2.6)'), v('substring("12345", 0, 3)'), v('translate("bar","abc","ABC")'),
          v('normalize-space(//li[4])'), v('string-length("héllo")'), v('round(-0.5)'), v('round(2.5)'), v('1 div 0'), v('0 div 0'), v('7 mod 3')].join(' '));
        console.log([v('substring-before("2026-11-19","-")'), v('substring-after("2026-11-19","-")'), v('starts-with("abc","ab")'), v('contains("abc","d")'),
          v('name(//li)'), v('local-name(//*[local-name()="rect"])'), v('namespace-uri(//*[local-name()="rect"])'), v('lang("fr")', 0, document.getElementById('p2')),
          v('lang("en")', 0, document.getElementById('p1')), v('number(" 12.5 ")'), v('number("1e3")'), v('-"3" + 1'), v('"a" = //li[1]/@class'), v('//li = "two"'), v('1 < 2 < 3')].join(' '));
        var it = document.evaluate('//li', document, null, XPathResult.ORDERED_NODE_ITERATOR_TYPE, null), n = 0;
        while (it.iterateNext()) n++;
        var e = document.createExpression('count(*)'), ev = new XPathEvaluator();
        console.log(n + ' ' + e.evaluate(document.getElementById('list'), 1).numberValue + ' ' + e.evaluate(document.body, 1).numberValue + ' ' + ev.evaluate('string(//h1)', document, null, 2, null).stringValue);
        var attr = document.evaluate('//li[3]/@data-x', document, null, 9, null).singleNodeValue;
        console.log(attr.value + ' ' + document.evaluate('string(.)', attr, null, 2, null).stringValue + ' ' + document.evaluate('name(..)', attr, null, 2, null).stringValue);"#);
    ok(&t);
    assert_eq!(
        t.logs(),
        vec![
            "4 12 7 \"Title\" false nodes",
            "\"a1true\" \"234\" \"12\" \"BAr\" \"four\" 5 0 3 Infinity NaN 1",
            "\"2026\" \"11-19\" true false \"li\" \"rect\" \"http://www.w3.org/2000/svg\" true true 12.5 NaN -2 true true true",
            "4 4 6 Title",
            "7 7 li",
        ]
    );
}

#[test]
fn errors_are_the_standard_ones() {
    let t = run(r#"function err(f) { try { f(); return 'none'; } catch (x) { return x.name; } }
        console.log([
          err(function () { document.evaluate('//li[', document, null, 0, null); }),
          err(function () { document.evaluate('foo()', document, null, 0, null); }),
          err(function () { document.evaluate('//svg:rect', document, null, 0, null); }),
          err(function () { document.evaluate('count(//li)', document, null, 7, null); }),
          err(function () { document.evaluate('//li', document, null, 1, null).stringValue; }),
          err(function () { document.evaluate('//li', 'nope', null, 0, null); }),
          err(function () { document.evaluate('$x', document, null, 0, null); })
        ].join(' '));
        var r = document.evaluate('//svg:rect', document, function (p) { return p === 'svg' ? 'http://www.w3.org/2000/svg' : null; }, 9, null);
        console.log(r.singleNodeValue.localName);"#);
    ok(&t);
    assert_eq!(t.logs(), vec!["SyntaxError SyntaxError NamespaceError TypeError TypeError TypeError TypeError", "rect"]);
}

#[test]
fn hostile_expressions_are_bounded() {
    let t = run(r#"function err(x) { try { document.evaluate(x, document, null, 0, null); return 'none'; } catch (e) { return e.name; } }
        var deep = ''; for (var i = 0; i < 400; i++) deep += '('; deep += '1'; for (var i = 0; i < 400; i++) deep += ')';
        var chain = '1'; for (var i = 0; i < 5000; i++) chain += '+1';
        // (a long chain of one operator is no nesting: generated expressions write them)
        var ors = "//li[@id='x0'"; for (var i = 1; i < 1000; i++) ors += " or @id='x" + i + "'"; ors += ' or @data-x=7]';
        var long = '"' + 'x'.repeat(70000) + '"';
        var ul = document.getElementById('list');
        for (var i = 0; i < 3000; i++) ul.appendChild(document.createElement('li'));
        console.log([err(deep), err(chain), err(long), err('//li[count(//li[count(//li) > 0]) > 0]'), err('count(//li)')].join(' '));
        console.log(document.evaluate(chain, document, null, 1, null).numberValue + ' ' + document.evaluate(ors, document, null, 9, null).singleNodeValue.textContent);
        document.body.appendChild(document.createTextNode('y'.repeat(1 << 20)));
        console.log(err('concat(' + Array(20).fill('string(//body)').join(',') + ')'));"#);
    ok(&t);
    assert_eq!(t.logs(), vec!["SyntaxError none SyntaxError TypeError none", "5001 three", "TypeError"]);
}

#[test]
fn string_work_is_counted() {
    // a long literal evaluated in a nested predicate, and a large text node read again and
    // again: both reach the work bound soon (each copy is counted), and the page goes on
    let t = run(r#"function err(x) { try { document.evaluate(x, document, null, 0, null); return 'none'; } catch (e) { return e.name; } }
        for (var i = 0; i < 2500; i++) document.body.appendChild(document.createElement('i'));
        var t0 = Date.now();
        var lit = '"' + 'z'.repeat(60000) + '"';
        console.log(err('//*[count(//*[normalize-space(' + lit + ')])]'));
        document.title = 'w'.repeat(8 << 20);
        console.log(err('//*[//*[string-length(/html/head/title/text())]]'));
        console.log(document.evaluate('count(//li)', document, null, 1, null).numberValue);"#);
    ok(&t);
    assert_eq!(t.logs(), vec!["TypeError", "TypeError", "4"]);
}

#[test]
fn a_stop_of_the_page_ends_an_evaluation() {
    let doc = crate::html::parse(&format!("<body>{}</body>", "<p>x</p>".repeat(300)), false);
    let ns = std::collections::HashMap::new();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let e = super::xpath_parse::parse("count(//p[count(//p) > 0])").unwrap();
    let start = super::xpath::Ctx { node: super::xpath::XNode::Node(crate::dom::DOCUMENT_NODE), pos: 1, size: 1 };
    let mut ev = super::xpath::Eval::new(&doc, &ns, Some(stop.clone()));
    assert!(matches!(ev.eval(&e, start), Err(super::xpath::XError::Limit(m)) if m.contains("stopped")));
    // not stopped: the same expression finishes
    stop.store(false, std::sync::atomic::Ordering::Relaxed);
    let mut ev = super::xpath::Eval::new(&doc, &ns, Some(stop));
    assert!(matches!(ev.eval(&e, start), Ok(super::xpath::XValue::Num(n)) if n == 300.0));
}

#[test]
fn iterators_conversions_and_set_comparisons() {
    let t = run(r#"var it = document.evaluate('//li', document, null, XPathResult.UNORDERED_NODE_ITERATOR_TYPE, null);
        it.iterateNext();
        var before = it.invalidIteratorState;
        document.body.appendChild(document.createElement('div'));
        var name; try { it.iterateNext(); name = 'none'; } catch (e) { name = e.name; }
        console.log(before + ' ' + it.invalidIteratorState + ' ' + name);
        // an expression at the length limit is made, and converted when evaluated
        var max = '"' + 'q'.repeat(64 * 1024 - 2) + '"';
        var e = document.createExpression(max);
        console.log(e.evaluate(document, 1).numberValue + ' ' + e.evaluate(document, 2).stringValue.length + ' ' + e.evaluate(document, 3).booleanValue);
        function b(x) { return document.evaluate(x, document, null, 3, null).booleanValue; }
        console.log([b('//li = //li'), b('//li != //li'), b('//li[1] != //li[1]'), b('//li[1] = //li[2]'), b('//@data-x < //@data-x'), b('//@data-x > //@data-x[. = 7]'), b('//li = //nothing')].join(' '));"#);
    ok(&t);
    assert_eq!(t.logs(), vec!["false true InvalidStateError", "NaN 65534 true", "true true false false true false false"]);
}
