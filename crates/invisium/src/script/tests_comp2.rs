//! Web components, second part: what the review asked for (no cycles through shadow roots,
//! closed trees in `composedPath`, retargeted hits and focus, bounded observers, slot
//! reassignment, `::part`).

use super::tests::T;
use super::StopHandle;
use std::time::Duration;

fn ok(t: &T) {
    assert_eq!(t.errors(), Vec::<&String>::new(), "console: {:?}", t.log);
}

/// A host may not go into its own shadow tree, by any insertion path, and nothing is removed
/// before the check.
#[test]
fn a_host_cannot_go_into_its_own_shadow_tree() {
    let t = T::new(
        "<body><script>
        var log = [];
        function tryIt(label, f) { try { f(); log.push(label + ':ok'); } catch (e) { log.push(label + ':' + e.name); } }
        var h = document.createElement('div'); document.body.appendChild(h);
        var r = h.attachShadow({ mode: 'open' });
        tryIt('append', function () { r.appendChild(h); });
        var inner = document.createElement('span'); r.appendChild(inner);
        var r2 = inner.attachShadow({ mode: 'open' });
        var deep = document.createElement('p'); r2.appendChild(deep);
        tryIt('nested', function () { r2.appendChild(h); });
        tryIt('insertBefore', function () { r2.insertBefore(h, deep); });
        tryIt('appendDeep', function () { deep.append(h); });
        tryIt('prepend', function () { deep.prepend('x', h); });
        tryIt('before', function () { deep.before(h); });
        tryIt('after', function () { deep.after(h); });
        tryIt('replaceChild', function () { r2.replaceChild(h, deep); });
        tryIt('replaceWith', function () { deep.replaceWith(h); });
        tryIt('replaceChildren', function () { r2.replaceChildren(h); });
        tryIt('innerHost', function () { deep.appendChild(inner); });
        var f = document.createDocumentFragment(); f.appendChild(h);
        tryIt('fragment', function () { r2.appendChild(f); });
        document.body.appendChild(h);
        console.log(log.join(' '));
        console.log(h.isConnected, deep.parentNode === r2, inner.parentNode === r, r2.childNodes.length, h.parentNode === document.body);
        </script>",
    );
    ok(&t);
    assert_eq!(
        t.logs(),
        vec![
            "append:HierarchyRequestError nested:HierarchyRequestError insertBefore:HierarchyRequestError \
             appendDeep:HierarchyRequestError prepend:HierarchyRequestError before:HierarchyRequestError \
             after:HierarchyRequestError replaceChild:HierarchyRequestError replaceWith:HierarchyRequestError \
             replaceChildren:HierarchyRequestError innerHost:HierarchyRequestError fragment:HierarchyRequestError",
            "true true true 1 true",
        ]
    );
}

/// `composedPath()` leaves out nodes of a closed tree for listeners outside it, and is empty
/// once dispatch is over.
#[test]
fn composed_path_hides_closed_trees() {
    let t = T::new(
        "<body><div id=host></div><script>
        var host = document.getElementById('host'), r = host.attachShadow({ mode: 'closed' });
        r.innerHTML = '<b id=b>x</b>';
        var b = r.getElementById('b'), outer, inner, kept;
        function name(x) { return x === window ? 'window' : x.nodeType === 11 ? '#root' : x.nodeName.toLowerCase(); }
        document.body.addEventListener('click', function (e) { outer = e.composedPath().map(name).join(' ') + ' / ' + name(e.target); kept = e; });
        b.addEventListener('click', function (e) { inner = e.composedPath().map(name).join(' '); });
        b.click();
        console.log(outer);
        console.log(inner);
        console.log(kept.composedPath().length, kept.target === host);
        </script>",
    );
    ok(&t);
    assert_eq!(
        t.logs(),
        vec!["div body html #document window / div", "b #root div body html #document window", "0 true"]
    );
}

/// Focus and hits inside a shadow tree are answered as the host outside it; inside the tree
/// they are answered as they are. `relatedTarget` is retargeted too, and user-input events are
/// composed.
#[test]
fn focus_and_hits_are_retargeted() {
    let t = T::new(
        "<style>body{margin:0} #host{position:absolute;left:0;top:0;width:100px;height:100px}</style>
        <body><button id=o>o</button><div id=host></div><script>
        var host = document.getElementById('host'), r = host.attachShadow({ mode: 'open' });
        r.innerHTML = '<div id=c style=\"width:100px;height:100px\"><input id=i></div>';
        var i = r.getElementById('i'), c = r.getElementById('c'), log = [];
        var o = document.getElementById('o');
        o.focus();
        o.addEventListener('blur', function (e) { log.push('blur rel host ' + (e.relatedTarget === host)); });
        document.addEventListener('focusin', function (e) { log.push('focusin at doc: target host ' + (e.target === host) + ', composed ' + e.composed); });
        i.focus();
        console.log(log.join(' | '));
        console.log(document.activeElement === host, r.activeElement === i);
        var hit = document.elementFromPoint(50, 50), hits = document.elementsFromPoint(50, 50);
        console.log(hit === host, r.elementFromPoint(50, 50) === c, hits.indexOf(host) >= 0, hits.indexOf(c) < 0, hits.indexOf(document.body) >= 0);
        </script>",
    );
    ok(&t);
    assert_eq!(
        t.logs(),
        vec![
            "blur rel host true | focusin at doc: target host true, composed true",
            "true true",
            "true true true true true",
        ]
    );
}

