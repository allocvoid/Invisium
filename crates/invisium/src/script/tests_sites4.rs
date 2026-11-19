//! Faults seen on real sites (sweep of 2026-11-19), shown with own pages: canvas contexts at
//! the page's cap (`canvas_reclaim.rs`) and `HTMLIFrameElement.sandbox`.

use super::tests::T;
use crate::page::canvas::MAX_CANVASES;

fn ok(t: &T) {
    assert_eq!(t.errors(), Vec::<&String>::new(), "{:?}", t.log);
}

#[test]
fn throwaway_canvases_never_make_get_context_null() {
    // a map site makes a canvas per tile and drops it; the context it then asks for was null
    let mut t = T::new(&format!(
        r#"<body><canvas id=shown width=2 height=2></canvas><script>
        var shown = document.getElementById('shown').getContext('2d');
        shown.fillStyle = '#00ff00'; shown.fillRect(0, 0, 2, 2);
        var nulls = 0, last = null;
        for (var i = 0; i < {n}; i++) {{
          var c = document.createElement('canvas'); c.width = 4; c.height = 4;
          var g = c.getContext('2d');
          if (!g) {{ nulls++; continue; }}
          g.globalAlpha = 0.5; g.fillStyle = '#ff0000'; g.fillRect(0, 0, 4, 4);
          last = g;
        }}
        var px = last.getImageData(0, 0, 1, 1).data;
        var keep = shown.getImageData(0, 0, 1, 1).data;
        console.log('nulls ' + nulls + ' last ' + px[0] + ',' + px[3] + ' shown ' + keep[1]);
        // a canvas made after all of them still gets a context
        var again = document.createElement('canvas').getContext('2d');
        console.log('again ' + (again !== null));
        </script>"#,
        n = MAX_CANVASES * 3
    ));
    t.step(1.0);
    ok(&t);
    assert_eq!(t.logs(), vec!["nulls 0 last 255,128 shown 255", "again true"]);
    let (count, _) = t.p.canvas_stats();
    assert!(count <= MAX_CANVASES, "{count} contexts held");
}

#[test]
fn a_scratch_canvas_in_use_survives_and_a_reclaimed_one_comes_back() {
    // (measureText is not used: in tests without fonts it panics in text.rs, reported)
    // a page keeps a detached scratch canvas from start-up and uses it now and then, while it
    // makes throwaway canvases; and a canvas it stopped using is reclaimed, then used again
    let mut t = T::new(&format!(
        r#"<body><script>
        function px(g) {{ var d = g.getImageData(0, 0, 1, 1).data; return d[0] + ',' + d[1] + ',' + d[2] + ',' + d[3]; }}
        var scratch = document.createElement('canvas').getContext('2d');
        scratch.fillStyle = '#ff0000'; scratch.fillRect(0, 0, 10, 10);
        var idle = document.createElement('canvas').getContext('2d');
        idle.fillStyle = '#00ff00'; idle.fillRect(0, 0, 10, 10);
        var old = idle.createLinearGradient(0, 0, 10, 0);
        old.addColorStop(0, '#ff00ff'); old.addColorStop(1, '#ff00ff');
        for (var i = 0; i < {n}; i++) {{
          var g = document.createElement('canvas').getContext('2d');
          g.fillRect(0, 0, 1, 1);
          if (i % 10 === 0) scratch.getTransform();
        }}
        var m = scratch.getTransform();
        console.log('scratch ' + m.a + ' ' + px(scratch));
        // the idle canvas was reclaimed: its context works again, on a blank bitmap
        console.log('idle ' + px(idle));
        idle.fillStyle = '#0000ff';
        var fresh = idle.createLinearGradient(0, 0, 10, 0);
        fresh.addColorStop(0, '#00ffff'); fresh.addColorStop(1, '#00ffff');
        // a gradient of the reclaimed context is no gradient of the new one: ignored
        idle.fillStyle = old;
        old.addColorStop(0.5, '#ffffff');
        idle.fillRect(0, 0, 10, 10);
        console.log('again ' + px(idle) + ' ' + idle.getTransform().d);
        </script>"#,
        n = MAX_CANVASES + 50
    ));
    t.step(1.0);
    ok(&t);
    assert_eq!(t.logs(), vec!["scratch 1 255,0,0,255", "idle 0,0,0,0", "again 0,0,255,255 1"]);
}

