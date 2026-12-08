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
        // the idle canvas was reclaimed: its context works again, from the bitmap it had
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
    assert_eq!(t.logs(), vec!["scratch 1 255,0,0,255", "idle 0,255,0,255", "again 0,0,255,255 1"]);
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

#[test]
fn a_reclaimed_canvas_keeps_its_picture_for_readers_and_the_element() {
    // a detached canvas drawn on, its picture uploaded for the element, then reclaimed
    let mut t = T::new(
        r#"<body><script>
        var c = document.createElement('canvas'); c.width = 7; c.height = 5;
        var g = c.getContext('2d'); g.fillStyle = '#336699'; g.fillRect(0, 0, 7, 5);
        var before = c.toDataURL();
        </script>"#,
    );
    t.step(1.0);
    ok(&t);
    let ups = t.p.take_canvas_uploads();
    let node = ups.iter().find(|u| (u.1, u.2) == (7, 5)).expect("uploaded").0;
    t.p.set_node_image(node, crate::paint::PaintImage { id: 4242, width: 7.0, height: 5.0 });
    t.p.eval(&format!(
        r#"for (var i = 0; i < {n}; i++) {{ document.createElement('canvas').getContext('2d').fillRect(0, 0, 1, 1); }}
        var hits = 0;
        console.log('same ' + (c.toDataURL() === before));
        var d = document.createElement('canvas'); d.width = 7; d.height = 5;
        var h = d.getContext('2d'); h.drawImage(c, 0, 0);
        var p = h.getImageData(3, 2, 1, 1).data;
        console.log('drawn ' + p[0] + ',' + p[1] + ',' + p[2] + ',' + p[3]);"#,
        n = MAX_CANVASES + 20
    ));
    t.step(2.0);
    ok(&t);
    assert_eq!(t.logs(), vec!["same true", "drawn 51,102,153,255"]);
    // the element still has the picture it showed
    assert!(t.p.images.contains_key(&node));
}

#[test]
fn kept_bitmaps_are_bounded_and_the_oldest_go_first() {
    // 20 canvases of 4 MB each are more than the page may keep: the first ones show nothing
    let mut t = T::new(
        r#"<body><script>
        var all = [];
        for (var i = 0; i < 20; i++) {
          var c = document.createElement('canvas'); c.width = 1024; c.height = 1024;
          var g = c.getContext('2d'); g.fillStyle = '#ff0000'; g.fillRect(0, 0, 1024, 1024);
          all.push(c);
        }
        </script>"#,
    );
    t.step(1.0);
    ok(&t);
    // reclaim all of them by making more contexts than the cap allows
    t.p.eval(&format!(
        r#"for (var i = 0; i < {n}; i++) {{ document.createElement('canvas').getContext('2d').fillRect(0, 0, 1, 1); }}
        var alive = 0, first = null, last = null;
        function px(c) {{ var g = document.createElement('canvas'); g.width = 1; g.height = 1; var x = g.getContext('2d'); x.drawImage(c, 0, 0); return x.getImageData(0, 0, 1, 1).data[0]; }}
        console.log('first ' + px(all[0]) + ' last ' + px(all[19]));"#,
        n = MAX_CANVASES + 40
    ));
    t.step(2.0);
    ok(&t);
    assert_eq!(t.logs(), vec!["first 0 last 255"]);
}

#[test]
fn resizing_a_reclaimed_canvas_clears_it_whatever_the_new_size() {
    let mut t = T::new(
        r#"<body><script>
        var c = document.createElement('canvas'); c.width = 7; c.height = 5;
        var g = c.getContext('2d'); g.fillStyle = '#336699'; g.fillRect(0, 0, 7, 5);
        var before = c.toDataURL();
        </script>"#,
    );
    t.step(1.0);
    ok(&t);
    t.p.eval(&format!(
        r#"for (var i = 0; i < {n}; i++) {{ document.createElement('canvas').getContext('2d').fillRect(0, 0, 1, 1); }}
        c.width = c.width;
        console.log('cleared ' + (c.toDataURL() !== before));
        console.log('alpha ' + c.getContext('2d').getImageData(3, 2, 1, 1).data[3]);
        // and through a size that comes back
        var d = document.createElement('canvas'); d.width = 7; d.height = 5;
        d.getContext('2d').fillRect(0, 0, 7, 5);
        var keep = d.toDataURL();
        for (var i = 0; i < {n}; i++) {{ document.createElement('canvas').getContext('2d').fillRect(0, 0, 1, 1); }}
        d.width = 8; d.width = 7;
        console.log('again ' + (d.toDataURL() !== keep));"#,
        n = MAX_CANVASES + 20
    ));
    t.step(2.0);
    ok(&t);
    assert_eq!(t.logs(), vec!["cleared true", "alpha 0", "again true"]);
}
