//! Pictures as canvas and WebGL sources, the origin-clean rules, and reading a canvas back.
//! Every picture here is made by the test (pixels handed to the page as the embedder would).

use crate::page::Page;
use crate::paint::PaintImage;
use crate::script::tests::T;

pub(super) const RED: [u8; 4] = [255, 0, 0, 255];
pub(super) const GREEN: [u8; 4] = [0, 255, 0, 255];
pub(super) const BLUE: [u8; 4] = [0, 0, 255, 255];

pub(super) fn pixels(list: &[[u8; 4]]) -> Vec<u8> {
    list.concat()
}

/// The embedder decoded `url` (`w` x `h` pixels, natural size `natural`) and tells the page.
#[allow(clippy::too_many_arguments)]
pub(super) fn answer(p: &mut Page, url: &str, w: u32, h: u32, px: Vec<u8>, natural: (f32, f32), final_url: Option<&str>, cors: bool) {
    p.image_pixels_from(url, final_url, cors, w, h, px);
    p.image_ready(url, PaintImage { id: 1, width: natural.0, height: natural.1 });
}

pub(super) fn red_green(p: &mut Page, url: &str) {
    answer(p, url, 2, 1, pixels(&[RED, GREEN]), (2.0, 1.0), None, false);
}

pub(super) fn ok(t: &T) {
    assert_eq!(t.errors(), Vec::<&String>::new(), "console: {:?}", t.log);
}

pub(super) fn has(t: &T, want: &str) {
    assert!(t.logs().contains(&want), "missing {want:?} in {:?}", t.logs());
}

/// Reads one pixel of the 2D context `ctx` (script helper every test page defines).
pub(super) const PX: &str = "function px(x, y) { return Array.from(ctx.getImageData(x, y, 1, 1).data).join(','); }";

#[test]
fn an_image_draws_in_all_three_forms_at_its_natural_size() {
    let mut t = T::new(&format!(
        r#"<body><canvas id=c width=8 height=4></canvas><script>
        var ctx = document.getElementById('c').getContext('2d'); {PX}
        var img = new Image(); img.src = 'https://example.test/pic.png';
        var svg = new Image(); svg.src = 'https://example.test/pic.svg';
        // still loading: nothing drawn and nothing thrown; a pattern of it is null
        ctx.drawImage(img, 0, 0);
        console.log('loading ' + px(0, 0) + ' ' + img.complete + ' ' + img.naturalWidth + ' ' + ctx.createPattern(img, 'repeat'));
        img.onload = function () {{
            ctx.drawImage(img, 0, 0);
            ctx.drawImage(img, 0, 1, 4, 1);
            ctx.drawImage(img, 1, 0, 1, 1, 6, 0, 1, 1);
            console.log('img ' + img.naturalWidth + 'x' + img.naturalHeight + ' ' + px(0, 0) + ' ' + px(1, 0) + ' ' + px(3, 1) + ' ' + px(6, 0));
        }};
        svg.onload = function () {{
            ctx.clearRect(0, 0, 8, 4);
            ctx.drawImage(svg, 0, 2);
            ctx.drawImage(svg, 1, 0, 1, 1, 5, 2, 1, 1);
            console.log('svg ' + svg.naturalWidth + 'x' + svg.naturalHeight + ' ' + px(0, 2) + ' ' + px(1, 2) + ' ' + px(2, 2) + ' ' + px(5, 2));
        }};
        </script>"#
    ));
    ok(&t);
    has(&t, "loading 0,0,0,0 false 0 null");
    red_green(&mut t.p, "https://example.test/pic.png");
    // an SVG picture rasterised at twice its natural size (2 x 1): drawn at the natural size
    let svg = pixels(&[RED, RED, BLUE, BLUE, RED, RED, BLUE, BLUE]);
    answer(&mut t.p, "https://example.test/pic.svg", 4, 2, svg, (2.0, 1.0), None, false);
    t.step(1.0);
    ok(&t);
    has(&t, "img 2x1 255,0,0,255 0,255,0,255 0,255,0,255 0,255,0,255");
    has(&t, "svg 2x1 255,0,0,255 0,0,255,255 0,0,0,0 0,0,255,255");
}

