//! WebGL for pages on their own thread. The GPU device lives with the window's renderer; a
//! page thread gets `ProxyGl`, which batches the page's commands into `FromPage::Gl` messages
//! (sent on the page's own outbox, so they always arrive before the frame that shows their
//! result) and turns the few calls that return data into requests the window answers while the
//! page waits, at most `ANSWER_WAIT`. `GlServer` is the window's side for one tab.
//!
//! A page is hostile and the window must not be starved by it:
//! - a batch goes out once it holds `MAX_BATCH_CMDS` commands or `MAX_BATCH_BYTES` bytes;
//! - the bytes between page and window are counted (`InFlight`: the page adds what it sends,
//!   the window takes off what it served); over `MAX_IN_FLIGHT` the page thread waits for the
//!   window (stop-aware, at most `IN_FLIGHT_WAIT`) instead of running more script;
//! - the window serves a tab's queue under a budget (`Budget`: `SERVE_TIME`, `SERVE_BYTES`) and
//!   keeps the rest for its next turn, in order;
//! - read-backs are bounded by the real target (the device checks) and by `MAX_READBACK`;
//! - a tab holds at most `MAX_CONTEXTS` contexts (all tabs together: the device's memory cap).

use crate::glwire::{Uniforms, WireCmd};
use crate::host::GlDev;
use crate::msg::{FromPage, GlAnswer, GlCall};
use crate::pagethread::Wake;
use invisium::draw::gl::{BufferId, Cmd, GlDevice, GlStats, Rect4, Target, TexFormat};
use invisium::draw::ImageId;
use invisium::StopHandle;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Longest a page waits for the window to answer (a busy window must not hang a page).
pub const ANSWER_WAIT: Duration = Duration::from_secs(2);
/// Most WebGL contexts one tab may hold on the window's device.
pub const MAX_CONTEXTS: usize = 16;
/// A batch is sent once it holds this many commands or bytes.
pub const MAX_BATCH_CMDS: usize = 4096;
pub const MAX_BATCH_BYTES: usize = 4 << 20;
/// Bytes of WebGL work sent and not yet served beyond which the page waits for the window.
pub const MAX_IN_FLIGHT: usize = 32 << 20;
/// Longest the page waits for the window to catch up before it goes on regardless.
pub const IN_FLIGHT_WAIT: Duration = Duration::from_secs(10);
/// Largest read-back a page may ask for.
pub const MAX_READBACK: u64 = 64 << 20;
/// What the window serves of one tab's queue per turn.
pub const SERVE_TIME: Duration = Duration::from_millis(8);
pub const SERVE_BYTES: usize = 8 << 20;
/// Commands of one batch run in one go on the device (a longer run is split, in order).
const RUN_CHUNK: usize = 1024;
/// What a call without a payload counts for.
const CALL_BYTES: usize = 64;

/// Bytes of WebGL work between a page thread and the window.
pub type InFlight = Arc<AtomicUsize>;

/// What one command counts for in the batch and in-flight limits.
pub fn wire_bytes(c: &WireCmd) -> usize {
    CALL_BYTES
        + match c {
            WireCmd::BufferCreate { bytes, .. } | WireCmd::BufferWrite { bytes, .. } | WireCmd::TextureWrite { bytes, .. } => bytes.len(),
            WireCmd::ProgramCreate { desc, .. } => desc.vertex_wgsl.len() + desc.fragment_wgsl.len(),
            WireCmd::Draw(d) => d.uniforms.as_ref().map_or(0, Vec::len) + 32 * (d.attrs.len() + d.consts.len() + d.blocks.len() + d.textures.len()),
            WireCmd::Clear { colors, .. } => 32 * colors.len(),
            _ => 0,
        }
}

/// What one call counts for (the same on both sides: the page adds it, the window takes it off).
pub fn call_bytes(c: &GlCall) -> usize {
    match c {
        GlCall::Run { cmds, .. } => cmds.iter().map(wire_bytes).sum(),
        _ => CALL_BYTES,
    }
}

