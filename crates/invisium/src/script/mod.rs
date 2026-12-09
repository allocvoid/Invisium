//! Scripting: runs page scripts on the JavaScript engine (`invisium-js`) and gives them a DOM.
//!
//! Three layers: native primitives over the document (`natives*.rs`), the DOM classes scripts
//! see, written in JavaScript on top of those primitives (`js/*.js`, compiled once per page),
//! and this file, which owns the runtime and is the only thing the page talks to.

pub(crate) mod activity;
mod cssom;
mod cssom_lists;
mod cssom_shorthand;
mod cssom_values;
mod host;
pub(crate) mod importmap;
mod importmap_json;
mod natives;
mod natives_anim;
mod natives_canvas;
mod natives_frames;
mod natives_sockets;
mod natives_blob;
mod natives_clone;
mod natives_cssom;
mod natives_edit;
mod natives_select;
mod natives_scroll;
mod natives_env;
mod natives_owner;
mod natives_shadow;
mod natives_sheets;
mod natives_ns;
pub(crate) mod natives_worker;
mod natives_text;
mod natives_wasm;
mod natives_wasm_objs;
mod natives_wasm_ops;
mod serialize;
mod stop;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_comp;
#[cfg(test)]
mod tests_comp2;
#[cfg(test)]
mod tests_comments;
#[cfg(test)]
mod tests_foreign;
#[cfg(test)]
mod tests_stop;
#[cfg(test)]
mod tests_wasm;
#[cfg(test)]
mod tests_wasm2;
#[cfg(test)]
mod tests_wasm3;
#[cfg(test)]
mod tests_wasm4;
#[cfg(test)]
mod tests_wasm5;
#[cfg(test)]
mod tests_wasm6;
#[cfg(test)]
mod tests_wasm7;
#[cfg(test)]
mod tests_wasm8;
#[cfg(test)]
mod tests_text;
#[cfg(test)]
mod tests_workers;
#[cfg(test)]
mod tests_workers2;
#[cfg(test)]
mod tests_workers3;
#[cfg(test)]
mod tests_workers4;
#[cfg(test)]
mod tests_workers5;
#[cfg(test)]
mod tests_modules;
#[cfg(test)]
mod tests_ports;
#[cfg(test)]
mod tests_scroll;
#[cfg(test)]
mod tests_depth;
#[cfg(test)]
mod tests_inner_scroll;
#[cfg(test)]
mod tests_inner_scroll2;
#[cfg(test)]
mod tests_inner_scroll3;
#[cfg(test)]
mod tests_scroll_bars;
#[cfg(test)]
mod tests_scroll_ends;
#[cfg(test)]
mod tests_ports2;
#[cfg(test)]
mod tests_cssom;
#[cfg(test)]
mod tests_sheets;
#[cfg(test)]
mod tests_sheets2;
#[cfg(test)]
mod tests_cssom2;
mod canvas_reclaim;
mod natives_compress;
mod natives_xpath;
mod natives_nettrace;
mod sha;
mod text_xud;
#[cfg(test)]
mod tests_xud;
#[cfg(test)]
mod tests_jsperf_dom;
mod xpath;
mod xpath_fns;
mod xpath_parse;
#[cfg(test)]
mod tests_xpath;
#[cfg(test)]
mod tests_sites4;
#[cfg(test)]
mod tests_random;
#[cfg(test)]
mod tests_frames;
#[cfg(test)]
mod tests_frames2;
#[cfg(test)]
mod tests_frames3;
#[cfg(test)]
mod tests_frames4;
#[cfg(test)]
mod tests_frames5;
#[cfg(test)]
mod tests_pagefix;
mod natives_history;
#[cfg(test)]
mod tests_referrer;
#[cfg(test)]
mod tests_bodycap;

pub use host::{ConsoleLevel, ConsoleMessage};
pub use stop::StopHandle;
pub(crate) use host::{Effects, HostState, Shared};

use crate::dom::{NodeId, NO_NODE};
use crate::page::UrlJoin;
use invisium_js::{ErrorKind, JsError, Limits, RootId, Runtime, Script, Value};
use natives::{wrap, Cx};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

/// Prefix of the made-up addresses under which inline `<script type="module">` blocks are
/// registered (they have no address of their own; their imports resolve against the page).
pub(crate) const INLINE_MODULE: &str = "inline-module:";

// The bootstrap is one function body made of these files. The ones a worker shares with the
// page need no document: events, URL, fetch, streams, encoding, geometry, canvas (its element
// parts are skipped), Path2D and OffscreenCanvas, sockets, WebAssembly, the clone helpers and
// the globals in `50_globals.js`. The rest is the DOM and the window.
const BOOTSTRAP: &str = concat!(
    include_str!("js/00_events.js"),
    include_str!("js/10_nodes.js"),
    include_str!("js/20_element.js"),
    include_str!("js/21_style.js"),
    include_str!("js/30_html.js"),
    include_str!("js/31_cssom.js"),
    include_str!("js/35_mutation.js"),
    include_str!("js/40_document.js"),
    include_str!("js/43_shadow.js"),
    include_str!("js/41_url.js"),
    include_str!("js/42_location.js"),
    include_str!("js/44_edit.js"),
    include_str!("js/45_select.js"),
    include_str!("js/45_fetch.js"),
    include_str!("js/45_nettrace.js"),
    include_str!("js/46_streams.js"),
    include_str!("js/47_misc.js"),
    include_str!("js/48_animation.js"),
    include_str!("js/49_geometry.js"),
    include_str!("js/49_canvas.js"),
    include_str!("js/49_offscreen.js"),
    include_str!("js/49_frames.js"),
    include_str!("js/49_xpath.js"),
    include_str!("js/49_compress.js"),
    include_str!("js/49_sockets.js"),
    include_str!("js/49_wasm.js"),
    include_str!("js/49_clone.js"),
    include_str!("js/49_workers.js"),
    include_str!("js/50_globals.js"),
    include_str!("js/51_window.js"),
);

