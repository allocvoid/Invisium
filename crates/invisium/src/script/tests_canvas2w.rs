//! Canvas in worker scope: Path2D, OffscreenCanvas and its 2D context, ImageBitmap and
//! createImageBitmap (a Blob decoded without a document), the geometry interfaces; and
//! ImageBitmap / OffscreenCanvas through structured clone and postMessage (page to worker,
//! worker to page, through ports), the clean-flag rules across the boundary, and the bytes in
//! flight. The tests play the application (`tests_workers2::App`).

use super::tests_img::{answer, ok, pixels, GREEN, RED};
use crate::script::tests::T;
use crate::script::tests_workers::{scope, texts};
use crate::script::tests_workers2::App;

#[test]
fn a_worker_draws_with_paths_on_an_offscreen_canvas_without_a_document() {
    let mut w = scope(
        "console.log([typeof Path2D, typeof OffscreenCanvas, typeof OffscreenCanvasRenderingContext2D, typeof ImageBitmap, typeof createImageBitmap,
           typeof CanvasGradient, typeof CanvasPattern, typeof DOMMatrix, typeof DOMMatrixReadOnly, typeof DOMPoint, typeof DOMPointReadOnly,
           typeof DOMRect, typeof DOMRectReadOnly, typeof DOMQuad, typeof ImageData, typeof document].join());
         var oc = new OffscreenCanvas(4, 2), c = oc.getContext('2d');
         function px(x, y) { return Array.from(c.getImageData(x, y, 1, 1).data).join(','); }
         c.fillStyle = '#0f0'; c.fill(new Path2D('M0 0 H2 V2 H0 Z'));
         c.setTransform(new DOMMatrix([1, 0, 0, 1, 2, 0])); c.fillStyle = '#00f'; c.fillRect(0, 0, 1, 1);
         console.log('drawn ' + px(1, 1) + ' ' + px(2, 0) + ' ' + px(3, 1) + ' ' + c.getTransform());
         try { new DOMMatrix('scale(2)'); } catch (e) { console.log('string ' + e.name); }
         try { new DOMMatrix().setMatrixValue('none'); } catch (e) { console.log('setMatrixValue ' + e.name); }
         c.resetTransform(); c.font = '10px sans-serif'; c.fillText('hi', 0, 1); c.strokeText('hi', 0, 1);
         var m = c.measureText('hi');
         console.log('text ' + m.width + ' ' + m.actualBoundingBoxAscent + ' ' + px(3, 0));
         var id = c.getImageData(0, 0, 4, 2);
         console.log('imagedata ' + (id instanceof ImageData) + ' ' + (new ImageData(1, 1) instanceof ImageData) + ' ' + (c.createLinearGradient(0, 0, 1, 0) instanceof CanvasGradient));
         createImageBitmap(id).then(function (b) { console.log('from imagedata ' + b.width + 'x' + b.height); return createImageBitmap(b); })
           .then(function (b) { console.log('from bitmap ' + b.width); return createImageBitmap(oc); })
           .then(function (b) { console.log('from offscreen ' + b.width); });
         oc.convertToBlob().then(function (blob) { return createImageBitmap(blob); }).then(function (b) {
           var o2 = new OffscreenCanvas(4, 2), d = o2.getContext('2d'); d.drawImage(b, 0, 0);
           console.log('from blob ' + b.width + 'x' + b.height);
           console.log('blob same ' + (Array.from(d.getImageData(0, 0, 4, 2).data).join() === Array.from(id.data).join()));
         });
         createImageBitmap(new Blob(['not a picture'])).catch(function (e) { console.log('not png ' + e.name); });",
    );
    let mut log = texts(&w.pump(0.0));
    for i in 1..6 {
        log.extend(texts(&w.pump(i as f64 * 20.0)));
    }
    let want = [
        "function,function,function,function,function,function,function,function,function,function,function,function,function,function,function,undefined",
        "drawn 0,255,0,255 0,0,255,255 0,0,0,0 matrix(1, 0, 0, 1, 2, 0)",
        "string TypeError",
        "setMatrixValue TypeError",
        "text 0 0 0,0,0,0",
        "imagedata true true true",
        "from imagedata 4x2",
        "from bitmap 4",
        "from offscreen 4",
        "from blob 4x2",
        "blob same true",
        "not png InvalidStateError",
    ];
    for line in want {
        assert!(log.iter().any(|l| l == line), "missing {line:?} in {log:?}");
    }
}

