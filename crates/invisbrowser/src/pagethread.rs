//! A tab's `PageHost` on a thread of its own: the owner sends `ToPage` and polls `FromPage`,
//! never waits for the page, can tell when it stopped answering, can stop its script from
//! outside, and survives the page panicking.
//!
//! The window runs every tab this way (`pages.rs`; `INVIS_PAGE_THREAD=0` keeps pages on the
//! window's thread). Font faces are shared process-wide (`invisium::text`), WebGL goes through
//! `glproxy.rs`.

use crate::glproxy::{InFlight, ProxyGl};
use crate::host::{GlDev, HostEnv, PageHost};
use crate::loader::{NetEvent, Sink};
use crate::msg::{FromPage, GlAnswer, Pointer, ToPage};
use crate::watchdog::Busy;
use invisium::text::FontSystem;
use invisium::StopHandle;
use invisium_net::NetService;
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Stack of a page thread: what the window's main thread is linked with (see `build.rs`);
/// scripts get `loader::SCRIPT_STACK` of it, layout and painting the rest.
pub const PAGE_STACK: usize = 32 << 20;
/// Input messages that may wait for a busy page; beyond that pointer moves and wheel turns
/// are held back (the latest move, the summed wheel) and other input is dropped.
pub const MAX_QUEUED_INPUT: usize = 64;
/// After this long on one message, a page "is not responding".
pub const NOT_RESPONDING: Duration = Duration::from_secs(5);

/// Bytes of network results waiting for a page thread beyond which the tab's requests and
/// sockets are cancelled (a page that does not drain its channel cannot fill the memory).
pub const MAX_QUEUED_NET: usize = 64 << 20;
/// Said when that happens.
pub const NET_OVERFLOW_NOTICE: &str = "This page did not keep up with what it downloads: its requests and connections were stopped";

/// Called on the page thread whenever it has said something (the window wakes its loop).
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// Network results on their way to a page thread: their bytes, and whether some were dropped
/// over `MAX_QUEUED_NET`.
#[derive(Default)]
pub(crate) struct NetQueue {
    pub bytes: AtomicUsize,
    pub over: std::sync::atomic::AtomicBool,
}

/// What a network result counts for in `MAX_QUEUED_NET`.
pub(crate) fn net_bytes(ev: &NetEvent) -> usize {
    use invisium_net::WsEvent;
    256 + match ev {
        NetEvent::Document { result, .. }
        | NetEvent::Sheet { result, .. }
        | NetEvent::Script { result, .. }
        | NetEvent::Fetch { result, .. }
        | NetEvent::Font { result, .. }
        | NetEvent::Frame { result, .. } => result.as_ref().map_or(0, |r| r.body.len()),
        NetEvent::Image { result, url, .. } => url.len() + result.as_ref().map_or(0, |i| i.rgba.len()),
        NetEvent::Socket { event, .. } => match event {
            WsEvent::Text(t) => t.len(),
            WsEvent::Binary(b) => b.len(),
            WsEvent::Open { protocol } => protocol.len(),
            WsEvent::Closed { reason, .. } => reason.len(),
        },
        NetEvent::Download { .. } | NetEvent::Workers { .. } => 0,
    }
}

pub(crate) fn is_input(m: &ToPage) -> bool {
    matches!(
        m,
        ToPage::Pointer(_) | ToPage::Wheel { .. } | ToPage::WheelSeen { .. } | ToPage::Text(_) | ToPage::Key(_) | ToPage::KeyScroll(_) | ToPage::Caret(_) | ToPage::ScrollTo { .. } | ToPage::EditKey { .. } | ToPage::Paste(_) | ToPage::Clicks(_) | ToPage::KeyDown { .. } | ToPage::KeyUp(_) | ToPage::DropdownPick { .. }
    )
}

pub struct PageThread {
    to: Sender<ToPage>,
    from: Receiver<FromPage>,
    stop: StopHandle,
    busy: Arc<Busy>,
    epoch: Instant,
    /// Input sent and not yet taken by the page thread.
    queued: Arc<AtomicUsize>,
    held_move: Option<(f32, f32)>,
    held_wheel: Option<(f32, f32, f32)>,
    /// A frame tick is out and not answered yet.
    frame_out: bool,
    join: Option<JoinHandle<()>>,
    gone: bool,
    /// Where the window answers the page's WebGL questions (pages with WebGL only).
    gl_answers: Option<Sender<GlAnswer>>,
    #[cfg_attr(not(test), allow(dead_code))]
    net_queue: Arc<NetQueue>,
    /// The page area last sent, and one held back while a frame tick is out (it goes with the
    /// next tick: a busy page gets one, not one per window frame).
    viewport: Option<(f32, f32, f32)>,
    held_viewport: Option<(f32, f32, f32)>,
    /// A "release all" went beyond the input bound since the page last caught up.
    released_over: bool,
    /// The stop handles of the tab's workers (raised with the page's own).
    workers: crate::workers::WorkerStops,
    #[cfg(test)]
    sink: Sink,
    /// Messages that went to the page thread. Tests only.
    #[cfg(test)]
    pub sent: usize,
}

