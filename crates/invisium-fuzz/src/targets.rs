//! The fuzz targets: each takes bytes, plus tiny valid samples and a token dictionary.

pub struct Target {
    pub name: &'static str,
    pub run: fn(&[u8]),
    pub samples: fn() -> Vec<&'static [u8]>,
    pub dict: fn() -> Vec<&'static [u8]>,
}

pub fn all() -> Vec<Target> {
    vec![
        Target { name: "html", run: html, samples: html_samples, dict: html_dict },
        Target { name: "css", run: css, samples: css_samples, dict: css_dict },
        Target { name: "js", run: js, samples: js_samples, dict: js_dict },
        Target { name: "regex", run: regex, samples: regex_samples, dict: regex_dict },
        Target { name: "wasm", run: wasm, samples: wasm_samples, dict: wasm_dict },
        Target { name: "url", run: url, samples: url_samples, dict: url_dict },
        Target { name: "font", run: font, samples: font_samples, dict: font_dict },
    ]
}

pub fn find(name: &str) -> Target {
    all().into_iter().find(|t| t.name == name).unwrap_or_else(|| panic!("no target {name}"))
}

fn text(b: &[u8]) -> String { String::from_utf8_lossy(b).into_owned() }

// ---- HTML ----
fn html(b: &[u8]) {
    let s = text(b);
    let _ = invisium::html::parse(&s, true);
    let _ = invisium::html::parse(&s, false);
}
fn html_samples() -> Vec<&'static [u8]> {
    vec![
        b"<!DOCTYPE html><html><head><title>t</title><style>p{color:red}</style></head><body><p class=a>x<b>y</p></b></body></html>",
        b"<table><tr><td>1<td>2<tr><td>3</table><select><option>a<optgroup><option>b</select>",
        b"<svg><foreignObject><p>x</p></foreignObject><path d='M0 0'/></svg><math><mi>x</mi><annotation-xml encoding='text/html'><div>y</div></annotation-xml></math>",
        b"<template><tr><td>a</td></tr></template><frameset><frame></frameset><noscript><p>n</p></noscript>",
        b"<a href=x><div><a>y</div></a><form><input><form></form><textarea>&amp;&lt;&#x41;&#65;&notin;</textarea>",
        b"<script>if (a<b) document.write('<p>')</script><!-- c --><![CDATA[x]]><plaintext><b>",
        b"<ul><li>a<li>b</ul><h1><h2>x</h1><p><button><p>z</button><ruby>a<rt>b<rp>c</ruby><iframe srcdoc='<p>'></iframe>",
    ]
}
fn html_dict() -> Vec<&'static [u8]> {
    vec![b"<table>", b"<tr>", b"<td>", b"</td>", b"<b>", b"</b>", b"<i>", b"<a>", b"</a>", b"<p>", b"</p>", b"<div>",
        b"</div>", b"<svg>", b"</svg>", b"<math>", b"<template>", b"</template>", b"<select>", b"<option>", b"<frameset>",
        b"<script>", b"</script>", b"<style>", b"<textarea>", b"<!--", b"-->", b"<![CDATA[", b"]]>", b"&#x", b"&#", b"&amp",
        b"<foreignObject>", b"<annotation-xml encoding=text/html>", b"<button>", b"<form>", b"</form>", b"<li>", b"<h1>",
        b"<nobr>", b"<marquee>", b"<object>", b"<applet>", b"<caption>", b"<colgroup>", b"<col>", b"<tbody>", b"<head>",
        b"<body>", b"</body>", b"</html>", b"<html>", b"<!DOCTYPE", b"<plaintext>", b"<xmp>", b"<noscript>", b"<iframe>",
        b"<image>", b"<isindex>", b"<keygen>", b"<rt>", b"<ruby>", b"<input type=hidden>", b"<font color=1>", b"<u>"]
}