fn take_off(n: &AtomicUsize, bytes: usize) {
    let _ = n.try_update(Ordering::SeqCst, Ordering::SeqCst, |v| Some(v.saturating_sub(bytes)));
}

pub struct ProxyGl {
    out: Sender<FromPage>,
    answers: Receiver<GlAnswer>,
    wake: Wake,
    pending: Vec<GlCall>,
    pending_cmds: usize,
    pending_bytes: usize,
    uniforms: Uniforms,
    seq: u64,
    images: HashMap<u32, ImageId>,
    in_flight: InFlight,
    stop: StopHandle,
}

impl ProxyGl {
    pub fn new(out: Sender<FromPage>, answers: Receiver<GlAnswer>, wake: Wake, in_flight: InFlight, stop: StopHandle) -> ProxyGl {
        ProxyGl {
            out,
            answers,
            wake,
            pending: Vec::new(),
            pending_cmds: 0,
            pending_bytes: 0,
            uniforms: Uniforms::default(),
            seq: 0,
            images: HashMap::new(),
            in_flight,
            stop,
        }
    }

    /// Send what is batched. The page thread calls this before it sends the output of every
    /// message, so commands always go ahead of the frame they made.
    pub fn flush(&mut self) {
        self.late_answers();
        self.send_pending();
    }

    fn send_pending(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let calls = std::mem::take(&mut self.pending);
        let bytes: usize = calls.iter().map(call_bytes).sum();
        self.pending_cmds = 0;
        self.pending_bytes = 0;
        self.in_flight.fetch_add(bytes, Ordering::SeqCst);
        if self.out.send(FromPage::Gl(calls)).is_err() {
            take_off(&self.in_flight, bytes);
        }
    }

    /// Answers nobody waits for any more (their question timed out): a context the window made
    /// for one is given back.
    fn late_answers(&mut self) {
        while let Ok(a) = self.answers.try_recv() {
            self.late(a);
        }
    }

    fn late(&mut self, a: GlAnswer) {
        if let GlAnswer::Created { ctx: Some((ctx, _)), .. } = a {
            self.pending.push(GlCall::Destroy { ctx });
        }
    }

    /// Over the in-flight limit: wait until the window has caught up (or the script is
    /// stopped, or `IN_FLIGHT_WAIT` passed) before the script goes on.
    fn wait_for_window(&mut self) {
        if self.in_flight.load(Ordering::SeqCst) <= MAX_IN_FLIGHT {
            return;
        }
        (self.wake)();
        let until = Instant::now() + IN_FLIGHT_WAIT;
        while self.in_flight.load(Ordering::SeqCst) > MAX_IN_FLIGHT && !self.stop.is_stopped() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Ask the window and wait for its answer (`None` if it does not come in time).
    fn ask(&mut self, call: impl FnOnce(u64) -> GlCall) -> Option<GlAnswer> {
        self.seq += 1;
        let seq = self.seq;
        self.late_answers();
        self.pending.push(call(seq));
        self.send_pending();
        (self.wake)();
        let until = Instant::now() + ANSWER_WAIT;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            match self.answers.recv_timeout(left) {
                Ok(a) if answer_seq(&a) == seq => return Some(a),
                // an answer to a question that timed out earlier
                Ok(a) => self.late(a),
                Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => return None,
            }
        }
    }

    /// Batched and not yet sent: (calls, commands, bytes). Tests only.
    #[cfg(test)]
    pub fn pending(&self) -> (usize, usize, usize) {
        (self.pending.len(), self.pending_cmds, self.pending_bytes)
    }
}

fn answer_seq(a: &GlAnswer) -> u64 {
    match a {
        GlAnswer::Created { seq, .. } | GlAnswer::Pixels { seq, .. } | GlAnswer::Buffer { seq, .. } => *seq,
    }
}

