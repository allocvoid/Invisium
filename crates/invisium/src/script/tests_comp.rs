//! Web components and the DOM machinery they lean on: mutation observers, shadow trees, slots,
//! custom-element states.

use super::tests::T;

fn ok(t: &T) {
    assert_eq!(t.errors(), Vec::<&String>::new(), "console: {:?}", t.log);
}

#[test]
fn mutation_observers_hear_child_attribute_and_text_changes_in_a_microtask() {
    let t = T::new(
        "<body><div id=box><p id=a>x</p></div><script>
        var box = document.getElementById('box'), seen = [];
        var mo = new MutationObserver(function (recs, o) {
          console.log('batch', recs.length, o === mo);
          recs.forEach(function (r) {
            seen.push(r.type + ':' + (r.target.id || r.target.nodeName) + ':' + r.addedNodes.length + '/' + r.removedNodes.length +
              ':' + r.attributeName + ':' + r.oldValue + ':' + (r.previousSibling && r.previousSibling.id) + ':' + (r.nextSibling && r.nextSibling.id));
          });
        });
        mo.observe(box, { childList: true, attributes: true, attributeOldValue: true, subtree: true, characterData: true, characterDataOldValue: true });
        var b = document.createElement('p'); b.id = 'b';
        box.appendChild(b);
        box.setAttribute('data-x', '1');
        box.setAttribute('data-x', '2');
        document.getElementById('a').firstChild.data = 'y';
        document.getElementById('a').remove();
        console.log('sync', seen.length);
        Promise.resolve().then(function () { console.log(seen.join(' | ')); });
        </script>",
    );
    ok(&t);
    assert_eq!(
        t.logs(),
        vec![
            "sync 0",
            "batch 5 true",
            "childList:box:1/0:null:null:a:null | attributes:box:0/0:data-x:null:null:null | attributes:box:0/0:data-x:1:null:null | \
             characterData:#text:0/0:null:x:null:null | childList:box:0/1:null:null:null:b",
        ]
    );
}

#[test]
fn mutation_observer_options_filter_and_disconnect() {
    let t = T::new(
        "<body><div id=box><span></span></div><script>
        var box = document.getElementById('box'), n = 0, recs = null;
        var only = new MutationObserver(function (r) { n += r.length; });
        only.observe(box, { attributeFilter: ['class'] });
        box.setAttribute('title', 't');
        box.className = 'c';
        box.firstChild.setAttribute('class', 'deep');
        var gone = new MutationObserver(function () { console.log('never'); });
        gone.observe(box, { childList: true });
        box.appendChild(document.createElement('i'));
        recs = gone.takeRecords();
        gone.disconnect();
        box.appendChild(document.createElement('b'));
        var bad = '';
        try { new MutationObserver(function () {}).observe(box, {}); } catch (e) { bad = e.name; }
        setTimeout(function () { console.log(n, recs.length, recs[0].addedNodes[0].localName, bad); }, 0);
        </script>",
    );
    ok(&t);
    assert_eq!(t.logs(), vec!["1 1 i TypeError"]);
}

/// Polymer's `microTask` (and so `dom-if` rendering) runs from a mutation observer on a text node.
#[test]
fn a_polymer_style_microtask_runs() {
    let t = T::new(
        "<body><script>
        var node = document.createTextNode(''), queue = [], counter = 0;
        new MutationObserver(function () { var q = queue; queue = []; q.forEach(function (f) { f(); }); })
          .observe(node, { characterData: true });
        function microTask(f) { node.textContent = counter++; queue.push(f); }
        microTask(function () { console.log('ran'); });
        </script>",
    );
    ok(&t);
    assert_eq!(t.logs(), vec!["ran"]);
}

/// A shadow tree is drawn in place of the host's children; slots show what is assigned to them
/// (named, default, fallback); unassigned children are not drawn.
#[test]
fn shadow_trees_render_with_slots() {
    let t = T::new(
        "<style>body{margin:0} p{margin:0} x-card{display:block}</style><body>
        <x-card id=card><p slot=title style='height:10px'>T</p><p id=body style='height:20px'>B</p><p slot=nowhere id=lost style='height:40px'>L</p></x-card>
        <script>
        var card = document.getElementById('card');
        var root = card.attachShadow({ mode: 'open' });
        root.innerHTML = '<div id=head style=\"height:5px\"><slot name=title></slot></div><slot></slot><slot name=foot><div id=fb style=\"height:7px\">fallback</div></slot>';
        function h(e) { return e.getBoundingClientRect().height; }
        console.log(h(card), h(root.getElementById('head')), h(document.getElementById('body')), h(document.getElementById('lost')), h(root.getElementById('fb')));
        console.log(card.shadowRoot === root, root.host === card, root.mode, root.parentNode, root.getRootNode() === root);
        var title = card.querySelector('[slot=title]'), s = root.querySelector('slot[name=title]');
        console.log(title.assignedSlot === s, s.assignedNodes().length, s.assignedElements()[0] === title, document.getElementById('lost').assignedSlot);
        console.log(root.querySelector('slot:not([name])').assignedNodes().length, root.querySelector('slot[name=foot]').assignedNodes({ flatten: true })[0] === root.getElementById('fb'));
        console.log(title.isConnected, root.isConnected, root.getElementById('fb').isConnected, root.getElementById('fb').getRootNode() === root, root.getElementById('fb').getRootNode({ composed: true }) === document);
        console.log(document.querySelector('#fb'), card.children.length);
        </script>",
    );
    ok(&t);
    // card: head 5 (the 10px title overflows it), #body 20 in the default slot, fallback 7
    let l = t.logs();
    assert_eq!(l[0], "32 5 20 0 7", "{l:?}");
    assert_eq!(&l[1..], ["true true open null true", "true 1 true null", "1 true", "true true true true true", "null 3"]);
}