/// A dedicated worker's bootstrap: the shared files and the worker's global (no document).
const WORKER_BOOTSTRAP: &str = concat!(
    include_str!("js/00_events.js"),
    include_str!("js/41_url.js"),
    include_str!("js/45_fetch.js"),
    include_str!("js/45_nettrace.js"),
    include_str!("js/46_streams.js"),
    include_str!("js/47_misc.js"),
    include_str!("js/49_geometry.js"),
    include_str!("js/49_canvas.js"),
    include_str!("js/49_offscreen.js"),
    include_str!("js/49_sockets.js"),
    include_str!("js/49_wasm.js"),
    include_str!("js/49_clone.js"),
    include_str!("js/50_globals.js"),
    include_str!("js/60_worker.js"),
);

/// Fields of an input event the engine raises on behalf of the user.
#[derive(Clone, Copy)]
pub(crate) struct EventInit<'a> {
    pub x: f32,
    pub y: f32,
    pub button: i32,
    pub key: Option<&'a str>,
    pub data: Option<&'a str>,
    pub submitter: NodeId,
    /// Modifier keys that are down: `MOD_CTRL`, `MOD_SHIFT`, `MOD_ALT`.
    pub mods: u8,
    /// `InputEvent.inputType` of `beforeinput` / `input`.
    pub input_type: Option<&'a str>,
}

/// With profiling on (`INVIS_PROFILE`), say which piece of script work held the main thread
/// for long: `what` ran from `start` to `called`, and its promise jobs from then until now.
fn long_task(what: &str, start: Option<std::time::Instant>, called: Option<std::time::Instant>) {
    let (Some(start), Some(called)) = (start, called) else { return };
    let ms = |d: std::time::Duration| d.as_secs_f64() * 1000.0;
    let (run, jobs) = (ms(called - start), ms(called.elapsed()));
    if run + jobs >= 30.0 {
        let tail: String = what.chars().rev().take(70).collect::<Vec<_>>().into_iter().rev().collect();
        eprintln!("long task: {run:.0} ms + {jobs:.0} ms of promise jobs in {tail}");
    }
}

/// The time now, if profiling is on (the clock is not read otherwise).
fn stopwatch() -> Option<std::time::Instant> {
    crate::draw::prof::enabled().then(std::time::Instant::now)
}

pub(crate) const MOD_CTRL: u8 = 1;
pub(crate) const MOD_SHIFT: u8 = 2;
pub(crate) const MOD_ALT: u8 = 4;

impl Default for EventInit<'_> {
    fn default() -> Self {
        EventInit { x: 0.0, y: 0.0, button: 0, key: None, data: None, submitter: NO_NODE, mods: 0, input_type: None }
    }
}

/// What the pointer did (see `ScriptEngine::pointer`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PointerInput {
    Move = 0,
    Down = 1,
    Up = 2,
    /// It is no longer over the page.
    Leave = 3,
}

/// Entry points of the bootstrap script, kept alive for the page's lifetime.
#[derive(Clone, Copy)]
struct Exports {
    event: Value,
    timer: Value,
    fetched: Value,
    focus: Value,
    ready: Value,
    loaded: Value,
    uncaught: Value,
    files: Value,
    frame: Value,
    anim: Value,
    anim_done: Value,
    message: Value,
    pointer: Value,
    socket: Value,
    /// A worker's: a message from its owner.
    inbox: Value,
    /// A page's: something happened to one of its workers.
    worker_ev: Value,
}

pub(crate) struct ScriptEngine {
    rt: Runtime,
    cx: Rc<Cx>,
    natives: Value,
    exports: Option<Exports>,
    /// The bootstrap script failed; scripts cannot run on this page.
    broken: bool,
    /// Roots for values this file holds across runtime calls (see `keep`).
    tmp: Vec<RootId>,
    /// A stop handle stopped this engine: no script runs on it again.
    stopped: bool,
    /// Lives as long as the engine (stop handles forget engines whose token is gone).
    alive: Arc<()>,
    /// The WebAssembly store's interrupt flag (raised by a stop handle).
    wasm_stop: Arc<AtomicBool>,
    /// A dedicated worker's engine (`new_worker`): no document, the worker's global.
    worker: bool,
}

/// The console text of an abort that ended a script (after "Uncaught ").
fn abort_line(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::OutOfMemory => "script used too much memory and was stopped",
        _ => "script ran too long and was stopped",
    }
}

/// The runtime's own message for an abort.
fn abort_text(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::OutOfMemory => "out of memory: heap limit exceeded",
        _ => "script step budget exhausted",
    }
}

impl ScriptEngine {
    /// `native_stack` is how much native stack scripts may use (0 = the engine's default).
    pub fn new(join: UrlJoin, native_stack: usize) -> ScriptEngine {
        ScriptEngine::build(join, native_stack, false)
    }

    /// The engine of a dedicated worker: the worker's global and no document. Unlike a page's
    /// it has no step budget (a worker may compute for minutes without freezing anything);
    /// it ends by `close()`, by its owner, or by its stop handle.
    pub fn new_worker(join: UrlJoin, native_stack: usize) -> ScriptEngine {
        ScriptEngine::build(join, native_stack, true)
    }

