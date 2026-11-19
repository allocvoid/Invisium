//! The selection in scrolled containers and transformed content, in shown order across
//! slots, and the range table's reclaim throttle.

use super::P;
use crate::dom::live::Point;
use crate::page::PointerButton;

#[test]
fn a_chain_of_microtasks_forces_one_collection_plus_one_per_ordinary_one() {
    let mut t = P::new("<p>x</p>");
    let before = (t.p.sel.forced_gcs, t.p.sel.gc_seen.map_or(0, |s| s.1));
    t.p.eval(
        "window.keep = []; try { for (;;) keep.push(new Range()); } catch (e) {}
         window.k = 0;
         function f() { try { new Range(); } catch (e) {} if (++window.k < 10000) Promise.resolve().then(f); }
         f();",
    );
    let forced = t.p.sel.forced_gcs - before.0;
    let seen = t.p.sel.gc_seen.map_or(0, |s| s.1);
    // collections the engine ran by itself meanwhile (each may allow one more try)
    let ordinary = (seen - before.1).saturating_sub(forced);
    eprintln!("10,000 microtasks with the table full: {forced} forced collections, {ordinary} ordinary ones");
    assert_eq!(t.js("return window.k"), "10000");
    assert!(forced >= 1 && forced <= 1 + ordinary, "{forced} forced, {ordinary} ordinary");
    // a later task may try again
    let n = t.p.sel.forced_gcs;
    t.js("try { new Range(); } catch (e) {} return 1");
    assert_eq!(t.p.sel.forced_gcs, n + 1);
}

/// `n` numbered lines, each a block of its own (20px high).
fn lines(prefix: &str, n: usize) -> String {
    (0..n).map(|i| format!("<div id={prefix}{i}>line {i}</div>")).collect()
}

/// The selection's anchor as "text,offset".
fn anchor(t: &mut P) -> String {
    t.js("var s = getSelection(); return s.rangeCount ? s.anchorNode.data + ',' + s.anchorOffset : 'none'")
}

/// Numbers in a comma-separated list.
fn nums(s: &str) -> Vec<f32> {
    s.split(',').map(|v| v.parse().unwrap_or(f32::NAN)).collect()
}

#[test]
fn selection_in_a_scrolled_container_is_where_its_text_is_shown() {
    let mut t = P::new(&format!("<div id=s style='height:100px;overflow:auto'>{}</div><div style='height:2000px'></div>", lines("l", 30)));
    t.js("document.getElementById('s').scrollTop = 300; return 1");
    // a press on the line now at the top selects in that line
    t.drag((0.5, 10.0), (0.5, 10.0), 1);
    assert_eq!(anchor(&mut t), "line 15,0");
    // double and triple click
    let w = t.at("l16", 2);
    assert!((w.1 - 30.0).abs() < 2.0, "{w:?}");
    t.drag(w, w, 2);
    assert_eq!(t.copy().as_deref(), Some("line"));
    t.drag(w, w, 3);
    assert_eq!(t.copy().as_deref(), Some("line 16"));
    // a drag across three lines: the highlight is painted with the text, in the container's
    // content (the display list holds it in layout coordinates under the container's clip
    // and scroll shift, as the glyphs): lines 15 to 17 at 300 to 360
    let end = t.at("l17", 7);
    t.drag((0.5, 10.0), (end.0 - 0.5, end.1), 1);
    assert_eq!(t.copy().as_deref(), Some("line 15\nline 16\nline 17"));
    let h = t.highlights();
    assert_eq!(h.len(), 3, "{h:?}");
    for (i, r) in h.iter().enumerate() {
        let top = 300.0 + 20.0 * i as f32;
        assert!(r.y >= top && r.y + r.h <= top + 20.5, "{h:?}");
    }
    // inside the container's clip, under its shift
    let list = t.p.display_list();
    let at = list.items.iter().position(|i| matches!(i, crate::draw::Item::Rect { color, .. } if (color.r, color.g, color.b, color.a) == (0x33, 0x8f, 0xff, 0x66))).expect("highlight");
    let before = format!("{:?}", &list.items[..at]);
    assert!(before.contains("Clip") && before.contains("-300"), "no clip and shift before the highlight");
    // the range's rectangle and the caret agree with the element's
    let out = t.js(
        "var e = document.getElementById('l16'), r = document.createRange(); r.selectNodeContents(e.firstChild);
         var a = r.getBoundingClientRect(), b = e.getBoundingClientRect(); r.collapse(true); var c = r.getClientRects()[0];
         return [a.left, a.top, a.bottom, b.left, b.top, b.bottom, c.left, c.top].join();",
    );
    let v = nums(&out);
    assert!((v[0] - v[3]).abs() < 1.0 && v[1] >= v[4] - 0.5 && v[2] <= v[5] + 0.5 && (v[4] - 20.0).abs() < 0.5, "{out}");
    assert!((v[6] - v[0]).abs() < 1.0 && (v[7] - v[1]).abs() < 1.0, "{out}");
    // Shift+click extends from the anchor
    t.drag((0.5, 10.0), (0.5, 10.0), 1);
    t.p.set_modifiers(false, true, false);
    t.drag((end.0 - 0.5, end.1), (end.0 - 0.5, end.1), 1);
    t.p.set_modifiers(false, false, false);
    assert_eq!(t.copy().as_deref(), Some("line 15\nline 16\nline 17"));
    // just below the container: no line it hides there is picked
    t.drag((0.5, 105.0), (0.5, 105.0), 1);
    let a = anchor(&mut t);
    assert!(!a.starts_with("line 2"), "{a}");
    // a drag held past its bottom edge scrolls the container along
    t.p.press(0.5, 10.0, PointerButton::Primary);
    t.p.mouse_move(0.5, 150.0);
    t.p.release(0.5, 150.0, PointerButton::Primary, false);
    t.step();
    assert_eq!(t.js("return document.getElementById('s').scrollTop"), "340");
}