// ---- CSS ----
fn css(b: &[u8]) {
    use invisium::css::parser::{parse_stylesheet, Origin};
    let s = text(b);
    let resolve = |u: &str| Some(format!("https://x.test/{u}"));
    let _ = parse_stylesheet(&s, Origin::Author, &resolve);
    let _ = invisium::css::properties::parse_declaration_list(&s, &resolve);
}
fn css_samples() -> Vec<&'static [u8]> {
    vec![
        b"p.a > b + i ~ u, #id:not(.x):nth-child(2n+1)::before { color: rgb(1 2 3 / 50%); margin: calc(1px + 2em * 3) auto; content: 'a\\'b' }",
        b"@media (min-width: 100px) and (max-width: calc(200px + 1em)) { a { width: min(10px, 5vw) } } @import url(x.css) screen;",
        b"@font-face { font-family: X; src: url(a.woff2) format('woff2'); unicode-range: U+0-7F, U+4??; } @keyframes k { from { opacity: 0 } 50% { opacity: .5 } to { opacity: 1 } }",
        b"@supports (display: grid) and (not (display: inline-grid)) { .g { grid-template-columns: repeat(auto-fill, minmax(100px, 1fr)); grid-area: 1 / 2 / span 3 / -1 } }",
        b":root { --x: 10px; --y: { a: b } } a { width: var(--x, var(--y, 3px)); transform: rotate(45deg) translate(1px, 2%); background: linear-gradient(to right, red 0%, #abc 50%, hsl(120 50% 50%)) }",
        b"a:is(b, c:has(> d)):where(e) { animation: k 1s ease-in-out infinite; transition: all .2s cubic-bezier(.1,.2,.3,.4); filter: blur(2px) drop-shadow(1px 1px red) } @layer a, b; @container (width > 10px) { a { color: color-mix(in srgb, red 50%, blue) } }",
        b"a{font:italic bold 12px/30px Georgia,serif;border:1px solid;box-shadow:inset 0 0 1px 2px rgba(0,0,0,.5),1px 1px;clip-path:polygon(0 0,100% 0,50% 100%)}",
    ]
}
fn css_dict() -> Vec<&'static [u8]> {
    vec![b"{", b"}", b"(", b")", b"[", b"]", b";", b":", b",", b"calc(", b"var(--x", b"min(", b"max(", b"clamp(", b"@media ",
        b"@supports ", b"@import ", b"@font-face", b"@keyframes ", b"@layer ", b"@container ", b"@page ", b"@namespace ",
        b":not(", b":is(", b":has(", b":nth-child(", b"::before", b"url(", b"\\", b"/*", b"*/", b"'", b"\"", b"!important",
        b"1e999", b"-1e999", b"99999999999999999999px", b"0.0000001", b"nan", b"infinity", b"repeat(", b"attr(", b"env(",
        b"rgb(", b"hsl(", b"color-mix(", b"linear-gradient(", b"U+", b"#", b"%", b"em", b"--", b"&", b"> ", b"+", b"~", b"|",
        b"*", b"grid-template-areas: 'a b' 'c d';", b"counter-reset:", b"content: counter(", b"image-set(", b"cubic-bezier(",
        b"steps(", b"translate(", b"matrix3d(", b"from", b"to", b"50%"]
}

// ---- JavaScript: lexer + parser + compiler (no running) ----
fn js(b: &[u8]) {
    let s = text(b);
    let _ = invisium_js::Runtime::compile(&s, "fuzz.js");
}
fn js_samples() -> Vec<&'static [u8]> {
    vec![
        b"var a = 1, b = [1,,2,...c]; let {x, y: [z = 3] = []} = o; const f = (a, b = 2, ...r) => a ?? b?.c?.[d];",
        b"class A extends B { #p = 1; static { this.x = 1 } get g() { return super.g } *gen() { yield* [1] } async m() { await 1 } }",
        b"label: for (let i = 0; i < 10; i++) { if (i) continue label; else break label } for (const k of x) {} for (k in o) {} do {} while (0)",
        b"try { throw new Error(`t ${a + `n ${b}`} z`) } catch ({message}) {} finally {} switch (x) { case 1: default: }",
        b"function* g() { yield 1 } async function* h() { for await (const x of y) {} } x = /a[b-c]+(?<n>d)\\k<n>/giu; y = 0x1Fn + 1_000n + 0o7 + 0b1 + .5e-3;",
        b"with (o) { a = b } x = a ? b : c, d = (e, f); o = { a, [b]: c, ...d, get e() {}, set e(v) {}, async *f() {} }; new.target; import.meta",
        b"a ||= b; a &&= c; a **= 2; delete a[b]; void 0; typeof x === 'undefined'; x = a => b => c; tag`x${1}y`; 'use strict'",
    ]
}
fn js_dict() -> Vec<&'static [u8]> {
    vec![b"(", b")", b"{", b"}", b"[", b"]", b"=>", b"`", b"${", b"/", b"/*", b"*/", b"//", b"\\u{", b"\\u", b"'", b"\"",
        b"function", b"class ", b"async ", b"await ", b"yield", b"let ", b"const ", b"var ", b"new ", b"super", b"this", b"import(",
        b"export ", b"#x", b"?.", b"??", b"...", b",", b";", b"\n", b"if(", b"else ", b"for(", b"of ", b"in ", b"with(", b"eval(",
        b"arguments", b"get ", b"set ", b"static ", b"=", b"0x", b"1e400", b"n", b"label:", b"break ", b"continue ", b"return ",
        b"try{", b"catch(", b"finally", b"switch(", b"case ", b"default:", b"<!--", b"-->", b"\xe2\x80\xa8", b"?", b":"]
}