    /// The worker's activity cell, when tracking was on as it was built.
    pub fn activity(&self) -> Option<Arc<activity::Activity>> {
        self.cx.activity.clone()
    }

    fn build(join: UrlJoin, native_stack: usize, worker: bool) -> ScriptEngine {
        // Real applications nest calls far deeper than the engine's conservative default, and
        // a large one (YouTube) keeps well over 100 MB of script heap. JS-to-JS calls do not
        // use the native stack, so the frame limit is a matter of memory only.
        let mut limits = Limits { max_heap_bytes: 512 << 20, max_call_depth: 4000, ..Limits::default() };
        if worker {
            limits.step_budget = u64::MAX;
        }
        let mut rt = Runtime::new(limits);
        // Math.random from a system-random seed (if the system refuses, the engine's clock seed)
        if let Some(b) = crate::platform::random::bytes(8) {
            rt.seed_random(u64::from_le_bytes(b.try_into().unwrap_or([1; 8])));
        }
        if native_stack > 0 {
            rt.set_native_stack_budget(native_stack);
        }
        // Debugging aid: collect garbage at every n-th point where the engine may collect, so
        // a value this glue forgot to root fails at once instead of once in a thousand loads.
        if crate::draw::prof::enabled() {
            rt.set_profile(true);
        }
        if let Some(n) = std::env::var("INVIS_GC_STRESS").ok().and_then(|v| v.parse::<u32>().ok()) {
            rt.set_gc_stress(n);
        }
        // all behaviour lives on prototypes, so the wrapper class needs no property hooks
        let class = rt.register_plain_host_class("Node");
        let st: Shared = Rc::new(RefCell::new(HostState::new(join, true)));
        // Module specifiers resolve through the page's import maps (`page_script.rs`); a
        // worker's page has none, so there only addresses resolve.
        let for_resolver = st.clone();
        rt.set_module_resolver(Box::new(move |spec: &str, referrer: &str| {
            let mut st = for_resolver.try_borrow_mut().ok()?;
            st.page.resolve_module(spec, referrer)
        }));
        let (gl_class, c2d_class) = natives_canvas::classes(&mut rt);
        let activity = (worker && activity::tracking()).then(activity::Activity::new);
        let cx = Rc::new(Cx { st, class, gl_class, c2d_class, wasm: RefCell::new(Default::default()), activity });
        let n = rt.object();
        rt.root(n);
        // `natives` holds the console too; its tree primitives are never called in a worker
        natives::install(&mut rt, n, &cx);
        natives_env::install(&mut rt, n, &cx);
        natives_cssom::install(&mut rt, n, &cx);
        natives_text::install(&mut rt, n, &cx);
        // (canvas: Path2D, OffscreenCanvas, ImageBitmap need no document)
        natives_canvas::install(&mut rt, n, &cx);
        if !worker {
            natives_anim::install(&mut rt, n, &cx);
            natives_frames::install(&mut rt, n, &cx);
            natives_owner::install(&mut rt, n, &cx);
            natives_edit::install(&mut rt, n, &cx);
            natives_select::install(&mut rt, n, &cx);
            natives_scroll::install(&mut rt, n, &cx);
            natives_shadow::install(&mut rt, n, &cx);
            natives_sheets::install(&mut rt, n, &cx);
            natives_ns::install(&mut rt, n, &cx);
            natives_xpath::install(&mut rt, n, &cx);
            natives_compress::install(&mut rt, n, &cx);
            natives_history::install(&mut rt, n, &cx);
        }
        natives_sockets::install(&mut rt, n, &cx);
        natives_blob::install(&mut rt, n, &cx);
        natives_wasm_ops::install(&mut rt, n, &cx);
        natives_clone::install(&mut rt, n, &cx);
        natives_nettrace::install(&mut rt, n, &cx);
        if worker {
            natives_worker::install(&mut rt, n, &cx);
            // as long as the worker's script, which has no step budget either
            cx.wasm.borrow_mut().caps.fuel = u64::MAX;
        }
        let wasm_stop = cx.st.borrow().wasm_stop.clone();
        ScriptEngine {
            rt,
            cx,
            natives: n,
            exports: None,
            broken: false,
            tmp: Vec::new(),
            stopped: false,
            alive: Arc::new(()),
            wasm_stop,
            worker,
        }
    }

    /// Registers this engine's `invisium_js::InterruptHandle` (and its WebAssembly store's
    /// interrupt flag) with `handle`. Called right after the engine is created; engines of
    /// frames attach to the same handle.
    #[allow(dead_code)] // the page attaches its engines (task S1)
    pub fn attach_stop(&mut self, handle: &StopHandle) {
        handle.attach(&self.alive, self.rt.interrupt_handle(), self.wasm_stop.clone());
    }

    /// Lowers the document's WebAssembly caps so tests reach them quickly.
    #[cfg(test)]
    pub(crate) fn set_wasm_caps(&mut self, f: impl FnOnce(&mut natives_wasm::Caps)) {
        f(&mut self.cx.wasm.borrow_mut().caps);
    }

    /// Collect garbage at every `every`-th point where the engine may (`INVIS_GC_STRESS`
    /// for one engine, without touching the process environment).
    #[cfg(test)]
    pub(crate) fn set_gc_stress(&mut self, every: u32) {
        self.rt.set_gc_stress(every);
    }

