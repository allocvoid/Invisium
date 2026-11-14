//! `TextDecoder` (UTF-8, UTF-16LE/BE, windows-1252; fatal, BOM, streaming) and
//! `TextEncoder.encodeInto`.

use super::tests_wasm::page;

fn ok(t: &super::tests::T) {
    assert_eq!(t.errors(), Vec::<&String>::new(), "{:?}", t.log);
}

#[test]
fn labels_name_their_encodings() {
    let mut t = page(
        r#"var labels = ['utf-8', ' UTF8 ', 'unicode-1-1-utf-8', 'utf-16le', 'UTF-16', 'ucs-2', 'unicode', 'csunicode', 'iso-10646-ucs-2', 'unicodefeff',
            'utf-16be', 'unicodefffe', 'windows-1252', 'latin1', 'ISO-8859-1', 'iso8859-1', 'iso_8859-1', 'l1', 'ascii', 'us-ascii', 'cp1252', 'x-cp1252',
            'ansi_x3.4-1968', 'cp819', '\tibm819\n'];
        console.log(labels.map(function (l) { return new TextDecoder(l).encoding; }).join(','));
        console.log(new TextDecoder().encoding + ' ' + new TextDecoder().fatal + ' ' + new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).ignoreBOM);
        try { new TextDecoder('koi9'); } catch (x) { console.log('unknown ' + x.name); }
        console.log(new TextDecoder('utf-16le').decode(new Uint8Array([0x68, 0, 0x69, 0, 0x3d, 0xd8, 0x00, 0xde])));
        console.log(new TextDecoder('utf-16be').decode(new Uint8Array([0, 0x68, 0, 0x69, 0xd8, 0x3d, 0xde, 0x00])));
        var w = new TextDecoder('latin1').decode(new Uint8Array([0x41, 0x80, 0x81, 0x93, 0x9f, 0xe9, 0xff]));
        console.log(Array.prototype.map.call(w, function (c) { return c.charCodeAt(0).toString(16); }).join(' '));
        console.log(new TextDecoder().decode(new Uint8Array([0xe2, 0x82, 0xac, 0x21])) + ' ' + new TextDecoder().decode() + '|' + new TextDecoder().decode(new ArrayBuffer(2)).length);
        var dv = new DataView(new Uint8Array([0x78, 0x41, 0x42, 0x79]).buffer, 1, 2);
        console.log('view ' + new TextDecoder().decode(dv) + ' ' + new TextDecoder().decode(new Uint16Array([0x4241, 0x4443])));"#,
    );
    t.step(1.0);
    ok(&t);
    assert_eq!(
        t.logs(),
        vec![
            "utf-8,utf-8,utf-8,utf-16le,utf-16le,utf-16le,utf-16le,utf-16le,utf-16le,utf-16le,utf-16be,utf-16be,windows-1252,windows-1252,windows-1252,windows-1252,windows-1252,windows-1252,windows-1252,windows-1252,windows-1252,windows-1252,windows-1252,windows-1252,windows-1252",
            "utf-8 false true",
            "unknown RangeError",
            "hi\u{1F600}",
            "hi\u{1F600}",
            "41 20ac 81 201c 178 e9 ff",
            "\u{20AC}! |2",
            "view AB ABCD",
        ]
    );
}

