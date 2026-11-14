//! The origin-clean rules (2D read-back, WebGL refusal, opaque documents), WebGL textures from
//! pictures, and CORS image requests.

use super::tests_img::{answer, has, ok, pixels, red_green, BLUE, GREEN, RED};
use crate::page::{Page, PageConfig};
use crate::script::tests::{join, T};
use crate::text::FontSystem;
use invisium_draw::gl::{Cmd, GlDevice, GlStats, Rect4, Target, TexFormat};
use std::cell::RefCell;
use std::rc::Rc;

/// A GPU device that records the texture data it is given and reads back one colour.
#[derive(Default)]
pub(super) struct TexGl {
    next: u32,
    pub writes: Vec<Vec<u8>>,
}

impl GlDevice for TexGl {
    fn create(&mut self) -> Option<u32> {
        self.next += 1;
        Some(self.next)
    }
    fn destroy(&mut self, _ctx: u32) {}
    fn image(&self, ctx: u32) -> invisium_draw::ImageId {
        9000 + ctx
    }
    fn run(&mut self, _ctx: u32, cmds: &mut Vec<Cmd>) {
        for c in cmds.drain(..) {
            if let Cmd::TextureWrite { bytes, .. } = c {
                self.writes.push(bytes);
            }
        }
    }
    fn read_pixels(&mut self, _ctx: u32, _target: &Target, _color: u32, rect: Rect4) -> Option<(TexFormat, Vec<u8>)> {
        let n = (rect[2].max(0) * rect[3].max(0)) as usize;
        Some((TexFormat::Rgba8, [10u8, 20, 30, 255].repeat(n)))
    }
    fn read_buffer(&mut self, _ctx: u32, _buffer: u32, _offset: u32, len: u32) -> Option<Vec<u8>> {
        Some(vec![0; len as usize])
    }
    fn stats(&self) -> GlStats {
        GlStats::default()
    }
}

/// A page at any address, with a WebGL device, run by hand.
pub(super) struct H {
    pub p: Page,
    fonts: Rc<RefCell<FontSystem>>,
    pub log: Vec<String>,
    pub gl: Rc<RefCell<TexGl>>,
}

impl H {
    pub fn new(url: &str, html: &str) -> H {
        let cfg = PageConfig { scripting: true, ..PageConfig::default() };
        let mut p = Page::new(url, html, join(), (800.0, 600.0), cfg);
        let gl = Rc::new(RefCell::new(TexGl::default()));
        p.set_gl_device(gl.clone());
        let fonts = Rc::new(RefCell::new(FontSystem::new()));
        p.set_fonts(fonts.clone());
        let mut h = H { p, fonts, log: Vec::new(), gl };
        h.step(0.0);
        h
    }
    pub fn step(&mut self, now: f64) {
        self.p.update(&mut self.fonts.borrow_mut());
        for _ in 0..8 {
            if !self.p.pump(now) {
                break;
            }
        }
        self.p.update(&mut self.fonts.borrow_mut());
        self.log.extend(self.p.take_console().into_iter().map(|m| m.text));
    }
    pub fn has(&self, want: &str) {
        assert!(self.log.iter().any(|l| l == want), "missing {want:?} in {:?}", self.log);
    }
}

/// Script helper: what each read-back call of a canvas that drew `img` does.
const CHECK: &str = r#"
function check(label, src) {
    var c = document.createElement('canvas'); c.width = 2; c.height = 1;
    var x = c.getContext('2d'); x.drawImage(src, 0, 0);
    var r = [];
    try { x.getImageData(0, 0, 1, 1); r.push('read'); } catch (e) { r.push(e.name); }
    try { c.toDataURL(); r.push('url'); } catch (e) { r.push(e.name); }
    try { c.toBlob(function () {}); r.push('blob'); } catch (e) { r.push(e.name); }
    console.log(label + ' ' + r.join(' '));
    return c;
}
function mk(u, co) { var i = new Image(); if (co) i.crossOrigin = co; i.src = u; return i; }
"#;