impl PageThread {
    /// `gl`: the tab's pages draw WebGL through the window's device (`glproxy.rs`), with this
    /// count of bytes in flight. Never waits for the new thread: the stop handle and the busy
    /// mark are made here.
    pub fn spawn(tab: u64, net: Arc<NetService>, epoch: Instant, wake: Wake, gl: Option<InFlight>) -> std::io::Result<PageThread> {
        let (to, inbox) = channel::<ToPage>();
        let (outbox, from) = channel::<FromPage>();
        let stop = StopHandle::new();
        let busy = crate::watchdog::watch(&stop);
        busy.set_auto_stop(false);
        let queued = Arc::new(AtomicUsize::new(0));
        let in_flight = gl.clone().unwrap_or_default();
        let (gl_answers, gl_rx) = if gl.is_some() {
            let (tx, rx) = channel::<GlAnswer>();
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        // network results come back on the page's own channel, counted: over the limit they
        // are dropped and the page thread cancels the tab's requests when it gets to it
        let net_to = Mutex::new(to.clone());
        let net_queue = Arc::new(NetQueue::default());
        let nq = net_queue.clone();
        let sink: Sink = Arc::new(move |ev: NetEvent| {
            let n = net_bytes(&ev);
            if nq.over.load(Ordering::SeqCst) {
                return;
            }
            if nq.bytes.fetch_add(n, Ordering::SeqCst) + n > MAX_QUEUED_NET {
                nq.bytes.fetch_sub(n, Ordering::SeqCst);
                nq.over.store(true, Ordering::SeqCst);
                return;
            }
            if net_to.lock().unwrap_or_else(|e| e.into_inner()).send(ToPage::Net(ev)).is_err() {
                nq.bytes.fetch_sub(n, Ordering::SeqCst);
            }
        });
        #[cfg(test)]
        let test_sink = sink.clone();
        let nq = net_queue.clone();
        let q = queued.clone();
        let (stop2, busy2) = (stop.clone(), busy.clone());
        let workers = crate::workers::WorkerStops::default();
        let workers2 = workers.clone();
        let join = std::thread::Builder::new().name(format!("invis-page-{tab}")).stack_size(PAGE_STACK).spawn(move || {
            let out = outbox.clone();
            let r = catch_unwind(AssertUnwindSafe(move || {
                // (faces are shared with the window's font system: see `invisium::text`)
                let fonts = Rc::new(RefCell::new(FontSystem::new()));
                crate::headless::register_fonts(&mut fonts.borrow_mut());
                let proxy = gl_rx.map(|rx| Rc::new(RefCell::new(ProxyGl::new(outbox.clone(), rx, wake.clone(), in_flight, stop2.clone()))));
                let gl = proxy.clone().map(|p| p as GlDev);
                let env = HostEnv { tab, net, sink, fonts, gl, epoch, print_console: false, workers: workers2 };
                let mut host = PageHost::with_handles(env, stop2, busy2);
                run(&mut host, inbox, outbox, q, wake, proxy, nq);
            }));
            if r.is_err() {
                let _ = out.send(FromPage::Crashed { nav: 0 });
            }
        })?;
        Ok(PageThread {
            to,
            from,
            stop,
            busy,
            epoch,
            queued,
            held_move: None,
            held_wheel: None,
            frame_out: false,
            join: Some(join),
            gone: false,
            gl_answers,
            net_queue,
            viewport: None,
            held_viewport: None,
            released_over: false,
            workers,
            #[cfg(test)]
            sink: test_sink,
            #[cfg(test)]
            sent: 0,
        })
    }

    /// The window's answer to a WebGL question of the page.
    pub fn gl_answer(&self, a: GlAnswer) {
        if let Some(tx) = &self.gl_answers {
            let _ = tx.send(a);
        }
    }

    /// The thread ended without being shut down (it panicked outside the host).
    pub fn is_gone(&self) -> bool {
        self.gone
    }

    pub fn queued(&self) -> usize {
        self.queued.load(Ordering::SeqCst)
    }

    /// Bytes of network results waiting for the page. Tests only.
    #[cfg(test)]
    pub fn net_queued(&self) -> usize {
        self.net_queue.bytes.load(Ordering::SeqCst)
    }

    /// The stop handles of the tab's workers. Tests only.
    #[cfg(test)]
    pub fn worker_stops(&self) -> crate::workers::WorkerStops {
        self.workers.clone()
    }

    /// Where the tab's network results go. Tests only.
    #[cfg(test)]
    pub fn sink(&self) -> Sink {
        self.sink.clone()
    }

    /// Send a message; never waits. At most one frame tick is out at a time; while the page
    /// is behind, pointer moves coalesce to the latest and wheel turns add up.
    pub fn send(&mut self, mut m: ToPage) {
        if self.gone {
            return;
        }
        let full = self.queued() >= MAX_QUEUED_INPUT;
        match m {
            ToPage::Viewport { w, h, raster_scale } => {
                let v = (w, h, raster_scale);
                if self.frame_out || self.held_viewport.is_some() {
                    self.held_viewport = Some(v);
                    return;
                }
                if self.viewport == Some(v) {
                    return;
                }
                self.viewport = Some(v);
            }
            // a new document starts with the page area as it is now, not one held back
            ToPage::Load(_) => {
                if let Some((w, h, raster_scale)) = self.held_viewport.take() {
                    self.viewport = Some((w, h, raster_scale));
                    if self.to.send(ToPage::Viewport { w, h, raster_scale }).is_err() {
                        self.gone = true;
                    }
                }
            }
            ToPage::Tick { frame: true, .. } if self.frame_out => return,
            ToPage::Tick { frame: true, .. } => self.frame_out = true,
            ToPage::Pointer(Pointer::Move { x, y }) if full || self.held_move.is_some() => {
                self.held_move = Some((x, y));
                return;
            }
            ToPage::Wheel { x, y, dy } if full || self.held_wheel.is_some() => {
                let sum = self.held_wheel.map_or(0.0, |w| w.2);
                self.held_wheel = Some((x, y, sum + dy));
                return;
            }
            // a release is never lost: the first one over the bound becomes one "release all"
            // (so no button stays held on the page), the rest of the input is dropped
            ToPage::Pointer(Pointer::Up { .. } | Pointer::UpOutside { .. } | Pointer::ReleaseAll) if full => {
                if self.released_over {
                    return;
                }
                self.released_over = true;
                m = ToPage::Pointer(Pointer::ReleaseAll);
            }
            ref other if is_input(other) && full => return,
            _ => {}
        }
        if is_input(&m) {
            self.queued.fetch_add(1, Ordering::SeqCst);
        }
        #[cfg(test)]
        {
            self.sent += 1;
        }
        if self.to.send(m).is_err() {
            self.gone = true;
        }
    }

    /// What the page said since the last call. A page thread that is gone says `Crashed`.
    pub fn poll(&mut self) -> Vec<FromPage> {
        let mut v = Vec::new();
        loop {
            match self.from.try_recv() {
                Ok(m) => {
                    if matches!(m, FromPage::FrameDone | FromPage::Crashed { .. }) {
                        self.frame_out = false;
                    }
                    v.push(m);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if !self.gone {
                        self.gone = true;
                        v.push(FromPage::Crashed { nav: 0 });
                    }
                    break;
                }
            }
        }
        // what was held back goes once the page has caught up
        if !self.frame_out {
            if let Some((w, h, raster_scale)) = self.held_viewport.take() {
                self.send(ToPage::Viewport { w, h, raster_scale });
            }
        }
        if self.queued() < MAX_QUEUED_INPUT {
            self.released_over = false;
            if let Some((x, y)) = self.held_move.take() {
                self.send(ToPage::Pointer(Pointer::Move { x, y }));
            }
            if let Some((x, y, dy)) = self.held_wheel.take() {
                self.send(ToPage::Wheel { x, y, dy });
            }
        }
        v
    }

    /// The page has been on one message for at least `after` (normally `NOT_RESPONDING`).
    pub fn not_responding(&self, after: Duration) -> bool {
        self.busy.for_how_long().is_some_and(|d| d >= after)
    }

    /// End the script that runs (and every later one of this document), from this thread. The
    /// page says `Stopped` once it is free again.
    pub fn stop(&mut self) {
        self.stop.stop();
        self.workers.stop_all();
        // a nudge, so that a page whose script had already ended says so too
        let now_ms = self.epoch.elapsed().as_secs_f64() * 1000.0;
        let _ = self.to.send(ToPage::Tick { now_ms, frame: false, active: false, force: false });
    }

    /// Stop the page and wait at most `within` for its thread to end. True if it ended; else
    /// it is left to finish alone.
    pub fn shutdown(mut self, within: Duration) -> bool {
        self.stop.stop();
        self.workers.stop_all();
        let _ = self.to.send(ToPage::Shutdown);
        let until = Instant::now() + within;
        let Some(join) = self.join.take() else { return true };
        while !join.is_finished() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
        }
        if join.is_finished() {
            let _ = join.join();
            true
        } else {
            false
        }
    }
}

