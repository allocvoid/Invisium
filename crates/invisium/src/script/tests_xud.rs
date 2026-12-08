//! Binary responses read through text with the `x-user-defined` charset (the response's own
//! Content-Type or `XMLHttpRequest.overrideMimeType`), as a large map site reads its vector
//! tiles: every byte must come back as one character with the byte in its low 8 bits. Before
//! the charset was known the text was decoded as UTF-8 and every byte over 0x7F was lost, so
//! a protobuf reader over it failed ("invalid wire type").

use super::tests::T;
use crate::page::FetchResult;

// A small protobuf reader over `charCodeAt(i) & 0xFF` (the usual way to read such text) and a
// message of our own: field 1 varint 300, field 2 bytes [FF 80 41], field 3 fixed32 1.0f.
const READER: &str = r#"
function readProto(s) {
  var i = 0, out = [];
  function byte() { if (i >= s.length) throw new Error('truncated'); return s.charCodeAt(i++) & 0xFF; }
  function varint() { var v = 0, m = 1, b; do { b = byte(); v += (b & 0x7F) * m; m *= 128; } while (b & 0x80); return v; }
  while (i < s.length) {
    var key = varint(), wire = key & 7, field = key >>> 3;
    if (wire === 0) out.push(field + ':' + varint());
    else if (wire === 2) { var n = varint(), h = ''; while (n--) h += byte().toString(16); out.push(field + ':' + h); }
    else if (wire === 5) { var f = new DataView(new ArrayBuffer(4)); for (var k = 0; k < 4; k++) f.setUint8(k, byte()); out.push(field + ':' + f.getFloat32(0, true)); }
    else throw new Error('invalid wire type ' + wire);
  }
  return out.join(' ');
}
"#;
const MESSAGE: &[u8] = &[0x08, 0xAC, 0x02, 0x12, 0x03, 0xFF, 0x80, 0x41, 0x1D, 0x00, 0x00, 0x80, 0x3F];

fn reply(url: &str, ct: &str, body: &[u8]) -> FetchResult {
    FetchResult { status: 200, url: url.to_string(), headers: vec![("Content-Type".into(), ct.into())], body: body.to_vec() }
}

#[test]
fn x_user_defined_text_keeps_every_byte_of_a_binary_response() {
    let page = format!(
        "<body><script>{READER}
        function get(path, mime) {{
          var x = new XMLHttpRequest();
          x.open('GET', path);
          if (mime) x.overrideMimeType(mime);
          x.onload = function () {{
            var t = x.responseText, ok = t.length === 13;
            try {{ console.log(path, ok, readProto(t)); }} catch (e) {{ console.log(path, ok, 'error', e.message); }}
          }};
          x.send();
          return x;
        }}
        // the charset comes with the response (the map site's case)
        get('/tile');
        // the page asks for it; the override's charset wins over the response's
        get('/over', 'text/plain; charset=x-user-defined');
        get('/over2', 'text/plain; charset=\"X-User-Defined\"');
        // an override without a charset leaves the response's charset alone
        get('/keep', 'text/plain');
        var late = get('/late');
        </script>"
    );
    let mut t = T::new(&page);
    let reqs = t.p.take_fetches();
    assert_eq!(reqs.len(), 5, "requests: {reqs:?}");
    let types = [
        "application/octet-stream; charset=x-user-defined",
        "application/octet-stream",
        "text/plain; charset=utf-8",
        "application/x-thing;charset=x-user-defined",
        "application/octet-stream; charset=x-user-defined",
    ];
    for (r, ct) in reqs.iter().zip(types) {
        t.p.fetch_done(r.id, Some(reply(&r.url, ct, MESSAGE)));
    }
    t.step(1.0);
    // once the response is in, the MIME type can no longer be changed
    t.p.eval("try { late.overrideMimeType('text/plain'); console.log('late no error'); } catch (e) { console.log('late', e.name); }");
    t.step(2.0);
    assert_eq!(t.errors(), Vec::<&String>::new(), "console: {:?}", t.log);
    let mut logs: Vec<String> = t.logs().iter().map(|s| s.to_string()).collect();
    logs.sort();
    assert_eq!(
        logs,
        vec![
            "/keep true 1:300 2:ff8041 3:1",
            "/late true 1:300 2:ff8041 3:1",
            "/over true 1:300 2:ff8041 3:1",
            "/over2 true 1:300 2:ff8041 3:1",
            "/tile true 1:300 2:ff8041 3:1",
            "late InvalidStateError",
        ]
    );
}

#[test]
fn x_user_defined_in_text_decoder_and_file_reader() {
    let mut t = T::new(
        "<body><script>
        var all = new Uint8Array(256); for (var i = 0; i < 256; i++) all[i] = i;
        var d = new TextDecoder('X-User-Defined');
        var s = d.decode(all), same = s.length === 256, hi = true;
        for (var i = 0; i < 256; i++) {
          if ((s.charCodeAt(i) & 0xFF) !== i) same = false;
          if (i >= 0x80 && s.charCodeAt(i) !== 0xF780 + i - 0x80) hi = false;
        }
        console.log('decoder', d.encoding, same, hi, s.charCodeAt(0x41) === 0x41);
        // streaming: no byte is held back
        var st = new TextDecoder('x-user-defined');
        console.log('stream', st.decode(new Uint8Array([0xEF, 0xBB]), { stream: true }).length, st.decode(new Uint8Array([0xBF])).length);
        var fr = new FileReader();
        fr.onload = function () { console.log('reader', fr.result.length, fr.result.charCodeAt(1) & 0xFF, fr.result.charCodeAt(2)); };
        fr.readAsText(new Blob([new Uint8Array([0x61, 0xFE, 0x80])]), 'x-user-defined');
        </script>",
    );
    t.step(1.0);
    assert_eq!(t.errors(), Vec::<&String>::new(), "console: {:?}", t.log);
    assert_eq!(t.logs(), vec!["decoder x-user-defined true true true", "stream 2 1", "reader 3 254 63360"]);
}

#[test]
fn the_trace_line_ends_with_the_length_and_first_bytes() {
    use super::natives_nettrace::body_note;
    let body: Vec<u8> = (0u8..20).map(|i| i.wrapping_mul(17)).collect();
    assert_eq!(body_note(Some(&body)), " len=20 first=00112233445566778899aabbccddeeff");
    assert_eq!(body_note(Some(&[0xAB][..])), " len=1 first=ab");
    assert_eq!(body_note(None), " len=- (text)");
}