#[test]
fn selection_in_transformed_content() {
    let mut t = P::new("<div style='padding:100px'><div id=x style='display:inline-block;line-height:normal'>abcdefgh</div></div>");
    let rects = "var e = document.getElementById('x'), r = document.createRange(); r.selectNodeContents(e.firstChild);
         var a = r.getClientRects(), b = e.getBoundingClientRect(), u = r.getBoundingClientRect();
         return [a.length, u.left, u.top, u.width, u.height, b.left, b.top, b.width, b.height].join();";
    let plain = nums(&t.js(rects));
    // the text's box and the element's box untransformed; transforms turn about the
    // element's centre
    let text = [plain[1], plain[2], plain[3], plain[4]];
    let elem = [plain[5], plain[6], plain[7], plain[8]];
    let (cx, cy) = (elem[0] + elem[2] / 2.0, elem[1] + elem[3] / 2.0);
    let translate = |(x, y): (f32, f32)| (x + 100.0, y + 50.0);
    let scale = |(x, y): (f32, f32)| (cx + 2.0 * (x - cx), cy + 2.0 * (y - cy));
    let rotate = |(x, y): (f32, f32)| (cx - (y - cy), cy + (x - cx));
    let cases: [(&str, &dyn Fn((f32, f32)) -> (f32, f32)); 3] = [("translate(100px, 50px)", &translate), ("scale(2)", &scale), ("rotate(90deg)", &rotate)];
    let bbox = |f: &dyn Fn((f32, f32)) -> (f32, f32), r: [f32; 4]| {
        let c = [f((r[0], r[1])), f((r[0] + r[2], r[1])), f((r[0], r[1] + r[3])), f((r[0] + r[2], r[1] + r[3]))];
        let (x0, y0) = c.iter().fold((f32::MAX, f32::MAX), |a, p| (a.0.min(p.0), a.1.min(p.1)));
        let (x1, y1) = c.iter().fold((f32::MIN, f32::MIN), |a, p| (a.0.max(p.0), a.1.max(p.1)));
        [x0, y0, x1 - x0, y1 - y0]
    };
    let mid = text[1] + text[3] / 2.0;
    for (xf, f) in cases {
        let v = nums(&t.js(&format!("document.getElementById('x').style.transform = '{xf}'; {rects}")));
        let (want_text, want_elem) = (bbox(f, text), bbox(f, elem));
        for k in 0..4 {
            assert!((v[1 + k] - want_text[k]).abs() < 1.0, "{xf}: range {v:?} want {want_text:?}");
            assert!((v[5 + k] - want_elem[k]).abs() < 1.0, "{xf}: element {v:?} want {want_elem:?}");
            // and the range over all the text has the element's box (within the line's
            // leading: the element is a little taller than its glyphs)
            assert!((v[1 + k] - v[5 + k]).abs() < 2.0 * (elem[3] - text[3]).abs() + 1.0, "{xf}: {v:?}");
        }
        // a press at the painted start and end of the text
        let first = f((text[0] + 0.5, mid));
        t.drag(first, first, 1);
        assert_eq!(anchor(&mut t), "abcdefgh,0", "{xf}: press at {first:?}");
        let last = f((text[0] + text[2] - 0.5, mid));
        t.drag(last, last, 1);
        assert_eq!(anchor(&mut t), "abcdefgh,8", "{xf}: press at {last:?}");
    }
}