#[test]
fn read_back_follows_where_each_picture_came_from() {
    let mut t = T::new(&format!(
        r#"<body><script>{CHECK}
        var imgs = {{
            same: mk('https://example.test/same.png'), other: mk('https://other.test/a.png'),
            allowed: mk('https://other.test/b.png', 'anonymous'), creds: mk('https://other.test/d.png', 'use-credentials'),
            refused: mk('https://other.test/c.png', 'anonymous'), redirected: mk('https://example.test/r.png'),
            own: mk('data:image/png;base64,AAAA'), sameCors: mk('https://example.test/s2.png', 'anonymous'),
        }};
        imgs.refused.onerror = function () {{ console.log('refused error'); }};
        window.go = function () {{
            ['same', 'other', 'allowed', 'creds', 'redirected', 'own', 'sameCors'].forEach(function (k) {{ check(k, imgs[k]); }});
            // a tainted canvas taints the canvas it is drawn on; a clean one does not
            check('canvas of other', check('again', imgs.other));
            check('canvas of same', check('again', imgs.same));
            // a pattern of another origin's picture taints only once it is used
            var c = document.createElement('canvas'), x = c.getContext('2d');
            var p = x.createPattern(imgs.other, 'repeat');
            try {{ x.getImageData(0, 0, 1, 1); console.log('pattern made, clean'); }} catch (e) {{ console.log('pattern made ' + e.name); }}
            x.fillStyle = p;
            try {{ x.getImageData(0, 0, 1, 1); console.log('pattern set, clean'); }} catch (e) {{ console.log('pattern set ' + e.name); }}
            // a resize clears the bitmap, not the flag
            c.width = 5;
            try {{ c.toDataURL(); console.log('resized clean'); }} catch (e) {{ console.log('resized ' + e.name); }}
            createImageBitmap(imgs.other).then(function (b) {{ check('bitmap of other', b); }});
            createImageBitmap(imgs.allowed).then(function (b) {{ check('bitmap of allowed', b); }});
        }};
        </script>"#
    ));
    ok(&t);
    // the requests: CORS only for another origin's picture asked for with `crossorigin`
    let reqs = t.p.take_requests();
    let mode = |end: &str| reqs.iter().find(|r| r.url.ends_with(end)).map(|r| r.cors);
    assert_eq!(mode("same.png"), Some(None));
    assert_eq!(mode("a.png"), Some(None));
    assert_eq!(mode("b.png"), Some(Some(0)));
    assert_eq!(mode("c.png"), Some(Some(0)));
    assert_eq!(mode("d.png"), Some(Some(1)));
    assert_eq!(mode("s2.png"), Some(None), "the page's own origin needs no CORS");
    red_green(&mut t.p, "https://example.test/same.png");
    red_green(&mut t.p, "https://other.test/a.png");
    answer(&mut t.p, "https://other.test/b.png", 2, 1, pixels(&[RED, GREEN]), (2.0, 1.0), None, true);
    answer(&mut t.p, "https://other.test/d.png", 2, 1, pixels(&[RED, GREEN]), (2.0, 1.0), None, true);
    // the network stack refused the CORS request: the image fails
    t.p.image_failed("https://other.test/c.png");
    // a page address that redirected to another origin
    answer(&mut t.p, "https://example.test/r.png", 2, 1, pixels(&[RED, GREEN]), (2.0, 1.0), Some("https://other.test/x.png"), false);
    red_green(&mut t.p, "data:image/png;base64,AAAA");
    red_green(&mut t.p, "https://example.test/s2.png");
    t.step(1.0);
    t.p.eval("go()");
    t.step(2.0);
    t.step(3.0);
    ok(&t);
    for want in [
        "refused error",
        "same read url blob",
        "other SecurityError SecurityError SecurityError",
        "allowed read url blob",
        "creds read url blob",
        "redirected SecurityError SecurityError SecurityError",
        "own read url blob",
        "sameCors read url blob",
        "canvas of other SecurityError SecurityError SecurityError",
        "canvas of same read url blob",
        "pattern made, clean",
        "pattern set SecurityError",
        "resized SecurityError",
        "bitmap of other SecurityError SecurityError SecurityError",
        "bitmap of allowed read url blob",
    ] {
        has(&t, want);
    }
}

#[test]
fn an_opaque_document_reads_no_network_picture() {
    // a `data:` document has an opaque origin: even a picture of the address it names is
    // another origin's; its own `data:` pictures stay readable
    let mut h = H::new(
        "data:text/html,x",
        &format!("<body><script>{CHECK}\nvar a = mk('https://example.test/a.png'), b = mk('data:image/png;base64,AAAA');\nwindow.go = function () {{ check('net', a); check('data', b); }};</script>"),
    );
    red_green(&mut h.p, "https://example.test/a.png");
    red_green(&mut h.p, "data:image/png;base64,AAAA");
    h.step(1.0);
    h.p.eval("go()");
    h.step(2.0);
    h.has("net SecurityError SecurityError SecurityError");
    h.has("data read url blob");
}

