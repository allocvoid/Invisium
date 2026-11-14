//! MessagePorts as transferables: within one engine, between a page and its workers (on
//! threads of their own, the test playing the application), between two workers, through
//! other ports, between frames; closing, release when an engine ends, `messageerror`, the
//! bounds; and ImageData in workers and through structured clone.

use super::tests::T;
use super::tests_workers2::App;

fn page(script: &str) -> String {
    format!("<!doctype html><body><script>{script}</script></body>")
}

#[test]
fn a_local_channel_queues_until_started_clones_and_closes() {
    let html = page(
        "var c = new MessageChannel(), got = [], sent = { b: [1, 2] };
         c.port1.postMessage('a'); c.port1.postMessage(sent);
         c.port2.addEventListener('message', function (e) { got.push(JSON.stringify(e.data) + (e.data === sent)); });
         setTimeout(function () {
           console.log('before start', got.length);
           c.port2.start();
           setTimeout(function () {
             console.log('after', got.join(' '));
             c.port2.onclose = function () { console.log('closed'); };
             c.port1.close();
           }, 5);
         }, 5);
         try { new MessageChannel().port1.postMessage(function () {}); } catch (e) { console.log(e.name); }",
    );
    let mut app = App::new(&html, &[]);
    app.expect("log: DataCloneError");
    app.expect("log: before start 0");
    app.expect("log: after \"a\"false {\"b\":[1,2]}false");
    app.expect("log: closed");
}

#[test]
fn a_port_sent_to_a_worker_keeps_its_queue_and_talks_back() {
    let html = page(
        "var c = new MessageChannel(), w = new Worker('w.js');
         c.port1.postMessage('early1'); c.port1.postMessage('early2');
         w.postMessage({ hello: 1, port: c.port2 }, [c.port2]);
         c.port2.postMessage('from a detached port: nothing');
         c.port1.postMessage('late');
         c.port1.onmessage = function (e) { console.log('page got ' + e.data); };",
    );
    let w = "onmessage = function (e) {
               var p = e.data.port, got = [];
               p.onmessage = function (m) { got.push(m.data); if (got.length === 3) p.postMessage('worker saw ' + got.join(',') + ' same ' + (e.ports[0] === p) + ' ' + e.ports.length); };
             };";
    let mut app = App::new(&html, &[("w.js", w)]);
    app.expect("log: page got worker saw early1,early2,late same true 1");
}

#[test]
fn a_worker_makes_a_channel_and_hands_the_page_a_port() {
    let html = page(
        "var w = new Worker('w.js');
         w.onmessage = function (e) {
           var p = e.ports[0];
           p.onmessage = function (m) { console.log(m.data); };
           p.postMessage('hi'); p.postMessage('there');
         };",
    );
    let w = "var c = new MessageChannel();
             c.port1.onmessage = function (e) { c.port1.postMessage('echo ' + e.data); };
             postMessage('take this', [c.port2]);";
    let mut app = App::new(&html, &[("w.js", w)]);
    app.expect("log: echo hi");
    app.expect("log: echo there");
}

#[test]
fn a_port_travels_through_another_port() {
    let html = page(
        "var a = new MessageChannel(), b = new MessageChannel(), w = new Worker('w.js');
         w.postMessage('a', [a.port2]);
         a.port1.postMessage('take b', [b.port2]);
         b.port1.onmessage = function (e) { console.log(e.data); };",
    );
    let w = "onmessage = function (e) {
               var pa = e.ports[0];
               pa.onmessage = function (m) { m.ports[0].postMessage('via b: ' + m.data); };
             };";
    let mut app = App::new(&html, &[("w.js", w)]);
    app.expect("log: via b: take b");
}

#[test]
fn two_workers_talk_through_one_channel() {
    let html = page(
        "var c = new MessageChannel(), one = new Worker('one.js'), two = new Worker('two.js');
         one.postMessage(null, [c.port1]); two.postMessage(null, [c.port2]);
         two.onmessage = function (e) { console.log(e.data); };",
    );
    let one = "onmessage = function (e) { var p = e.ports[0]; p.postMessage('ping 1'); p.postMessage('ping 2'); };";
    let two = "var got = [];
               onmessage = function (e) { e.ports[0].onmessage = function (m) { got.push(m.data); if (got.length === 2) postMessage('two got ' + got.join(', ')); }; };";
    let mut app = App::new(&html, &[("one.js", one), ("two.js", two)]);
    app.expect("log: two got ping 1, ping 2");
}

