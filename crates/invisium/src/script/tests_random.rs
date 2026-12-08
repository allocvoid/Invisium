//! `crypto` reads the operating system's generator and fails, with no weaker substitute, when
//! the system refuses (`platform::random`). A blob address cannot be made then either
//! (`createObjectURL` throws as when the document's table is full).

use super::tests::T;
use crate::platform::random::fail_on_this_thread;

const PAGE: &str = "<body><script>
    function name(f) { try { f(); return 'ok'; } catch (e) { return e.name; } }
    console.log(name(function () { crypto.getRandomValues(new Uint8Array(16)); }),
                name(function () { crypto.randomUUID(); }),
                name(function () { URL.createObjectURL(new Blob(['x'])); }),
                typeof Math.random());
    </script>";

#[test]
fn crypto_fails_when_the_system_generator_does() {
    fail_on_this_thread(true);
    let t = T::new(PAGE);
    fail_on_this_thread(false);
    assert_eq!(t.errors(), Vec::<&String>::new(), "console: {:?}", t.log);
    assert_eq!(t.logs(), vec!["OperationError OperationError QuotaExceededError number"]);
}

#[test]
fn crypto_works_when_the_system_generator_does() {
    let t = T::new(PAGE);
    assert_eq!(t.errors(), Vec::<&String>::new(), "console: {:?}", t.log);
    assert_eq!(t.logs(), vec!["ok ok ok number"]);
}