#[test]
fn a_cors_answer_does_not_make_an_opaque_documents_picture_readable() {
    // a document at a real address whose origin is opaque (a sandboxed frame without
    // `allow-same-origin`), and a `data:` document: their CORS requests name the address's
    // origin, not `null`, so a server's permission for that origin is not one for them
    for (url, sandboxed) in [("https://example.test/frame.html", true), ("data:text/html,x", false)] {
        let mut h = H::new(url, "<body>");
        h.p.blob.opaque = sandboxed;
        h.p.eval(&format!(
            "{CHECK}\nvar a = mk('https://other.test/c.png', 'anonymous'), b = mk('https://example.test/own.png', 'anonymous');\nwindow.go = function () {{ check('cors', a); check('own address', b); }};"
        ));
        let reqs = h.p.take_requests();
        // they are still made as CORS requests (refused or allowed by the network stack)
        assert_eq!(reqs.len(), 2, "{url}");
        assert!(reqs.iter().all(|r| r.cors == Some(0)), "{url}: {:?}", reqs.iter().map(|r| (&r.url, r.cors)).collect::<Vec<_>>());
        answer(&mut h.p, "https://other.test/c.png", 2, 1, pixels(&[RED, GREEN]), (2.0, 1.0), None, true);
        answer(&mut h.p, "https://example.test/own.png", 2, 1, pixels(&[RED, GREEN]), (2.0, 1.0), None, true);
        h.step(1.0);
        h.p.eval("go()");
        h.step(2.0);
        h.has("cors SecurityError SecurityError SecurityError");
        h.has("own address SecurityError SecurityError SecurityError");
    }
}

#[test]
fn webgl_textures_take_readable_pictures_and_refuse_the_others() {
    let mut h = H::new(
        "https://example.test/",
        r#"<body><canvas id=g width=4 height=4></canvas><canvas id=src width=1 height=1></canvas><script>
        var gl = document.getElementById('g').getContext('webgl');
        var s = document.getElementById('src').getContext('2d'); s.fillStyle = '#00f'; s.fillRect(0, 0, 1, 1);
        gl.bindTexture(gl.TEXTURE_2D, gl.createTexture());
        function up(label, src) {
            try { gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, src); console.log(label + ' uploaded ' + gl.getError()); }
            catch (e) { console.log(label + ' ' + e.name); }
            try { gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, gl.RGBA, gl.UNSIGNED_BYTE, src); console.log(label + ' sub ' + gl.getError()); }
            catch (e) { console.log(label + ' sub ' + e.name); }
        }
        var mine = new Image(); mine.src = 'https://example.test/t.png';
        var other = new Image(); other.src = 'https://other.test/t.png';
        var svg = new Image(); svg.src = 'https://example.test/t.svg';
        window.go = function () {
            up('mine', mine); up('other', other); up('canvas', document.getElementById('src')); up('svg', svg);
            createImageBitmap(other).then(function (b) { up('bitmap of other', b); });
            createImageBitmap(mine).then(function (b) { up('bitmap', b); });
            console.log('gl canvas ' + document.getElementById('g').toDataURL().slice(0, 22));
        };
        </script>"#,
    );
    red_green(&mut h.p, "https://example.test/t.png");
    red_green(&mut h.p, "https://other.test/t.png");
    // decoded at twice the natural size: the texture has the natural size
    answer(&mut h.p, "https://example.test/t.svg", 2, 2, pixels(&[BLUE, BLUE, BLUE, BLUE]), (1.0, 1.0), None, false);
    h.step(1.0);
    h.p.eval("go()");
    h.step(2.0);
    h.step(3.0);
    for want in ["mine uploaded 0", "mine sub 0", "other SecurityError", "other sub SecurityError", "canvas uploaded 0", "svg uploaded 0", "bitmap of other SecurityError", "bitmap uploaded 0", "gl canvas data:image/png;base64,"] {
        h.has(want);
    }
    // the device got the pictures' pixels (not black), never the other origin's
    let writes = h.gl.borrow().writes.clone();
    let rg = pixels(&[RED, GREEN]);
    assert!(writes.iter().filter(|w| **w == rg).count() >= 2, "{writes:?}");
    assert!(writes.iter().any(|w| *w == BLUE.to_vec()), "canvas and svg at natural size: {writes:?}");
    assert!(writes.iter().all(|w| w.iter().any(|&b| b != 0)), "a black upload: {writes:?}");
}
