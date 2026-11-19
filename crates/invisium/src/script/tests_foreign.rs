//! Inline SVG and MathML as scripts see them: namespaces, name casing, createElementNS,
//! serialisation, selectors and attribute lookups with either spelling.

use super::tests::T;

#[test]
fn foreign_elements_have_namespaces_and_standard_names() {
    let t = T::new(
        "<!doctype html><body><svg id=s viewBox='0 0 2 2'><linearGradient id=g /><foreignObject><p id=p>x</p></foreignObject><title id=t>T</title></svg>
        <math id=m><mi>a</mi></math>
        <script>
        var s = document.getElementById('s'), g = document.getElementById('g'), fo = g.nextSibling, p = document.getElementById('p');
        console.log(s.tagName, s.localName, s.nodeName, s.namespaceURI);
        console.log(g.tagName, g.localName, fo.tagName, fo.namespaceURI);
        console.log(p.tagName, p.namespaceURI, document.body.tagName);
        var m = document.getElementById('m');
        console.log(m.tagName, m.namespaceURI, m.firstChild.localName);
        console.log(s.getAttribute('viewBox'), s.getAttribute('viewbox'), s.getAttributeNames().join());
        console.log(document.querySelector('linearGradient') === g, document.querySelector('foreignobject') === fo, document.querySelectorAll('svg *').length);
        console.log(document.getElementById('t') instanceof SVGElement, document.getElementById('t') instanceof HTMLElement);
        console.log(s.outerHTML);
        </script>",
    );
    assert_eq!(t.errors(), Vec::<&String>::new(), "{:?}", t.log);
    assert_eq!(
        t.logs(),
        vec![
            "svg svg svg http://www.w3.org/2000/svg",
            "linearGradient linearGradient foreignObject http://www.w3.org/2000/svg",
            "P http://www.w3.org/1999/xhtml BODY",
            "math http://www.w3.org/1998/Math/MathML mi",
            "0 0 2 2 0 0 2 2 id,viewBox",
            "true true 4",
            "true false",
            "<svg id=\"s\" viewBox=\"0 0 2 2\"><linearGradient id=\"g\"></linearGradient><foreignObject><p id=\"p\">x</p></foreignObject><title id=\"t\">T</title></svg>",
        ]
    );
}

#[test]
fn create_element_ns_and_inner_html_in_svg() {
    let t = T::new(
        "<!doctype html><body><svg id=s></svg>
        <script>
        var NS = 'http://www.w3.org/2000/svg', s = document.getElementById('s');
        var c = document.createElementNS(NS, 'clipPath'), h = document.createElementNS('http://www.w3.org/1999/xhtml', 'x:div');
        console.log(c.tagName, c.namespaceURI, c instanceof SVGElement, h.tagName, h.namespaceURI);
        s.innerHTML = '<circle r=1 /><foreignObject><b>x</b></foreignObject>';
        console.log(s.firstChild.namespaceURI, s.firstChild.localName, s.lastChild.tagName, s.lastChild.firstChild.tagName);
        s.appendChild(c);
        console.log(s.innerHTML);
        </script>",
    );
    assert_eq!(t.errors(), Vec::<&String>::new(), "{:?}", t.log);
    assert_eq!(
        t.logs(),
        vec![
            "clipPath http://www.w3.org/2000/svg true X:DIV http://www.w3.org/1999/xhtml",
            "http://www.w3.org/2000/svg circle foreignObject B",
            "<circle r=\"1\"></circle><foreignObject><b>x</b></foreignObject><clipPath></clipPath>",
        ]
    );
}

#[test]
fn namespaced_attributes() {
    let t = T::new(
        "<!doctype html><body><svg id=s xmlns:xlink='http://www.w3.org/1999/xlink'><use id=u xlink:href='#a' href='#b'/></svg><a id=h xlink:href=c></a>
        <script>
        var X = 'http://www.w3.org/1999/xlink', u = document.getElementById('u'), h = document.getElementById('h');
        console.log(u.getAttributeNS(X, 'href'), u.getAttributeNS(null, 'href'), u.hasAttributeNS(X, 'href'), u.getAttribute('xlink:href'));
        var at = u.attributes;
        for (var i = 0; i < at.length; i++) console.log(at[i].name, at[i].namespaceURI, at[i].prefix, at[i].localName);
        console.log(h.getAttributeNS(X, 'href'), h.getAttributeNS(null, 'xlink:href'));
        var x = document.getElementById('s').attributes[1];
        console.log(x.name, x.namespaceURI, x.prefix, x.localName);
        u.setAttributeNS(X, 'xlink:href', '#c');
        console.log(u.getAttributeNS(X, 'href'), u.getAttribute('xlink:href'));
        u.removeAttributeNS(X, 'href');
        console.log(u.hasAttributeNS(X, 'href'), u.getAttribute('href'));
        var d = document.createElement('div');
        d.setAttributeNS('urn:x', 'p:q', '1');
        console.log(d.getAttributeNS('urn:x', 'q'), d.attributes[0].namespaceURI, d.attributes[0].prefix, d.attributes[0].localName, d.getAttribute('p:q'));
        try { d.setAttributeNS(null, 'p:q', '1'); } catch (e) { console.log(e.name); }
        </script>",
    );
    assert_eq!(t.errors(), Vec::<&String>::new(), "{:?}", t.log);
    assert_eq!(
        t.logs(),
        vec![
            "#a #b true #a",
            "id null null id",
            "xlink:href http://www.w3.org/1999/xlink xlink href",
            "href null null href",
            "null c",
            "xmlns:xlink http://www.w3.org/2000/xmlns/ xmlns xlink",
            "#c #c",
            "false #b",
            "1 urn:x p q 1",
            "NamespaceError",
        ]
    );
}