fn page(script: &str) -> String {
    format!("<!doctype html><body><canvas id=c width=4 height=4></canvas><script>var ctx = document.getElementById('c').getContext('2d');
        function px(x, y) {{ return Array.from(ctx.getImageData(x, y, 1, 1).data).join(','); }}
        {script}</script></body>")
}

#[test]
fn a_worker_sends_its_drawing_back_as_an_image_bitmap() {
    let w = "var oc = new OffscreenCanvas(2, 2), c = oc.getContext('2d');
        var p = new Path2D(); p.rect(0, 0, 1, 2); c.fillStyle = '#f00'; c.fill(p);
        var bmp = oc.transferToImageBitmap();
        postMessage({ bmp: bmp }, [bmp]);
        console.log('sent ' + bmp.width);
        var one = new OffscreenCanvas(1, 1); one.getContext('2d').fillRect(0, 0, 1, 1);
        var copy = one.transferToImageBitmap();
        postMessage(copy);
        console.log('kept ' + copy.width);";
    let html = page(
        "var w = new Worker('w.js');
         w.onmessage = function (e) {
           if (e.data.bmp) { ctx.drawImage(e.data.bmp, 0, 0); console.log('page ' + px(0, 1) + ' ' + px(1, 1) + ' ' + e.data.bmp.width + 'x' + e.data.bmp.height + ' ' + (e.data.bmp instanceof ImageBitmap)); }
           else console.log('copy ' + e.data.width + ' ' + (e.data instanceof ImageBitmap));
         };",
    );
    let mut app = App::new(&html, &[("w.js", w)]);
    let done = app.until(5000, |a| a.has("log: copy 1 true") && a.has("log: page 255,0,0,255 0,0,0,0 2x2 true"));
    assert!(done, "{:?}", app.t.log);
    assert!(app.has("worker: sent 0") && app.has("worker: kept 1"), "{:?}", app.t.log);
    ok(&app.t);
}

#[test]
fn a_page_sends_bitmaps_and_offscreen_canvases_to_a_worker_under_the_clean_rules() {
    let w = "onmessage = function (e) {
          var d = e.data;
          if (d.oc) {
            var c = d.oc.getContext('2d'); c.fillStyle = '#00f'; c.fillRect(0, 0, 1, 1);
            console.log('canvas ' + (d.oc instanceof OffscreenCanvas) + ' ' + d.oc.width + 'x' + d.oc.height + ' ' + Array.from(c.getImageData(0, 0, 1, 1).data).join());
            return;
          }
          if (d.port) { d.port.onmessage = function (m) { console.log('port ' + m.data.width + 'x' + m.data.height); }; return; }
          var o = new OffscreenCanvas(2, 1), c2 = o.getContext('2d'); c2.drawImage(d, 0, 0);
          console.log('bitmap ' + d.width + ' ' + Array.from(c2.getImageData(1, 0, 1, 1).data).join() + ' ' + o.convertToBlob().constructor.name);
        };";
    let html = page(
        "var w = new Worker('w.js');
         ctx.fillStyle = '#f00'; ctx.fillRect(0, 0, 1, 1); ctx.fillStyle = '#0f0'; ctx.fillRect(1, 0, 1, 1);
         var other = new Image(); other.src = 'https://other.test/o.png';
         window.go = function () {
           createImageBitmap(document.getElementById('c'), 0, 0, 2, 1).then(function (b) {
             w.postMessage(b, [b]);
             console.log('page closed ' + b.width);
             return createImageBitmap(other);
           }).then(function (tainted) {
             try { w.postMessage(tainted); } catch (e) { console.log('tainted ' + e.name + ' ' + tainted.width); }
             try { structuredClone(tainted); } catch (e) { console.log('tainted clone ' + e.name); }
             try { w.postMessage(null, [tainted]); } catch (e) { console.log('tainted transfer ' + e.name + ' ' + tainted.width); }
             var oc = new OffscreenCanvas(3, 2);
             try { w.postMessage({ oc: oc }); } catch (e) { console.log('not transferred ' + e.name); }
             var used = new OffscreenCanvas(1, 1); used.getContext('2d');
             try { w.postMessage({ oc: used }, [used]); } catch (e) { console.log('has context ' + e.name); }
             w.postMessage({ oc: oc }, [oc]);
             var detached = '';
             try { oc.getContext('2d'); } catch (e) { detached = e.name; }
             console.log('detached ' + oc.width + ' ' + detached);
             try { w.postMessage(oc, [oc]); } catch (e) { console.log('again ' + e.name); }
             var ch = new MessageChannel();
             w.postMessage({ port: ch.port2 }, [ch.port2]);
             return createImageBitmap(new ImageData(5, 3)).then(function (b) {
               setTimeout(function () { ch.port1.postMessage(b, [b]); console.log('port closed ' + b.width); }, 20);
             });
           });
         };",
    );
    let mut app = App::new(&html, &[("w.js", w)]);
    answer(&mut app.t.p, "https://other.test/o.png", 2, 1, pixels(&[RED, GREEN]), (2.0, 1.0), None, false);
    app.turn();
    app.t.p.eval("go()");
    let want = [
        "log: page closed 0",
        "log: tainted DataCloneError 2",
        "log: tainted clone DataCloneError",
        "log: tainted transfer DataCloneError 2",
        "log: not transferred DataCloneError",
        "log: has context InvalidStateError",
        "log: detached 0 InvalidStateError",
        "log: again DataCloneError",
        "log: port closed 0",
        "worker: bitmap 2 0,255,0,255 Promise",
        "worker: canvas true 3x2 0,0,255,255",
        "worker: port 5x3",
    ];
    let done = app.until(5000, |a| want.iter().all(|l| a.has(l)));
    assert!(done, "{:?}", app.t.log);
    ok(&app.t);
}