#[test]
fn byte_order_marks() {
    let mut t = page(
        r#"function codes(s) { return Array.prototype.map.call(s, function (c) { return c.charCodeAt(0).toString(16); }).join(' '); }
        var u8 = new Uint8Array([0xef, 0xbb, 0xbf, 0x41]), le = new Uint8Array([0xff, 0xfe, 0x41, 0]), be = new Uint8Array([0xfe, 0xff, 0, 0x41]);
        console.log(codes(new TextDecoder().decode(u8)) + ' / ' + codes(new TextDecoder('utf-8', { ignoreBOM: true }).decode(u8)));
        console.log(codes(new TextDecoder('utf-16le').decode(le)) + ' / ' + codes(new TextDecoder('utf-16le', { ignoreBOM: true }).decode(le)));
        console.log(codes(new TextDecoder('utf-16be').decode(be)) + ' / ' + codes(new TextDecoder('utf-16le').decode(be)));
        var d = new TextDecoder();
        console.log(codes(d.decode(new Uint8Array([0xef, 0xbb]), { stream: true })) + '|' + codes(d.decode(new Uint8Array([0xbf, 0xef, 0xbb, 0xbf]))));
        console.log(codes(d.decode(u8)) + ' / again');"#,
    );
    t.step(1.0);
    ok(&t);
    assert_eq!(t.logs(), vec!["41 / feff 41", "41 / feff 41", "41 / fffe 4100", "|feff", "41 / again"]);
}

#[test]
fn streaming_split_at_every_byte() {
    let mut t = page(
        r#"var text = 'aé€😀z';
        var utf8 = new TextEncoder().encode(text);
        var utf16 = new Uint8Array(text.length * 2);
        for (var i = 0; i < text.length; i++) { utf16[2 * i] = text.charCodeAt(i) & 255; utf16[2 * i + 1] = text.charCodeAt(i) >> 8; }
        [['utf-8', utf8], ['utf-16le', utf16]].forEach(function (c) {
            var bytes = c[1], bad = 0;
            for (var i = 0; i <= bytes.length; i++) {
                for (var j = i; j <= bytes.length; j++) {
                    var d = new TextDecoder(c[0], { fatal: true });
                    var s = d.decode(bytes.subarray(0, i), { stream: true }) + d.decode(bytes.subarray(i, j), { stream: true }) + d.decode(bytes.subarray(j));
                    if (s !== text) bad++;
                }
            }
            var d1 = new TextDecoder(c[0]), s1 = '';
            for (var k = 0; k < bytes.length; k++) s1 += d1.decode(bytes.subarray(k, k + 1), { stream: true });
            s1 += d1.decode();
            console.log(c[0] + ' ' + bytes.length + ' bad ' + bad + ' bytewise ' + (s1 === text));
        });
        var d = new TextDecoder();
        console.log('flushed ' + escape(d.decode(new Uint8Array([0x41, 0xe2, 0x82]), { stream: true })) + ' ' + escape(d.decode()));
        var e = new TextDecoder('utf-16le');
        console.log('odd ' + escape(e.decode(new Uint8Array([0x41, 0, 0x42]), { stream: true })) + ' ' + escape(e.decode(new Uint8Array([0]))) + ' ' + escape(e.decode(new Uint8Array([0x3d, 0xd8]), { stream: true })) + ' ' + escape(e.decode()));"#,
    );
    t.step(1.0);
    ok(&t);
    assert_eq!(
        t.logs(),
        vec!["utf-8 11 bad 0 bytewise true", "utf-16le 12 bad 0 bytewise true", "flushed A %uFFFD", "odd A B  %uFFFD"]
    );
}

