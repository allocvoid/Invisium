//! Comment nodes as scripts see them: parsed hydration markers, the `Comment` class, tree
//! APIs that include or skip them, serialisation, walkers and mutation records.

use super::tests::T;

fn ok(t: &T) {
    assert_eq!(t.errors(), Vec::<&String>::new(), "{:?}", t.log);
}

#[test]
fn parsed_comments_are_nodes_scripts_can_read() {
    let t = T::new(
        "<!--top--><!doctype html><html><head><!--head--></head><body><div id=d><!--$--><p>a</p><!-- -->b<!--/$--></div>
        <script>
        var d = document.getElementById('d'), c = d.firstChild;
        console.log(d.childNodes.length, d.children.length, d.firstElementChild.tagName, c.nodeType, c.nodeName, c.data, c.nodeValue, c.textContent, c.length);
        console.log(c instanceof Comment, c instanceof CharacterData, c instanceof Node, c instanceof Element);
        console.log(d.textContent, '|' + d.innerText.trim(), d.querySelectorAll('*').length, c.nextSibling.tagName, c.nextElementSibling.tagName);
        console.log(document.firstChild.nodeType, document.firstChild.data, document.childNodes.length, document.head.firstChild.data);
        console.log(d.innerHTML);
        console.log(d.lastChild.data, d.lastChild.previousSibling.data, d.childNodes[2].data === ' ');
        </script>",
    );
    ok(&t);
    assert_eq!(
        t.logs(),
        vec![
            "5 1 P 8 #comment $ $ $ 1",
            "true true true false",
            "ab |ab 1 P P",
            "8 top 3 head",
            "<!--$--><p>a</p><!-- -->b<!--/$-->",
            "/$ b true",
        ]
    );
}

#[test]
fn the_comment_class_and_character_data_methods() {
    let t = T::new(
        "<body><div id=d></div><script>
        var d = document.getElementById('d');
        var c = document.createComment('hello');
        var k = new Comment('made'), e = new Comment(), tx = new Text('t'), f = new DocumentFragment();
        console.log(k instanceof Comment, k.nodeType, k.data, e.data === '', tx.nodeType, tx.data, f.nodeType);
        class Marker extends Comment {}
        var m = new Marker('m');
        console.log(m instanceof Marker, m instanceof Comment, m.data);
        d.append(c, k, 'x');
        c.appendData('!'); c.insertData(0, '>'); c.replaceData(1, 5, 'HELLO'); c.deleteData(6, 1);
        console.log(c.data, c.substringData(1, 3), c.length);
        c.textContent = 'tc'; console.log(c.data); c.nodeValue = 'nv'; console.log(c.textContent);
        console.log(d.innerHTML, d.childNodes.length, d.children.length);
        var deep = d.cloneNode(true), shallow = c.cloneNode();
        console.log(deep.childNodes.length, deep.firstChild.nodeType, deep.firstChild.data, deep.firstChild === c, shallow.data);
        console.log(c.isEqualNode(shallow), c.isEqualNode(k), c.parentNode === d, c.parentElement === d);
        c.remove(); k.replaceWith(document.createComment('swap'));
        console.log(d.outerHTML);
        console.log(new XMLSerializer().serializeToString(document.createComment('x--y')));
        d.insertAdjacentHTML('beforeend', '<!--adj--><i>i</i>');
        console.log(d.lastChild.previousSibling.data, d.querySelector('i').previousSibling.nodeType);
        console.log(d.textContent, document.body.contains(d.lastChild.previousSibling));
        </script>",
    );
    ok(&t);
    assert_eq!(
        t.logs(),
        vec![
            "true 8 made true 3 t 11",
            "true true m",
            ">HELLO HEL 6",
            "tc",
            "nv",
            "<!--nv--><!--made-->x 3 0",
            "3 8 nv false nv",
            "true false true true",
            "<div id=\"d\"><!--swap-->x</div>",
            "<!--x--y-->",
            "adj 8",
            "xi true",
        ]
    );
}