#[test]
fn closing_one_end_closes_the_other_and_an_ended_worker_releases_its_ports() {
    let html = page(
        "var c = new MessageChannel(), d = new MessageChannel(), w = new Worker('w.js');
         w.postMessage(null, [c.port2, d.port2]);
         c.port1.onmessage = function (e) { console.log('c says ' + e.data); };
         c.port1.onclose = function () { console.log('c closed'); w.terminate(); };
         d.port1.onmessage = function () {};
         d.port1.addEventListener('close', function () { console.log('d closed'); });",
    );
    let w = "onmessage = function (e) { var p = e.ports[0]; p.postMessage('bye'); p.close(); };";
    let mut app = App::new(&html, &[("w.js", w)]);
    app.expect("log: c says bye");
    app.expect("log: c closed");
    // the worker is gone: the port it held is released and its partner hears it
    app.expect("log: d closed");
}

#[test]
fn transfer_lists_are_checked_before_anything_moves() {
    let html = page(
        "var c = new MessageChannel(), w = new Worker('w.js'), out = [];
         function t(f) { try { f(); out.push('ok'); } catch (e) { out.push(e.name); } }
         t(function () { w.postMessage(c.port1, [c.port1, c.port1]); });
         t(function () { w.postMessage({ p: c.port1 }); });
         t(function () { c.port1.postMessage(1, [c.port1]); });
         t(function () { w.postMessage(1, [{}]); });
         t(function () { w.postMessage(c.port1, [c.port1]); });
         t(function () { w.postMessage(1, [c.port1]); });
         t(function () { c.port1.postMessage(1); });
         console.log(out.join(' '));",
    );
    let t = T::new(&html);
    assert_eq!(t.log, vec!["log: DataCloneError DataCloneError DataCloneError DataCloneError ok DataCloneError ok"]);
}

#[test]
fn a_message_that_cannot_be_rebuilt_on_a_port_is_a_messageerror() {
    let html = page(
        "var c = new MessageChannel(), w = new Worker('w.js');
         w.postMessage(null, [c.port2]);
         c.port1.onmessage = function (e) { console.log('message ' + e.data); };
         c.port1.onmessageerror = function (e) { console.log('messageerror ' + e.data); };",
    );
    let w = "var bytes = new Uint8Array([0,97,115,109,1,0,0,0]);
             onmessage = function (e) { var p = e.ports[0]; p.postMessage(new WebAssembly.Module(bytes)); p.postMessage('after'); };";
    let mut app = App::new(&html, &[("w.js", w)]);
    app.t.p.script.as_mut().expect("engine").set_wasm_caps(|c| c.modules = 0);
    app.expect("log: messageerror null");
    app.expect("log: message after");
}

#[test]
fn ports_move_between_frames() {
    let html = "<body><iframe id=f src='https://example.test/f.html'></iframe>
        <script>
          var c = new MessageChannel();
          c.port1.onmessage = function (e) { console.log('top got ' + e.data); };
          function send() { document.getElementById('f').contentWindow.postMessage({ hello: 1 }, '*', [c.port2]); }
          addEventListener('message', function (e) { if (e.data === 'ready') send(); });
        </script></body>";
    let frame = "<script>
          addEventListener('message', function (e) { var p = e.ports[0]; p.postMessage('frame has ' + e.ports.length + ' port, data ' + e.data.hello); });
          parent.postMessage('ready', '*');
        </script>";
    let mut t = T::new(html);
    for r in t.p.take_frame_requests() {
        t.p.frame_loaded(r.node, &r.url, frame, false);
    }
    for i in 1..30 {
        t.step(i as f64 * 5.0);
    }
    assert!(t.log.iter().any(|l| l == "log: top got frame has 1 port, data 1"), "{:#?}", t.log);
}

#[test]
fn a_document_or_worker_holds_at_most_1024_entangled_ports() {
    let html = page(
        "var made = 0, err = '';
         try { for (var i = 0; i < 700; i++) { var c = new MessageChannel(); structuredClone(null, { transfer: [c.port2] }); made++; } } catch (e) { err = e.name; }
         for (var j = 0; j < 5000; j++) new MessageChannel().port1.postMessage(j);
         console.log('entangled ' + made + ' ' + err);",
    );
    let t = T::new(&html);
    // within one task the cap holds; once the task is over the ports nobody kept are
    // collected and released (the page's turn collects garbage when many are held)
    assert_eq!(t.log, vec!["log: entangled 512 QuotaExceededError"]);
    assert_eq!(t.p.script.as_ref().expect("engine").state().borrow().clone.ports.count(), 0);
}