#[test]
fn malformed_input_fatal_and_not() {
    let mut t = page(
        r#"function try1(label, bytes) {
            var soft = escape(new TextDecoder(label).decode(new Uint8Array(bytes)));
            try { new TextDecoder(label, { fatal: true }).decode(new Uint8Array(bytes)); return soft + ' passes'; } catch (x) { return soft + ' ' + x.name; }
        }
        console.log(try1('utf-8', [0x41, 0xc3, 0x28]));
        console.log(try1('utf-8', [0xf0, 0x9f, 0x98]));
        console.log(try1('utf-8', [0xed, 0xa0, 0x80]));
        console.log(try1('utf-8', [0xe2, 0x82, 0xac]));
        console.log(try1('utf-16le', [0x00, 0xdc, 0x41, 0]));
        console.log(try1('utf-16le', [0x3d, 0xd8, 0x41, 0]));
        console.log(try1('utf-16le', [0x41, 0, 0x42]));
        console.log(try1('utf-16be', [0xd8, 0x3d]));
        console.log(try1('windows-1252', [0x81, 0xff]));
        var d = new TextDecoder('utf-8', { fatal: true });
        try { d.decode(new Uint8Array([0xc3]), { stream: true }); d.decode(new Uint8Array([0x41])); } catch (x) { console.log('stream ' + x.name + ' then ' + d.decode(new Uint8Array([0x42]))); }
        try { new TextDecoder().decode('text'); } catch (x) { console.log('string ' + x.name); }"#,
    );
    t.step(1.0);
    ok(&t);
    assert_eq!(
        t.logs(),
        vec![
            "A%uFFFD%28 TypeError",
            "%uFFFD TypeError",
            "%uFFFD%uFFFD%uFFFD TypeError",
            "%u20AC passes",
            "%uFFFDA TypeError",
            "%uFFFDA TypeError",
            "A%uFFFD TypeError",
            "%uFFFD TypeError",
            "%81%FF passes",
            "stream TypeError then B",
            "string TypeError",
        ]
    );
}

#[test]
fn wasm_memory_views_and_encode_into() {
    let mut t = page(
        r#"var mem = new WebAssembly.Memory({ initial: 1 });
        var u16 = new Uint16Array(mem.buffer, 64, 3);
        u16[0] = 0x57; u16[1] = 0x41; u16[2] = 0x20ac;
        console.log('memory ' + new TextDecoder('utf-16le').decode(new Uint8Array(mem.buffer, 64, 6)) + ' ' + new TextDecoder('utf-16').decode(u16));
        var enc = new TextEncoder();
        var small = new Uint8Array(5);
        var r = enc.encodeInto('a€😀', small);
        console.log('into ' + r.read + ' ' + r.written + ' ' + Array.prototype.join.call(small, ','));
        var r2 = enc.encodeInto('a😀b', new Uint8Array(mem.buffer, 100, 10));
        console.log('into memory ' + r2.read + ' ' + r2.written + ' ' + new TextDecoder().decode(new Uint8Array(mem.buffer, 100, r2.written)).length);
        console.log('lone ' + JSON.stringify(enc.encodeInto('\ud800x', new Uint8Array(8))));
        try { enc.encodeInto('a', [0]); } catch (x) { console.log('not a view ' + x.name); }"#,
    );
    t.step(1.0);
    ok(&t);
    assert_eq!(
        t.logs(),
        vec![
            "memory WA\u{20AC} WA\u{20AC}",
            "into 2 4 97,226,130,172,0",
            "into memory 4 6 4",
            r#"lone {"read":2,"written":4}"#,
            "not a view TypeError",
        ]
    );
}

#[test]
fn the_text_is_bounded_before_decoding() {
    let mut t = page(
        r#"function size(label, n, fill) {
            var b = new Uint8Array(n);
            if (fill) b.fill(0xff);
            try { return new TextDecoder(label).decode(b).length; } catch (x) { return x.name; }
        }
        // 0xFF is one U+FFFD (3 bytes of text) per byte in UTF-8: 43 MiB could be 129 MiB of
        // text, so it is refused by its size, before any decoding (filling it would take
        // longer than a script may run)
        console.log(size('utf-8', 43 << 20) + ' ' + size('windows-1252', 43 << 20) + ' ' + size('utf-8', 1 << 20, true));
        // a streaming decoder keeps working after a refusal
        var d = new TextDecoder();
        d.decode(new Uint8Array([0xe2]), { stream: true });
        try { d.decode(new Uint8Array(43 << 20), { stream: true }); } catch (x) { console.log('stream ' + x.name); }
        console.log('then ' + d.decode(new Uint8Array([0x41])));"#,
    );
    t.step(1.0);
    ok(&t);
    assert_eq!(t.logs(), vec!["RangeError RangeError 1048576", "stream RangeError", "then A"]);
}