#[test]
fn comments_render_nothing() {
    let t = T::new(
        "<style>body{margin:0} div{font:16px/20px sans-serif}</style><body>
        <div id=a>one two</div><div id=b>one<!-- a long comment that must not take any room at all -->two</div>
        <div id=c><!--x--></div><div id=e></div>
        <script>
        var a = document.getElementById('a').getBoundingClientRect(), b = document.getElementById('b').getBoundingClientRect();
        var c = document.getElementById('c'), e = document.getElementById('e');
        console.log(a.height === b.height, c.getBoundingClientRect().height === e.getBoundingClientRect().height, c.matches(':empty'));
        </script>",
    );
    ok(&t);
    assert_eq!(t.logs(), vec!["true true true"]);
}

#[test]
fn walkers_find_comment_markers() {
    let t = T::new(
        "<body><div id=r><!--?lit$1$--><p>a<!--?lit$2$--></p><!--lit-part--><span><!--deep--></span>text</div><script>
        var r = document.getElementById('r');
        var w = document.createTreeWalker(r, NodeFilter.SHOW_COMMENT), out = [];
        while (w.nextNode()) out.push(w.currentNode.data);
        console.log(out.join(','));
        w = document.createTreeWalker(r, 133);
        out = [];
        while (w.nextNode()) out.push(w.currentNode.nodeType);
        console.log(out.join(''));
        out = [];
        while (w.previousNode()) out.push(w.currentNode.nodeType);
        console.log(out.join(''));
        // FILTER_REJECT skips the subtree, FILTER_SKIP only the node
        w = document.createTreeWalker(r, NodeFilter.SHOW_ALL, { acceptNode: function (n) { return n.nodeName === 'P' ? NodeFilter.FILTER_REJECT : n.nodeName === 'SPAN' ? NodeFilter.FILTER_SKIP : NodeFilter.FILTER_ACCEPT; } });
        out = [];
        while (w.nextNode()) out.push(w.currentNode.nodeType === 8 ? w.currentNode.data : w.currentNode.nodeName);
        console.log(out.join(','));
        w = document.createTreeWalker(r, NodeFilter.SHOW_ALL);
        console.log(w.firstChild().data, w.nextSibling().nodeName, w.lastChild().data, w.parentNode().nodeName, w.previousSibling().data);
        var it = document.createNodeIterator(r, NodeFilter.SHOW_COMMENT);
        out = [];
        var x;
        while ((x = it.nextNode())) out.push(x.data);
        console.log(out.join(','), it.previousNode().data, it.referenceNode.data, it.pointerBeforeReferenceNode, it instanceof NodeIterator);
        </script>",
    );
    ok(&t);
    assert_eq!(
        t.logs(),
        vec![
            "?lit$1$,?lit$2$,lit-part,deep",
            "81388183",
            "81883181",
            "?lit$1$,lit-part,deep,#text",
            "?lit$1$ P ?lit$2$ P ?lit$1$",
            "?lit$1$,?lit$2$,lit-part,deep deep deep true true",
        ]
    );
}

#[test]
fn mutation_records_for_comments() {
    let mut t = T::new(
        "<body><div id=d><!--old--></div><script>
        var d = document.getElementById('d'), recs = [];
        var mo = new MutationObserver(function (list) {
          list.forEach(function (r) {
            recs.push(r.type + ':' + (r.type === 'characterData' ? r.target.nodeType + '/' + r.oldValue : r.addedNodes.length + '+' + r.removedNodes.length));
          });
          console.log(recs.join(' '));
        });
        mo.observe(d, { childList: true, characterData: true, characterDataOldValue: true, subtree: true });
        var c = d.firstChild;
        c.data = 'new';
        d.appendChild(document.createComment('added'));
        c.remove();
        </script>",
    );
    t.step(1.0);
    ok(&t);
    assert_eq!(t.logs(), vec!["characterData:8/old childList:1+0 childList:0+1"]);
}

