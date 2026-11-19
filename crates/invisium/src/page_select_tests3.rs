//! Element and range rectangles: the layout-side shortcut agrees with the painter's record,
//! and what reading rectangles costs (`rect_read_costs`, run with `--ignored --nocapture`).

use super::P;
use std::time::Instant;

/// A page of `n` small elements; `extra` goes around them (e.g. a transformed wrapper).
fn page(n: usize, wrap: &str) -> String {
    let items: String = (0..n).map(|i| format!("<div id=e{i}>x</div>")).collect();
    format!("<div id=s style='height:50px;overflow:auto'><div style='height:500px'></div></div><div {wrap}>{items}</div>")
}

/// Milliseconds per round of `rounds` rounds of `body` (script, `i` is the round).
fn per_round(t: &mut P, setup: &str, body: &str, rounds: usize) -> f64 {
    t.p.eval(setup);
    t.step();
    let t0 = Instant::now();
    t.p.eval(&format!("for (var i = 0; i < {rounds}; i++) {{ {body} }}"));
    t0.elapsed().as_secs_f64() * 1000.0 / rounds as f64
}

#[test]
fn the_layout_shortcut_agrees_with_the_painters_record() {
    let mut t = P::new(
        "<div id=s1 style='height:120px;overflow:auto'>
           <div style='transform:translate(7px, 3px)'>a <span>inline</span> b
             <div style='height:60px;overflow:auto' id=s2><p>one</p><p style='translate: 2px 5px'>two</p><p>three</p><p>four</p>
               <div style='position:absolute;top:2px;left:4px'>abs</div></div>
             <div style='position:relative;top:4px;transform:translateY(9px)'>rel <b>bold</b>
               <div style='position:absolute;left:3px;top:1px;transform:translate(1px,1px)'>abs in rel</div></div>
           </div>
           <div style='transform:rotate(10deg)'>turned <i>text</i><div>inside</div></div>
           <div style='height:400px'></div>
         </div>
         <div style='position:fixed;top:10px;left:300px;transform:translate(5px,5px)'>fixed <u>u</u><div style='height:40px;overflow:auto' id=s3><p>f1</p><p>f2</p><p>f3</p><p>f4</p></div></div>
         <div style='height:3000px'>tall</div>",
    );
    t.js("document.getElementById('s1').scrollTop = 30; document.getElementById('s2').scrollTop = 15; document.getElementById('s3').scrollTop = 12; window.scrollTo(0, 200); return 1");
    assert!(t.p.scroll.1 > 0.0);
    let (fast, slow) = agree(&t.p);
    eprintln!("boxes from layout data {fast}, from the record {slow}");
    assert!(fast > 20 && slow > 0, "{fast} {slow}");
}

/// For every box of the page: its rectangle (and that of its inline content) from layout data
/// and from the painter's record are the same (within 0.01 px). Returns how many boxes the
/// layout path answered and how many it left to the record.
fn agree(p: &crate::page::Page) -> (usize, usize) {
    let (mut fast, mut slow) = (0, 0);
    for b in 0..p.tree.boxes.len() as u32 {
        let bx = &p.tree.boxes[b as usize];
        let (x, y) = p.tree.abs_pos(b);
        let r = match bx.kind {
            crate::layout::BoxKind::Inline | crate::layout::BoxKind::Text | crate::layout::BoxKind::Break => match p.tree.inline_rect(b) {
                Some(r) => r,
                None => continue,
            },
            _ => (x, y, bx.w, bx.h),
        };
        // the element's own place, and that of its inline content
        for (own, layout, record) in [
            (false, p.layout_space(b, false), p.box_space(b)),
            (true, if bx.flags & crate::layout::F_IFC != 0 { p.layout_space(b, true) } else { None }, p.record_content_space(b)),
        ] {
            let Some(layout) = layout else {
                slow += !own as usize;
                continue;
            };
            fast += !own as usize;
            let (a, c) = (p.rect_to_doc(layout, r.0, r.1, r.2, r.3), p.rect_to_doc(record, r.0, r.1, r.2, r.3));
            for k in 0..4 {
                assert!((a[k] - c[k]).abs() < 0.01, "box {b} ({:?}, own {own}): layout {a:?} record {c:?}", p.doc.tag(bx.node));
            }
        }
    }
    (fast, slow)
}