    /// True once a stop handle stopped this engine.
    #[allow(dead_code)]
    pub fn stopped(&self) -> bool {
        self.stopped
    }

    /// The entry points, unless the engine was stopped (or is being stopped right now).
    fn live(&mut self) -> Option<Exports> {
        // a WebAssembly call ended in an abort and no report saw it (its error was dropped)
        if let Some(kind) = self.take_abort() {
            let line = format!("Uncaught {}", abort_line(kind));
            self.cx.st.borrow_mut().log(ConsoleLevel::Error, line);
        }
        if self.stop_requested() {
            self.mark_stopped();
        }
        if self.stopped {
            return None;
        }
        self.exports
    }

    /// Called right before every outermost entry into the runtime (where it resets its own
    /// step count): WebAssembly gets a fresh fuel budget for the entry, shared by every
    /// wasm call made in it.
    fn new_entry(&mut self) {
        self.cx.wasm.borrow_mut().fuel_left = None;
    }

    /// The engine was stopped: say so once and drop everything queued.
    fn mark_stopped(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        self.wasm_stop.store(true, Ordering::Relaxed);
        let mut st = self.cx.st.borrow_mut();
        st.timers.clear();
        st.frame_wanted = false;
        st.observers_due = false;
        st.log(ConsoleLevel::Warn, "script was stopped".to_string());
    }

    /// Root a freshly created value. Outside a native call the runtime may collect garbage on
    /// entry to any call, so every value made here must be kept until `release`.
    fn keep(&mut self, v: Value) -> Value {
        self.tmp.push(self.rt.root(v));
        v
    }

    fn release(&mut self) {
        for id in self.tmp.drain(..) {
            self.rt.unroot(id);
        }
    }

    pub fn state(&self) -> &Shared {
        &self.cx.st
    }

    /// A WebAssembly call ended in an abort the store cannot carry (out of fuel, or the
    /// script heap filled inside an import), not a stop: the runtime was interrupted only to
    /// end the script uncatchably, so the interrupt is cleared here. The abort, if so.
    fn take_abort(&mut self) -> Option<ErrorKind> {
        let out = self.cx.wasm.borrow_mut().abort.take()?;
        if self.stopped {
            return None;
        }
        self.rt.clear_interrupt();
        // pairs with the fence in `stop::Attached::raise`
        std::sync::atomic::fence(Ordering::SeqCst);
        // A stop handle raises the WebAssembly flag before the script interrupt
        // (`stop::Attached::raise`), so a stop whose interrupt this clear may have wiped is
        // seen here: raise the interrupt again and let it be a stop, not "ran too long".
        // A stop that comes after this check raises the interrupt itself.
        if self.wasm_stop.load(Ordering::SeqCst) {
            self.rt.interrupt_handle().interrupt();
            return None;
        }
        Some(out)
    }

    /// A stop was asked for (or done): by a stop handle (its WebAssembly flag), or the
    /// runtime is interrupted for a reason other than a WebAssembly abort (`take_abort`).
    fn stop_requested(&self) -> bool {
        self.stopped || self.wasm_stop.load(Ordering::SeqCst) || (self.rt.interrupted() && self.cx.wasm.borrow().abort.is_none())
    }

    /// `e` as the abort it really is if it ended a WebAssembly call that ran out of fuel (the
    /// step budget's) or of script heap inside an import.
    fn fuel_error(&mut self, e: JsError) -> JsError {
        match self.take_abort() {
            Some(kind) => JsError { kind, message: abort_text(kind).into(), ..e },
            None => e,
        }
    }

    fn report(&mut self, context: &str, e: &JsError) {
        let fixed;
        let e = if e.kind == ErrorKind::Interrupted {
            fixed = self.fuel_error(e.clone());
            &fixed
        } else {
            e
        };
        // a stop is not an error of the page: it is said once, and no script hears of it
        if e.is_interrupt() || self.stop_requested() {
            self.mark_stopped();
            return;
        }
        let what = match e.kind {
            ErrorKind::StepBudget | ErrorKind::OutOfMemory => abort_line(e.kind).to_string(),
            ErrorKind::StackOverflow => "RangeError: maximum call stack size exceeded".to_string(),
            _ if e.name.is_empty() => e.message.clone(),
            _ => format!("{}: {}", e.name, e.message),
        };
        let text = format!("Uncaught {what} ({context}:{}:{})", e.line, e.column);
        self.cx.st.borrow_mut().log(ConsoleLevel::Error, text);
    }

    /// Build the DOM classes. Must run while the page's document is lent to the host state.
    pub fn boot(&mut self) {
        if self.exports.is_some() || self.broken || self.stopped {
            return;
        }
        let global = self.rt.global();
        // the DOM classes are the same for every page: compile them once per process
        static COMPILED: OnceLock<Result<Script, JsError>> = OnceLock::new();
        static COMPILED_WORKER: OnceLock<Result<Script, JsError>> = OnceLock::new();
        let compiled = if self.worker {
            COMPILED_WORKER.get_or_init(|| Runtime::compile(WORKER_BOOTSTRAP, "invisium:worker"))
        } else {
            COMPILED.get_or_init(|| Runtime::compile(BOOTSTRAP, "invisium:dom"))
        };
        self.new_entry();
        let result = match compiled {
            Ok(script) => match self.rt.run(script) {
                Ok(f) => {
                    self.keep(f);
                    self.rt.call(f, Value::Undefined, &[self.natives, global])
                }
                Err(e) => Err(e),
            },
            Err(e) => Err(e.clone()),
        };
        self.release();
        match result {
            Ok(exports) => {
                self.rt.root(exports);
                let mut grab = |name: &str| {
                    let v = self.rt.get(exports, name).unwrap_or(Value::Undefined);
                    self.rt.root(v);
                    v
                };
                self.exports = Some(Exports {
                    event: grab("event"),
                    timer: grab("timer"),
                    fetched: grab("fetched"),
                    focus: grab("focus"),
                    ready: grab("ready"),
                    loaded: grab("loaded"),
                    uncaught: grab("uncaught"),
                    files: grab("files"),
                    frame: grab("frame"),
                    anim: grab("anim"),
                    anim_done: grab("animDone"),
                    message: grab("message"),
                    pointer: grab("pointer"),
                    socket: grab("socket"),
                    inbox: grab("inbox"),
                    worker_ev: grab("worker"),
                });
            }
            Err(e) => {
                self.broken = true;
                self.report("invisium:dom", &e);
            }
        }
    }