#[test]
fn shadow_roots_templates_and_domparser_keep_comments() {
    let t = T::new(
        "<body><div id=h><template shadowrootmode=open><!--ssr--><b>x &amp; y</b></template></div>
        <template id=t><!--tpl--><i>t</i></template>
        <script>
        var h = document.getElementById('h');
        console.log(h.shadowRoot.innerHTML, h.shadowRoot.firstChild.nodeType);
        var tpl = document.getElementById('t');
        console.log(tpl.content.firstChild.data, tpl.innerHTML, document.importNode(tpl.content, true).firstChild.data);
        var doc = new DOMParser().parseFromString('<!--before--><!DOCTYPE html><html><head><title>T</title></head><body><!--in-->x</body></html><!--after-->', 'text/html');
        console.log(doc.firstChild.data, doc.childNodes.length, doc.documentElement.tagName, doc.title, doc.body.firstChild.data, doc.lastChild.data);
        var div = document.createElement('div');
        div.innerHTML = '<div><template shadowrootmode=open><!--s-->in</template></div>';
        console.log(div.querySelector('template') !== null, div.firstChild.shadowRoot === null || div.firstChild.shadowRoot === undefined);
        </script>",
    );
    ok(&t);
    assert_eq!(
        t.logs(),
        vec![
            "<!--ssr--><b>x &amp; y</b> 8",
            "tpl <!--tpl--><i>t</i> tpl",
            "before 4 HTML T in after",
            "true true",
        ]
    );
}

#[test]
fn element_apis_selectors_and_layout_skip_comments() {
    let t = T::new(
        "<style>body{margin:0} span{font:16px sans-serif}</style><body>
        <ul id=u><!--a--><li id=one>1</li><!--b--></ul>
        <div id=d><!--x--><p id=p1>a</p><!--y--><p id=p2>b</p><!--z--></div>
        <span id=s1>ab</span><br><span id=s2>a<!---->b</span><br><span id=s3>a b</span>
        <script>
        var u = document.getElementById('u'), d = document.getElementById('d');
        console.log(u.childElementCount, u.children.length, u.firstElementChild.id, u.lastElementChild.id, u.childNodes.length);
        console.log(document.querySelector('#one:only-child') !== null, document.querySelector('#p1:nth-child(1)') !== null,
          document.querySelector('#p2:nth-child(2)') !== null, document.querySelector('#p2:last-child') !== null,
          document.querySelector('#p1:first-of-type') !== null, d.querySelectorAll('p').length);
        var w = function (id) { return document.getElementById(id).getBoundingClientRect().width; };
        console.log(w('s1') === w('s2'), w('s3') > w('s2'));
        var c = d.firstChild, p1 = document.getElementById('p1');
        console.log(d.contains(c), c.contains(c), c.contains(d), c.compareDocumentPosition(p1), p1.compareDocumentPosition(c), d.compareDocumentPosition(c));
        var r = document.createRange();
        r.setStart(d, 2); r.setEnd(d, 4);
        console.log(r.startContainer === d, r.startOffset, d.childNodes[r.startOffset].data, d.childNodes[r.endOffset].data);
        </script>",
    );
    ok(&t);
    assert_eq!(
        t.logs(),
        vec![
            "1 1 one one 3",
            "true true true true true 2",
            "true true",
            "true true false 4 2 20",
            "true 2 y z",
        ]
    );
}