#[test]
fn detached_and_memory_views_split_marks_and_unassigned_bytes() {
    let mut t = page(
        r#"function codes(s) { return Array.prototype.map.call(s, function (c) { return c.charCodeAt(0).toString(16); }).join(' '); }
        var b = new ArrayBuffer(8), v = new Uint8Array(b, 2, 4);
        structuredClone(b, { transfer: [b] });
        console.log('detached [' + new TextDecoder().decode(v) + '][' + new TextDecoder().decode(b) + ']');
        var mem = new WebAssembly.Memory({ initial: 1 });
        new Uint8Array(mem.buffer).set([0xef, 0xbb, 0xbf, 0x57, 0xe2, 0x82, 0xac], 10);
        console.log('memory ' + new TextDecoder().decode(new Uint8Array(mem.buffer, 10, 7)) + ' ' + new TextDecoder().decode(new DataView(mem.buffer, 13, 1)));
        var le = new TextDecoder('utf-16le'), be = new TextDecoder('utf-16be');
        console.log('split le [' + le.decode(new Uint8Array([0xff]), { stream: true }) + '][' + codes(le.decode(new Uint8Array([0xfe, 0x41, 0]))) + ']');
        console.log('split be [' + be.decode(new Uint8Array([0xfe]), { stream: true }) + '][' + codes(be.decode(new Uint8Array([0xff, 0, 0x41, 0xfe, 0xff]))) + ']');
        var u = new TextDecoder(), parts = [[0xef], [0xbb], [0xbf, 0xef, 0xbb, 0xbf, 0x42]], out = '';
        for (var i = 0; i < parts.length; i++) out += u.decode(new Uint8Array(parts[i]), { stream: i < 2 });
        console.log('split utf-8 ' + codes(out));
        console.log('unassigned ' + codes(new TextDecoder('windows-1252').decode(new Uint8Array([0x81, 0x8d, 0x8f, 0x90, 0x9d]))));"#,
    );
    t.step(1.0);
    ok(&t);
    assert_eq!(
        t.logs(),
        vec![
            "detached [][]",
            "memory W\u{20AC} W",
            "split le [][41]",
            "split be [][41 feff]",
            "split utf-8 feff 42",
            "unassigned 81 8d 8f 90 9d",
        ]
    );
}

#[test]
fn more_labels_and_the_decoder_state_is_out_of_reach() {
    let mut t = page(
        r#"var labels = ['unicode11utf8', 'unicode20utf8', 'x-unicode20utf8', 'iso88591', 'csisolatin1', 'iso-ir-100', 'ISO_8859-1:1987'];
        console.log(labels.map(function (l) { return new TextDecoder(l).encoding; }).join(','));
        var d = new TextDecoder('utf-16le', { fatal: true });
        console.log('own ' + Object.getOwnPropertyNames(d).length + ' ' + Object.getOwnPropertySymbols(d).length);
        try { TextDecoder.prototype.decode.call({ _td: { enc: 'utf-8' } }, new Uint8Array(1)); } catch (x) { console.log('foreign ' + x.name); }
        WeakMap.prototype.get = function () { return { enc: 'evil', fatal: false, start: true }; };
        WeakMap.prototype.set = function () { console.log('observed'); };
        String.prototype.slice = function () { return 'evil'; };
        var e = new TextDecoder('latin1');
        console.log(d.encoding + ' ' + d.fatal + ' ' + e.encoding + ' ' + e.decode(new Uint8Array([0x41, 0x80])));
        var into = new TextEncoder().encodeInto('ab😀cd', new Uint8Array(3));
        console.log('into ' + into.read + ' ' + into.written);"#,
    );
    t.step(1.0);
    ok(&t);
    assert_eq!(
        t.logs(),
        vec![
            "utf-8,utf-8,utf-8,windows-1252,windows-1252,windows-1252,windows-1252",
            "own 0 0",
            "foreign TypeError",
            "utf-16le true windows-1252 A\u{20AC}",
            "into 2 2",
        ]
    );
}
