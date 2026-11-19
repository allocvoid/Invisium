//! `getComputedStyle`, second round: custom properties on static pages, used insets, values the
//! style does not keep, number formatting, and `element.style` limits.

use super::tests::T;

fn run(html: &str) -> Vec<String> {
    let t = T::new(html);
    assert!(t.errors().is_empty(), "{:?}", t.errors());
    t.logs().into_iter().map(String::from).collect()
}

#[test]
fn custom_properties_read_on_a_static_page() {
    let logs = run("<style>
        :root { --gap: 8px; --brand: #0af; --sum: calc(var(--gap) * 2); --a: var(--b); --b: var(--a); --none: var(--missing); }
        .card { --brand: red; --fallback: var(--missing, 3px); }
        .reset { --gap: initial; }
        </style><body><div class=card id=c><span id=s>x</span></div><p class=reset id=r>y</p><script>
        var cs = function (e) { return getComputedStyle(e); };
        var root = cs(document.documentElement), c = cs(document.getElementById('c')), s = cs(document.getElementById('s')), r = cs(document.getElementById('r'));
        console.log(root.getPropertyValue('--gap'), root.getPropertyValue('--brand'), root.getPropertyValue('--sum'));
        console.log(c.getPropertyValue('--brand'), s.getPropertyValue('--brand'), s.getPropertyValue('--gap'), c.getPropertyValue('--fallback'));
        console.log(JSON.stringify([root.getPropertyValue('--a'), root.getPropertyValue('--none'), r.getPropertyValue('--gap'), root.getPropertyValue('--nope'), root.getPropertyValue('--GAP')]));
        </script>");
    assert_eq!(logs[0], "8px #0af calc(8px * 2)");
    assert_eq!(logs[1], "red red 8px 3px");
    // cycles and missing references are guaranteed-invalid; `initial` is unset; names are case-sensitive
    assert_eq!(logs[2], "[\"\",\"\",\"\",\"\",\"\"]");
}

#[test]
fn registered_custom_properties_honour_inherits_and_initial_values() {
    let logs = run("<style>
        @property --local { syntax: \"*\"; inherits: false; initial-value: 1px }
        @property --shared { syntax: \"*\"; inherits: true; initial-value: 7px }
        #a { --local: 30px; --shared: 11px }
        </style><body><div id=a><div id=b>x</div></div><div id=d>z</div><script>
        var g = function (id, p) { return getComputedStyle(document.getElementById(id)).getPropertyValue(p); };
        console.log(g('a', '--local'), g('b', '--local'), g('a', '--shared'), g('b', '--shared'), g('d', '--shared'));
        </script>");
    assert_eq!(logs, vec!["30px 1px 11px 11px 7px"]);
}

#[test]
fn custom_property_maps_are_shared_not_copied() {
    // 20,000 elements under a root with 200 custom properties: one map
    let mut css = String::from(":root{");
    for i in 0..200 {
        css.push_str(&format!("--v{i}: {i}px;"));
    }
    css.push('}');
    let mut html = format!("<style>{css}</style><body>");
    for i in 0..20_000 {
        html.push_str(if i % 2 == 0 { "<div>a</div>" } else { "<p>b</p>" });
    }
    let t = T::new(&html);
    let store = t.p.styles();
    let mut maps: Vec<*const crate::style::VarMap> = store.styles.iter().filter_map(|s| s.vars.as_ref().map(std::rc::Rc::as_ptr)).collect();
    maps.sort();
    maps.dedup();
    let entries: usize = maps.iter().map(|m| map_len(store, *m)).sum();
    assert_eq!(maps.len(), 1, "distinct custom-property maps");
    assert_eq!(entries, 200);
}

/// Entries of the map behind `ptr`, found again through the store.
fn map_len(store: &crate::style::StyleStore, ptr: *const crate::style::VarMap) -> usize {
    store.styles.iter().filter_map(|s| s.vars.as_ref()).find(|v| std::rc::Rc::as_ptr(v) == ptr).map_or(0, |v| v.own.len())
}

#[test]
fn names_from_script_are_not_interned() {
    // The table of names is shared by every test thread, and other tests (the parser's) intern
    // thousands of names of their own while this one runs. Interning these 3,020 names would
    // add at least 3,000 on EVERY attempt, so one quiet attempt is proof that it does not.
    let mut least = usize::MAX;
    for round in 0..40 {
        let mut t = T::new("<body style='--x: 1px'><script>var cs = getComputedStyle(document.body);</script>");
        let before = crate::atom::Atom::count();
        t.p.eval(&format!(
            "var long = '--' + 'x'.repeat(1e6) + {round}, r = '';
             for (var i = 0; i < 20; i++) r = cs.getPropertyValue(long);
             for (var i = 0; i < 3000; i++) r += cs.getPropertyValue('--name-{round}-' + i + 'y'.repeat(100));
             console.log(JSON.stringify(r), cs.getPropertyValue('--x'));"
        ));
        t.step(1.0);
        assert_eq!(t.logs(), vec!["\"\" 1px"]);
        least = least.min(crate::atom::Atom::count() - before);
        if least < 1000 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(least < 1000, "interned {least}");
}

#[test]
fn positioned_boxes_read_used_insets() {
    let logs = run("<body style='margin:0'>
        <div id=r1 style='position:relative'>a</div>
        <div id=r2 style='position:relative;bottom:5px;right:10%'>b</div>
        <div style='position:relative;width:200px;height:100px;border:3px solid;padding:7px'>
          <div id=a style='position:absolute;left:20px;top:auto;width:30px;height:10px;margin:2px'></div></div>
        <div id=s style='top:auto'>c</div>
        <script>
        var cs = function (id) { return getComputedStyle(document.getElementById(id)); };
        console.log(cs('r1').top, cs('r1').left, cs('r2').top, cs('r2').bottom, cs('r2').left);
        var a = cs('a');
        console.log(a.left, a.top, a.right, a.bottom);
        console.log(cs('s').top);
        </script>");
    assert_eq!(logs[0], "0px 0px -5px 5px -80px");
    // static position inside the padding box: top = padding 7 (margin 2 not included), right =
    // 214 - (20 + 2 + 30 + 2), bottom = 114 - (7 + 2 + 10 + 2)
    assert_eq!(logs[1], "20px 7px 160px 93px");
    assert_eq!(logs[2], "auto");
}

#[test]
fn values_the_style_does_not_keep_read_empty() {
    let logs = run("<body><div id=d style='user-select:none;text-shadow:1px 1px red;clip-path:circle(5px);direction:rtl;filter:blur(2px);grid-auto-columns:40px'>x</div><script>
        var cs = getComputedStyle(document.getElementById('d'));
        console.log(JSON.stringify([cs.userSelect, cs.textShadow, cs.clipPath, cs.direction, cs.filter, cs.gridAutoColumns, cs.getPropertyValue('writing-mode')]));
        </script>");
    assert_eq!(logs, vec!["[\"\",\"\",\"\",\"\",\"\",\"\",\"\"]"]);
}

#[test]
fn transform_numbers_print_like_browsers() {
    let logs = run("<body><div id=a style='transform:rotate(90deg)'>x</div><div id=b style='transform:rotate(30deg) scale(1.5)'>y</div><script>
        console.log(getComputedStyle(document.getElementById('a')).transform);
        console.log(getComputedStyle(document.getElementById('b')).transform);
        </script>");
    assert_eq!(logs[0], "matrix(6.12323e-17, 1, -1, 6.12323e-17, 0, 0)");
    assert_eq!(logs[1], "matrix(1.29904, 0.75, -0.75, 1.29904, 0, 0)");
}

#[test]
fn inline_style_limits_and_invalid_values() {
    let logs = run("<body><div id=d>x</div><script>
        var s = document.getElementById('d').style;
        s.width = '10';
        console.log(JSON.stringify(s.width));
        s.cssText = 'color: red !important; bogus: 1';
        console.log(s.cssText, s.length, s.getPropertyPriority('color'));
        var big = '';
        while (big.length < 1100000) big += 'margin-left: ' + big.length + 'px; ';
        s.cssText = big;
        var text = document.getElementById('d').getAttribute('style');
        console.log(s.length, text.length <= 1048576, /px;$/.test(text));
        var parts = [];
        for (var i = 0; i < 300; i++) parts.push('--p' + i + ': ' + i);
        s.cssText = parts.join(';');
        console.log(s.length, s[0], s[250], s[299], s[300] === undefined, s.item(299));
        </script>");
    assert_eq!(logs[0], "\"\"");
    assert_eq!(logs[1], "color: red !important; 1 important");
    assert_eq!(logs[2], "1 true true");
    assert_eq!(logs[3], "300 --p0 --p250 --p299 true --p299");
}
