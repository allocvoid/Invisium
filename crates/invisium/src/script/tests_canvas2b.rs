//! `OffscreenCanvas` (drawing, use as a picture source, `convertToBlob`,
//! `transferToImageBitmap`, the origin-clean rules) and the bounds of CANVAS-2: path segments
//! per path and per script host, the number of offscreen canvases and of contexts, sizes,
//! non-finite and huge numbers.

use super::path2d::{MAX_PATH_SEGS, PATH_BUDGET};
use super::tests_img::{answer, has, ok, pixels, red_green, BLUE, GREEN, PX, RED};
use super::tests_img2::H;
use crate::script::tests::T;

#[test]
fn an_offscreen_canvas_draws_and_is_a_picture_source() {
    let mut t = T::new(&format!(
        r#"<body><canvas id=c width=8 height=4></canvas><script>
        var ctx = document.getElementById('c').getContext('2d'); {PX}
        var oc = new OffscreenCanvas(2, 1);
        var o = oc.getContext('2d');
        console.log('ctx ' + (o === oc.getContext('2d')) + ' ' + (o.canvas === oc) + ' ' + (o instanceof OffscreenCanvasRenderingContext2D) + ' ' +
            (o instanceof CanvasRenderingContext2D) + ' ' + Object.prototype.toString.call(o) + ' ' + oc.getContext('webgl') + ' ' + (oc instanceof EventTarget));
        o.fillStyle = '#f00'; o.fillRect(0, 0, 1, 1);
        o.fillStyle = '#0f0'; o.fillRect(1, 0, 1, 1);
        console.log('own ' + Array.from(o.getImageData(0, 0, 2, 1).data).join() + ' ' + oc.width + 'x' + oc.height);
        ctx.drawImage(oc, 0, 0);
        ctx.drawImage(oc, 1, 0, 1, 1, 4, 0, 2, 2);
        console.log('drawn ' + px(0, 0) + ' ' + px(1, 0) + ' ' + px(5, 1));
        ctx.fillStyle = ctx.createPattern(oc, 'repeat'); ctx.fillRect(0, 3, 4, 1);
        console.log('pattern ' + px(2, 3) + ' ' + px(3, 3));
        // a Path2D and text-free drawing work the same as on an element
        var p = new Path2D('M0 0 H2 V1 H0 Z'); o.clearRect(0, 0, 2, 1); o.fillStyle = '#00f'; o.fill(p);
        console.log('path ' + Array.from(o.getImageData(1, 0, 1, 1).data).join() + ' ' + o.isPointInPath(p, 1, 0.5));
        createImageBitmap(oc).then(function (b) {{
            ctx.drawImage(b, 6, 0);
            console.log('bitmap ' + b.width + 'x' + b.height + ' ' + px(6, 0));
        }});
        // before it has a context, an offscreen canvas is a transparent picture of its size
        var blank = new OffscreenCanvas(3, 3);
        ctx.drawImage(blank, 0, 0);
        console.log('blank ' + px(0, 0));
        </script>"#
    ));
    t.step(1.0);
    ok(&t);
    has(&t, "ctx true true true false [object OffscreenCanvasRenderingContext2D] null true");
    has(&t, "own 255,0,0,255,0,255,0,255 2x1");
    has(&t, "drawn 255,0,0,255 0,255,0,255 0,255,0,255");
    has(&t, "pattern 255,0,0,255 0,255,0,255");
    has(&t, "path 0,0,255,255 true");
    has(&t, "bitmap 2x1 0,0,255,255");
    has(&t, "blank 255,0,0,255");
}