// ---- Regular expressions: compile + run with a step budget ----
// First byte picks the flags; a NUL separates pattern and subject.
fn regex(b: &[u8]) {
    let (flags, rest) = match b.split_first() { Some((f, r)) => (*f, r), None => (0, b) };
    let s = text(rest);
    let (pat, subject) = s.split_once('\u{0}').unwrap_or((&s, "aaaaaaaaaaaaaaaaaaaaaaaaaaab\u{1F600}x"));
    let fl = ["", "i", "u", "m", "s", "y", "v", "iu", "gimsuy", "d", "iv", "ms"][flags as usize % 12];
    let Some(flags) = invisium_regex::Flags::parse(fl) else { return };
    let p: Vec<u16> = pat.encode_utf16().collect();
    if let Ok(re) = invisium_regex::Regex::new(&p, flags) {
        let t: Vec<u16> = subject.encode_utf16().collect();
        let mut steps = 2_000_000u64;
        let _ = re.exec(&t, 0, &mut steps);
        let mut steps = 2_000_000u64;
        let _ = re.exec(&t, t.len() / 2, &mut steps);
    }
}
fn regex_samples() -> Vec<&'static [u8]> {
    vec![
        b"\x01(?<y>\\d{4})-(?<m>\\d\\d)\\k<y>|a+?b*c{2,5}[^x-z]\\b\\B$",
        b"\x02\\p{L}+\\P{Script=Greek}\\u{1F600}[\\u{10000}-\\u{10FFFF}]",
        b"\x06[\\p{L}--[a-z]&&\\p{ASCII}][\\q{abc|d}]",
        b"\x00(?=a)(?!b)(?<=c)(?<!d)(a|b|)*\\1\\cJ\\0\\x41\\u0041[\\s\\S\\w\\W]\x00abcabc",
        b"\x01(?i:a)(?-s:.)(a*)*b\x00aaaaaaaaaaaaaaaaaaaaaaaaaaaac",
        b"\x00^(?:(a)|b)+?$[\\]\\-]\\/\\.\\*{,}{1,}x{99999999999}",
    ]
}
fn regex_dict() -> Vec<&'static [u8]> {
    vec![b"(", b")", b"(?:", b"(?=", b"(?!", b"(?<=", b"(?<!", b"(?<n>", b"\\k<n>", b"[", b"]", b"[^", b"--", b"&&", b"\\q{",
        b"\\p{", b"\\P{", b"}", b"{", b"{2,}", b"{0,99999}", b"*", b"+", b"?", b"|", b"^", b"$", b"\\", b"\\1", b"\\99",
        b"\\u{", b"\\u", b"\\x", b"\\c", b".", b"\\b", b"(?i:", b"(?-i:", b"\\ud83d", b"\\ude00", b"\xf0\x9f\x98\x80"]
}