impl Drop for PageThread {
    fn drop(&mut self) {
        if self.join.is_some() {
            // never waits: the thread ends by itself once its script has stopped
            self.stop.stop();
            self.workers.stop_all();
            let _ = self.to.send(ToPage::Shutdown);
        }
    }
}

/// Input that was meant for a document a navigation in the same batch replaces is dropped;
/// pointer moves in a row become the last one.
pub(crate) fn tidy(batch: &mut Vec<ToPage>) {
    if let Some(load) = batch.iter().rposition(|m| matches!(m, ToPage::Load(_))) {
        let mut i = 0;
        batch.retain(|m| {
            let keep = i >= load || !is_input(m);
            i += 1;
            keep
        });
    }
    let mut i = 0;
    while i + 1 < batch.len() {
        let both = matches!((&batch[i], &batch[i + 1]), (ToPage::Pointer(Pointer::Move { .. }), ToPage::Pointer(Pointer::Move { .. })));
        if both {
            batch.remove(i);
        } else {
            i += 1;
        }
    }
}

/// The page thread: sleep until a message arrives or the shown page's next timer is due.
fn run(host: &mut PageHost, inbox: Receiver<ToPage>, outbox: Sender<FromPage>, queued: Arc<AtomicUsize>, wake: Wake, gl: Option<Rc<RefCell<ProxyGl>>>, net: Arc<NetQueue>) {
    let mut active = false;
    loop {
        let now = host.now_ms();
        let mut due = host.state.next_timer_ms;
        if !active {
            // a background tab's timers run at most once a second
            due = due.map(|d| d.max(host.last_script_run + 1000.0));
        }
        if host.state.incoming {
            // a document waiting for its stylesheets is shown after a while in any case
            due = Some(due.map_or(now + 250.0, |d| d.min(now + 250.0)));
        }
        let first = match due {
            Some(d) => match inbox.recv_timeout(Duration::from_secs_f64(((d - now).max(4.0)) / 1000.0)) {
                Ok(m) => m,
                Err(RecvTimeoutError::Timeout) => ToPage::Tick { now_ms: host.now_ms(), frame: false, active, force: false },
                Err(RecvTimeoutError::Disconnected) => return,
            },
            None => match inbox.recv() {
                Ok(m) => m,
                Err(_) => return,
            },
        };
        let mut batch = vec![first];
        while batch.len() < 256 {
            match inbox.try_recv() {
                Ok(m) => batch.push(m),
                Err(_) => break,
            }
        }
        let inputs = batch.iter().filter(|m| is_input(m)).count();
        // (never below zero: a message counted by the owner is always in a batch first)
        queued.fetch_sub(inputs.min(queued.load(Ordering::SeqCst)), Ordering::SeqCst);
        tidy(&mut batch);
        if net.over.swap(false, Ordering::SeqCst) {
            // results were dropped: what is still on its way for the tab is cancelled
            host.net_overflow();
        }
        for m in batch {
            let end = matches!(m, ToPage::Shutdown);
            let n = if let ToPage::Net(ev) = &m { net_bytes(ev) } else { 0 };
            if let ToPage::Tick { active: a, .. } = &m {
                active = *a;
            }
            host.send(m);
            if n > 0 {
                let _ = net.bytes.try_update(Ordering::SeqCst, Ordering::SeqCst, |v| Some(v.saturating_sub(n)));
            }
            // WebGL work goes ahead of the frame it made
            if let Some(g) = &gl {
                g.borrow_mut().flush();
            }
            for o in host.take_output() {
                if outbox.send(o).is_err() {
                    return;
                }
            }
            wake();
            if end {
                return;
            }
        }
    }
}