#[test]
fn convert_to_blob_and_transfer_to_image_bitmap() {
    let mut t = T::new(&format!(
        r#"<body><canvas id=c width=3 height=2></canvas><script>
        var el = document.getElementById('c'), ctx = el.getContext('2d'); {PX}
        var oc = new OffscreenCanvas(3, 2), o = oc.getContext('2d');
        [ctx, o].forEach(function (c) {{ c.fillStyle = '#123456'; c.fillRect(0, 0, 2, 1); c.fillStyle = 'rgba(255, 0, 0, 0.5)'; c.fillRect(1, 1, 2, 1); }});
        function bytes(blob) {{ return blob.arrayBuffer().then(function (b) {{ return Array.from(new Uint8Array(b)).join(); }}); }}
        // (both encode at once; the answers come later)
        var converted = oc.convertToBlob({{ type: 'image/jpeg' }});
        el.toBlob(function (a) {{
            converted.then(function (b) {{
                Promise.all([bytes(a), bytes(b)]).then(function (r) {{
                    console.log('blob ' + b.type + ' ' + (b.size > 8) + ' ' + (r[0] === r[1]) + ' ' + r[1].slice(0, 15));
                }});
            }});
        }});
        // the bitmap moves out; the canvas starts again transparent and keeps its state
        o.fillStyle = '#00ff00';
        var bmp = oc.transferToImageBitmap();
        console.log('transfer ' + (bmp instanceof ImageBitmap) + ' ' + bmp.width + 'x' + bmp.height + ' ' +
            Array.from(o.getImageData(0, 0, 1, 1).data).join() + ' ' + o.fillStyle + ' ' + oc.width);
        ctx.clearRect(0, 0, 3, 2); ctx.drawImage(bmp, 0, 0);
        console.log('moved ' + px(0, 0) + ' ' + px(2, 0));
        bmp.close();
        try {{ new OffscreenCanvas(2, 2).transferToImageBitmap(); }} catch (e) {{ console.log('no context ' + e.name); }}
        new OffscreenCanvas(0, 5).convertToBlob().catch(function (e) {{ console.log('zero ' + e.name); }});
        // assigning a size starts over: blank bitmap, default state
        o.fillStyle = '#f00'; o.fillRect(0, 0, 3, 2); oc.width = 4;
        console.log('resized ' + oc.width + 'x' + oc.height + ' ' + Array.from(o.getImageData(0, 0, 1, 1).data).join() + ' ' + o.fillStyle);
        </script>"#
    ));
    t.step(1.0);
    t.step(2.0);
    ok(&t);
    has(&t, "blob image/png true true 137,80,78,71,13");
    has(&t, "transfer true 3x2 0,0,0,0 #00ff00 3");
    has(&t, "moved 18,52,86,255 0,0,0,0");
    has(&t, "no context InvalidStateError");
    has(&t, "zero IndexSizeError");
    has(&t, "resized 4x2 0,0,0,0 #000000");
}

#[test]
fn an_offscreen_canvas_follows_the_origin_clean_rules() {
    let mut t = T::new(&format!(
        r#"<body><canvas id=c width=4 height=4></canvas><script>
        var ctx = document.getElementById('c').getContext('2d'); {PX}
        var mine = new Image(); mine.src = 'https://example.test/m.png';
        var other = new Image(); other.src = 'https://other.test/o.png';
        var clean = new OffscreenCanvas(2, 1), c = clean.getContext('2d');
        var dirty = new OffscreenCanvas(2, 1), d = dirty.getContext('2d');
        window.go = function () {{
            c.drawImage(mine, 0, 0);
            d.drawImage(other, 0, 0);
            console.log('clean ' + Array.from(c.getImageData(0, 0, 1, 1).data).join());
            try {{ d.getImageData(0, 0, 1, 1); }} catch (e) {{ console.log('dirty ' + e.name); }}
            dirty.convertToBlob().catch(function (e) {{ console.log('blob ' + e.name); }});
            // drawing it (or a bitmap of it) taints the element too; the clean one does not
            ctx.drawImage(clean, 0, 0);
            console.log('element ' + px(0, 0));
            ctx.drawImage(dirty, 0, 0);
            try {{ ctx.getImageData(0, 0, 1, 1); }} catch (e) {{ console.log('element ' + e.name); }}
            createImageBitmap(dirty).then(function (b) {{
                var o2 = new OffscreenCanvas(1, 1), x = o2.getContext('2d');
                x.drawImage(b, 0, 0);
                try {{ x.getImageData(0, 0, 1, 1); }} catch (e) {{ console.log('bitmap ' + e.name); }}
            }});
            // a transferred bitmap keeps the flag
            var tb = dirty.transferToImageBitmap(), o3 = new OffscreenCanvas(1, 1), y = o3.getContext('2d');
            y.drawImage(tb, 0, 0);
            try {{ y.getImageData(0, 0, 1, 1); }} catch (e) {{ console.log('transfer ' + e.name); }}
            // the pattern of a tainted offscreen canvas taints when used
            var o4 = new OffscreenCanvas(1, 1), z = o4.getContext('2d');
            z.fillStyle = z.createPattern(dirty, 'repeat');
            try {{ z.getImageData(0, 0, 1, 1); }} catch (e) {{ console.log('pattern ' + e.name); }}
        }};
        </script>"#
    ));
    red_green(&mut t.p, "https://example.test/m.png");
    answer(&mut t.p, "https://other.test/o.png", 2, 1, pixels(&[RED, GREEN]), (2.0, 1.0), None, false);
    t.step(1.0);
    t.p.eval("go()");
    t.step(2.0);
    t.step(3.0);
    ok(&t);
    has(&t, "clean 255,0,0,255");
    has(&t, "dirty SecurityError");
    has(&t, "blob SecurityError");
    has(&t, "element 255,0,0,255");
    has(&t, "element SecurityError");
    has(&t, "bitmap SecurityError");
    has(&t, "transfer SecurityError");
    has(&t, "pattern SecurityError");
}

