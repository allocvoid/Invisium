//! A tab's pages: on a thread of their own (`PageThread`, the default in the window), or on
//! the window's thread (`PageHost`, with `INVIS_PAGE_THREAD=0`, and in tests). The browser
//! talks to both the same way.

use crate::glproxy::{Budget, GlServer, InFlight};
use crate::host::{GlDev, HostEnv, PageHost};
use crate::msg::{FromPage, GlAnswer, GlCall, ToPage};
use crate::pagethread::{PageThread, Wake, NOT_RESPONDING};
use invisium_net::NetService;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Longest closing a tab waits for its page thread to end (it never waits for a script: the
/// script is stopped first, and a thread that is still busy is left to end alone).
const CLOSE_WAIT: Duration = Duration::from_millis(30);

pub enum Pages {
    Here(PageHost),
    Thread { thread: PageThread, gl: GlServer },
    /// A tab hibernated deeply: no page, no thread. Messages to it are dropped; it gets new
    /// pages (and its document again) when it is selected (`Browser::select_tab`).
    Asleep,
}

impl Pages {
    pub fn here(env: HostEnv) -> Pages {
        Pages::Here(PageHost::new(env))
    }

    /// A page thread for tab `tab`, or (if no thread can be started) pages on this thread.
    pub fn thread(tab: u64, net: Arc<NetService>, epoch: Instant, wake: Wake, fallback: impl FnOnce() -> HostEnv) -> Pages {
        let in_flight = InFlight::default();
        match PageThread::spawn(tab, net, epoch, wake, Some(in_flight.clone())) {
            Ok(thread) => Pages::Thread { thread, gl: GlServer::new(in_flight) },
            Err(e) => {
                eprintln!("could not start a page thread ({e}): the tab runs on the window's thread");
                Pages::here(fallback())
            }
        }
    }

    pub fn send(&mut self, m: ToPage) {
        let Some(m) = crate::msg::bounded(m) else { return };
        match self {
            Pages::Here(h) => h.send(m),
            Pages::Thread { thread, .. } => thread.send(m),
            Pages::Asleep => {}
        }
    }

    /// What the pages said since the last call (a page thread's answers arrive when they do).
    pub fn take_output(&mut self) -> Vec<FromPage> {
        match self {
            Pages::Here(h) => h.take_output(),
            Pages::Thread { thread, .. } => thread.poll(),
            Pages::Asleep => Vec::new(),
        }
    }

    pub fn is_thread(&self) -> bool {
        matches!(self, Pages::Thread { .. })
    }

    pub fn is_asleep(&self) -> bool {
        matches!(self, Pages::Asleep)
    }

    /// A page thread that ended (it panicked outside the host): a new one is needed.
    pub fn is_gone(&self) -> bool {
        matches!(self, Pages::Thread { thread, .. } if thread.is_gone())
    }

    /// The pages have been on one message for `NOT_RESPONDING` (page threads only: on the
    /// window's thread nobody could tell).
    pub fn not_responding(&self) -> bool {
        matches!(self, Pages::Thread { thread, .. } if thread.not_responding(NOT_RESPONDING))
    }

    /// The pages are on a message right now (a script runs, a layout is being made).
    pub fn busy(&self) -> bool {
        match self {
            Pages::Here(h) => h.busy().for_how_long().is_some(),
            Pages::Thread { thread, .. } => thread.not_responding(Duration::ZERO),
            Pages::Asleep => false,
        }
    }

    /// End the script that runs (the page says `FromPage::Stopped`), and the tab's workers.
    pub fn stop_script(&mut self) {
        match self {
            Pages::Here(h) => {
                h.stop_handle().stop();
                h.worker_stops().stop_all();
            }
            Pages::Thread { thread, .. } => thread.stop(),
            Pages::Asleep => {}
        }
    }

    pub fn set_gl_device(&mut self, dev: GlDev) {
        if let Pages::Here(h) = self {
            h.set_gl_device(dev);
        }
    }

    /// A page thread's WebGL work, run later on the window's device (`serve_gl`).
    pub fn queue_gl(&mut self, calls: Vec<GlCall>) {
        if let Pages::Thread { gl, .. } = self {
            gl.queue(calls);
        }
    }

    /// WebGL work is waiting.
    pub fn gl_backlog(&self) -> bool {
        matches!(self, Pages::Thread { gl, .. } if gl.backlog())
    }

    /// Run queued WebGL work within `budget` and answer the page's questions.
    pub fn serve_gl(&mut self, dev: Option<&GlDev>, budget: &mut Budget) {
        if let Pages::Thread { thread, gl } = self {
            let mut answers: Vec<GlAnswer> = Vec::new();
            gl.serve(dev, budget, &mut |a| answers.push(a));
            for a in answers {
                thread.gl_answer(a);
            }
        }
    }

    /// The pages that made the tab's WebGL contexts are gone (crashed): free them.
    pub fn release_gl(&mut self, dev: Option<&GlDev>) {
        if let Pages::Thread { gl, .. } = self {
            gl.release(dev);
        }
    }

    /// The tab goes: stop its script, free what it holds on the device, and give the thread a
    /// moment to end (it is never waited for longer).
    pub fn close(self, dev: Option<&GlDev>) {
        self.close_within(dev, CLOSE_WAIT);
    }

    /// `close`, waiting at most `within` for the thread. True if it ended.
    pub fn close_within(self, dev: Option<&GlDev>, within: Duration) -> bool {
        match self {
            // (the browser sent `Shutdown` and took the answers already)
            Pages::Here(h) => {
                h.worker_stops().stop_all();
                drop(h);
                true
            }
            Pages::Thread { thread, mut gl } => {
                gl.release(dev);
                thread.shutdown(within)
            }
            Pages::Asleep => true,
        }
    }

    /// Tests only: the host on the window's thread.
    #[cfg(test)]
    pub fn host(&mut self) -> Option<&mut PageHost> {
        match self {
            Pages::Here(h) => Some(h),
            Pages::Thread { .. } | Pages::Asleep => None,
        }
    }
}