#[test]
fn elements_in_no_or_an_unknown_namespace_are_inert() {
    let mut t = T::new(
        "<!doctype html><body><div id=box></div>
        <script>
        var box = document.getElementById('box'), U = 'http://example.com/ns', out = [];
        ['script', 'img', 'iframe', 'style', 'form'].forEach(function (name, i) {
          var e = document.createElementNS(i % 2 ? null : U, name);
          console.log(e.namespaceURI, e.localName, e.tagName, e.nodeName, e.prefix, e instanceof HTMLElement, e instanceof Element);
          e.setAttribute('src', 'x' + i + '.png');
          e.setAttribute('href', 'x' + i + '.css');
          e.setAttribute('rel', 'stylesheet');
          e.textContent = name === 'script' ? 'window.ran = 1' : name === 'style' ? 'div { display: none }' : '';
          box.appendChild(e);
          out.push(e);
        });
        var link = document.createElementNS(U, 'link'); link.setAttribute('rel', 'stylesheet'); link.setAttribute('href', 'y.css'); box.appendChild(link);
        console.log(document.forms.length, document.images.length, document.scripts.length, document.querySelectorAll('script').length);
        console.log(box.innerHTML);
        var c = out[1].cloneNode(true);
        console.log(c.namespaceURI, c.localName);
        </script>
        <script>console.log(typeof window.ran, getComputedStyle(document.getElementById('box')).display, document.styleSheets.length);</script>",
    );
    t.step(1.0);
    assert_eq!(t.errors(), Vec::<&String>::new(), "{:?}", t.log);
    assert_eq!(
        t.logs(),
        vec![
            "http://example.com/ns script script script null false true",
            "null img img img null false true",
            "http://example.com/ns iframe iframe iframe null false true",
            "null style style style null false true",
            "http://example.com/ns form form form null false true",
            "0 0 2 2",
            "<script src=\"x0.png\" href=\"x0.css\" rel=\"stylesheet\">window.ran = 1</script><img src=\"x1.png\" href=\"x1.css\" rel=\"stylesheet\"></img><iframe src=\"x2.png\" href=\"x2.css\" rel=\"stylesheet\"></iframe><style src=\"x3.png\" href=\"x3.css\" rel=\"stylesheet\">div { display: none }</style><form src=\"x4.png\" href=\"x4.css\" rel=\"stylesheet\"></form><link rel=\"stylesheet\" href=\"y.css\"></link>",
            "null img",
            "undefined block 0",
        ]
    );
    // nothing was requested: no image, frame or style sheet loads
    assert!(t.p.take_requests().is_empty());
    assert!(t.p.take_frame_requests().is_empty());
    // the control: the same made as HTML elements does load
    let mut h = T::new("<body><script>var i = document.createElement('img'); i.src = 'x.png'; document.body.appendChild(i); var f = document.createElement('iframe'); f.src = 'f.html'; document.body.appendChild(f);</script>");
    h.step(1.0);
    assert!(!h.p.take_requests().is_empty());
    assert!(!h.p.take_frame_requests().is_empty());
}