#[test]
fn a_webgl_texture_takes_a_clean_offscreen_canvas_and_refuses_a_tainted_one() {
    let mut h = H::new(
        "https://example.test/",
        r#"<body><canvas id=g width=4 height=4></canvas><script>
        var gl = document.getElementById('g').getContext('webgl');
        gl.bindTexture(gl.TEXTURE_2D, gl.createTexture());
        var oc = new OffscreenCanvas(1, 1), o = oc.getContext('2d'); o.fillStyle = '#00f'; o.fillRect(0, 0, 1, 1);
        console.log('offscreen webgl ' + new OffscreenCanvas(1, 1).getContext('webgl'));
        var other = new Image(); other.src = 'https://other.test/t.png';
        window.go = function () {
            gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, oc);
            console.log('clean ' + gl.getError());
            var bad = new OffscreenCanvas(2, 1); bad.getContext('2d').drawImage(other, 0, 0);
            try { gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, bad); } catch (e) { console.log('tainted ' + e.name); }
            // (reading the canvas back makes the context hand its commands to the device)
            document.getElementById('g').toDataURL();
        };
        </script>"#,
    );
    red_green(&mut h.p, "https://other.test/t.png");
    h.step(1.0);
    h.p.eval("go()");
    h.step(2.0);
    for want in ["offscreen webgl null", "clean 0", "tainted SecurityError"] {
        h.has(want);
    }
    let writes = h.gl.borrow().writes.clone();
    assert!(writes.iter().any(|w| *w == BLUE.to_vec()), "{writes:?}");
}

#[test]
fn offscreen_sizes_and_arguments_are_checked_and_huge_ones_do_not_allocate() {
    let mut t = T::new(&format!(
        r#"<body><canvas id=c width=4 height=4></canvas><script>
        var ctx = document.getElementById('c').getContext('2d'); {PX}
        [[-1, 1], [NaN, 1], [1, Infinity], [Math.pow(2, 53), 1]].forEach(function (s) {{
            try {{ new OffscreenCanvas(s[0], s[1]); console.log('made ' + s); }} catch (e) {{ console.log('size ' + s + ' ' + e.name); }}
        }});
        try {{ new OffscreenCanvas(1); }} catch (e) {{ console.log('one ' + e.name); }}
        var huge = new OffscreenCanvas(100000, 1e15), h = huge.getContext('2d');
        h.fillRect(0, 0, 1e300, 1e300); h.fill(new Path2D('M0 0 L1e300 0 L1e300 1e300 Z'));
        console.log('huge ' + huge.width + ' ' + huge.height + ' ' + h.getImageData(0, 0, 1, 1).data.length);
        try {{ ctx.drawImage(huge, 0, 0); }} catch (e) {{ console.log('draw huge ' + e.name); }}
        huge.convertToBlob().catch(function (e) {{ console.log('blob huge ' + e.name); }});
        try {{ ctx.drawImage(new OffscreenCanvas(0, 3), 0, 0); }} catch (e) {{ console.log('draw zero ' + e.name); }}
        var o = new OffscreenCanvas(2, 2).getContext('2d');
        o.fillRect(NaN, 0, 1, 1); o.moveTo(Infinity, 0); o.arc(0, 0, NaN, 0, 1); o.setTransform(NaN, 0, 0, 1, 0, 0);
        o.drawImage(new OffscreenCanvas(1, 1), NaN, Infinity);
        console.log('nan ' + o.getTransform().isIdentity + ' ' + Array.from(o.getImageData(0, 0, 1, 1).data).join());
        </script>"#
    ));
    t.step(1.0);
    ok(&t);
    has(&t, "size -1,1 TypeError");
    has(&t, "size NaN,1 TypeError");
    has(&t, "size 1,Infinity TypeError");
    has(&t, "size 9007199254740992,1 TypeError");
    has(&t, "one TypeError");
    has(&t, "huge 100000 1000000000000000 4");
    has(&t, "draw huge InvalidStateError");
    has(&t, "blob huge EncodingError");
    has(&t, "draw zero InvalidStateError");
    has(&t, "nan true 0,0,0,0");
}