#[test]
fn port_messages_count_against_the_byte_bound_before_anything_is_detached() {
    let html = page(
        "var c = new MessageChannel(), w = new Worker('w.js'), M = 1 << 20;
         w.postMessage(null, [c.port2]);
         var one = new ArrayBuffer(100 * M), two = new ArrayBuffer(100 * M), three = new ArrayBuffer(100 * M);
         c.port1.postMessage(one, [one]); c.port1.postMessage(two, [two]);
         try { c.port1.postMessage(three, [three]); } catch (e) { console.log(e.name, three.byteLength / M); }
         console.log('sent', one.byteLength, two.byteLength);",
    );
    let mut t = T::new(&html);
    assert_eq!(t.log, vec!["log: QuotaExceededError 100", "log: sent 0 0"]);
    // the carrier, then the two port messages, all on their way to the worker
    let posts = t.p.take_worker_posts();
    assert_eq!(posts.len(), 3);
    assert!(posts[1].1.byte_size() > 100 << 20);
}

#[test]
fn image_data_in_a_worker_and_through_structured_clone() {
    let html = page(
        "var w = new Worker('w.js');
         w.onmessage = function (e) {
           if (typeof e.data === 'string') { console.log(e.data); return; }
           var b = e.data.back;
           console.log('back ' + e.data.ok + ' ' + (b instanceof ImageData) + ' ' + b.data[0] + ' ' + b.data[1] + ' ' + b.width);
         };
         var img = new ImageData(2, 1); img.data[0] = 7;
         var copy = structuredClone({ i: img });
         console.log('page clone ' + (copy.i instanceof ImageData) + ' ' + (copy.i !== img) + ' ' + copy.i.data[0]);
         w.postMessage({ img: img }, [img.data.buffer]);
         console.log('page after ' + img.data.length);",
    );
    let w = "var r = [];
             function t(f) { try { r.push(f()); } catch (e) { r.push(e.name); } }
             t(function () { var d = new ImageData(2, 3); return d.width + 'x' + d.height + ':' + d.data.length + ':' + d.colorSpace; });
             t(function () { return new ImageData(new Uint8ClampedArray(16), 2).height; });
             t(function () { return new ImageData(new Uint8ClampedArray(15), 2); });
             t(function () { return new ImageData(new Uint8ClampedArray(16), 3); });
             t(function () { return new ImageData(0, 1); });
             t(function () { return new ImageData([1, 2, 3, 4], 1); });
             t(function () { var c = structuredClone(new ImageData(1, 1)); return (c instanceof ImageData) + ' ' + c.width; });
             postMessage(r.join('|'));
             onmessage = function (e) {
               var img = e.data.img, ok = img instanceof ImageData && img.width === 2 && img.data[0] === 7;
               img.data[1] = 9;
               postMessage({ back: img, ok: ok }, [img.data.buffer]);
               postMessage('worker after ' + img.data.length);
             };";
    let mut app = App::new(&html, &[("w.js", w)]);
    app.expect("log: page clone true true 7");
    app.expect("log: page after 0");
    app.expect("log: 2x3:24:srgb|2|InvalidStateError|IndexSizeError|IndexSizeError|TypeError|true 1");
    app.expect("log: back true true 7 9 2");
    app.expect("log: worker after 0");
}

#[test]
fn the_worker_global_has_what_tile_and_parse_workers_use() {
    let html = page("var w = new Worker('w.js'); w.onmessage = function (e) { console.log(e.data); };");
    let w = "var u = URL.createObjectURL(new Blob(['x'], { type: 'text/plain' }));
             var dec = new TextDecoder('utf-16le').decode(new Uint8Array([104, 0, 105, 0]));
             var p = new Promise(function (res) { queueMicrotask(function () { res('mq'); }); });
             p.then(function (mq) {
               postMessage([typeof ImageData, typeof structuredClone, u.slice(0, 5), typeof performance.now(), mq, dec,
                 navigator.hardwareConcurrency, self.name, self.location.href, typeof MessageChannel, typeof OffscreenCanvas,
                 typeof indexedDB.open, typeof requestAnimationFrame, crossOriginIsolated].join(' '));
             });";
    let html = html.replace("new Worker('w.js')", "new Worker('w.js', { name: 'tiles' })");
    let mut app = App::new(&html, &[("w.js", w)]);
    app.expect("log: function function blob: number mq hi 4 tiles https://example.test/w.js function undefined function function false");
}

