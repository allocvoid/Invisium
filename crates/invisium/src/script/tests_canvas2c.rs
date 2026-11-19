//! The advisor's fixes to CANVAS-2: sizes up to `u32::MAX` do not overflow, collected paths
//! and offscreen canvases give their budget back, a zero-sized transfer throws,
//! `getClientRects()` is a `DOMRectList`, and a rect's private slot is not copied by spreading.

use super::tests_img::{has, ok, PX};
use crate::script::tests::T;

#[test]
fn an_offscreen_canvas_of_the_largest_size_does_not_overflow() {
    let mut t = T::new(&format!(
        r#"<body><canvas id=c width=4 height=4></canvas><script>
        var ctx = document.getElementById('c').getContext('2d'); {PX}
        var o = new OffscreenCanvas(4294967295, 4294967295);
        o.convertToBlob().catch(function (e) {{ console.log('blob ' + e.name); }});
        try {{ ctx.drawImage(o, 0, 0); console.log('drew nothing ' + px(0, 0)); }} catch (e) {{ console.log('draw ' + e.name); }}
        createImageBitmap(o).catch(function (e) {{ console.log('bitmap ' + e.name); }});
        var c = o.getContext('2d');
        console.log('read ' + Array.from(c.getImageData(0, 0, 1, 1).data).join() + ' ' + o.width);
        try {{ ctx.drawImage(o, 0, 0); }} catch (e) {{ console.log('draw ' + e.name); }}
        o.convertToBlob().catch(function (e) {{ console.log('blob2 ' + e.name); }});
        try {{ o.transferToImageBitmap(); }} catch (e) {{ console.log('transfer ' + e.name); }}
        var z = new OffscreenCanvas(0, 3); z.getContext('2d');
        try {{ z.transferToImageBitmap(); }} catch (e) {{ console.log('zero ' + e.name); }}
        </script>"#
    ));
    t.step(1.0);
    ok(&t);
    has(&t, "blob EncodingError");
    has(&t, "drew nothing 0,0,0,0");
    has(&t, "bitmap InvalidStateError");
    has(&t, "read 0,0,0,0 4294967295");
    has(&t, "draw InvalidStateError");
    has(&t, "blob2 EncodingError");
    has(&t, "transfer InvalidStateError");
    has(&t, "zero InvalidStateError");
}

#[test]
fn collected_paths_and_offscreen_canvases_give_their_budget_back() {
    let mut t = T::new(
        r#"<body><script>
        var svg = 'M0 0 H2 V2 H0 Z'.repeat(1000);
        for (var i = 0; i < 200; i++) new Path2D(svg);
        for (var j = 0; j < 200; j++) new OffscreenCanvas(64, 64).getContext('2d').fillRect(0, 0, 1, 1);
        </script>"#,
    );
    ok(&t);
    let held = |t: &T| {
        let st = t.p.script.as_ref().expect("scripting").state().borrow();
        (st.canvas_extra.paths.bytes(), st.canvas_extra.off.len())
    };
    let (bytes, canvases) = held(&t);
    assert!(bytes > 200 * 5000 * 40, "{bytes} bytes of paths");
    assert_eq!(canvases, 200);
    // nothing refers to them any more: a collection queues their release, run as a job
    t.p.script.as_mut().expect("scripting").rt.gc();
    t.p.eval("0");
    t.step(2.0);
    ok(&t);
    assert_eq!(held(&t), (0, 0), "collected paths or canvases still counted");
}

#[test]
fn client_rects_are_a_rect_list_and_rects_spread_to_nothing() {
    let t = T::new(
        r#"<body><div id=d style="width: 10px; height: 5px"></div><script>
        var list = document.getElementById('d').getClientRects();
        var all = []; for (var r of list) all.push(r.width + 'x' + r.height);
        console.log('list ' + (list instanceof DOMRectList) + ' ' + list.length + ' ' + list[0].width + ' ' + list.item(0).height + ' ' + list.item(5) + ' ' + all.join() + ' ' + Object.prototype.toString.call(list));
        var none = document.createElement('div').getClientRects();
        console.log('empty ' + none.length + ' ' + none.item(0));
        var rect = new DOMRect(1, 2, 3, 4), spread = Object.assign({}, rect);
        console.log('spread ' + Object.keys(spread).length + ' ' + Object.getOwnPropertySymbols(spread).length + ' ' + JSON.stringify(rect.toJSON()));
        var m = Object.assign({}, new DOMMatrix()), p = Object.assign({}, new DOMPoint(1, 2));
        console.log('others ' + Object.getOwnPropertySymbols(m).length + Object.getOwnPropertySymbols(p).length);
        </script>"#,
    );
    ok(&t);
    has(&t, "list true 1 10 5 null 10x5 [object DOMRectList]");
    has(&t, "empty 0 null");
    has(&t, r#"spread 0 0 {"x":1,"y":2,"width":3,"height":4,"top":2,"right":4,"bottom":6,"left":1}"#);
    has(&t, "others 00");
}