#[test]
fn walkers_have_an_active_flag_and_check_their_root() {
    let t = T::new(
        "<body><div id=r><p>a</p><!--c--></div><script>
        var r = document.getElementById('r');
        var w = document.createTreeWalker(r, NodeFilter.SHOW_ALL, function (n) { w.nextNode(); return 1; });
        try { w.nextNode(); console.log('no error'); } catch (e) { console.log(e.name); }
        // after the error the walker works again with a well-behaved filter
        var ok = document.createTreeWalker(r, NodeFilter.SHOW_ALL, function () { return 1; });
        console.log(ok.nextNode().nodeName);
        var it = document.createNodeIterator(r, NodeFilter.SHOW_ALL, { acceptNode: function () { it.nextNode(); return 1; } });
        try { it.nextNode(); console.log('no error'); } catch (e) { console.log(e.name); }
        try { document.createTreeWalker(null); } catch (e) { console.log(e.name); }
        try { document.createNodeIterator({}); } catch (e) { console.log(e.name); }
        </script>",
    );
    ok(&t);
    assert_eq!(t.logs(), vec!["InvalidStateError", "P", "InvalidStateError", "TypeError", "TypeError"]);
}

#[test]
fn domparser_types_url_and_inertness() {
    let mut t = T::new(
        "<body><script>
        var p = new DOMParser();
        try { p.parseFromString('<p>x', 'text/plain'); } catch (e) { console.log(e.name); }
        var doc = p.parseFromString('<html><head><link rel=stylesheet href=/inert.css><script>console.log(\"ran\")</' + 'script></head>' +
          '<body><img src=/inert.png onerror=console.log(7) onload=console.log(8)><p onclick=console.log(9)>x</p></body></html>', 'text/html');
        console.log(doc.URL === location.href, doc.documentURI === location.href, doc.querySelector('img') !== null, doc.scripts.length);
        doc.querySelector('p').click();
        var svg = p.parseFromString('<svg xmlns=\"http://www.w3.org/2000/svg\"><circle r=\"1\"/></svg>', 'image/svg+xml');
        console.log(svg.querySelector('circle') !== null, svg.querySelector('parsererror'));
        ['text/xml', 'application/xml', 'application/xhtml+xml'].forEach(function (ty) { console.log(ty, p.parseFromString('<a>1</a>', ty).body !== null); });
        </script>",
    );
    t.step(1.0);
    t.step(2.0);
    ok(&t);
    assert_eq!(
        t.logs(),
        vec!["TypeError", "true true true 1", "true null", "text/xml true", "application/xml true", "application/xhtml+xml true"]
    );
    let reqs = t.p.take_requests();
    assert!(reqs.iter().all(|r| !r.url.contains("inert")), "{:?}", reqs.iter().map(|r| &r.url).collect::<Vec<_>>());
}

#[test]
fn template_contents_are_a_separate_fragment() {
    let mut t = T::new(
        "<body><form id=f><input name=a></form>
        <template id=t><p id=inside class=k>in<img src=/tpl.png><script>console.log('template script ran')</script><input form=f name=b><a id=link href=/away onclick=console.log(5)>go</a></p><!--c--></template>
        <script>
        var t = document.getElementById('t');
        console.log(t.childNodes.length, t.content.childNodes.length, t.content instanceof DocumentFragment, t.content === t.content);
        console.log(document.getElementById('inside'), document.querySelectorAll('.k').length, document.getElementsByTagName('img').length, document.images.length);
        console.log(document.getElementById('f').elements.length, t.content.querySelector('#inside').id, t.content.getElementById('inside').className);
        console.log(t.innerHTML);
        console.log(t.outerHTML.slice(0, 22), t.content.firstChild.isConnected);
        var deep = t.cloneNode(true), shallow = t.cloneNode(false);
        console.log(deep.content.childNodes.length, shallow.content.childNodes.length, deep.content.firstChild !== t.content.firstChild);
        t.content.querySelector('#link').click();
        t.innerHTML = '<tr><td>row</td></tr><!--x-->';
        console.log(t.content.firstChild.tagName, t.content.childNodes.length, t.childNodes.length);
        var made = document.createElement('template');
        made.appendChild(document.createElement('b'));
        console.log(made.childNodes.length, made.content.childNodes.length, made.innerHTML === '');
        </script>",
    );
    t.step(1.0);
    ok(&t);
    assert_eq!(
        t.logs(),
        vec![
            "0 2 true true",
            "null 0 0 0",
            "1 inside k",
            "<p id=\"inside\" class=\"k\">in<img src=\"/tpl.png\"><script>console.log('template script ran')</script><input form=\"f\" name=\"b\"><a id=\"link\" href=\"/away\" onclick=\"console.log(5)\">go</a></p><!--c-->",
            "<template id=\"t\"><p id false",
            "2 0 true",
            "TR 2 0",
            "1 0 true",
        ]
    );
    let reqs = t.p.take_requests();
    assert!(reqs.iter().all(|r| !r.url.contains("tpl.png") && !r.url.contains("away")), "{:?}", reqs.iter().map(|r| &r.url).collect::<Vec<_>>());
}