/// An observer flooded with records keeps at most 100,000 of them (and says so once).
#[test]
fn a_flooded_observer_keeps_a_bounded_queue() {
    let t = T::new(
        "<body><div id=d></div><script>
        var d = document.getElementById('d');
        var mo = new MutationObserver(function () {});
        mo.observe(d, { attributes: true });
        for (var i = 0; i < 120000; i++) d.setAttribute('data-n', i);
        console.log(mo.takeRecords().length);
        d.setAttribute('data-n', 'again');
        console.log(mo.takeRecords().length);
        </script>",
    );
    assert_eq!(t.logs(), vec!["100000", "1"]);
    assert_eq!(t.log.iter().filter(|l| l.contains("records are dropped")).count(), 1, "{:?}", t.log);
}

/// A callback that changes what it observes, again and again, is an endless script: the stop
/// handle ends it like any other, and memory does not grow meanwhile (one record per round).
#[test]
fn an_observer_feeding_itself_is_stopped_like_an_endless_script() {
    let mut t = T::new(
        "<body><div id=d></div><script>
        setTimeout(function () {
          var d = document.getElementById('d'), rounds = 0;
          var mo = new MutationObserver(function (recs) {
            rounds++;
            if (recs.length !== 1) console.log('records piled up: ' + recs.length);
            d.setAttribute('data-n', rounds);
          });
          mo.observe(d, { attributes: true });
          console.log('starting');
          d.setAttribute('data-n', 0);
        }, 10);
        </script>",
    );
    let h = StopHandle::new();
    t.p.script.as_mut().expect("engine").attach_stop(&h);
    let h2 = h.clone();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        h2.stop();
    });
    t.step(20.0);
    stopper.join().expect("stopper thread");
    assert!(h.is_stopped());
    t.step(100.0);
    assert!(t.p.script.as_ref().expect("engine").stopped());
    assert_eq!(t.logs(), vec!["starting"], "{:?}", t.log);
}

/// Slots follow `slot` attributes and child changes; each slot whose nodes changed hears
/// `slotchange`.
#[test]
fn slots_are_reassigned_when_attributes_or_children_change() {
    let t = T::new(
        "<body><div id=host><i id=x slot=a>x</i></div><script>
        var host = document.getElementById('host'), r = host.attachShadow({ mode: 'open' });
        r.innerHTML = '<slot name=a id=sa></slot><slot name=b id=sb></slot><slot id=sd></slot>';
        var sa = r.getElementById('sa'), sb = r.getElementById('sb'), sd = r.getElementById('sd'), x = document.getElementById('x');
        var heard = [];
        [sa, sb, sd].forEach(function (s) { s.addEventListener('slotchange', function () { heard.push(s.id); }); });
        function state() { return [sa, sb, sd].map(function (s) { return s.assignedNodes().length; }).join(','); }
        var steps = [state()];
        setTimeout(function () {
          heard.push('|');
          x.setAttribute('slot', 'b');
          steps.push(state());
          setTimeout(function () {
            heard.push('|');
            host.appendChild(document.createElement('em'));
            x.removeAttribute('slot');
            steps.push(state());
            setTimeout(function () {
              heard.push('|');
              host.removeChild(x);
              steps.push(state());
              setTimeout(function () { console.log(steps.join(' ')); console.log(heard.join(' ')); }, 0);
            }, 0);
          }, 0);
        }, 0);
        </script>",
    );
    ok(&t);
    let mut t = t;
    for k in 1..6 {
        t.step(k as f64 * 10.0);
    }
    assert_eq!(t.logs(), vec!["1,0,0 0,1,0 0,0,2 0,0,1", "sa | sa sb | sb sd | sd"]);
}

/// `::part()` from outside styles an exposed part; rules inside the shadow tree do not reach
/// out to the document.
#[test]
fn parts_are_styled_from_outside_and_inner_rules_stay_in() {
    let t = T::new(
        "<style>body{margin:0} i{display:block;height:1px} x-p::part(label){height:21px} x-p::part(nope){height:50px}</style>
        <body><x-p id=p></x-p><i id=out class=inner></i><script>
        var p = document.getElementById('p'), r = p.attachShadow({ mode: 'open' });
        r.innerHTML = '<style>.inner{height:7px} i{display:block;height:2px}</style><i id=l part=label></i><i id=k class=inner></i>';
        function h(e) { return e.getBoundingClientRect().height; }
        console.log(h(r.getElementById('l')), h(r.getElementById('k')), h(document.getElementById('out')));
        </script>",
    );
    ok(&t);
    assert_eq!(t.logs(), vec!["21 7 1"]);
}