#[test]
fn canvases_image_data_and_broken_sources() {
    let mut t = T::new(&format!(
        r#"<body><canvas id=c width=8 height=4></canvas><canvas id=src width=2 height=1></canvas>
        <canvas id=zero width=0 height=5></canvas><canvas id=bare width=3 height=3></canvas><script>
        var ctx = document.getElementById('c').getContext('2d'); {PX}
        var s = document.getElementById('src').getContext('2d');
        s.fillStyle = '#00f'; s.fillRect(0, 0, 1, 1); s.fillStyle = '#0f0'; s.fillRect(1, 0, 1, 1);
        ctx.drawImage(document.getElementById('src'), 0, 0);
        ctx.drawImage(new ImageData(new Uint8ClampedArray([255, 0, 0, 255]), 1, 1), 3, 0);
        // a canvas without a context is a transparent picture of its size
        ctx.drawImage(document.getElementById('bare'), 4, 0);
        console.log('drawn ' + px(0, 0) + ' ' + px(1, 0) + ' ' + px(3, 0) + ' ' + px(4, 0));
        function tryIt(label, f) {{ try {{ f(); console.log(label + ' ok'); }} catch (e) {{ console.log(label + ' ' + e.name); }} }}
        tryIt('zero canvas', function () {{ ctx.drawImage(document.getElementById('zero'), 0, 0); }});
        tryIt('zero pattern', function () {{ ctx.createPattern(document.getElementById('zero'), 'repeat'); }});
        tryIt('not an image', function () {{ ctx.drawImage({{}}, 0, 0); }});
        var broken = new Image(); broken.src = 'https://example.test/gone.png';
        broken.onerror = function () {{
            tryIt('broken', function () {{ ctx.drawImage(broken, 0, 0); }});
            tryIt('broken pattern', function () {{ ctx.createPattern(broken, 'repeat'); }});
        }};
        // pattern from a canvas
        var p = ctx.createPattern(document.getElementById('src'), 'repeat');
        ctx.fillStyle = p; ctx.fillRect(0, 2, 8, 2);
        console.log('pattern ' + px(0, 2) + ' ' + px(1, 3) + ' ' + px(6, 2) + ' ' + px(7, 3));
        // odd rectangles never throw
        [[NaN, 0, 1, 1], [0, 0, -5, -5], [0, 0, 1e300, 1e300], [-1e9, -1e9, 0, 0]].forEach(function (r) {{
            tryIt('rect', function () {{ ctx.drawImage(document.getElementById('src'), r[0], r[1], r[2], r[3], 0, 0, Infinity, -0); ctx.drawImage(document.getElementById('src'), r[0], r[1], r[2], r[3]); }});
        }});
        </script>"#
    ));
    t.p.image_failed("https://example.test/gone.png");
    t.step(1.0);
    ok(&t);
    has(&t, "drawn 0,0,255,255 0,255,0,255 255,0,0,255 0,0,0,0");
    for want in ["zero canvas InvalidStateError", "zero pattern InvalidStateError", "not an image TypeError", "broken InvalidStateError", "broken pattern InvalidStateError"] {
        has(&t, want);
    }
    has(&t, "pattern 0,0,255,255 0,255,0,255 0,0,255,255 0,255,0,255");
    assert_eq!(t.logs().iter().filter(|l| **l == "rect ok").count(), 4, "{:?}", t.logs());
}

#[test]
fn image_bitmaps_of_every_source_draw_and_close() {
    let mut t = T::new(&format!(
        r#"<body><canvas id=c width=8 height=4></canvas><canvas id=src width=2 height=1></canvas><script>
        var ctx = document.getElementById('c').getContext('2d'); {PX}
        var s = document.getElementById('src').getContext('2d');
        s.fillStyle = '#00f'; s.fillRect(0, 0, 2, 1);
        var img = new Image(); img.src = 'https://example.test/pic.png';
        var out = [];
        createImageBitmap(img).then(function () {{ console.log('too early'); }}, function (e) {{ console.log('loading ' + e.name); }});
        img.onload = function () {{
            Promise.all([
                createImageBitmap(img),
                createImageBitmap(document.getElementById('src')),
                createImageBitmap(new ImageData(new Uint8ClampedArray([255, 255, 0, 255]), 1, 1)),
                createImageBitmap(img, 1, 0, 2, 1),
                createImageBitmap(new Blob([new Uint8Array([1, 2, 3])], {{ type: 'image/png' }})),
            ]).then(function (b) {{
                console.log('sizes ' + b.map(function (x) {{ return x.width + 'x' + x.height; }}).join(' ') + ' ' + String(b[0]) + ' ' + (b[0] instanceof ImageBitmap));
                b.forEach(function (x, i) {{ ctx.drawImage(x, i, 0); }});
                console.log('bitmaps ' + px(0, 0) + ' ' + px(1, 0) + ' ' + px(2, 0) + ' ' + px(3, 0) + ' ' + px(4, 0) + ' ' + px(5, 0));
                return createImageBitmap(b[0]).then(function (copy) {{
                    b[0].close();
                    console.log('closed ' + b[0].width);
                    try {{ ctx.drawImage(b[0], 0, 0); }} catch (e) {{ console.log('closed draw ' + e.name); }}
                    ctx.drawImage(copy, 0, 3);
                    console.log('copy ' + px(0, 3));
                }});
            }}, function (e) {{ console.log('failed ' + e.name + ' ' + e.message); }});
            createImageBitmap(img, 0, 0, 0, 1).catch(function (e) {{ console.log('empty crop ' + e.name); }});
            createImageBitmap(img, 0, 0, NaN, 1).catch(function (e) {{ console.log('nan crop ' + e.name); }});
            createImageBitmap(img, 0, 0, 100000, 100000).catch(function (e) {{ console.log('huge crop ' + e.name); }});
            createImageBitmap({{}}).catch(function (e) {{ console.log('no source ' + e.name); }});
        }};
        </script>"#
    ));
    red_green(&mut t.p, "https://example.test/pic.png");
    for s in 1..4 {
        t.step(s as f64);
        // the Blob is decoded like any picture of the page's own bytes
        for r in t.p.take_requests().into_iter().filter(|r| r.local.is_some()) {
            answer(&mut t.p, &r.url, 1, 1, BLUE.to_vec(), (1.0, 1.0), None, false);
        }
    }
    t.step(5.0);
    ok(&t);
    has(&t, "loading InvalidStateError");
    has(&t, "sizes 2x1 2x1 1x1 2x1 1x1 [object ImageBitmap] true");
    // drawn left to right, each over the one before: img(0..2) src(1..3) yellow(2) crop(3..5) blob(4)
    has(&t, "bitmaps 255,0,0,255 0,0,255,255 255,255,0,255 0,255,0,255 0,0,255,255 0,0,0,0");
    for want in ["closed 0", "closed draw InvalidStateError", "copy 255,0,0,255", "empty crop RangeError", "nan crop RangeError", "huge crop InvalidStateError", "no source TypeError"] {
        has(&t, want);
    }
}