#[test]
fn offscreen_canvases_and_their_contexts_are_counted() {
    let t = T::new(
        r#"<body><script>
        var keep = [], made = 0, contexts = 0;
        try { for (var i = 0; i < 5000; i++) { keep.push(new OffscreenCanvas(1, 1)); made++; } } catch (e) { console.log('canvases ' + made + ' ' + e.name); }
        for (var j = 0; j < keep.length; j++) { if (keep[j].getContext('2d')) contexts++; }
        // offscreen contexts and elements' contexts share one count (and one reclaim)
        console.log('contexts ' + contexts + ' ' + (document.createElement('canvas').getContext('2d') !== null));
        keep.length = 0;
        </script>"#,
    );
    ok(&t);
    has(&t, &format!("canvases {} NotSupportedError", super::offscreen::MAX_OFFSCREEN));
    // (at the cap, the least recently used offscreen context gives way: none answers null)
    has(&t, &format!("contexts {} true", super::offscreen::MAX_OFFSCREEN));
}

#[test]
fn paths_built_in_a_loop_hit_an_error_not_the_memory() {
    let t = T::new(
        r#"<body><canvas id=c width=4 height=4></canvas><script>
        var ctx = document.getElementById('c').getContext('2d');
        // one path: doubled until it would pass its limit
        var seed = 'M0 0 H2 V2 H0 Z'.repeat(167), p = new Path2D(seed), doublings = 0;
        try { for (;;) { p.addPath(p); doublings++; } } catch (e) { console.log('one ' + e.name + ' ' + doublings); }
        // building calls past the limit throw too, and the path still draws
        var small = new Path2D(seed), adds = 0, calls = 0;
        try { for (;;) { p.addPath(small); adds++; } } catch (e) { console.log('adds ' + e.name + ' ' + (adds > 100)); }
        try { for (var k = 0; k < 1000; k++) { p.lineTo(k % 3, 1); calls++; } } catch (e) { console.log('calls ' + e.name + ' ' + (calls < 1000)); }
        ctx.fill(p);
        console.log('still ' + ctx.isPointInPath(p, 1, 1) + ' ' + (ctx.getImageData(1, 1, 1, 1).data[3] > 0));
        // many paths: the host's budget runs out
        var all = [], n = 0;
        try { for (;;) { var q = new Path2D(p); all.push(q); n++; if (n > 1000) break; } } catch (e) { console.log('many ' + e.name + ' ' + (n > 0 && n < 1000)); }
        // what is left of the budget is less than one path's limit: a new path stops earlier
        var last = new Path2D(seed), more = 0;
        try { for (;;) { last.addPath(last); more++; } } catch (e) { console.log('host ' + e.name + ' ' + (more < 10)); }
        </script>"#,
    );
    ok(&t);
    has(&t, "one RangeError 10");
    has(&t, "adds RangeError true");
    has(&t, "calls RangeError true");
    has(&t, "still true true");
    has(&t, "many RangeError true");
    has(&t, "host RangeError true");
    let eng = t.p.script.as_ref().expect("script engine");
    let bytes = eng.state().borrow().canvas_extra.paths.bytes();
    assert!(bytes <= PATH_BUDGET, "{bytes} bytes of paths");
    assert!(bytes > PATH_BUDGET / 2, "{bytes} bytes of paths");
    assert!(MAX_PATH_SEGS < 1_100_000);
}