#[test]
fn transferring_a_bitmap_frees_its_pixels_and_copying_keeps_them() {
    use crate::page::images::BITMAP_BUDGET;
    let mut t = T::new("<body><script>var w = new Worker('w.js'), b = null;</script>");
    t.step(1.0);
    let made = "createImageBitmap(new ImageData(64, 64)).then(function (x) { b = x; console.log('made ' + x.width); });";
    t.p.eval(made);
    t.step(2.0);
    const N: usize = 64 * 64 * 4;
    assert_eq!(t.p.img.bitmap_bytes(), N, "{:?}", t.log);
    assert_eq!(t.p.img.bitmap_room(), BITMAP_BUDGET - N);
    t.p.eval("w.postMessage(b); console.log('copied ' + b.width);");
    assert_eq!(t.p.img.bitmap_bytes(), N);
    t.p.eval("w.postMessage(b, [b]); console.log('moved ' + b.width);");
    assert_eq!(t.p.img.bitmap_bytes(), 0);
    assert_eq!(t.p.img.bitmap_room(), BITMAP_BUDGET);
    // the room shrinks by a bitmap's bytes and grows back when it is closed
    t.p.eval(made);
    t.step(3.0);
    assert_eq!(t.p.img.bitmap_room(), BITMAP_BUDGET - N);
    t.p.eval("b.close();");
    assert_eq!(t.p.img.bitmap_room(), BITMAP_BUDGET);
    ok(&t);
    super::tests_img::has(&t, "moved 0");
    super::tests_img::has(&t, "copied 64");
}

#[test]
fn a_page_and_its_workers_count_bitmaps_against_one_budget() {
    let w = "createImageBitmap(new ImageData(32, 32)).then(function (b) { self.keep = b; console.log('worker made ' + b.width); });";
    let html = page("var w = new Worker('w.js'); createImageBitmap(new ImageData(64, 64)).then(function (b) { window.keep = b; console.log('page made ' + b.width); });");
    let mut app = App::new(&html, &[("w.js", w)]);
    let done = app.until(5000, |a| a.has("log: page made 64") && a.has("worker: worker made 32"));
    assert!(done, "{:?}", app.t.log);
    // the page's own bitmaps, and what the whole tab holds (the worker's on its own thread)
    assert_eq!(app.t.p.img.bitmap_bytes(), 64 * 64 * 4);
    assert_eq!(app.t.p.img.bitmap_room(), crate::page::images::BITMAP_BUDGET - 64 * 64 * 4 - 32 * 32 * 4);
    ok(&app.t);
}

#[test]
fn bitmap_pixels_in_flight_count_against_the_message_bounds() {
    let mut t = T::new(
        r#"<body><script>
        var w = new Worker('w.js');
        createImageBitmap(new ImageData(64, 64)).then(function (b) {
            w.postMessage(b);
            w.postMessage([b, b]);
            console.log('posted ' + b.width);
        });
        </script>"#,
    );
    t.step(1.0);
    ok(&t);
    let posts = t.p.take_worker_posts();
    let sizes: Vec<usize> = posts.iter().map(|(_, d)| d.byte_size()).collect();
    assert_eq!(sizes.len(), 2, "{sizes:?}");
    assert!(sizes[0] >= 64 * 64 * 4, "{sizes:?}");
    // the same bitmap twice in one message is written once (the clone keeps identity)
    assert!(sizes[1] >= 64 * 64 * 4 && sizes[1] < 2 * 64 * 64 * 4, "{sizes:?}");
}