/// The viewport rectangle of element `id` as script reads it: [left, top, width, height].
fn rect(t: &mut P, id: &str) -> Vec<f32> {
    let out = t.js(&format!("var r = document.getElementById('{id}').getBoundingClientRect(); return [r.left, r.top, r.width, r.height].join();"));
    out.split(',').map(|v| v.parse().unwrap_or(f32::NAN)).collect()
}

#[test]
fn inline_transforms_and_inline_containing_blocks_are_as_painted() {
    // a transform on a non-replaced inline box applies to nothing
    let mut t = P::new("<p>x<span style='transform:translateX(50px)'><img id=a width=10 height=10></span></p>");
    let r = rect(&mut t, "a");
    assert!(r[0] > 0.0 && r[0] < 30.0, "{r:?}");
    agree(&t.p);
    // a positioned inline is no containing block: the absolute box is placed against the
    // outer relative div, and the scroll container it sits in does not move it
    let mut t = P::new(
        "<div style='position:relative'><div id=s style='overflow:auto;height:100px'><p style='height:1000px'>x<span style='position:relative'><b id=a style='position:absolute;top:0'>A</b></span></p></div></div>",
    );
    let before = rect(&mut t, "a");
    t.js("document.getElementById('s').scrollTop = 50; return 1");
    let after = rect(&mut t, "a");
    assert!((after[1] - before[1]).abs() < 0.01 && after[1].abs() < 0.5, "{before:?} {after:?}");
    agree(&t.p);
}

#[test]
fn an_unpositioned_stacking_context_does_not_put_absolute_boxes_in_a_scroller() {
    let html = "<div id=s style='overflow:auto;height:100px'><div style='opacity:.5;height:1000px'><b id=a style='position:absolute;top:20px;left:0'>A</b></div></div><div style='height:2000px'></div>";
    let mut t = P::new(html);
    t.js("document.getElementById('s').scrollTop = 50; return 1");
    // where script reads it, where it is painted, and where the pointer finds it
    let r = rect(&mut t, "a");
    assert!((r[1] - 20.0).abs() < 0.01, "{r:?}");
    agree(&t.p);
    let a = t.p.doc.element_by_id("a");
    let at = |t: &P, y: f32| {
        let n = t.p.node_at(r[0] + 2.0, y);
        n == a || (n != crate::dom::NO_NODE && t.p.doc.parent(n) == a)
    };
    assert!(at(&t, r[1] + r[3] / 2.0), "not hit where it is shown");
    assert!(!at(&t, r[1] + r[3] / 2.0 - 50.0), "hit where the scroll container would have put it");
    // painted outside the container's clip and shift: no transform or clip is open around
    // the bold text's glyphs in the display list
    let list = t.p.display_list();
    let mut depth = 0i32;
    let mut open_at_text = Vec::new();
    for it in &list.items {
        match it {
            crate::draw::Item::PushClip { .. } | crate::draw::Item::PushTransform { .. } => depth += 1,
            crate::draw::Item::PopClip | crate::draw::Item::PopTransform => depth -= 1,
            crate::draw::Item::Glyphs { .. } => open_at_text.push(depth),
            _ => {}
        }
    }
    // the text "A" is the only glyph run: it must be drawn with nothing open around it
    assert_eq!(open_at_text, vec![0], "{open_at_text:?}");
}

