//! Native primitives of a dedicated worker's global (`js/60_worker.js`): talking to the
//! owner, closing, and `importScripts` through the embedder's `WorkerEnv`.

use super::natives::{arg, def, Cx, NRes, Native};
// (for the page and the scope: `natives_clone` itself is private to the binding)
pub(crate) use super::natives_clone::{purge_worker, Channel};
/// What crosses between engines (`crate::worker::CloneData` for the embedder).
pub use super::natives_clone::ports::Message;
pub(crate) use super::natives_clone::ports::{carried_ids, lost_closes, Carried, MAX_PORTS};
use crate::worker::{WorkerEnv, WorkerError};
use invisium_js::{Runtime, Value};
use std::collections::VecDeque;
use std::rc::Rc;

/// Messages (and errors) waiting for the other side, per worker and direction.
pub(crate) const MAX_QUEUED: usize = 100_000;
/// Bytes of the messages waiting for the other side, per worker and direction; beyond it
/// `postMessage` throws `QuotaExceededError` before anything is detached.
pub(crate) const MAX_FLIGHT_BYTES: usize = 256 << 20;
/// The longest text of an error passed to the owner.
const MAX_ERROR_TEXT: usize = 4096;

/// A message on its way (it unparks its modules when dropped).
pub(crate) type Outgoing = Message;

/// What a worker's engine keeps beside the script heap.
pub(crate) struct WorkerSide {
    pub env: Option<Box<dyn WorkerEnv>>,
    /// The worker's id (`WorkerRequest::id`).
    pub id: u32,
    pub name: String,
    pub origin: String,
    pub module: bool,
    /// `postMessage` to the owner, in order, not handed out yet.
    pub posts: VecDeque<Outgoing>,
    /// Bytes of `posts`.
    pub post_bytes: usize,
    /// Uncaught errors for the owner's `error` event.
    pub errors: Vec<WorkerError>,
    /// `close()` was called: nothing more runs once the current task is over.
    pub closing: bool,
    /// The owning page is shown (its tab in front, its window visible): animation frames run.
    pub shown: bool,
    /// Script told when the page is shown again (`workerHooks`).
    pub resume: Value,
}

impl WorkerSide {
    pub fn new(env: Box<dyn WorkerEnv>, id: u32, name: String, origin: String, module: bool) -> WorkerSide {
        WorkerSide { env: Some(env), id, name, origin, module, posts: VecDeque::new(), post_bytes: 0, errors: Vec::new(), closing: false, shown: true, resume: Value::Undefined }
    }

    /// Drops every message not handed out yet (and the modules parked for them).
    pub fn drop_posts(&mut self) {
        self.posts.clear();
        self.post_bytes = 0;
    }
}

fn with_side<R>(cx: &Cx, f: impl FnOnce(&mut WorkerSide) -> R) -> Option<R> {
    cx.st.borrow_mut().worker.as_mut().map(|w| f(w))
}

fn refusal(rt: &mut Runtime, name: &str, text: &str) -> Value {
    let a = rt.string(name);
    let b = rt.string(text);
    rt.array(&[a, b])
}

/// `postOut(value, transfer, tok, transferBytes)`: a message to the owner. Null, or
/// [exception name, text] to throw. The room left is checked before the value is cloned, so
/// a refused message detaches nothing.
fn n_post_out(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let tok = rt.to_number(arg(args, 2)) as u32;
    let tbytes = rt.to_number(arg(args, 3));
    let tbytes = if tbytes.is_finite() && tbytes > 0.0 { tbytes as usize } else { 0 };
    let Some((id, queued, bytes)) = with_side(cx, |w| (w.id, w.posts.len(), w.post_bytes)) else { return Ok(Value::Null) };
    let room = MAX_FLIGHT_BYTES.saturating_sub(bytes);
    if queued >= MAX_QUEUED || tbytes > room {
        let text = format!("Failed to execute 'postMessage': the messages waiting for the owner would hold more than {MAX_FLIGHT_BYTES} bytes or {MAX_QUEUED} messages.");
        return Ok(refusal(rt, "QuotaExceededError", &text));
    }
    let chan = Channel { worker: id, to_worker: false };
    // (what is transferred is added to the clone after its size limit was checked)
    match super::natives_clone::clone_out(rt, cx, arg(args, 0), arg(args, 1), tok, chan, room - tbytes, 0) {
        Ok(data) => {
            with_side(cx, |w| {
                w.post_bytes += data.byte_size();
                w.posts.push_back(data);
            });
            Ok(Value::Null)
        }
        Err((name, text)) => Ok(refusal(rt, name, &text)),
    }
}