/// Styles of a shadow tree apply only inside it; document styles do not reach in (but
/// inherited values do); `:host` and `::slotted()` style the host and the slotted children,
/// and the outer document wins over `:host` for normal declarations.
#[test]
fn shadow_styles_are_scoped() {
    let t = T::new(
        "<style>body{margin:0;color:rgb(0, 0, 255)} p{height:11px} .in{height:99px} x-a{width:300px}</style><body>
        <x-a id=a><p id=lp class=in>light</p></x-a><p id=out class=in>outside</p>
        <script>
        var a = document.getElementById('a'), r = a.attachShadow({ mode: 'open' });
        r.innerHTML = '<style>:host{display:block;width:100px;height:50px} p{height:3px} .in{height:4px} ::slotted(p){height:6px} :host(#a) span{display:block;height:8px}</style><p class=in id=sp>shadow</p><span id=sp2></span><slot></slot>';
        function h(e) { return e.getBoundingClientRect().height; }
        var cs = getComputedStyle(r.getElementById('sp'));
        console.log(h(r.getElementById('sp')), h(r.getElementById('sp2')), h(document.getElementById('lp')), h(document.getElementById('out')));
        console.log(a.getBoundingClientRect().width, h(a), cs.color);
        </script>",
    );
    ok(&t);
    // light #lp: the document's `.in` (outer tree) beats `::slotted(p)` from the shadow tree
    assert_eq!(t.logs(), vec!["4 8 99 99", "300 50 rgb(0, 0, 255)"]);
}

#[test]
fn declarative_shadow_roots_are_attached_by_the_parser() {
    let t = T::new(
        "<style>body{margin:0}</style><body><div id=host><template shadowrootmode=open><style>b{display:block;height:12px}</style><b id=in>x</b><slot></slot></template><i id=light style='display:block;height:3px'>y</i></div>
        <script>
        var host = document.getElementById('host');
        console.log(!!host.shadowRoot, host.shadowRoot && host.shadowRoot.getElementById('in').localName, host.querySelector('template'), host.getBoundingClientRect().height);
        var again = host.attachShadow({ mode: 'open' });
        console.log(again === host.shadowRoot, again.childNodes.length);
        </script>",
    );
    ok(&t);
    assert_eq!(t.logs(), vec!["true b null 15", "true 0"]);
}

/// `:defined` matches built-in elements and defined custom elements, not undefined ones;
/// custom elements in shadow trees connect and upgrade with their host.
#[test]
fn defined_and_custom_elements_in_shadow_trees() {
    let t = T::new(
        "<style>body{margin:0} x-later{display:block;height:10px} x-later:not(:defined){display:none} div:defined{height:2px}</style><body>
        <x-later id=l></x-later><div id=d></div>
        <x-outer id=o></x-outer>
        <script>
        function h(id) { return document.getElementById(id).getBoundingClientRect().height; }
        console.log('before', h('l'), h('d'), document.querySelectorAll(':defined').length > 3, document.querySelector('x-later:defined'));
        customElements.define('x-later', class extends HTMLElement {});
        console.log('after', h('l'), document.querySelector('x-later:defined') !== null);
        var log = [];
        customElements.define('x-inner', class extends HTMLElement { connectedCallback() { log.push('inner ' + this.isConnected + ' ' + (this.getRootNode().host && this.getRootNode().host.id)); } });
        customElements.define('x-outer', class extends HTMLElement {
          connectedCallback() { var r = this.attachShadow({ mode: 'closed' }); r.innerHTML = '<x-inner></x-inner>'; log.push('outer ' + (this.shadowRoot === null)); }
        });
        console.log(log.join(', '));
        </script>",
    );
    ok(&t);
    assert_eq!(t.logs(), vec!["before 0 2 true null", "after 10 true", "inner true o, outer true"]);
}

