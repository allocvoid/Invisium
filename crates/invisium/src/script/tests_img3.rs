//! Reading a canvas back (`toDataURL` / `toBlob`, decoded again here and compared), the
//! bounds against hostile pages, and image loads tried again or abandoned.

use super::tests_img::{has, ok, red_green, PX};
use crate::page::canvas::CanvasCtx;
use crate::script::tests::T;

/// A small inflater for what `png::encode` writes (stored and fixed-Huffman blocks).
fn inflate(d: &[u8]) -> Option<Vec<u8>> {
    struct R<'a> {
        d: &'a [u8],
        pos: usize,
    }
    impl R<'_> {
        fn bit(&mut self) -> Option<u32> {
            let b = (self.d.get(self.pos / 8)? >> (self.pos % 8)) & 1;
            self.pos += 1;
            Some(b as u32)
        }
        fn bits(&mut self, n: u32) -> Option<u32> {
            let mut v = 0;
            for i in 0..n {
                v |= self.bit()? << i;
            }
            Some(v)
        }
        fn code(&mut self, n: u32, mut v: u32) -> Option<u32> {
            for _ in 0..n {
                v = (v << 1) | self.bit()?;
            }
            Some(v)
        }
    }
    const LB: [u32; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
    const LE: [u32; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
    const DB: [u32; 30] = [1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577];
    const DE: [u32; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];
    let mut r = R { d, pos: 0 };
    let mut out = Vec::new();
    loop {
        let last = r.bits(1)?;
        match r.bits(2)? {
            0 => {
                r.pos = r.pos.div_ceil(8) * 8;
                let len = r.bits(16)? as usize;
                r.bits(16)?;
                let at = r.pos / 8;
                out.extend_from_slice(d.get(at..at + len)?);
                r.pos += len * 8;
            }
            1 => loop {
                let mut c = r.code(7, 0)?;
                let sym = if c <= 23 {
                    256 + c
                } else {
                    c = r.code(1, c)?;
                    if (0x30..=0xbf).contains(&c) {
                        c - 0x30
                    } else if (0xc0..=0xc7).contains(&c) {
                        280 + c - 0xc0
                    } else {
                        144 + r.code(1, c)? - 0x190
                    }
                };
                if sym < 256 {
                    out.push(sym as u8);
                } else if sym == 256 {
                    break;
                } else {
                    let i = (sym - 257) as usize;
                    let len = (LB.get(i)? + r.bits(LE[i])?) as usize;
                    let dc = r.code(5, 0)? as usize;
                    let dist = (DB.get(dc)? + r.bits(DE[dc])?) as usize;
                    for _ in 0..len {
                        let b = *out.get(out.len().checked_sub(dist)?)?;
                        out.push(b);
                    }
                }
            },
            _ => return None,
        }
        if last == 1 {
            return Some(out);
        }
    }
}

/// Decode a PNG made by `png::encode` back to (width, height, RGBA), checking every CRC.
fn decode_png(png: &[u8]) -> (u32, u32, Vec<u8>) {
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    let (mut at, mut w, mut h, mut idat) = (8, 0, 0, Vec::new());
    while at < png.len() {
        let len = u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
        let body = &png[at + 4..at + 8 + len];
        let crc = u32::from_be_bytes(png[at + 8 + len..at + 12 + len].try_into().unwrap());
        assert_eq!(super::png::crc32(body), crc, "bad CRC");
        match &body[..4] {
            b"IHDR" => {
                w = u32::from_be_bytes(body[4..8].try_into().unwrap());
                h = u32::from_be_bytes(body[8..12].try_into().unwrap());
                assert_eq!(&body[12..17], &[8, 6, 0, 0, 0]);
            }
            b"IDAT" => idat.extend_from_slice(&body[4..]),
            _ => {}
        }
        at += 12 + len;
    }
    assert_eq!(idat[0] & 0x0f, 8, "deflate");
    assert_eq!(((idat[0] as u16) << 8 | idat[1] as u16) % 31, 0, "zlib header check");
    let raw = inflate(&idat[2..]).expect("inflates");
    let row = w as usize * 4;
    assert_eq!(raw.len(), (row + 1) * h as usize);
    let mut out = vec![0u8; row * h as usize];
    for y in 0..h as usize {
        let kind = raw[y * (row + 1)];
        for i in 0..row {
            let v = raw[y * (row + 1) + 1 + i];
            let a = if i >= 4 { out[y * row + i - 4] } else { 0 };
            let b = if y > 0 { out[(y - 1) * row + i] } else { 0 };
            let c = if i >= 4 && y > 0 { out[(y - 1) * row + i - 4] } else { 0 };
            let pred = match kind {
                0 => 0,
                1 => a,
                2 => b,
                3 => ((a as u16 + b as u16) / 2) as u8,
                4 => super::png::paeth(a, b, c),
                k => panic!("filter {k}"),
            };
            out[y * row + i] = v.wrapping_add(pred);
        }
    }
    (w, h, out)
}

#[test]
fn to_data_url_round_trips_and_to_blob_answers_later() {
    let mut t = T::new(
        r#"<body><canvas id=c width=30 height=20></canvas><script>
        var c = document.getElementById('c'), ctx = c.getContext('2d');
        for (var y = 0; y < 20; y++) for (var x = 0; x < 30; x++) {
            ctx.fillStyle = 'rgba(' + (x * 8) + ',' + (y * 12) + ',' + ((x * y) % 256) + ',' + ((x + y) % 5) / 4 + ')';
            ctx.fillRect(x, y, 1, 1);
        }
        ctx.fillStyle = '#123456'; ctx.fillRect(0, 10, 30, 10);
        window.url = c.toDataURL('image/jpeg', 0.5);
        var zero = document.createElement('canvas'); zero.width = 0;
        console.log('kinds ' + url.slice(0, 22) + ' ' + document.createElement('canvas').toDataURL().slice(0, 22) + ' ' + zero.toDataURL());
        c.toBlob(function (b) { console.log('blob ' + b.type + ' ' + (b.size > 50)); });
        zero.toBlob(function (b) { console.log('zero blob ' + b); });
        try { c.toBlob(); } catch (e) { console.log('no callback ' + e.name); }
        console.log('sync done');
        </script>"#,
    );
    ok(&t);
    has(&t, "kinds data:image/png;base64, data:image/png;base64, data:,");
    t.step(1.0);
    let at = |s: &str| t.logs().iter().position(|l| l.starts_with(s));
    assert!(at("sync done") < at("blob ") && at("sync done") < at("zero blob"), "toBlob calls back later: {:?}", t.logs());
    has(&t, "blob image/png true");
    has(&t, "zero blob null");
    has(&t, "no callback TypeError");
    // decode what toDataURL made and compare it with the bitmap
    t.p.eval("console.log(url)");
    t.step(2.0);
    let url = t.logs().into_iter().find(|l| l.starts_with("data:image/png;base64,") && l.len() > 40).expect("the address").to_string();
    let png = crate::script::natives_env::base64_decode(&url["data:image/png;base64,".len()..]).expect("base64");
    let (w, h, px) = decode_png(&png);
    let node = t.p.document().element_by_id("c");
    let mut want = Vec::new();
    match t.p.canvases.get(&node).map(|s| &s.ctx) {
        Some(CanvasCtx::D2(c)) => c.read_rgba(&mut want),
        _ => panic!("no 2D context"),
    }
    assert_eq!((w, h), (30, 20));
    assert!(px == want, "pixels differ after the round trip");
    // a flat area compresses
    assert!(png.len() < want.len() / 2, "{} bytes for {} pixels", png.len(), want.len() / 4);
}

#[test]
fn hostile_sizes_stay_bounded() {
    let mut t = T::new(&format!(
        r#"<body><canvas id=c width=4 height=4></canvas><script>
        var ctx = document.getElementById('c').getContext('2d'); {PX}
        // too large to encode: refused without encoding
        var big = document.createElement('canvas'); big.width = 4097; big.height = 4096; big.getContext('2d');
        console.log('big ' + big.toDataURL());
        // a huge canvas without a context draws nothing and is not encoded
        var huge = document.createElement('canvas'); huge.width = 30000; huge.height = 30000;
        ctx.drawImage(huge, 0, 0);
        console.log('huge ' + huge.toDataURL() + ' ' + px(0, 0));
        var data = new ImageData(2048, 2048), made = [], refused = 0;
        var tries = [];
        for (var i = 0; i < 20; i++) tries.push(createImageBitmap(data).then(function (b) {{ made.push(b); }}, function (e) {{ refused++; window.why = e.name; }}));
        Promise.all(tries).then(function () {{ console.log('bitmaps ' + made.length + ' refused ' + refused + ' ' + window.why); }});
        window.closeAll = function () {{ made.forEach(function (b) {{ b.close(); }}); return createImageBitmap(data).then(function (b) {{ console.log('after close ' + b.width); b.close(); }}); }};
        </script>"#
    ));
    t.step(1.0);
    ok(&t);
    has(&t, "big data:,");
    has(&t, "huge data:, 0,0,0,0");
    // 16 MiB each: the tab's 256 MiB of bitmaps hold 16 of them
    has(&t, "bitmaps 16 refused 4 InvalidStateError");
    assert!(t.p.img.bitmap_bytes() <= crate::page::images::BITMAP_BUDGET);
    t.p.eval("closeAll()");
    t.step(2.0);
    has(&t, "after close 2048");
    assert_eq!(t.p.img.bitmap_bytes(), 0);
}

#[test]
fn hostile_crop_rectangles_are_refused_without_overflow() {
    let mut t = T::new(
        r#"<body><script>
        var img = new Image(); img.src = 'https://example.test/pic.png';
        img.onload = function () {
            [[0, 0, -2147483648, -2147483648], [-2147483648, -2147483648, -2147483648, -2147483648], [2147483647, 2147483647, 2147483647, 2147483647],
             [0, 0, NaN, 1], [0, 0, 1, Infinity], [0, 0, 1e300, 1e300], [-1e300, -1e300, 1e300, -1e300], [0, 0, 65537, 1], [1e300, 0, 1, 1]].forEach(function (r) {
                createImageBitmap(img, r[0], r[1], r[2], r[3]).then(function (b) { console.log(r.join(' ') + ' made ' + b.width + 'x' + b.height); },
                    function (e) { console.log(r.join(' ') + ' ' + e.name); });
            });
            // an ImageData-like object whose sizes lie is no picture
            var fake = { data: new Uint8ClampedArray(8), width: 2.5, height: 0.8 };
            createImageBitmap(fake).catch(function (e) { console.log('fake ' + e.name); });
        };
        </script>"#,
    );
    red_green(&mut t.p, "https://example.test/pic.png");
    t.step(1.0);
    t.step(2.0);
    ok(&t);
    for want in [
        "0 0 -2147483648 -2147483648 InvalidStateError",
        "-2147483648 -2147483648 -2147483648 -2147483648 InvalidStateError",
        "2147483647 2147483647 2147483647 2147483647 InvalidStateError",
        "0 0 NaN 1 RangeError",
        "0 0 1 Infinity RangeError",
        "0 0 1e+300 1e+300 InvalidStateError",
        "-1e+300 -1e+300 1e+300 -1e+300 InvalidStateError",
        "0 0 65537 1 InvalidStateError",
        // far outside the picture: a transparent 1 x 1 bitmap
        "1e+300 0 1 1 made 1x1",
        "fake TypeError",
    ] {
        has(&t, want);
    }
}

#[test]
fn collected_bitmaps_give_their_pixels_back() {
    let mut t = T::new(
        r#"<body><script>
        var data = new ImageData(512, 512);
        for (var i = 0; i < 8; i++) createImageBitmap(data).then(function (b) { console.log('made ' + b.width); });
        </script>"#,
    );
    t.step(1.0);
    assert_eq!(t.logs().iter().filter(|l| **l == "made 512").count(), 8);
    assert_eq!(t.p.img.bitmap_bytes(), 8 << 20);
    // nothing refers to them any more: a collection queues their release, run as a job
    t.p.script.as_mut().expect("scripting").rt.gc();
    t.p.eval("0");
    t.step(2.0);
    ok(&t);
    assert_eq!(t.p.img.bitmap_bytes(), 0, "collected bitmaps still hold their pixels");
}

#[test]
fn decode_rejects_when_the_address_changes_while_it_waits() {
    let mut t = T::new(
        r#"<body><script>
        function watch(label, img) { img.decode().then(function () { console.log(label + ' resolved'); }, function (e) { console.log(label + ' ' + e.name); }); }
        var a = new Image(); a.src = 'https://example.test/one.png'; watch('changed', a); a.src = 'https://example.test/two.png';
        var b = new Image(); b.src = 'https://example.test/three.png'; watch('removed', b); b.removeAttribute('src');
        var c = new Image(); c.src = 'https://example.test/four.png'; watch('back', c);
        c.src = 'https://example.test/five.png'; c.src = 'https://example.test/four.png';
        var d = new Image(); d.src = 'https://example.test/four.png'; watch('kept', d);
        </script>"#,
    );
    ok(&t);
    // rejected at once, before anything was answered
    for want in ["changed EncodingError", "removed EncodingError", "back EncodingError"] {
        has(&t, want);
    }
    red_green(&mut t.p, "https://example.test/four.png");
    t.step(1.0);
    has(&t, "kept resolved");
    assert!(!t.logs().contains(&"back resolved"), "{:?}", t.logs());
}

#[test]
fn the_same_address_again_retries_a_failed_image_only() {
    let mut t = T::new(
        r#"<body><img id=r src='https://example.test/flaky.png'><script>
        var r = document.getElementById('r');
        r.onerror = function () { console.log('r error'); };
        r.onload = function () { console.log('r load ' + r.naturalWidth); };
        window.again = function () { r.src = r.getAttribute('src'); };
        window.attrAgain = function () { r.setAttribute('src', 'https://example.test/flaky.png'); };
        </script>"#,
    );
    let flaky = |reqs: Vec<crate::page::ResourceRequest>| reqs.iter().filter(|r| r.url.ends_with("flaky.png")).count();
    assert_eq!(flaky(t.p.take_requests()), 1);
    t.p.image_failed("https://example.test/flaky.png");
    t.step(1.0);
    has(&t, "r error");
    // the same value again (at once, within the time a failed address normally stays failed)
    t.p.eval("again()");
    assert_eq!(flaky(t.p.take_requests()), 1, "a new attempt is made");
    red_green(&mut t.p, "https://example.test/flaky.png");
    t.step(1.5);
    has(&t, "r load 2");
    // a loaded, current picture is not fetched again
    t.p.eval("again(); attrAgain()");
    t.step(2.0);
    assert_eq!(flaky(t.p.take_requests()), 0);
    assert_eq!(t.logs().iter().filter(|l| l.starts_with("r load")).count(), 1, "{:?}", t.logs());
    ok(&t);
}