    pub fn usable(&self) -> bool {
        self.exports.is_some()
    }

    fn drain_jobs(&mut self) {
        if self.live().is_none() {
            return;
        }
        self.new_entry();
        if let Err(e) = self.rt.run_jobs() {
            self.report("promise job", &e);
            if self.stopped {
                return;
            }
        }
        for what in self.rt.take_unhandled_rejections() {
            let mut st = self.cx.st.borrow_mut();
            st.log(ConsoleLevel::Error, format!("Uncaught (in promise) {what}"));
            // a worker's owner hears of it as an error
            if let Some(w) = st.worker.as_mut() {
                let filename = String::new();
                w.errors.push(crate::worker::WorkerError { message: format!("Uncaught (in promise) {what}"), filename, lineno: 0, colno: 0 });
            }
        }
    }

    /// Register a module's source. Returns the addresses of the modules it imports.
    pub fn add_module(&mut self, url: &str, source: &str) -> Vec<String> {
        match self.rt.add_module(url, source) {
            Ok(deps) => deps,
            Err(e) => {
                self.report(url, &e);
                Vec::new()
            }
        }
    }

    pub fn has_module(&self, url: &str) -> bool {
        self.rt.has_module(url)
    }

    /// `import.meta.url` of the module registered as `key` (an inline module: the page's base).
    pub(crate) fn set_module_meta_url(&mut self, key: &str, url: &str) {
        self.rt.set_module_meta_url(key, url);
    }

    /// Link and run the module graph rooted at `url` (a `<script type="module">`).
    pub fn run_module(&mut self, url: &str) {
        if self.live().is_none() {
            return;
        }
        self.new_entry();
        if let Err(e) = self.rt.run_module(url) {
            self.report(url, &e);
        }
        self.drain_jobs();
    }

    /// `import()` calls made by script since the last call: (request id, module address).
    pub fn take_import_requests(&mut self) -> Vec<(u32, String)> {
        self.rt.take_import_requests()
    }

    pub fn finish_import(&mut self, id: u32, result: Result<(), String>) {
        if self.live().is_none() {
            return;
        }
        self.new_entry();
        self.rt.finish_import(id, result);
        self.drain_jobs();
    }

    fn call_export(&mut self, f: Value, args: &[Value], context: &str) -> Option<Value> {
        let t0 = stopwatch();
        self.new_entry();
        let r = self.rt.call(f, Value::Undefined, args);
        let out = match r {
            Ok(v) => Some(v),
            Err(e) => {
                self.report(context, &e);
                None
            }
        };
        let t1 = stopwatch();
        self.drain_jobs();
        long_task(context, t0, t1);
        out
    }

    /// Run a classic script. `node` is its `<script>` element (`document.currentScript`).
    pub fn run_script(&mut self, source: &str, url: &str, node: NodeId) {
        let Some(ex) = self.live() else { return };
        self.cx.st.borrow_mut().current_script = node;
        let t0 = stopwatch();
        self.new_entry();
        let r = self.rt.eval(source, url).map_err(|e| self.fuel_error(e));
        if let Err(e) = &r {
            self.report(url, e);
        }
        if let (Err(e), false) = (&r, self.stopped) {
            let msg = if e.name.is_empty() { e.message.clone() } else { format!("{}: {}", e.name, e.message) };
            let m = self.rt.string(&msg);
            self.keep(m);
            // (a page's handler reads the message only; a worker's passes on where it was)
            let file = self.rt.string(url);
            self.keep(file);
            let at = [m, file, Value::Number(e.line as f64), Value::Number(e.column as f64)];
            self.new_entry();
            let _ = self.rt.call(ex.uncaught, Value::Undefined, &at);
            self.release();
        }
        let t1 = stopwatch();
        // The microtask checkpoint is part of running the script, so promise reactions queued
        // by it still see `document.currentScript` (bundler runtimes read it after an `await`).
        self.drain_jobs();
        long_task(url, t0, t1);
        self.cx.st.borrow_mut().current_script = NO_NODE;
    }

