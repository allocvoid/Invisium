//! Import maps, `import.meta` and module addresses for every kind of module script.

use super::importmap::{self, ImportMap, MAX_BYTES, MAX_ENTRIES};
use crate::page::{Page, PageConfig, ResKind, UrlJoin};
use std::rc::Rc;

fn has_scheme(s: &str) -> bool {
    s.find(':').is_some_and(|i| i > 0 && s.as_bytes()[0].is_ascii_alphabetic() && s[..i].bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.')))
}

/// A resolver good enough for these tests: dot segments, absolute paths and `//` references
/// against `scheme://host/path` bases; opaque bases (`blob:`, `data:`, `about:`) are no base.
fn join_ref(base: &str, r: &str) -> Option<String> {
    if has_scheme(r) {
        return Some(r.to_string());
    }
    if base.starts_with("blob:") || base.starts_with("data:") {
        return None;
    }
    let at = base.find("://")?;
    let rest = &base[at + 3..];
    let slash = rest.find('/').unwrap_or(rest.len());
    let origin = &base[..at + 3 + slash];
    if r.starts_with("//") {
        return Some(format!("{}{}", &base[..at + 1], r));
    }
    let path = rest[slash..].split(['?', '#']).next().unwrap_or("");
    let joined = if r.starts_with('/') {
        r.to_string()
    } else {
        let dir = &path[..path.rfind('/').map_or(0, |i| i + 1)];
        format!("{}{}", if dir.is_empty() { "/" } else { dir }, r)
    };
    let cut = joined.find(['?', '#']).unwrap_or(joined.len());
    let (p, tail) = joined.split_at(cut);
    let segs: Vec<&str> = p.split('/').skip(1).collect();
    let mut out: Vec<&str> = Vec::new();
    for (i, s) in segs.iter().enumerate() {
        match *s {
            "." | ".." => {
                if *s == ".." {
                    out.pop();
                }
                if i + 1 == segs.len() {
                    out.push("");
                }
            }
            s => out.push(s),
        }
    }
    Some(format!("{}/{}{}", origin, out.join("/"), tail))
}

fn join() -> UrlJoin {
    Rc::new(join_ref)
}

/// Load `html` at https://example.test/, answering script requests from `files` (and `data:`
/// addresses from their text) until the page is quiet. Returns the console.
fn run(html: &str, files: &[(&str, &str)]) -> Vec<String> {
    run_at("https://example.test/", html, files)
}

/// `run` for a document at `url`; `files` keys are paths on example.test or whole addresses.
/// A request nothing answers is logged as "unserved <address>".
fn run_at(url: &str, html: &str, files: &[(&str, &str)]) -> Vec<String> {
    let cfg = PageConfig { scripting: true, ..PageConfig::default() };
    let mut p = Page::new(url, html, join(), (800.0, 600.0), cfg);
    let mut log: Vec<String> = Vec::new();
    let mut quiet = 0;
    for round in 0..40 {
        p.pump(round as f64);
        log.extend(p.take_console().into_iter().map(|m| m.text));
        let reqs: Vec<_> = p.take_requests().into_iter().filter(|r| r.kind == ResKind::Script).collect();
        if reqs.is_empty() {
            quiet += 1;
            if quiet > 3 {
                break;
            }
        }
        for r in reqs {
            quiet = 0;
            let path = r.url.strip_prefix("https://example.test").unwrap_or("");
            match (r.url.strip_prefix("data:"), files.iter().find(|f| f.0 == path || f.0 == r.url)) {
                (Some(d), _) => p.script_loaded(r.id, d.split_once(',').map_or("", |x| x.1)),
                (None, Some(f)) => p.script_loaded(r.id, f.1),
                _ => {
                    log.push(format!("unserved {}", r.url));
                    p.resource_failed(r.id);
                }
            }
        }
    }
    log
}

#[test]
fn import_maps_map_bare_specifiers_for_static_and_dynamic_imports() {
    let html = r#"<script type="importmap">{
          "imports": { "react": "/vendor/react.js", "lib/": "/vendor/lib/", "/old/a.js": "/new/a.js" },
          "scopes": { "/app/": { "react": "/vendor/react-app.js" }, "/app/deep/": { "react": "/vendor/react-deep.js" } }
        }</script>
        <script type=module src='/app/main.js'></script>
        <script type=module src='/app/deep/d.js'></script>
        <script type=module>import r from 'react'; import a from '/old/a.js'; console.log('inline', r, a);
          import('lib/x.js').then(function (m) { console.log('dynamic', m.default); });
          import('nope').catch(function (e) { console.log('unmapped', e instanceof TypeError); });
          import('lib/../escape.js').catch(function (e) { console.log('escape', e instanceof TypeError); });</script>"#;
    let log = run(
        html,
        &[
            ("/vendor/react.js", "export default 'top';"),
            ("/vendor/react-app.js", "export default 'app';"),
            ("/vendor/react-deep.js", "export default 'deep';"),
            ("/new/a.js", "export default 'mapped address';"),
            ("/vendor/lib/x.js", "export default 'prefix';"),
            ("/app/main.js", "import r from 'react'; console.log('main', r);"),
            ("/app/deep/d.js", "import r from 'react'; console.log('deep', r);"),
        ],
    );
    // the most specific scope wins; outside every scope the top-level rule applies
    assert_eq!(log[..3], ["main app", "deep deep", "inline top mapped address"], "{log:?}");
    for want in ["dynamic prefix", "unmapped true", "escape true"] {
        assert!(log.iter().any(|l| l == want), "{want} missing from {log:?}");
    }
}

