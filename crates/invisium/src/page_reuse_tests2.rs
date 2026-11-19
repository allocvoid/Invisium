//! Layout reuse, fix round: form controls and what layout reads below elements, inline SVG and
//! replaced elements with `display: contents`, animation frames reading geometry, store growth.

use super::tests::T;
use crate::layout::reuse;

fn width(t: &mut T, id: &str) -> f32 {
    t.ask(&format!("console.log(g('{id}').offsetWidth)"))[0].parse().unwrap()
}

#[test]
fn form_controls_and_what_layout_reads_below_them() {
    let body = "<select id=s1><option id=o1>a</option></select><select id=s2><optgroup label=G><option id=o2>a</option></optgroup></select>\
        <textarea id=ta>x</textarea><input id=in value=v><input id=bt type=button value=go>\
        <details id=d><summary>sum</summary><p>inside the details</p></details><ol id=ol><li>one<li id=li2>two</ol>";
    let mut t = T::new("", body);
    // option text, also under an optgroup (which has no style: display none), by any means
    for (sel, js) in [
        ("s1", "g('o1').textContent='a much longer option label'"),
        ("s2", "g('o2').textContent='a much longer option label'"),
        ("s2", "g('o2').append(' and even more words')"),
        ("s2", "g('o2').innerHTML='x'"),
    ] {
        let before = width(&mut t, sel);
        let (runs, _) = t.count(js);
        assert!(runs >= 1, "{js}: kept the layout");
        assert_ne!(width(&mut t, sel), before, "{js}: the select kept its width");
        t.assert_fresh(js);
    }
    // a text field's value is painted, not laid out
    let (tw, iw) = (width(&mut t, "ta"), width(&mut t, "in"));
    let (runs, _) = t.count("g('ta').value='a long text typed in by a script'; g('in').value='also long, much longer than before'");
    assert_eq!(runs, 0, "{}", reuse::last_layout_cause());
    assert_eq!((width(&mut t, "ta"), width(&mut t, "in")), (tw, iw));
    t.assert_fresh("field values");
    t.count("g('ta').textContent='default text set from script'");
    t.assert_fresh("textarea text");
    // a button's label is laid out
    let bw = width(&mut t, "bt");
    let (runs, _) = t.count("g('bt').setAttribute('value','a much longer button label')");
    assert!(runs >= 1);
    assert!(width(&mut t, "bt") > bw);
    t.assert_fresh("button label");
    // details open and close
    let h = |t: &mut T| -> f32 { t.ask("console.log(g('d').offsetHeight)")[0].parse().unwrap() };
    let closed = h(&mut t);
    for (js, open) in [("g('d').open=true", true), ("g('d').open=false", false)] {
        let (runs, _) = t.count(js);
        assert!(runs >= 1, "{js}: kept the layout");
        assert_eq!(h(&mut t) > closed, open, "{js}");
        t.assert_fresh(js);
    }
    // list item numbers
    for js in ["g('li2').setAttribute('value','7')", "g('ol').setAttribute('start','40')"] {
        let (runs, _) = t.count(js);
        assert!(runs >= 1, "{js}: kept the layout");
        t.assert_fresh(js);
    }
}

#[test]
fn svg_inside_and_replaced_elements_with_display_contents() {
    let body = "<svg id=v width=100 height=50><circle id=c cx=10 cy=10 r=5 fill=red></circle></svg>\
        <svg id=dc style='display:contents'><text id=tx>svg text</text></svg><img id=im style='display:contents'><p id=p>after</p>";
    let mut t = T::new("", body);
    // replaced elements with `display: contents` make no boxes, nor do their children
    for n in ["dc", "tx", "im"] {
        let node = t.p.doc.element_by_id(n);
        assert!(node != crate::dom::NO_NODE);
        assert!(t.p.tree.boxes.iter().all(|b| b.node != node), "{n} has a box");
    }
    // what changes inside an inline svg is its picture, not layout
    let (runs, _) = t.count("g('c').setAttribute('cx','40'); g('tx').textContent='other'");
    assert_eq!(runs, 0, "{}", reuse::last_layout_cause());
    t.assert_fresh("inside svg");
    // the svg's own size is layout
    let (runs, _) = t.count("g('v').setAttribute('viewBox','0 0 10 10')");
    assert!(runs >= 1);
    t.assert_fresh("svg viewBox");
}

#[test]
fn animation_frames_see_animated_geometry_at_once() {
    // the transform starts after a delay; frame callbacks in its first animated frame must read
    // the moved box, the grown scrollable area and the moved hit target, not last frame's
    let css = "@keyframes go{from{transform:translateX(2000px)}to{transform:translateX(2000px)}} #m{width:50px;height:50px;transform:translateX(0);animation:go 10s linear 100ms}";
    let mut t = T::new(css, "<div id=m></div>");
    t.eval(
        // (the computed style says whether this frame is animated yet; the geometry, the scroll
        // width and the hit target must agree with it in the same frame)
        "window.seen=[]; (function f(){ var m=g('m'); seen.push(getComputedStyle(m).transform.includes('2000')+'/'+Math.round(m.getBoundingClientRect().left)+'/'+document.documentElement.scrollWidth+'/'+(document.elementFromPoint(10,10)===m)); requestAnimationFrame(f) })()",
    );
    for _ in 0..12 {
        t.update();
    }
    let seen = t.ask("console.log(seen.join(' '))");
    let all: Vec<&str> = seen[0].split(' ').collect();
    assert!(all.iter().any(|s| s.starts_with("true/")), "never animated: {all:?}");
    for s in &all {
        let want = if s.starts_with("true/") { "true/2000/2050/false" } else { "false/0/800/true" };
        assert_eq!(*s, want, "{all:?}");
    }
}

#[test]
fn animation_starts_do_not_grow_the_style_store() {
    // anonymous boxes (text runs beside blocks, table parts) must not get new styles every
    // time an animation gives an element a style of its own
    let mut body = String::from("<div>text<p>block</p>more<table><td>cell</td></table></div>");
    for i in 0..100 {
        body.push_str(&format!("<div id=d{i}>item</div>"));
    }
    let mut t = T::new("", &body);
    let start = t.p.styles.styles.len();
    for i in 0..100 {
        t.p.eval(&format!("g('d{i}').animate([{{opacity:1}},{{opacity:0.5}}],{{duration:20}})"));
        t.update();
        t.update();
    }
    let grown = t.p.styles.styles.len() - start;
    assert!(grown <= 110, "the style store grew by {grown} for 100 animation starts");
    t.assert_fresh("after the animations");
}