#[test]
fn tables_contents_frames_and_a_scrolling_body_agree() {
    let mut t = P::new(
        "<div id=s style='overflow:auto;height:80px'><div style='transform:translate(4px, 6px)'>
           <table><caption>cap</caption><tr id=row><td id=cell>cell</td><td>two</td></tr><tr><td>three</td></tr></table>
           <div style='display:contents'><span id=c>contents</span><p>para</p></div>
           <div style='height:400px'></div></div></div>
         <iframe srcdoc=\"<div style='transform:translate(3px,3px)'>in <b>frame</b></div><div style='height:900px'></div>\"></iframe>",
    );
    t.js("document.getElementById('s').scrollTop = 25; return 1");
    for _ in 0..4 {
        t.step();
    }
    let (fast, _) = agree(&t.p);
    assert!(fast > 10, "{fast}");
    let frames: Vec<_> = t.p.frames.values().map(|f| &f.page).collect();
    assert!(!frames.is_empty(), "the frame was not made");
    for f in frames {
        assert!(f.laid_out, "the frame was not laid out");
        let (fast, _) = agree(f);
        assert!(fast > 3, "{fast}");
    }
    // a page whose body is its scroll container
    let mut t = P::new(
        "<style>html{overflow:hidden;height:100%} body{overflow:auto;height:100%}</style>
         <div style='height:3000px'><p id=x style='margin-top:500px'>x <i>y</i></p><div style='transform:translateX(5px)'>t</div></div>",
    );
    t.js("document.body.scrollTop = 300; return 1");
    agree(&t.p);
    let r = rect(&mut t, "x");
    assert!((r[1] - 200.0).abs() < 0.5, "{r:?}");
}

#[test]
fn reading_rectangles_needs_no_hit_record_without_turned_content() {
    let mut t = P::new(&page(200, "style='transform:translate(3px, 4px)'"));
    t.js("document.getElementById('s').scrollTop = 20; return 1");
    // a layout change, then element and range rectangles: nothing is recorded again
    t.p.eval(
        "var a = document.getElementById('e0'), b = document.getElementById('e100'), r = document.createRange(); r.selectNodeContents(b.firstChild);
         a.style.width = '50px'; window.got = [b.getBoundingClientRect().top, r.getBoundingClientRect().top];",
    );
    assert!(!t.p.hits_valid.get(), "a rectangle read recorded the page again");
    // (and what was read is where it is painted: the wrapper's translation, the page's top)
    let out = t.js("return window.got.join()");
    let v: Vec<f32> = out.split(',').filter_map(|s| s.parse().ok()).collect();
    assert!(v.len() == 2 && (v[0] - (50.0 + 4.0 + 100.0 * 20.0)).abs() < 25.0 && v[1] >= v[0], "{out}");
}

#[test]
#[ignore]
fn rect_read_costs() {
    let only = std::env::var("RECT_CASE").unwrap_or_default();
    for (label, wrap) in [("plain", ""), ("translated", "style='transform:translate(3px, 4px)'"), ("turned", "style='transform:rotate(0.5deg)'")] {
        if !only.is_empty() && only != label {
            continue;
        }
        for n in [20_000, 50_000] {
            let mut t = P::new(&page(n, wrap));
            let setup = format!("var a = document.getElementById('e0'), b = document.getElementById('e{}'), s = document.getElementById('s'), sink = 0;", n / 2);
            let layout = per_round(&mut t, &setup, "a.style.width = (i + 10) + 'px'; sink += b.getBoundingClientRect().top;", 200);
            let paint = per_round(&mut t, &setup, "s.scrollTop = i % 400; sink += b.getBoundingClientRect().top;", 200);
            let range = per_round(&mut t, &format!("{setup} var r = document.createRange(); r.selectNodeContents(b.firstChild);"), "a.style.width = (i + 10) + 'px'; sink += r.getBoundingClientRect().top;", 200);
            // IntersectionObserver over 1,000 elements, one DOM change per frame
            t.p.eval("var seen = 0, io = new IntersectionObserver(function (es) { seen += es.length; }); for (var k = 0; k < 1000; k++) io.observe(document.getElementById('e' + k));");
            t.step();
            let t0 = Instant::now();
            for f in 0..60 {
                t.p.eval(&format!("document.getElementById('e1').style.width = '{}px';", f + 10));
                t.step();
            }
            let io = t0.elapsed().as_secs_f64() * 1000.0 / 60.0;
            eprintln!("RECT {label} {n}: write+read {layout:.3} ms, scroll+read {paint:.3} ms, write+range read {range:.3} ms, IO frame {io:.3} ms");
        }
    }
}