#[test]
fn import_map_parsing_follows_the_standard() {
    let j = |b: &str, r: &str| join_ref(b, r);
    let base = "https://example.test/page/";
    let p = importmap::parse(
        r#"{"imports": {"a/": "/no-slash", "b": 5, "": "/x.js", "c": "not a url", "ok": "./ok.js"}, "extra": 1}"#,
        base,
        &j,
    )
    .unwrap();
    assert_eq!(p.warnings.len(), 5, "{:?}", p.warnings);
    let mut m = p.map;
    // invalid entries block their specifier instead of falling through
    assert!(m.resolve("a/x.js", base, &j).is_err());
    assert!(m.resolve("b", base, &j).is_err());
    assert_eq!(m.resolve("ok", "https://example.test/other.js", &j).unwrap(), "https://example.test/page/ok.js");
    // addresses still resolve without a rule; bare names do not
    assert_eq!(m.resolve("./y.js", "https://example.test/z/m.js", &j).unwrap(), "https://example.test/z/y.js");
    assert!(m.resolve("lodash", base, &j).is_err());
    // what makes the whole map fail
    for bad in ["[]", "{", r#"{"imports": []}"#, r#"{"scopes": {"/s/": 1}}"#, r#"{"integrity": "x"}"#] {
        assert!(importmap::parse(bad, base, &j).is_err(), "{bad}");
    }
    // limits: size, entries and nesting
    let big = format!(r#"{{"imports": {{"a": "/{}"}}}}"#, "x".repeat(MAX_BYTES));
    assert!(importmap::parse(&big, base, &j).is_err());
    let many: Vec<String> = (0..=MAX_ENTRIES).map(|i| format!(r#""k{i}": "/m{i}.js""#)).collect();
    assert!(importmap::parse(&format!(r#"{{"imports": {{{}}}}}"#, many.join(",")), base, &j).is_err());
    let nested = format!(r#"{{"imports": {}1{}}}"#, "[".repeat(10_000), "]".repeat(10_000));
    assert!(importmap::parse(&nested, base, &j).is_err());
}

#[test]
fn a_later_import_map_cannot_change_what_already_resolved() {
    let j = |b: &str, r: &str| join_ref(b, r);
    let base = "https://example.test/";
    let mut m = ImportMap::default();
    m.merge(importmap::parse(r#"{"imports": {"a": "/a1.js"}}"#, base, &j).unwrap().map).unwrap();
    assert_eq!(m.resolve("a", base, &j).unwrap(), "https://example.test/a1.js");
    assert_eq!(m.resolve("pkg/x.js", base, &j).ok(), None);
    let later = importmap::parse(r#"{"imports": {"a": "/a2.js", "pkg/": "/p/", "b": "/b.js"}, "scopes": {"/s/": {"a": "/sa.js"}}}"#, base, &j).unwrap();
    let warnings = m.merge(later.map).unwrap();
    // `a` resolved before: its new rule is dropped; `b` is new; `pkg/x.js` failed (no record)
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(m.resolve("a", base, &j).unwrap(), "https://example.test/a1.js");
    assert_eq!(m.resolve("b", base, &j).unwrap(), "https://example.test/b.js");
    assert_eq!(m.resolve("pkg/y.js", base, &j).unwrap(), "https://example.test/p/y.js");
    // the scope never applied to a resolution made from inside it: it stays
    assert_eq!(m.resolve("a", "https://example.test/s/m.js", &j).unwrap(), "https://example.test/sa.js");
    // a prefix rule that covers an earlier resolution is dropped too
    let again = importmap::parse(r#"{"imports": {"pkg/": "/q/"}, "scopes": {"/s/": {"pkg/": "/q/"}}}"#, base, &j).unwrap();
    assert_eq!(m.merge(again.map).unwrap().len(), 1);
}

#[test]
fn import_meta_and_module_relative_urls_work_for_every_module_kind() {
    let html = r#"<base href="/base/dir/">
        <script type="importmap">{"imports": {"react": "/r.js"}}</script>
        <script type=module>console.log('inline', import.meta.url, new URL('./x.png', import.meta.url).href, import.meta.resolve('./m.js'), import.meta.resolve('react'));
          var src = "export default [import.meta.url.slice(0, 5), (function () { try { new URL('./x', import.meta.url); return 'relative ok'; } catch (e) { return e.name; } })(), new URL('https://e.test/a', import.meta.url).href];";
          import(URL.createObjectURL(new Blob([src], { type: 'text/javascript' }))).then(function (m) { console.log('blob', m.default.join(' ')); });
          import('data:text/javascript,' + src).then(function (m) { console.log('data', m.default.join(' ')); });</script>
        <script type=module src='/js/ext.js'></script>
        <script type="importmap" src="/map.json" onerror="console.log('external map refused')"></script>"#;
    let ext = "console.log('ext', import.meta.url, new URL('../img/a.png', import.meta.url).href, import.meta.resolve('./sib.js'));
        try { import.meta.resolve('nope'); } catch (e) { console.log('resolve throws', e instanceof TypeError); }
        console.log(Object.keys(import.meta).join());";
    let log = run(html, &[("/js/ext.js", ext)]);
    let want = [
        "inline https://example.test/base/dir/ https://example.test/base/dir/x.png https://example.test/base/dir/m.js https://example.test/r.js",
        "ext https://example.test/js/ext.js https://example.test/img/a.png https://example.test/js/sib.js",
        "resolve throws true",
        "url,resolve",
        "blob blob: TypeError https://e.test/a",
        "data data: TypeError https://e.test/a",
        "external map refused",
    ];
    for w in want {
        assert!(log.iter().any(|l| l == w), "{w} missing from {log:?}");
    }
}

#[test]
fn an_import_map_inserted_by_script_applies_to_later_imports() {
    let html = r#"<script>var s = document.createElement('script'); s.type = 'importmap';
          s.textContent = JSON.stringify({ imports: { lib: '/lib.js' } }); document.head.appendChild(s);</script>
        <script type=module>import v from 'lib'; console.log('mapped', v);</script>
        <script type="importmap">not json</script>"#;
    let log = run(html, &[("/lib.js", "export default 'by script';")]);
    assert!(log.iter().any(|l| l == "mapped by script"), "{log:?}");
    assert!(log.iter().any(|l| l.starts_with("Uncaught TypeError: Failed to parse import map")), "{log:?}");
}

#[test]
fn a_mapped_address_outside_the_web_schemes_fails_to_resolve() {
    let html = r#"<script type="importmap">{"imports": {"f": "file:///C:/x.js", "j": "javascript:alert(1)", "i": "invis://settings/x.js", "ok": "/ok.js"}}</script>
        <script type=module>
          ['f', 'j', 'i', 'ok'].forEach(function (s) {
            try { console.log('resolve', s, import.meta.resolve(s)); } catch (e) { console.log('resolve', s, e.name); }
            import(s).then(function (m) { console.log('import', s, m.default); }, function (e) { console.log('import', s, e.name); });
          });</script>
        <script type=module>import x from 'f'; console.log('static f ran');</script>"#;
    let log = run(html, &[("/ok.js", "export default 'fine';")]);
    for want in [
        "resolve f TypeError",
        "resolve j TypeError",
        "resolve i TypeError",
        "resolve ok https://example.test/ok.js",
        "import f TypeError",
        "import j TypeError",
        "import i TypeError",
        "import ok fine",
    ] {
        assert!(log.iter().any(|l| l == want), "{want} missing from {log:?}");
    }
    assert!(log.iter().any(|l| l.contains("Failed to resolve module specifier 'f'")), "{log:?}");
    assert!(!log.iter().any(|l| l == "static f ran" || l.starts_with("unserved")), "{log:?}");
    // a local document keeps importing from its own scheme, as it did before import maps
    let log = run_at("file:///C:/site/index.html", "<script type=module>import v from './a.js'; console.log('local', v);</script>", &[("file:///C:/site/a.js", "export default 'ok';")]);
    assert!(log.iter().any(|l| l == "local ok"), "{log:?}");
}

#[test]
fn null_entries_block_and_address_like_keys_map_addresses() {
    let j = |b: &str, r: &str| join_ref(b, r);
    let base = "https://example.test/page/";
    let p = importmap::parse(r#"{"imports": {"x": null, "x/": null, "./a.js": "/new-a.js", "https://cdn.test/lib.js": "/local-lib.js"}}"#, base, &j).unwrap();
    assert_eq!(p.warnings.len(), 2, "{:?}", p.warnings);
    let mut m = p.map;
    assert!(m.resolve("x", base, &j).is_err());
    assert!(m.resolve("x/y.js", base, &j).is_err());
    // the key was resolved against the map's base: any spelling of that address matches
    assert_eq!(m.resolve("../page/a.js", "https://example.test/z/m.js", &j).unwrap(), "https://example.test/new-a.js");
    assert_eq!(m.resolve("https://cdn.test/lib.js", base, &j).unwrap(), "https://example.test/local-lib.js");
}

#[test]
fn a_huge_map_fails_at_the_entry_limit_without_quadratic_work() {
    let j = |b: &str, r: &str| join_ref(b, r);
    // 130,000 distinct three-character keys (the most that fit in 1 MiB), then 150,000 tiny
    // members: both fail at the limit, quickly
    let chars: Vec<char> = ('#'..='~').filter(|c| *c != '\\').collect();
    let n = chars.len();
    let keys: Vec<String> = (0..130_000).map(|i| format!(r#""{}{}{}":1"#, chars[i % n], chars[i / n % n], chars[i / n / n])).collect();
    let tiny = format!(r#"{{"imports":{{{}}}}}"#, vec![r#""":1"#; 150_000].join(","));
    for text in [format!(r#"{{"imports":{{{}}}}}"#, keys.join(",")), tiny] {
        assert!(text.len() <= MAX_BYTES, "{}", text.len());
        let t0 = std::time::Instant::now();
        let r = importmap::parse(&text, "https://example.test/", &j);
        assert!(r.is_err_and(|e| e.contains("entries")));
        assert!(t0.elapsed().as_millis() < 500, "took {:?}", t0.elapsed());
    }
}

#[test]
fn small_maps_add_up_to_the_entry_limit_and_the_map_count_is_capped() {
    let j = |b: &str, r: &str| join_ref(b, r);
    let base = "https://example.test/";
    let mut m = ImportMap::default();
    let map = |n: usize| {
        let keys: Vec<String> = (0..1000).map(|i| format!(r#""m{n}k{i}": "/x.js""#)).collect();
        importmap::parse(&format!(r#"{{"imports": {{{}}}}}"#, keys.join(",")), base, &j).unwrap().map
    };
    for n in 0..MAX_ENTRIES / 1000 {
        assert!(m.merge(map(n)).is_ok(), "map {n}");
    }
    assert!(m.merge(map(99)).is_err());
    assert!(m.resolve("m99k0", base, &j).is_err());
    assert_eq!(m.resolve("m3k7", base, &j).unwrap(), "https://example.test/x.js");
    // a script inserting maps without end: after 64 the rest are refused unread, once reported
    let html = r#"<script>for (var i = 0; i < 100; i++) { var s = document.createElement('script'); s.type = 'importmap';
          s.textContent = '{"imports": {"n' + i + '": "/n.js"}}'; document.head.appendChild(s); }</script>
        <script type=module>console.log(import.meta.resolve('n63')); try { import.meta.resolve('n64'); } catch (e) { console.log('n64', e.name); }</script>"#;
    let log = run(html, &[]);
    assert!(log.iter().any(|l| l == "https://example.test/n.js"), "{log:?}");
    assert!(log.iter().any(|l| l == "n64 TypeError"), "{log:?}");
    assert_eq!(log.iter().filter(|l| l.contains("at most 64 import maps")).count(), 1, "{log:?}");
}

#[test]
fn once_the_resolution_record_is_full_no_map_is_merged() {
    let j = |b: &str, r: &str| join_ref(b, r);
    let base = "https://example.test/";
    let mut m = ImportMap::default();
    for i in 0..10_000 {
        m.resolve(&format!("./m{i}.js"), base, &j).unwrap();
    }
    m.resolve("./one-more.js", base, &j).unwrap();
    let late = importmap::parse(r#"{"imports": {"./one-more.js": "/other.js", "new": "/new.js"}}"#, base, &j).unwrap();
    let warnings = m.merge(late.map).unwrap();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("ignored"), "{warnings:?}");
    assert_eq!(m.resolve("./one-more.js", base, &j).unwrap(), "https://example.test/one-more.js");
    assert!(m.resolve("new", base, &j).is_err());
}