impl GlDevice for ProxyGl {
    fn create(&mut self) -> Option<u32> {
        match self.ask(|seq| GlCall::Create { seq })? {
            GlAnswer::Created { ctx: Some((ctx, image)), .. } => {
                self.images.insert(ctx, image);
                Some(ctx)
            }
            _ => None,
        }
    }

    fn destroy(&mut self, ctx: u32) {
        self.images.remove(&ctx);
        self.pending.push(GlCall::Destroy { ctx });
    }

    fn image(&self, ctx: u32) -> ImageId {
        self.images.get(&ctx).copied().unwrap_or(0)
    }

    fn run(&mut self, ctx: u32, cmds: &mut Vec<Cmd>) {
        if cmds.is_empty() {
            return;
        }
        self.wait_for_window();
        for c in cmds.drain(..) {
            let w = self.uniforms.to_wire(c);
            self.pending_bytes += wire_bytes(&w);
            self.pending_cmds += 1;
            match self.pending.last_mut() {
                Some(GlCall::Run { ctx: c, cmds }) if *c == ctx => cmds.push(w),
                _ => self.pending.push(GlCall::Run { ctx, cmds: vec![w] }),
            }
            if self.pending_cmds >= MAX_BATCH_CMDS || self.pending_bytes >= MAX_BATCH_BYTES {
                self.flush();
                self.wait_for_window();
            }
        }
    }

    fn read_pixels(&mut self, ctx: u32, target: &Target, color: u32, rect: Rect4) -> Option<(TexFormat, Vec<u8>)> {
        if readback_too_big(rect) {
            return None;
        }
        let target = target.clone();
        match self.ask(|seq| GlCall::ReadPixels { seq, ctx, target, color, rect })? {
            GlAnswer::Pixels { data, .. } => data,
            _ => None,
        }
    }

    fn read_buffer(&mut self, ctx: u32, buffer: BufferId, offset: u32, len: u32) -> Option<Vec<u8>> {
        if len as u64 > MAX_READBACK {
            return None;
        }
        match self.ask(|seq| GlCall::ReadBuffer { seq, ctx, buffer, offset, len })? {
            GlAnswer::Buffer { data, .. } => data,
            _ => None,
        }
    }

    fn stats(&self) -> GlStats {
        // the device's figures are the window's (the page never needs them)
        GlStats::default()
    }
}

/// A read of `rect` could be over `MAX_READBACK` (at the widest pixel format, 16 bytes).
fn readback_too_big(rect: Rect4) -> bool {
    let [_, _, w, h] = rect;
    w.max(0) as u64 * h.max(0) as u64 * 16 > MAX_READBACK
}

/// What the window may still serve of a tab's queue in this turn.
pub struct Budget {
    pub until: Instant,
    pub bytes: usize,
}

impl Budget {
    pub fn new() -> Budget {
        Budget { until: Instant::now() + SERVE_TIME, bytes: SERVE_BYTES }
    }

    fn spent(&self) -> bool {
        self.bytes == 0 || Instant::now() >= self.until
    }

    fn take(&mut self, n: usize) {
        self.bytes = self.bytes.saturating_sub(n);
    }
}

/// The window's side of one tab's WebGL: queues its calls and runs them on the real device,
/// in order, a budget at a time.
pub struct GlServer {
    uniforms: Uniforms,
    /// Contexts this tab created: it may use only these.
    contexts: Vec<u32>,
    queue: VecDeque<GlCall>,
    in_flight: InFlight,
}

impl GlServer {
    pub fn new(in_flight: InFlight) -> GlServer {
        GlServer { uniforms: Uniforms::default(), contexts: Vec::new(), queue: VecDeque::new(), in_flight }
    }

    /// Calls from the page, served later (`serve`).
    pub fn queue(&mut self, calls: Vec<GlCall>) {
        self.queue.extend(calls);
    }