    /// Dispatch a user-input event at `target` (`NO_NODE` = the window). Returns false if a
    /// listener called `preventDefault`.
    pub fn event(&mut self, target: NodeId, kind: &str, init: EventInit) -> bool {
        let Some(ex) = self.live() else { return true };
        let t = wrap(&mut self.rt, &self.cx, target);
        let ty = self.rt.string(kind);
        self.keep(ty);
        let o = self.rt.object();
        self.keep(o);
        let _ = self.rt.set(o, "clientX", Value::Number(init.x as f64));
        let _ = self.rt.set(o, "clientY", Value::Number(init.y as f64));
        let _ = self.rt.set(o, "button", Value::Number(init.button as f64));
        for (bit, name) in [(MOD_CTRL, "ctrlKey"), (MOD_SHIFT, "shiftKey"), (MOD_ALT, "altKey")] {
            if init.mods & bit != 0 {
                let _ = self.rt.set(o, name, Value::Bool(true));
            }
        }
        if let Some(k) = init.key {
            let v = self.rt.string(k);
            self.keep(v);
            let _ = self.rt.set(o, "key", v);
        }
        if let Some(d) = init.data {
            let v = self.rt.string(d);
            self.keep(v);
            let _ = self.rt.set(o, "data", v);
        }
        if let Some(it) = init.input_type {
            let v = self.rt.string(it);
            self.keep(v);
            let _ = self.rt.set(o, "inputType", v);
        }
        if init.submitter != NO_NODE {
            let v = wrap(&mut self.rt, &self.cx, init.submitter);
            let _ = self.rt.set(o, "submitter", v);
        }
        // Things a page may only do in answer to the user (opening the file dialog) are
        // allowed while one of these events is being handled.
        let gesture = matches!(kind, "click" | "mousedown" | "mouseup" | "keydown" | "keyup" | "pointerdown" | "pointerup");
        self.gesture(gesture);
        let r = self.call_export(ex.event, &[t, ty, o], "event listener");
        self.cx.st.borrow_mut().user_gesture = false;
        self.release();
        match r {
            Some(v) => self.rt.to_boolean(v),
            None => true,
        }
    }

    /// The pointer moved, a button went down or came up, or it left the page. `target` is the
    /// element under it, `button` the one that changed, `buttons` those that are down
    /// afterwards (the bits of `MouseEvent.buttons`). Script hears it as pointer and mouse
    /// events, with the events for crossing element borders in front. Returns false if a
    /// listener cancelled the mouse event of a press or a release.
    pub fn pointer(&mut self, kind: PointerInput, target: NodeId, pos: (f32, f32), button: i32, buttons: u8, mods: u8) -> bool {
        let Some(ex) = self.live() else { return true };
        let t = wrap(&mut self.rt, &self.cx, target);
        let args = [
            Value::Number(kind as u8 as f64),
            t,
            Value::Number(pos.0 as f64),
            Value::Number(pos.1 as f64),
            Value::Number(button as f64),
            Value::Number(buttons as f64),
            Value::Number(mods as f64),
        ];
        // a press or a release is the user asking for something (see `event`)
        let gesture = matches!(kind, PointerInput::Down | PointerInput::Up);
        self.gesture(gesture);
        let r = self.call_export(ex.pointer, &args, "event listener");
        self.cx.st.borrow_mut().user_gesture = false;
        self.release();
        match r {
            Some(v) => self.rt.to_boolean(v),
            None => true,
        }
    }

    /// An input event is about to be dispatched; `user` if it is the user asking for something.
    /// The time of the last one decides whether script may still start a download.
    fn gesture(&mut self, user: bool) {
        let mut st = self.cx.st.borrow_mut();
        st.user_gesture = user;
        if user {
            let now = st.page.clock_ms;
            st.page.dl.user_input(now);
        }
    }

    /// The user chose files for a file control: (file id, name, type, last modified, size) each.
    pub fn files_changed(&mut self, control: NodeId, files: &[(u32, String, String, f64, f64)]) {
        let Some(ex) = self.live() else { return };
        let node = wrap(&mut self.rt, &self.cx, control);
        let mut flat = Vec::with_capacity(files.len() * 5);
        for (id, name, mime, modified, size) in files {
            flat.push(Value::Number(*id as f64));
            let n = self.rt.string(name);
            flat.push(self.keep(n));
            let m = self.rt.string(mime);
            flat.push(self.keep(m));
            flat.push(Value::Number(*modified));
            flat.push(Value::Number(*size));
        }
        let list = self.rt.array(&flat);
        self.keep(list);
        self.call_export(ex.files, &[node, list], "file selection");
        self.release();
    }

    pub fn focus_changed(&mut self, prev: NodeId, next: NodeId) {
        let Some(ex) = self.live() else { return };
        let p = wrap(&mut self.rt, &self.cx, prev);
        let n = wrap(&mut self.rt, &self.cx, next);
        self.call_export(ex.focus, &[p, n], "focus listener");
    }

    /// `interactive` (fires `DOMContentLoaded`) or `complete` (fires `load`).
    pub fn ready(&mut self, state: &str) {
        let Some(ex) = self.live() else { return };
        let s = self.rt.string(state);
        self.keep(s);
        self.call_export(ex.ready, &[s], "lifecycle listener");
        self.release();
    }

    /// A resource element (`<script src>`, `<img>`, `<link>`) finished loading or failed.
    pub fn resource_done(&mut self, node: NodeId, ok: bool) {
        let Some(ex) = self.live() else { return };
        let n = wrap(&mut self.rt, &self.cx, node);
        self.call_export(ex.loaded, &[n, Value::Bool(ok)], "load listener");
    }

    /// True if a script has work for the next frame.
    pub fn frame_wanted(&self) -> bool {
        let st = self.cx.st.borrow();
        st.frame_wanted || st.observers_due
    }

    /// True if scripts watch element sizes or visibility (they are told after layout changes).
    pub fn observing(&self) -> bool {
        self.cx.st.borrow().observing
    }