#[test]
fn template_content_runs_and_loads_once_cloned_into_the_document() {
    let mut t = T::new(
        "<body><template id=t><script>console.log('ran ' + document.querySelectorAll('i').length)</script><i>x</i><img src=/later.png></template>
        <script>
        var t = document.getElementById('t');
        document.body.appendChild(document.importNode(t.content, true));
        document.body.appendChild(t.content.cloneNode(true));
        </script>",
    );
    t.step(1.0);
    ok(&t);
    // both copies ran (when inserted scripts run relative to the rest of the insertion is the
    // engine's general script timing, not a template matter)
    assert_eq!(t.logs().len(), 2, "{:?}", t.logs());
    assert!(t.logs().iter().all(|l| l.starts_with("ran ")));
    let reqs = t.p.take_requests();
    assert!(reqs.iter().any(|r| r.url.contains("later.png")), "{:?}", reqs.iter().map(|r| &r.url).collect::<Vec<_>>());
}

#[test]
fn node_iterators_move_off_removed_nodes() {
    let t = T::new(
        "<div id=r><p id=a>A</p><p id=b>B</p><p id=c>C</p></div><div id=s><i id=x></i><i id=y></i><i id=z></i></div>
        <script>
        var r = document.getElementById('r'), it = document.createNodeIterator(r, NodeFilter.SHOW_ELEMENT);
        function st(i) { return i.referenceNode.id + ' ' + i.pointerBeforeReferenceNode; }
        it.nextNode(); it.nextNode(); it.nextNode();
        document.getElementById('a').remove();
        console.log(st(it));
        document.getElementById('b').remove();
        console.log(st(it), it.nextNode().id);
        console.log(it.previousNode().id);
        document.getElementById('c').remove();
        console.log(st(it), it.nextNode());
        var s = document.getElementById('s'), it2 = document.createNodeIterator(s);
        it2.nextNode(); it2.nextNode(); it2.nextNode();
        s.textContent = 'q';
        console.log(st(it2), it2.nextNode().nodeType);
        var it3 = document.createNodeIterator(document.body, NodeFilter.SHOW_ELEMENT);
        it3.nextNode(); it3.nextNode(); it3.previousNode();
        r.remove();
        console.log(st(it3));
        </script>",
    );
    ok(&t);
    assert_eq!(t.logs(), vec!["b false", "r false c", "c", "r false null", "s false 3", "s true"]);
}

#[test]
fn many_dropped_node_iterators_keep_removal_cheap() {
    let t = T::new(
        "<div id=r><p id=a>A</p><p>B</p></div>
        <script>
        for (var i = 0; i < 100000; i++) document.createNodeIterator(document.body);
        var keep = document.createNodeIterator(document.getElementById('r'));
        keep.nextNode(); keep.nextNode();
        var t0 = Date.now();
        document.getElementById('r').removeChild(document.getElementById('a'));
        var ms = Date.now() - t0;
        console.log(keep.referenceNode.id, ms < 1000 ? 'fast' : 'slow ' + ms);
        </script>",
    );
    ok(&t);
    assert_eq!(t.logs(), vec!["r fast"]);
}