#[test]
fn prefixes_and_written_case() {
    let t = T::new(
        "<!doctype html><body><svg id=s></svg>
        <script>
        var S = 'http://www.w3.org/2000/svg', H = 'http://www.w3.org/1999/xhtml';
        var r = document.createElementNS(S, 'svg:rect');
        console.log(r.tagName, r.localName, r.prefix, r.namespaceURI, r instanceof SVGElement);
        var d = document.createElementNS(H, 'DIV');
        console.log(d.tagName, d.localName, d instanceof HTMLDivElement, d instanceof HTMLElement);
        var f = document.createElementNS(S, 'fooBar'), g = document.createElementNS(S, 'linearGradient');
        console.log(f.tagName, f.localName, g.tagName);
        var s = document.getElementById('s'); s.appendChild(r); s.appendChild(f);
        console.log(s.innerHTML, document.querySelector('rect') === r);
        try { document.createElementNS(null, 'a:b'); } catch (e) { console.log('threw'); }
        </script>",
    );
    assert_eq!(t.errors(), Vec::<&String>::new(), "{:?}", t.log);
    assert_eq!(
        t.logs(),
        vec![
            "svg:rect rect svg http://www.w3.org/2000/svg true",
            "DIV DIV false true",
            "fooBar fooBar linearGradient",
            "<svg:rect></svg:rect><fooBar></fooBar> true",
            "threw",
        ]
    );
}

#[test]
fn fragments_parsed_for_a_no_namespace_context() {
    let mut t = T::new(
        "<!doctype html><body><div id=probe>p</div>
        <script>
        function d(e) { return e.nodeType !== 1 ? '#' + e.nodeType : e.localName + ':' + e.namespaceURI + ':' + (e instanceof HTMLElement); }
        function kids(e) { var o = []; for (var c = e.firstChild; c; c = c.nextSibling) o.push(d(c)); return o.join(' '); }
        var base = document.baseURI;
        var x = document.createElementNS(null, 'x'); document.body.append(x);
        x.innerHTML = '<style>*{color:red}</style><iframe src=u></iframe><a href=u>k</a><base href=//e/>';
        console.log(kids(x));
        console.log(x.firstChild.textContent, document.links.length, document.baseURI === base, document.styleSheets.length);
        x.insertAdjacentHTML('beforeend', '<link rel=stylesheet href=s.css><script>window.ran = 1<' + '/script>');
        console.log(kids(x));
        console.log(kids(x.lastChild));
        var y = x.firstChild; y.outerHTML = '<form><input></form>';
        console.log(kids(x), document.forms.length);
        var u = document.createElementNS('urn:u', 'u'); document.body.append(u);
        u.innerHTML = '<style>p</style><img src=i.png><p>t<style>q</style></p>';
        console.log(kids(u), u.firstChild.namespaceURI, kids(u.lastChild));
        </script>
        <script>console.log(getComputedStyle(document.getElementById('probe')).color, typeof window.ran);</script>",
    );
    t.step(1.0);
    assert_eq!(t.errors(), Vec::<&String>::new(), "{:?}", t.log);
    assert_eq!(
        t.logs(),
        vec![
            "style:null:false iframe:null:false a:null:false base:null:false",
            "*{color:red} 0 true 0",
            // in foreign content <link> is no void element: the <script> is inside it
            "style:null:false iframe:null:false a:null:false base:null:false link:null:false",
            "script:null:false",
            "form:null:false iframe:null:false a:null:false base:null:false link:null:false 0",
            "style:urn:u:false img:http://www.w3.org/1999/xhtml:true p:http://www.w3.org/1999/xhtml:true urn:u #3 style:http://www.w3.org/1999/xhtml:true",
            "rgb(0, 0, 0) undefined",
        ]
    );
    // only the HTML <img> (breakout list) asked for anything; the frame and links did not
    let reqs = t.p.take_requests();
    assert_eq!(reqs.len(), 1, "{}", reqs.len());
    assert!(t.p.take_frame_requests().is_empty());
}

#[test]
fn fragments_for_svg_mathml_and_raw_text_named_contexts() {
    let t = T::new(
        "<!doctype html><body><svg id=s></svg><math id=m></math>
        <script>
        function d(e) { return e.nodeType !== 1 ? '#' + e.nodeType + e.data : e.localName + ':' + e.namespaceURI.split('/').pop(); }
        function kids(e) { var o = []; for (var c = e.firstChild; c; c = c.nextSibling) o.push(d(c)); return o.join(' '); }
        var s = document.getElementById('s'), m = document.getElementById('m');
        s.innerHTML = '<style>a{}</style><linearGradient/><p>x</p>';
        console.log(kids(s));
        m.innerHTML = '<mi>x</mi><div>y</div>';
        console.log(kids(m), kids(m.firstChild));
        ['script', 'style', 'textarea', 'title'].forEach(function (name) {
          var e = document.createElementNS(null, name);
          e.innerHTML = '<b>&amp;</b>';
          console.log(name, kids(e), e.textContent);
        });
        </script>",
    );
    assert_eq!(t.errors(), Vec::<&String>::new(), "{:?}", t.log);
    assert_eq!(
        t.logs(),
        vec![
            "style:svg linearGradient:svg p:xhtml",
            "mi:MathML div:xhtml #3x",
            "script b:xhtml &",
            "style b:xhtml &",
            "textarea b:xhtml &",
            "title b:xhtml &",
        ]
    );
}