    /// A frame is about to be drawn: run what scripts queued for it (animation-frame
    /// callbacks, then the size and visibility observers).
    pub fn run_frame(&mut self, now: f64) {
        let Some(ex) = self.live() else { return };
        {
            let mut st = self.cx.st.borrow_mut();
            st.set_now(now);
            st.frame_wanted = false;
            st.observers_due = false;
        }
        self.call_export(ex.frame, &[Value::Number(now.floor())], "animation frame");
    }

    /// A CSS transition or animation started or ended on `node`. `name` is the property or
    /// the `@keyframes` name; `elapsed` is in seconds.
    pub fn animation_event(&mut self, node: NodeId, kind: &str, name: &str, elapsed: f64) {
        let Some(ex) = self.live() else { return };
        if !self.cx.st.borrow().page.document().is_valid(node) {
            return;
        }
        let t = wrap(&mut self.rt, &self.cx, node);
        let k = self.rt.string(kind);
        self.keep(k);
        let n = self.rt.string(name);
        self.keep(n);
        self.call_export(ex.anim, &[t, k, n, Value::Number(elapsed)], "animation event");
        self.release();
    }

    /// A message from another document arrived (see `page_frame_msgs.rs`): rebuilt here and
    /// dispatched with the sender's origin and where the sender is as seen from here: `up`
    /// documents above this one, or (`up` 0) down through the frame elements of `path`, the
    /// first of them in this document.
    pub(crate) fn frame_message(&mut self, msg: natives_worker::Message, origin: &str, up: u8, path: &[NodeId]) {
        let Some(ex) = self.live() else { return };
        let chan = natives_clone::ports::port_chan(self.port_key());
        // (the modules it carries were parked for the sender's channel)
        msg.rebind(chan);
        let mut wakes = Vec::new();
        let (r, landed) = natives_clone::ports::receive(&mut self.rt, &self.cx, msg, Some(chan), &mut wakes);
        let (ok, v) = match r {
            Ok(v) => (true, v),
            Err(_) => (false, Value::Null),
        };
        self.keep(v);
        let o = self.rt.string(origin);
        self.keep(o);
        let ids: Vec<Value> = landed.into_iter().map(|i| Value::Number(i as f64)).collect();
        let l = self.rt.array(&ids);
        self.keep(l);
        let mut way = Vec::with_capacity(path.len());
        if let Some(&first) = path.first() {
            let el = wrap(&mut self.rt, &self.cx, first);
            way.push(self.keep(el));
            way.extend(path[1..].iter().map(|&n| Value::Number(n as f64)));
        }
        let p = self.rt.array(&way);
        self.keep(p);
        self.call_export(ex.message, &[Value::Bool(ok), v, o, Value::Number(up as f64), p, l], "message listener");
        self.release();
        self.port_wake(wakes);
    }

    /// Something happened on one of the page's WebSockets.
    pub fn socket_event(&mut self, id: u32, event: &crate::page::SocketEvent) {
        use crate::page::SocketEvent as E;
        let Some(ex) = self.live() else { return };
        let mut args = vec![Value::Number(id as f64)];
        match event {
            E::Open { protocol } => {
                let p = self.rt.string(protocol);
                args.extend([Value::Number(0.0), self.keep(p)]);
            }
            E::Text(text) => {
                let t = self.rt.string(text);
                args.extend([Value::Number(1.0), self.keep(t)]);
            }
            E::Binary(data) => {
                let b = self.rt.array_buffer(data);
                args.extend([Value::Number(2.0), self.keep(b)]);
            }
            E::Closed { code, reason, clean } => {
                let r = self.rt.string(reason);
                args.extend([Value::Number(3.0), self.keep(r), Value::Number(*code as f64), Value::Bool(*clean)]);
            }
        }
        self.call_export(ex.socket, &args, "socket listener");
        self.release();
    }

    /// Script animations (`Element.animate`) that reached their end.
    pub fn animations_finished(&mut self, ids: &[u32]) {
        let Some(ex) = self.live() else { return };
        let vals: Vec<Value> = ids.iter().map(|&i| Value::Number(i as f64)).collect();
        let list = self.rt.array(&vals);
        self.keep(list);
        self.call_export(ex.anim_done, &[list], "animation finish");
        self.release();
    }

