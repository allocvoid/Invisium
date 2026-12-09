//! A request body has one total cap (`natives_env::MAX_REQUEST_BODY`): a page that names the
//! same buffer many times in a FormData gets a TypeError instead of ending the process.

use super::natives_env::TEST_BODY_CAP;
use super::tests::T;

/// Runs `f` with the engine's body cap lowered to `cap` on this thread.
fn with_cap<R>(cap: usize, f: impl FnOnce() -> R) -> R {
    TEST_BODY_CAP.with(|c| c.set(Some(cap)));
    let r = f();
    TEST_BODY_CAP.with(|c| c.set(None));
    r
}

#[test]
fn one_file_named_many_times_rejects_before_the_body_grows() {
    // 2000 x 64 KiB asks for 125 MiB; the cap (1 MiB) stops it after 16 parts, so the body
    // never holds more than the cap (the reported fault: 49000 x 16 MiB, about 800 GB)
    with_cap(1 << 20, || {
        let mut t = T::new(
            "<script>
            var f = new File([new Uint8Array(64 << 10)], 'a'), fd = new FormData();
            for (var i = 0; i < 2000; i++) fd.append('a', f);
            fetch('/x', { method: 'POST', body: fd }).then(function () { console.log('sent'); }, function (e) { console.log('rejected', e instanceof TypeError); });
            var x = new XMLHttpRequest();
            x.open('POST', '/x');
            x.onerror = function () { console.log('xhr error'); };
            x.send(fd);
            </script>",
        );
        t.step(1.0);
        assert_eq!(t.logs(), vec!["rejected true", "xhr error"], "console: {:?}", t.log);
        assert!(t.p.take_fetches().is_empty(), "nothing may be sent");
    });
}

#[test]
fn plain_bodies_have_the_same_cap() {
    with_cap(1000, || {
        let mut t = T::new(
            "<script>
            function go(name, body) {
              fetch('/x', { method: 'POST', body: body }).then(function () { console.log(name, 'sent'); }, function (e) { console.log(name, e instanceof TypeError); });
            }
            go('string', 'x'.repeat(1001));
            go('buffer', new ArrayBuffer(1001));
            go('view', new Uint8Array(4000).subarray(0, 1001));
            go('blob', new Blob(['y'.repeat(600), 'z'.repeat(600)]));
            go('params', new URLSearchParams({ k: 'v'.repeat(1000) }));
            go('small', 'x'.repeat(1000));
            </script>",
        );
        t.step(1.0);
        let mut logs = t.logs();
        logs.sort();
        assert_eq!(logs, vec!["blob true", "buffer true", "params true", "string true", "view true"], "console: {:?}", t.log);
        let sent = t.p.take_fetches();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].body.as_deref(), Some(&b"x".repeat(1000)[..]), "the body at the cap still goes out whole");
    });
}

#[test]
fn script_stops_a_body_over_the_real_cap_before_the_engine_copies_it() {
    // 17 x 16 MiB = 272 MiB, over the 256 MiB cap: refused in script, nothing copied
    let mut t = T::new(
        "<script>
        var f = new File([new Uint8Array(16 << 20)], 'a'), fd = new FormData();
        for (var i = 0; i < 17; i++) fd.append('a', f);
        fetch('/x', { method: 'POST', body: fd }).then(function () { console.log('sent'); }, function (e) { console.log('rejected', e instanceof TypeError); });
        </script>",
    );
    t.step(1.0);
    assert_eq!(t.logs(), vec!["rejected true"], "console: {:?}", t.log);
    assert!(t.p.take_fetches().is_empty());
}

#[test]
fn one_long_value_in_many_headers_rejects() {
    let mut t = T::new(
        "<script>
        var v = 'x'.repeat(300000), h = new Headers();
        for (var i = 0; i < 4; i++) h.append('x-a' + i, v);
        fetch('/x', { headers: h }).then(function () { console.log('sent'); }, function (e) { console.log('rejected', e instanceof TypeError); });
        fetch('/y', { headers: { 'x-small': v } }).then(function () { console.log('sent'); });
        </script>",
    );
    t.step(1.0);
    assert_eq!(t.logs(), vec!["rejected true"], "console: {:?}", t.log);
    assert_eq!(t.p.take_fetches().len(), 1, "one long header alone still goes out");
}

#[test]
fn a_small_upload_of_two_files_is_unchanged() {
    with_cap(1 << 20, || {
        let mut t = T::new(
            "<script>
            var fd = new FormData();
            fd.append('one', new File(['hello'], 'a.txt', { type: 'text/plain' }));
            fd.append('two', new File([new Uint8Array([0, 255, 13, 10])], 'b.bin'));
            fd.append('note', 'hi');
            fetch('/up', { method: 'POST', body: fd });
            </script>",
        );
        t.step(1.0);
        let reqs = t.p.take_fetches();
        assert_eq!(reqs.len(), 1, "console: {:?}", t.log);
        let ct = &reqs[0].headers.iter().find(|(k, _)| k == "content-type").expect("content type").1;
        let b = ct.strip_prefix("multipart/form-data; boundary=").expect("multipart");
        let mut want = format!(
            "--{b}\r\nContent-Disposition: form-data; name=\"one\"; filename=\"a.txt\"\r\nContent-Type: text/plain\r\n\r\nhello\r\n--{b}\r\nContent-Disposition: form-data; name=\"two\"; filename=\"b.bin\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .into_bytes();
        want.extend_from_slice(&[0, 255, 13, 10]);
        want.extend_from_slice(format!("\r\n--{b}\r\nContent-Disposition: form-data; name=\"note\"\r\n\r\nhi\r\n--{b}--\r\n").as_bytes());
        assert_eq!(reqs[0].body.as_deref(), Some(&want[..]));
    });
}