#[test]
fn selection_in_nested_scrolled_containers() {
    let mut t = P::new(&format!(
        "<div id=o style='height:200px;overflow:auto'><div style='height:100px'></div><div id=i style='height:100px;overflow:auto'>{}</div><div style='height:1000px'></div></div>",
        lines("n", 30)
    ));
    t.js("document.getElementById('o').scrollTop = 100; document.getElementById('i').scrollTop = 200; return 1");
    t.drag((0.5, 30.0), (0.5, 30.0), 1);
    assert_eq!(anchor(&mut t), "line 11,0");
    let out = t.js("var r = document.createRange(); r.selectNodeContents(document.getElementById('n11').firstChild); var a = r.getBoundingClientRect(); return [a.top, document.getElementById('n11').getBoundingClientRect().top].join();");
    let v = nums(&out);
    assert!((v[1] - 20.0).abs() < 0.5 && v[0] >= v[1] && v[0] < v[1] + 3.0, "{out}");
}

#[test]
fn a_range_reversed_by_the_slots_covers_what_is_shown_between_its_points() {
    let mut t = P::new("<x-c id=c><span id=b slot=b>wxyz</span><span id=a slot=a>abcd</span></x-c>");
    t.js("document.getElementById('c').attachShadow({mode:'open'}).innerHTML = '<slot name=a></slot><slot name=b></slot>'; return 1");
    let (a, b) = (t.text("a"), t.text("b"));
    // in DOM order: from inside B (first in the DOM) to inside A
    t.p.set_sel(Point::new(b, 1), Point::new(a, 3));
    t.step();
    assert_eq!(t.copy().as_deref(), Some("dw"));
    let h = t.highlights();
    assert_eq!(h.len(), 2, "{h:?}");
    // the highlight starts after "abc" and ends after "w" (A is shown first)
    let (x0, x1) = (t.at("a", 3).0, t.at("b", 1).0);
    assert!((h[0].x - x0).abs() < 0.5 && (h[1].x + h[1].w - x1).abs() < 0.5, "{h:?} {x0} {x1}");
}

#[test]
fn ranges_that_became_garbage_are_found_in_a_later_task() {
    let mut t = P::new("<p>x</p>");
    t.p.eval(
        "var k = []; try { for (;;) k.push(new Range()); } catch (e) { window.e1 = e.name; }
         k = null;
         try { new Range(); window.r1 = 'range'; } catch (e) { window.r1 = e.name; }
         setTimeout(function () { try { window.r2 = String(new Range() instanceof Range); } catch (e) { window.r2 = e.name; } }, 0);",
    );
    t.step();
    t.step();
    let out = t.js("return [window.e1, window.r1, window.r2].join()");
    eprintln!("same task / next task: {out}");
    assert!(out.starts_with("NotSupportedError,") && out.ends_with(",true"), "{out} {:?}", t.log);
    // a script that keeps every range: failing calls do not collect each time
    let t0 = std::time::Instant::now();
    let out = t.js(
        "var keep = []; try { for (;;) keep.push(new Range()); } catch (e) {} window.keep = keep;
         var f = 0; for (var i = 0; i < 100000; i++) { try { new Range(); } catch (e) { f++; } } return f;",
    );
    let secs = t0.elapsed().as_secs_f64();
    eprintln!("100,000 failing new Range() with 4,096 kept: {secs:.2} s");
    assert_eq!(out, "100000", "{:?}", t.log);
    assert!(secs < 10.0, "{secs} s");
}