    /// A request made by script finished. `None` = it failed; script is never told why.
    pub fn fetch_done(&mut self, id: u32, result: Option<&crate::page::FetchResult>) {
        let Some(ex) = self.live() else { return };
        let idv = Value::Number(id as f64);
        match result {
            Some(r) => {
                let url = self.rt.string(&r.url);
                self.keep(url);
                let mut flat = Vec::with_capacity(r.headers.len() * 2);
                for (k, v) in &r.headers {
                    let kv = self.rt.string(k);
                    flat.push(self.keep(kv));
                    let vv = self.rt.string(v);
                    flat.push(self.keep(vv));
                }
                let headers = self.rt.array(&flat);
                self.keep(headers);
                let charset = r.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-type")).and_then(|(_, v)| {
                    let low = v.to_ascii_lowercase();
                    low.find("charset=").map(|p| low[p + 8..].trim_matches(|c: char| c == '"' || c == '\'' || c == ' ').split(';').next().unwrap_or("").to_string())
                });
                // the bytes go to script as they are; text is decoded there only if it is asked for
                let body = self.rt.array_buffer(&r.body);
                self.keep(body);
                let charset = match charset {
                    Some(c) => {
                        let v = self.rt.string(&c);
                        self.keep(v)
                    }
                    None => Value::Null,
                };
                let args = [idv, Value::Bool(true), Value::Number(r.status as f64), url, headers, body, charset];
                self.call_export(ex.fetched, &args, "request callback");
            }
            None => {
                self.call_export(ex.fetched, &[idv, Value::Bool(false)], "request callback");
            }
        }
        self.release();
    }

    /// Earliest deadline of a pending timer, in the page's clock.
    pub fn next_timer(&self) -> Option<f64> {
        self.cx.st.borrow().timers.iter().map(|t| t.due).fold(None, |m, d| Some(m.map_or(d, |m: f64| m.min(d))))
    }

    /// Run every timer that is due at `now`. Returns how many fired.
    pub fn run_timers(&mut self, now: f64) -> usize {
        let Some(ex) = self.live() else { return 0 };
        let mut due: Vec<(f64, u32)> = {
            let mut st = self.cx.st.borrow_mut();
            st.set_now(now);
            st.timers.iter().filter(|t| t.due <= now).map(|t| (t.due, t.id)).collect()
        };
        due.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal).then(a.1.cmp(&b.1)));
        due.truncate(500);
        let mut fired = 0;
        for (_, id) in due {
            if self.stop_requested() {
                self.mark_stopped();
                break;
            }
            // a worker's `close()` in an earlier callback ends the batch
            if self.cx.st.borrow().worker.as_ref().is_some_and(|w| w.closing) {
                break;
            }
            // a timer may have been cleared by an earlier callback in this batch
            let live = {
                let mut st = self.cx.st.borrow_mut();
                match st.timers.iter().position(|t| t.id == id) {
                    Some(i) => {
                        match st.timers[i].interval {
                            Some(every) => st.timers[i].due = now + every,
                            None => {
                                st.timers.swap_remove(i);
                            }
                        }
                        true
                    }
                    None => false,
                }
            };
            if live {
                self.call_export(ex.timer, &[Value::Number(id as f64)], "timer");
                fired += 1;
            }
        }
        fired
    }

    pub fn heap_bytes(&self) -> usize {
        self.rt.heap_bytes()
    }

    /// A worker's engine: link and run the module graph rooted at `url` (its script, every
    /// module of the graph registered with `add_module`). An error reaches the owner.
    pub fn run_worker_module(&mut self, url: &str) {
        let Some(ex) = self.live() else { return };
        self.new_entry();
        let r = self.rt.run_module(url).map_err(|e| self.fuel_error(e));
        if let Err(e) = &r {
            self.report(url, e);
            if !self.stopped {
                let msg = if e.name.is_empty() { e.message.clone() } else { format!("{}: {}", e.name, e.message) };
                let m = self.rt.string(&msg);
                self.keep(m);
                let file = self.rt.string(url);
                self.keep(file);
                let at = [m, file, Value::Number(e.line as f64), Value::Number(e.column as f64)];
                self.new_entry();
                let _ = self.rt.call(ex.uncaught, Value::Undefined, &at);
                self.release();
            }
        }
        self.drain_jobs();
    }

    /// A worker's engine: a message from its owner (`None`: one that could not be carried).
    /// A message that cannot be rebuilt here fires `messageerror`.
    pub fn worker_inbox(&mut self, data: crate::worker::CloneData) {
        // (a message for one of its MessagePorts)
        if data.port != 0 {
            self.port_arrive(data);
            return;
        }
        let Some(ex) = self.live() else { return };
        let mut wakes = Vec::new();
        let (v, ports) = self.port_receive(data, None, &mut wakes);
        let args = match v {
            Some(v) => [Value::Number(0.0), v, ports],
            None => [Value::Number(1.0), Value::Undefined, ports],
        };
        self.call_export(ex.inbox, &args, "message listener");
        self.release();
        self.port_wake(wakes);
    }

    /// A page's engine: something happened to its worker `id` (see `page_workers.rs`).
    pub fn worker_event(&mut self, id: u32, event: crate::page::workers::OwnerEvent) {
        use crate::page::workers::OwnerEvent as E;
        let Some(ex) = self.live() else { return };
        let mut args = vec![Value::Number(id as f64)];
        let mut wakes = Vec::new();
        match event {
            E::Message(data) => {
                let (v, ports) = self.port_receive(data, None, &mut wakes);
                match v {
                    Some(v) => args.extend([Value::Number(0.0), v, ports]),
                    None => args.extend([Value::Number(1.0), Value::Undefined, ports]),
                }
            }
            E::Error(e) => {
                let m = self.rt.string(&e.message);
                let m = self.keep(m);
                let f = self.rt.string(&e.filename);
                let f = self.keep(f);
                args.extend([Value::Number(2.0), m, f, Value::Number(e.lineno as f64), Value::Number(e.colno as f64)]);
            }
            E::Failed(reason) => {
                let r = self.rt.string(&reason);
                args.extend([Value::Number(3.0), self.keep(r)]);
            }
        }
        self.call_export(ex.worker_ev, &args, "worker listener");
        self.release();
        self.port_wake(wakes);
    }

    /// True once a stop handle stopped this engine, also when that happened while no
    /// script was running (`stopped` only knows once script was entered).
    pub fn check_stop(&mut self) -> bool {
        if self.stop_requested() {
            self.mark_stopped();
        }
        self.stopped
    }

    /// Where script time went since the last call: (function, milliseconds), most expensive
    /// first. Empty unless profiling is on (`INVIS_PROFILE`).
    pub fn take_profile(&mut self) -> Vec<(String, f64)> {
        self.rt.take_profile().into_iter().map(|r| (r.what, r.ms)).collect()
    }
}