/// `workerClose()`: `self.close()`.
fn n_worker_close(_rt: &mut Runtime, cx: &Cx, _args: &[Value]) -> NRes {
    with_side(cx, |w| w.closing = true);
    Ok(Value::Undefined)
}

fn clip(mut s: String) -> String {
    if s.len() > MAX_ERROR_TEXT {
        let mut at = MAX_ERROR_TEXT;
        while !s.is_char_boundary(at) {
            at -= 1;
        }
        s.truncate(at);
    }
    s
}

/// `workerError(message, filename, lineno, colno)`: an error nobody in the worker handled.
fn n_worker_error(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let message = clip(rt.to_string_lossy(arg(args, 0)));
    let filename = clip(rt.to_string_lossy(arg(args, 1)));
    let line = rt.to_number(arg(args, 2));
    let col = rt.to_number(arg(args, 3));
    let n = |x: f64| if x.is_finite() && x >= 0.0 { x.min(u32::MAX as f64) as u32 } else { 0 };
    let e = WorkerError { message, filename, lineno: n(line), colno: n(col) };
    with_side(cx, |w| {
        if w.errors.len() < MAX_QUEUED {
            w.errors.push(e);
        }
    });
    Ok(Value::Undefined)
}

/// `importScript(url)`: [true, source] or [false, reason], answered by the embedder while
/// the worker waits.
fn n_import_script(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let url = rt.to_string_lossy(arg(args, 0));
    // the embedder is not called with the shared state borrowed
    let env = with_side(cx, |w| w.env.take()).flatten();
    let r = match env {
        Some(mut env) => {
            let r = env.import_script(&url);
            with_side(cx, |w| w.env = Some(env));
            r
        }
        None => Err("scripts cannot be imported here".to_string()),
    };
    let (ok, text) = match r {
        Ok(s) => (true, s),
        Err(e) => (false, e),
    };
    let t = rt.string(&text);
    Ok(rt.array(&[Value::Bool(ok), t]))
}

/// `workerShown()`: whether the owning page is shown (animation frames run only then).
fn n_worker_shown(_rt: &mut Runtime, cx: &Cx, _args: &[Value]) -> NRes {
    Ok(Value::Bool(with_side(cx, |w| w.shown).unwrap_or(true)))
}

/// `workerHooks(resume)`: the script function called when the page is shown again.
fn n_worker_hooks(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let f = arg(args, 0);
    rt.root(f);
    with_side(cx, |w| w.resume = f);
    Ok(Value::Undefined)
}

/// `workerInfo()`: [name, origin, module].
fn n_worker_info(rt: &mut Runtime, cx: &Cx, _args: &[Value]) -> NRes {
    let (name, origin, module) = with_side(cx, |w| (w.name.clone(), w.origin.clone(), w.module)).unwrap_or_default();
    let n = rt.string(&name);
    let o = rt.string(&origin);
    Ok(rt.array(&[n, o, Value::Bool(module)]))
}

pub(crate) fn install(rt: &mut Runtime, n: Value, cx: &Rc<Cx>) {
    let table: &[(&str, u32, Native)] = &[
        ("postOut", 4, n_post_out),
        ("workerClose", 0, n_worker_close),
        ("workerError", 4, n_worker_error),
        ("importScript", 1, n_import_script),
        ("workerInfo", 0, n_worker_info),
        ("workerShown", 0, n_worker_shown),
        ("workerHooks", 1, n_worker_hooks),
    ];
    for &(name, arity, f) in table {
        def(rt, n, cx, name, arity, f);
    }
}