#[test]
fn offscreen_contexts_at_the_cap_are_reclaimed_too() {
    let mut t = T::new(&format!(
        r#"<body><script>
        var keep = [], nulls = 0;
        for (var i = 0; i < {n}; i++) {{
          var c = new OffscreenCanvas(2, 2); keep.push(c);
          var g = c.getContext('2d');
          if (!g) nulls++; else g.fillRect(0, 0, 1, 1);
        }}
        var first = keep[0].getContext('2d');
        first.fillStyle = '#ff0000'; first.fillRect(0, 0, 2, 2);
        var d = first.getImageData(0, 0, 1, 1).data;
        console.log('nulls ' + nulls + ' first ' + d[0] + ',' + d[3]);
        </script>"#,
        n = MAX_CANVASES + 20
    ));
    t.step(1.0);
    ok(&t);
    assert_eq!(t.logs(), vec!["nulls 0 first 255,255"]);
}

#[test]
fn canvases_in_the_document_are_never_reclaimed() {
    let mut t = T::new(&format!(
        r#"<body><div id=host></div><script>
        var host = document.getElementById('host'), root = host.attachShadow({{ mode: 'open' }}), made = 0;
        for (var i = 0; i < {n}; i++) {{
          var c = document.createElement('canvas');
          (i % 2 ? document.body : root).appendChild(c);
          if (c.getContext('2d')) made++;
        }}
        console.log('made ' + made + ' extra ' + document.createElement('canvas').getContext('2d'));
        </script>"#,
        n = MAX_CANVASES + 10
    ));
    t.step(1.0);
    ok(&t);
    // the cap holds when every canvas is shown (in the document or a shadow tree of it)
    assert_eq!(t.logs(), vec![format!("made {MAX_CANVASES} extra null").as_str()]);
}

#[test]
fn iframe_sandbox_is_a_token_list() {
    // a documentation site reads `frame.sandbox.toString()` to copy a frame's sandbox
    let mut t = T::new(
        r#"<body><iframe id=f sandbox="allow-same-origin allow-scripts"></iframe><iframe id=g></iframe><script>
        var f = document.getElementById('f'), g = document.getElementById('g');
        console.log(f.sandbox.toString() + '|' + f.sandbox.length + '|' + f.sandbox.contains('allow-scripts') + '|' + (f.sandbox instanceof DOMTokenList));
        g.sandbox.add('allow-forms');
        f.sandbox = 'allow-popups';
        console.log(g.getAttribute('sandbox') + '|' + f.getAttribute('sandbox') + '|' + g.sandbox.value);
        </script>"#,
    );
    t.step(1.0);
    ok(&t);
    assert_eq!(t.logs(), vec!["allow-same-origin allow-scripts|2|true|true", "allow-forms|allow-popups|allow-forms"]);
}

#[test]
fn compression_streams_and_digests() {
    // a documentation site packs its live examples' code with these before it frames them
    let mut t = T::new(
        r#"<body><script>
        function hex(b) { return Array.from(new Uint8Array(b), function (x) { return x.toString(16).padStart(2, '0'); }).join(''); }
        (async function () {
          var text = 'hello '.repeat(20000);
          for (var f of ['deflate-raw', 'deflate', 'gzip']) {
            var packed = await new Response(new Blob([text]).stream().pipeThrough(new CompressionStream(f))).arrayBuffer();
            var back = await new Response(new Blob([packed]).stream().pipeThrough(new DecompressionStream(f))).arrayBuffer();
            console.log(f + ' ' + (new TextDecoder().decode(back) === text));
          }
          console.log(hex(await crypto.subtle.digest('SHA-256', new TextEncoder().encode('abc'))).slice(0, 16) + ' ' + hex(await crypto.subtle.digest({ name: 'SHA-1' }, new Uint8Array(0))).slice(0, 8));
          try { new CompressionStream('brotli'); } catch (e) { console.log('brotli ' + e.name); }
          try { await crypto.subtle.digest('MD5', new Uint8Array(1)); } catch (e) { console.log('md5 ' + e.name); }
          try { await new Response(new Blob([new Uint8Array([1, 2, 3])]).stream().pipeThrough(new DecompressionStream('gzip'))).arrayBuffer(); console.log('bad accepted'); } catch (e) { console.log('bad ' + e.name); }
        })();
        </script>"#,
    );
    for i in 1..20 {
        t.step(i as f64 * 10.0);
    }
    ok(&t);
    assert_eq!(t.logs(), vec!["deflate-raw true", "deflate true", "gzip true", "ba7816bf8f01cfea da39a3ee", "brotli TypeError", "md5 NotSupportedError", "bad TypeError"]);
}