// ---- WebAssembly: decode + validate ----
fn wasm(b: &[u8]) {
    let _ = invisium_wasm::decode(b, &invisium_wasm::Limits::default());
}
fn wasm_samples() -> Vec<&'static [u8]> {
    vec![
        // (module (func (export "f") (param i32) (result i32) local.get 0 i32.const 1 i32.add))
        b"\0asm\x01\0\0\0\x01\x06\x01\x60\x01\x7f\x01\x7f\x03\x02\x01\0\x07\x05\x01\x01f\0\0\x0a\x09\x01\x07\0\x20\0\x41\x01\x6a\x0b",
        // table, memory, global, a function with block/loop/br_if, a data segment
        b"\0asm\x01\0\0\0\x01\x04\x01\x60\0\0\x03\x02\x01\0\x04\x04\x01\x70\0\x01\x05\x03\x01\0\x01\x06\x06\x01\x7f\x01\x41\0\x0b\x0a\x13\x01\x11\x01\x01\x7f\x02\x40\x03\x40\x20\0\x0d\x01\x0c\0\x0b\x0b\x0b\x0b\x0b\x07\x01\0\x41\0\x0b\x01x",
        b"\0asm\x01\0\0\0",
    ]
}
fn wasm_dict() -> Vec<&'static [u8]> {
    vec![b"\x02\x40", b"\x03\x40", b"\x04\x40", b"\x0b", b"\x05", b"\x0c\0", b"\x0d\0", b"\x0e\x01\0\0", b"\x41\0",
        b"\x42\0", b"\x43\0\0\0\0", b"\x44\0\0\0\0\0\0\0\0", b"\x20\0", b"\x21\0", b"\x10\0", b"\x11\0\0",
        b"\xfd\x0c", b"\xfc\x08\0\0", b"\xfc\x0a\0\0", b"\xfe\x00", b"\xff\xff\xff\xff\x0f", b"\x80\x80\x80\x80\x80",
        b"\x60", b"\x7f", b"\x7e", b"\x7d", b"\x7c", b"\x7b", b"\x70", b"\x6f", b"\x1a", b"\x1b", b"\x1c\x01\x7f", b"\x00"]
}

// ---- URL parser ----
fn url(b: &[u8]) {
    let s = text(b);
    if let Ok(u) = invisium_net::Url::parse(&s) {
        let _ = format!("{:?}", u);
    }
    let _ = invisium_net::parse_data_url(&s);
    let _ = invisium_net::percent_decode(&s);
}
fn url_samples() -> Vec<&'static [u8]> {
    vec![
        b"https://user:pa%20ss@xn--nxasmq6b.example.test:8080/a/./b/../c/%2e%2E/d?q=1&r=%zz#frag%20",
        b"http://[2001:db8::1:0:0:1]:80/x", b"http://0x7f.0.0.1/", b"http://1.2.3.4.5/", b"http://\xe2\x80\x8bExample.TEST./",
        b"data:text/html;charset=utf-8;base64,PHA+aGk8L3A+", b"data:,a%20b", b"file:///C:/x/../y", b"blob:https://a.test/uuid",
        b"javascript:alert(1)", b"HTTP://a.test\\b\\c?\t\n#", b"ws://a.test:65536/", b"https://a.test:0/", b"mailto:a@b",
    ]
}
fn url_dict() -> Vec<&'static [u8]> {
    vec![b"://", b"@", b":", b"/", b"\\", b"..", b".", b"%", b"%2e", b"%00", b"%ff", b"?", b"#", b"[", b"]", b"::", b"xn--",
        b"0x", b"4294967296", b"255.255.255.255", b"data:", b";base64,", b"====", b"file:", b"http://", b"https://", b"ws:",
        b"\xef\xbc\x8e", b"\xc3\x9f", b"\t", b" ", b"\x00"]
}

// ---- Font parser (web font: TrueType/OpenType/WOFF2), then metrics and shaping ----
thread_local! { static FONTS: std::cell::RefCell<Option<invisium::text::FontSystem>> = const { std::cell::RefCell::new(None) }; }
static SCOPE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
fn font(b: &[u8]) {
    use invisium::draw::TextShaper;
    FONTS.with(|f| {
        let mut f = f.borrow_mut();
        let fs = f.get_or_insert_with(invisium::text::FontSystem::new);
        let scope = SCOPE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if fs.add_web_font(scope, "fz", (400, 400), false, &[], b) {
            fs.set_scope(scope);
            let id = fs.font("fz", 400, false);
            let _ = fs.metrics(id, 16.0);
            let mut out = Vec::new();
            invisium::draw::TextShaper::shape(fs, id, 16.0, "Hello, w\u{f6}rld! fi ffl \u{1F600} \u{645}\u{631}", &mut out);
        }
    });
}
fn font_samples() -> Vec<&'static [u8]> {
    // the repository's own bundled font (WOFF2)
    vec![include_bytes!("../../invis-chrome/assets/fonts/geist-mono-latin-var.woff2")]
}
fn font_dict() -> Vec<&'static [u8]> {
    vec![b"cmap", b"glyf", b"loca", b"head", b"hhea", b"hmtx", b"maxp", b"name", b"OS/2", b"post", b"GSUB", b"GPOS", b"kern",
        b"CFF ", b"wOF2", b"\0\x01\0\0", b"OTTO", b"\xff\xff", b"\0\0\0\0"]
}
