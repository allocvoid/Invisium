//! The stop handle: a page's script stopped from another thread.

use super::tests::T;
use super::StopHandle;
use std::time::Duration;

fn stop_later(h: &StopHandle, ms: u64) -> std::thread::JoinHandle<()> {
    let h = h.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(ms));
        h.stop();
    })
}

#[test]
fn an_endless_loop_is_stopped_from_another_thread() {
    let mut t = T::new(
        "<body><script>
        window.onerror = function () { console.log('onerror'); };
        addEventListener('error', function () { console.log('error event'); });
        setTimeout(function () {
            Promise.resolve().then(function () { console.log('job'); });
            setTimeout(function () { console.log('later'); }, 0);
            console.log('looping');
            try { for (;;) {} } catch (e) { console.log('caught'); } finally { console.log('finally'); }
        }, 10);
        setTimeout(function () { console.log('queued timer'); }, 50);
        requestAnimationFrame(function () { console.log('frame'); });
        </script>",
    );
    let h = StopHandle::new();
    t.p.script.as_mut().expect("engine").attach_stop(&h);
    let stopper = stop_later(&h, 150);
    t.step(20.0);
    stopper.join().expect("stopper thread");
    assert!(h.is_stopped());
    t.step(100.0);
    t.step(200.0);
    assert!(t.p.script.as_ref().expect("engine").stopped());
    let logs: Vec<&str> = t.logs().into_iter().filter(|l| *l != "frame").collect();
    assert_eq!(logs, vec!["looping"], "{:?}", t.log);
    assert!(t.log.iter().all(|l| !l.contains("Uncaught")), "{:?}", t.log);
    assert_eq!(t.log.iter().filter(|l| l.contains("script was stopped")).count(), 1, "{:?}", t.log);
    assert_eq!(t.p.script.as_ref().expect("engine").next_timer(), None);
}

#[test]
fn an_engine_attached_to_a_stopped_handle_runs_nothing() {
    let mut t = T::new("<body><script>setTimeout(function () { console.log('timer'); }, 10);</script>");
    let h = StopHandle::new();
    h.stop();
    t.p.script.as_mut().expect("engine").attach_stop(&h);
    t.step(50.0);
    assert!(t.logs().is_empty(), "{:?}", t.log);
    assert!(t.errors().is_empty(), "{:?}", t.log);
    // a cleared handle lets engines attached afterwards run; the stopped one stays stopped
    h.clear();
    assert!(!h.is_stopped());
    let mut t2 = T::new("<body><script>setTimeout(function () { console.log('timer 2'); }, 10);</script>");
    t2.p.script.as_mut().expect("engine").attach_stop(&h);
    t2.step(50.0);
    assert_eq!(t2.logs(), vec!["timer 2"]);
    t.step(60.0);
    assert!(t.logs().is_empty(), "{:?}", t.log);
}