/// Events from inside a shadow tree reach listeners outside retargeted to the host; a
/// non-composed event stops at the shadow root; slotted nodes' events pass through the slot.
#[test]
fn events_cross_shadow_boundaries() {
    let t = T::new(
        "<body><div id=host><span id=light>l</span></div>
        <script>
        var host = document.getElementById('host'), r = host.attachShadow({ mode: 'open' });
        r.innerHTML = '<button id=b>x</button><slot id=s></slot>';
        var b = r.getElementById('b'), seen = [];
        document.body.addEventListener('ping', function (e) { seen.push('body:' + e.target.id + ':' + e.composedPath().length); });
        host.addEventListener('ping', function (e) { seen.push('host:' + e.target.id); });
        r.addEventListener('ping', function (e) { seen.push('root:' + e.target.id); });
        r.getElementById('s').addEventListener('ping', function (e) { seen.push('slot:' + e.target.id); });
        b.dispatchEvent(new Event('ping', { bubbles: true, composed: true }));
        b.dispatchEvent(new Event('ping', { bubbles: true }));
        var ev = new Event('ping', { bubbles: true });
        document.getElementById('light').dispatchEvent(ev);
        console.log(seen.join(' '));
        var changes = 0;
        r.getElementById('s').addEventListener('slotchange', function () { changes++; });
        host.appendChild(document.createElement('em'));
        setTimeout(function () { console.log('slotchange', changes); }, 0);
        </script>",
    );
    ok(&t);
    assert_eq!(
        t.logs(),
        vec![
            "root:b host:host body:host:7 root:b slot:light root:light host:light body:light:8",
            "slotchange 1",
        ]
    );
}

#[test]
fn adopted_style_sheets_and_parts() {
    let t = T::new(
        "<style>body{margin:0} x-p::part(label){height:21px}</style><body><x-p id=p></x-p>
        <script>
        var p = document.getElementById('p'), r = p.attachShadow({ mode: 'open' });
        r.innerHTML = '<i id=l part=label></i><i id=k></i>';
        var sheet = new CSSStyleSheet();
        sheet.replaceSync('i{display:block;height:5px}');
        r.adoptedStyleSheets = [sheet];
        function h(id) { return r.getElementById(id).getBoundingClientRect().height; }
        console.log(h('l'), h('k'), r.adoptedStyleSheets.length, 'adoptedStyleSheets' in Document.prototype);
        sheet.replaceSync('i{display:block;height:9px}');
        console.log(h('k'));
        </script>",
    );
    ok(&t);
    assert_eq!(t.logs(), vec!["21 5 1 true", "9"]);
}

#[test]
fn dir_and_lang_follow_attributes() {
    let t = T::new(
        "<style>body{margin:0} i{display:block;height:1px} i:dir(rtl){height:2px} i:lang(en){height:3px} i:lang(fr, de-ch){height:4px} i:dir(sideways){height:9px}</style>
        <body><div lang=en-GB><i id=a></i><div dir=rtl lang=FR-be><i id=b></i><i id=c lang=de-CH-1996></i><i id=d dir=ltr lang=''></i></div></div><i id=e></i>
        <div dir=auto><i id=f>\u{5d0}bc</i></div>
        <script>
        function h(id) { return document.getElementById(id).getBoundingClientRect().height; }
        console.log(['a', 'b', 'c', 'd', 'e', 'f'].map(h).join(' '));
        document.getElementById('b').parentNode.setAttribute('lang', 'it');
        document.getElementById('e').setAttribute('lang', 'en');
        document.getElementById('f').parentNode.setAttribute('dir', 'ltr');
        </script>",
    );
    ok(&t);
    assert_eq!(t.logs(), vec!["3 4 4 1 1 2"]);
    let mut t = t;
    t.step(10.0);
    let heights: Vec<f32> = ["b", "e", "f"]
        .iter()
        .map(|id| {
            let n = t.p.document().element_by_id(id);
            let b = t.p.layout().box_for_node(n);
            t.p.layout().boxes[b as usize].h
        })
        .collect();
    assert_eq!(heights, vec![2.0, 3.0, 1.0]);
}

/// iron-fit-behavior decides whether a dialog is already positioned from `top`/`left` being
/// `auto`, and whether it has size limits from `max-*` being `none`.
#[test]
fn computed_insets_and_size_limits_use_keywords() {
    let t = T::new(
        "<body><div id=s></div><div id=p style='position:absolute;top:5px;left:10%;max-width:300px'></div><script>
        var s = getComputedStyle(document.getElementById('s')), p = getComputedStyle(document.getElementById('p'));
        console.log(s.top, s.left, s.right, s.bottom, s.maxWidth, s.maxHeight, s.minWidth);
        console.log(p.top, p.left, p.maxWidth);
        </script>",
    );
    ok(&t);
    // a positioned box's percentage inset resolves against its containing block (800px wide)
    assert_eq!(t.logs(), vec!["auto auto auto auto none none auto", "5px 80px 300px"]);
}