    /// Calls are waiting to be served.
    pub fn backlog(&self) -> bool {
        !self.queue.is_empty()
    }

    /// Serve queued calls until the budget is spent; the rest waits for the next turn.
    pub fn serve(&mut self, dev: Option<&GlDev>, budget: &mut Budget, answer: &mut dyn FnMut(GlAnswer)) {
        while !budget.spent() {
            let Some(call) = self.queue.pop_front() else { return };
            let n = match &call {
                GlCall::Run { .. } => 0,
                _ => CALL_BYTES,
            };
            match call {
                GlCall::Create { seq } => {
                    let ctx = match dev {
                        Some(d) if self.contexts.len() < MAX_CONTEXTS => {
                            let mut d = d.borrow_mut();
                            d.create().map(|c| (c, d.image(c)))
                        }
                        _ => None,
                    };
                    if let Some((c, _)) = ctx {
                        self.contexts.push(c);
                    }
                    answer(GlAnswer::Created { seq, ctx });
                }
                GlCall::Destroy { ctx } => {
                    if let Some(i) = self.contexts.iter().position(|&c| c == ctx) {
                        self.contexts.swap_remove(i);
                        if let Some(d) = dev {
                            d.borrow_mut().destroy(ctx);
                        }
                    }
                }
                GlCall::Run { ctx, mut cmds } => {
                    if cmds.len() > RUN_CHUNK {
                        let rest = cmds.split_off(RUN_CHUNK);
                        self.queue.push_front(GlCall::Run { ctx, cmds: rest });
                    }
                    let bytes: usize = cmds.iter().map(wire_bytes).sum();
                    // every command is converted (the uniform stream must stay in step) ...
                    let mut cmds: Vec<Cmd> = cmds.into_iter().map(|w| self.uniforms.from_wire(w)).collect();
                    // ... and run only on a context of this tab
                    if let Some(d) = dev.filter(|_| self.contexts.contains(&ctx)) {
                        d.borrow_mut().run(ctx, &mut cmds);
                    }
                    take_off(&self.in_flight, bytes);
                    budget.take(bytes);
                }
                GlCall::ReadPixels { seq, ctx, target, color, rect } => {
                    let ok = !readback_too_big(rect) && self.contexts.contains(&ctx);
                    let data = dev.filter(|_| ok).and_then(|d| d.borrow_mut().read_pixels(ctx, &target, color, rect));
                    budget.take(data.as_ref().map_or(0, |d| d.1.len()));
                    answer(GlAnswer::Pixels { seq, data });
                }
                GlCall::ReadBuffer { seq, ctx, buffer, offset, len } => {
                    let ok = (len as u64) <= MAX_READBACK && self.contexts.contains(&ctx);
                    let data = dev.filter(|_| ok).and_then(|d| d.borrow_mut().read_buffer(ctx, buffer, offset, len));
                    budget.take(data.as_ref().map_or(0, Vec::len));
                    answer(GlAnswer::Buffer { seq, data });
                }
            }
            if n > 0 {
                take_off(&self.in_flight, n);
                budget.take(n);
            }
        }
    }

    /// The tab's pages are gone (closed, crashed): free its contexts on the device and forget
    /// what was queued.
    pub fn release(&mut self, dev: Option<&GlDev>) {
        for call in self.queue.drain(..) {
            take_off(&self.in_flight, call_bytes(&call));
            if let GlCall::Run { cmds, .. } = call {
                // (the uniform stream stays in step for what the page sends next)
                for w in cmds {
                    let _ = self.uniforms.from_wire(w);
                }
            }
        }
        for ctx in self.contexts.drain(..) {
            if let Some(d) = dev {
                d.borrow_mut().destroy(ctx);
            }
        }
    }

    /// Contexts the tab holds. Tests only.
    #[cfg(test)]
    pub fn contexts(&self) -> usize {
        self.contexts.len()
    }
}
