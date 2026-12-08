//! Structured clones of messages between a document and its workers (`js/49_clone.js`).
//!
//! The script engine clones every value it knows itself. Blobs, Files and compiled
//! WebAssembly modules are script-side objects it cannot see into, so script swaps them for
//! stand-in host objects (`cloneItem`) before a value is cloned; `CloneHost::write_host`
//! turns a stand-in into bytes, and `read_host` builds the object again on the other side
//! (through the script hook `cloneMake`).
//!
//! Every clone script starts is opened (`cloneOpen`) and closed (`cloneClose`) by a token:
//! its stand-ins live in slots of their own, so a clone started while another is being made
//! (a getter that posts) cannot see or clear the outer one's. Slots are reused once their
//! clone is closed (the engine keeps every host object it ever made, so their number stays
//! bounded).
//!
//! A module crosses threads as the decoded module itself (`Arc<Module>` is `Send + Sync`),
//! parked in a process-wide table under 128 random bits, bound to the channel it travels on
//! (one worker, one direction): only that channel's receiver may claim it, each channel may
//! have at most `MAX_PARKED` waiting, and a worker's entries go when it ends (`purge_worker`).

use super::natives::{arg, def, Cx, NRes, Native};
use invisium_js::{ClassId, CloneFailure, CloneHost, ErrorKind, JsError, Runtime, Value};
use ports::{Carried, Message};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

/// MessagePorts whose ends may be in different engines.
#[path = "natives_ports.rs"]
pub(crate) mod ports;

/// Tags of the host records in a `CloneData`.
const TAG_BLOB: u32 = 1;
const TAG_MODULE: u32 = 2;
/// A MessagePort the message carries (its id).
const TAG_PORT: u32 = 3;
/// The mark an ImageData leaves beside its pixels (width, height, colour space).
const TAG_IMAGEDATA: u32 = 4;
/// An ImageBitmap: width, height, origin-clean, pixels (straight-alpha RGBA8).
const TAG_BITMAP: u32 = 5;
/// An OffscreenCanvas transferred before it had a context: its width and height.
const TAG_OFFSCREEN: u32 = 6;
/// Stand-ins of all clones open at once.
const MAX_ITEMS: usize = 100_000;
/// Clones open at once (nested by getters that post).
const MAX_OPEN: usize = 64;
/// The most bytes one clone may produce, and the stand-ins of all open clones may hold.
pub(crate) const CLONE_LIMIT: usize = 512 << 20;
/// Modules waiting on one channel; the channel's oldest is dropped beyond this.
pub(crate) const MAX_PARKED: usize = 64;

/// A message's way: to worker `worker`'s scope, or from it to the document that owns it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Channel {
    pub worker: u32,
    pub to_worker: bool,
}

pub(crate) enum CloneItem {
    Blob { bytes: Vec<u8>, mime: String, file: Option<(String, f64)> },
    Module(Arc<invisium_wasm::Module>),
    Port(u64),
    ImageData { width: u32, height: u32, space: String },
    /// An ImageBitmap's pixels (shared with the bitmap until the message is written).
    Bitmap(Rc<crate::page::images::Pic>),
    Offscreen { width: f64, height: f64 },
}

/// One clone script opened.
struct Open {
    tok: u32,
    slots: Vec<usize>,
    bytes: usize,
    /// Modules parked for it (dropped again if it fails).
    parked: Vec<u128>,
    /// The MessagePorts of its transfer list (`clonePorts`), in order.
    ports: Vec<u64>,
}

/// An engine's side of cloning: the stand-ins' class, the open clones and their stand-ins,
/// and the script hook that rebuilds objects.
pub(crate) struct CloneState {
    pub class: Option<ClassId>,
    slots: Vec<Option<(u32, CloneItem)>>,
    free: Vec<usize>,
    open: Vec<Open>,
    next_tok: u32,
    /// The clone `write_host` serves now and the channel it goes on.
    current: Option<(u32, Channel)>,
    /// The channel the message being rebuilt came on (set by whoever calls `clone_in`).
    pub receiving: Option<Channel>,
    pub make: Value,
    /// This engine's MessagePorts that are entangled with other engines.
    pub ports: ports::PortTable,
}

impl Default for CloneState {
    fn default() -> Self {
        CloneState { class: None, slots: Vec::new(), free: Vec::new(), open: Vec::new(), next_tok: 1, current: None, receiving: None, make: Value::Undefined, ports: ports::PortTable::default() }
    }
}

impl CloneState {
    fn open_bytes(&self) -> usize {
        self.open.iter().map(|o| o.bytes).sum()
    }

    fn items(&self) -> usize {
        self.open.iter().map(|o| o.slots.len()).sum()
    }

    /// Closes clone `tok` and every clone opened after it (left open by an abort inside it).
    fn close(&mut self, tok: u32) {
        let Some(at) = self.open.iter().position(|o| o.tok == tok) else { return };
        for o in self.open.drain(at..) {
            for s in o.slots {
                self.slots[s] = None;
                self.free.push(s);
            }
        }
    }
}

struct Parked {
    key: u128,
    chan: Channel,
    module: Arc<invisium_wasm::Module>,
}

static PARKED: Mutex<Vec<Parked>> = Mutex::new(Vec::new());

fn parked() -> std::sync::MutexGuard<'static, Vec<Parked>> {
    PARKED.lock().unwrap_or_else(|e| e.into_inner())
}

/// A key from the system generator. The key never reaches script and a claim must also come
/// from the right channel, so if the generator fails a process-wide counter (never repeats)
/// keeps the module reachable instead.
fn random_key() -> u128 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    match super::natives_env::os_random(16) {
        Some(b) => {
            let mut k = [0u8; 16];
            k.copy_from_slice(&b[..16]);
            u128::from_le_bytes(k)
        }
        None => (1u128 << 127) | NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) as u128,
    }
}

/// Parks `m` for the receiver of `chan`; returns its key.
pub(crate) fn park(m: Arc<invisium_wasm::Module>, chan: Channel) -> u128 {
    let key = random_key();
    let mut list = parked();
    if list.iter().filter(|e| e.chan == chan).count() >= MAX_PARKED {
        if let Some(at) = list.iter().position(|e| e.chan == chan) {
            list.remove(at);
        }
    }
    list.push(Parked { key, chan, module: m });
    key
}

/// The module parked under `key`, for the receiver of `chan` only (a claim by anyone else
/// leaves it where it is).
pub(crate) fn claim(key: u128, chan: Option<Channel>) -> Result<Arc<invisium_wasm::Module>, &'static str> {
    let mut list = parked();
    let at = list.iter().position(|e| e.key == key).ok_or("the WebAssembly.Module in the message is gone")?;
    if Some(list[at].chan) != chan {
        return Err("the WebAssembly.Module in the message is not for this receiver");
    }
    Ok(list.remove(at).module)
}

/// Drops the modules parked under `keys` (their message was refused or dropped).
pub(crate) fn unpark(keys: &[u128]) {
    if !keys.is_empty() {
        parked().retain(|e| !keys.contains(&e.key));
    }
}

/// The modules parked under `keys` may now be claimed by the receiver of `chan` only (the
/// message they are in was passed on to another engine).
pub(crate) fn rebind(keys: &[u128], chan: Channel) {
    if !keys.is_empty() {
        for e in parked().iter_mut().filter(|e| keys.contains(&e.key)) {
            e.chan = chan;
        }
    }
}

/// Drops every module parked to or from worker `id` (it ended).
pub(crate) fn purge_worker(id: u32) {
    parked().retain(|e| e.chan.worker != id);
}

/// Modules parked on `chan` (for tests).
#[cfg(test)]
pub(crate) fn parked_on(chan: Channel) -> usize {
    parked().iter().filter(|e| e.chan == chan).count()
}

#[cfg(test)]
thread_local! {
    /// Blob bytes `cloneItem` copied on this thread (for tests).
    pub(crate) static COPIED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn fail(message: &str) -> JsError {
    JsError { kind: ErrorKind::Thrown, name: "DataCloneError".into(), message: message.into(), line: 0, column: 0, stack: String::new() }
}

/// `cloneOpen()`: a token for a clone script is about to make.
fn n_clone_open(rt: &mut Runtime, cx: &Cx, _args: &[Value]) -> NRes {
    if cx.st.borrow().clone.open.len() >= MAX_OPEN {
        return Err(rt.throw_error("RangeError", "too many messages are being cloned at once"));
    }
    let mut st = cx.st.borrow_mut();
    let c = &mut st.clone;
    let tok = c.next_tok;
    c.next_tok = c.next_tok.wrapping_add(1).max(1);
    c.open.push(Open { tok, slots: Vec::new(), bytes: 0, parked: Vec::new(), ports: Vec::new() });
    Ok(Value::Number(tok as f64))
}

/// `cloneClose(tok)`: the clone is over (sent, refused or thrown out of).
fn n_clone_close(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let tok = rt.to_number(arg(args, 0)) as u32;
    cx.st.borrow_mut().clone.close(tok);
    Ok(Value::Undefined)
}

/// `clonePorts(tok, ids)`: the MessagePorts of clone `tok`'s transfer list (each one of this
/// engine's entangled ports, none twice). Null, or [exception name, text].
fn n_clone_ports(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let tok = rt.to_number(arg(args, 0)) as u32;
    let list = arg(args, 1);
    let len = rt.get(list, "length").map(|l| rt.to_number(l)).unwrap_or(0.0);
    let len = if len.is_finite() { (len.max(0.0) as u32).min(ports::MAX_PORTS as u32 + 1) } else { 0 };
    let mut ids = Vec::new();
    for i in 0..len {
        let v = rt.get_index(list, i).unwrap_or(Value::Undefined);
        ids.push(rt.to_number(v));
    }
    let mut st = cx.st.borrow_mut();
    let c = &mut st.clone;
    let mut out: Vec<u64> = Vec::new();
    for x in ids {
        let id = if x.is_finite() && x >= 0.0 { x as u64 } else { 0 };
        if !c.ports.holds(id) {
            drop(st);
            return Ok(refusal(rt, "DataCloneError", "A MessagePort in the transfer list is detached or closed."));
        }
        if out.contains(&id) {
            drop(st);
            return Ok(refusal(rt, "DataCloneError", "A MessagePort appears more than once in the transfer list."));
        }
        out.push(id);
    }
    match c.open.iter_mut().find(|o| o.tok == tok) {
        Some(o) => {
            o.ports = out;
            Ok(Value::Null)
        }
        None => {
            drop(st);
            Ok(refusal(rt, "DataCloneError", "no clone is open"))
        }
    }
}

pub(crate) fn refusal(rt: &mut Runtime, name: &str, text: &str) -> Value {
    let a = rt.string(name);
    let b = rt.string(text);
    rt.array(&[a, b])
}

/// `cloneItem(tok, kind, ...)`: a stand-in, in clone `tok`, for a Blob (1: bytes, type, name
/// or null, last modified), a WebAssembly module (2: its number), a MessagePort of the
/// transfer list (3: its id), the mark of an ImageData (4: width, height, colour space), an
/// ImageBitmap (5: its id; false for one that is not origin-clean, which may not be cloned) or
/// an OffscreenCanvas being transferred (6: width, height).
fn n_clone_item(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let tok = rt.to_number(arg(args, 0)) as u32;
    let kind = rt.to_number(arg(args, 1)) as i32;
    // A Blob's bytes are refused before they are copied when their length alone breaks the
    // bound. The length comes from `byteLength` (script could make it look smaller: then the
    // check after the copy still refuses, at the cost of that one copy of its own bytes).
    // Read before the checks below, since a getter may run script.
    let pre = match kind {
        1 => match rt.get(arg(args, 2), "byteLength") {
            Ok(v) => {
                let n = rt.to_number(v);
                if n.is_finite() && n > 0.0 { n.min(usize::MAX as f64) as usize } else { 0 }
            }
            Err(_) => 0,
        },
        // (a bitmap's pixels are counted before anything is copied)
        5 => bitmap_of(rt, cx, arg(args, 2)).map_or(0, |p| p.px.len()),
        _ => 0,
    };
    if cx.st.borrow().clone.open_bytes().saturating_add(pre) > CLONE_LIMIT {
        return Err(rt.throw_error("RangeError", &format!("The value is too large to clone (over {CLONE_LIMIT} bytes).")));
    }
    {
        let st = cx.st.borrow();
        if !st.clone.open.iter().any(|o| o.tok == tok) {
            drop(st);
            return Err(rt.throw_error("TypeError", "no clone is open"));
        }
        if st.clone.items() >= MAX_ITEMS {
            drop(st);
            return Err(rt.throw_error("RangeError", "too many objects in one message"));
        }
    }
    let item = match kind {
        1 => {
            let bytes = rt.buffer_bytes(arg(args, 2)).unwrap_or_default();
            #[cfg(test)]
            COPIED.with(|c| c.set(c.get() + bytes.len()));
            let mime = rt.to_string_lossy(arg(args, 3));
            let file = match arg(args, 4) {
                Value::Null | Value::Undefined => None,
                v => {
                    let name = rt.to_string_lossy(v);
                    Some((name, rt.to_number(arg(args, 5))))
                }
            };
            CloneItem::Blob { bytes, mime, file }
        }
        3 => {
            let x = rt.to_number(arg(args, 2));
            let id = if x.is_finite() && x >= 0.0 { x as u64 } else { 0 };
            let listed = cx.st.borrow().clone.open.iter().any(|o| o.tok == tok && o.ports.contains(&id));
            if !listed {
                return Err(rt.throw_error("TypeError", "A MessagePort could not be cloned because it was not transferred."));
            }
            CloneItem::Port(id)
        }
        4 => {
            let dim = |v: f64| if v.is_finite() && v >= 0.0 { v.min(u32::MAX as f64) as u32 } else { 0 };
            let width = dim(rt.to_number(arg(args, 2)));
            let height = dim(rt.to_number(arg(args, 3)));
            let space = rt.to_string_lossy(arg(args, 4)).chars().take(32).collect();
            CloneItem::ImageData { width, height, space }
        }
        5 => match bitmap_of(rt, cx, arg(args, 2)) {
            Some(p) if !p.clean => return Ok(Value::Bool(false)),
            Some(p) => CloneItem::Bitmap(p),
            None => return Err(rt.throw_error("TypeError", "An ImageBitmap is detached and could not be cloned.")),
        },
        6 => {
            let dim = |v: f64| if v.is_finite() && v >= 0.0 { v.min(9_007_199_254_740_991.0).trunc() } else { 0.0 };
            CloneItem::Offscreen { width: dim(rt.to_number(arg(args, 2))), height: dim(rt.to_number(arg(args, 3))) }
        }
        _ => {
            let n = rt.to_number(arg(args, 2));
            let m = if n >= 0.0 && n.fract() == 0.0 { cx.wasm.borrow().modules.get(n as usize).cloned() } else { None };
            match m {
                Some(m) => CloneItem::Module(m),
                None => return Err(rt.throw_error("TypeError", "not a WebAssembly.Module")),
            }
        }
    };
    let size = match &item {
        CloneItem::Blob { bytes, mime, file } => bytes.len() + mime.len() + file.as_ref().map_or(0, |f| f.0.len()) + 32,
        CloneItem::Bitmap(p) => p.px.len() + 32,
        CloneItem::Module(_) | CloneItem::Port(_) | CloneItem::ImageData { .. } | CloneItem::Offscreen { .. } => 32,
    };
    if cx.st.borrow().clone.open_bytes().saturating_add(size) > CLONE_LIMIT {
        return Err(rt.throw_error("RangeError", &format!("The value is too large to clone (over {CLONE_LIMIT} bytes).")));
    }
    let (class, id) = {
        let mut st = cx.st.borrow_mut();
        let c = &mut st.clone;
        let slot = match c.free.pop() {
            Some(s) => s,
            None => {
                c.slots.push(None);
                c.slots.len() - 1
            }
        };
        c.slots[slot] = Some((tok, item));
        // (the clone is open: checked above, and nothing ran since)
        if let Some(o) = c.open.iter_mut().find(|o| o.tok == tok) {
            o.slots.push(slot);
            o.bytes += size;
        }
        (c.class, slot)
    };
    match class {
        Some(c) => Ok(rt.host_object(c, id as u64)),
        None => Ok(Value::Null),
    }
}

/// The pixels of ImageBitmap id `v`, if it is open.
fn bitmap_of(rt: &mut Runtime, cx: &Cx, v: Value) -> Option<Rc<crate::page::images::Pic>> {
    let id = rt.to_number(v);
    if !(id.fract() == 0.0 && id >= 1.0 && id <= u32::MAX as f64) {
        return None;
    }
    cx.st.borrow().page.img.bitmap(id as u32)
}

/// `cloneHooks(make)`: the script function that rebuilds Blobs and modules.
fn n_clone_hooks(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let f = arg(args, 0);
    rt.root(f);
    cx.st.borrow_mut().clone.make = f;
    Ok(Value::Undefined)
}

pub(crate) fn install(rt: &mut Runtime, n: Value, cx: &Rc<Cx>) {
    let class = rt.register_plain_host_class("CloneItem");
    cx.st.borrow_mut().clone.class = Some(class);
    let table: &[(&str, u32, Native)] = &[
        ("cloneOpen", 0, n_clone_open),
        ("cloneClose", 1, n_clone_close),
        ("cloneItem", 6, n_clone_item),
        ("cloneHooks", 1, n_clone_hooks),
        ("clonePorts", 2, n_clone_ports),
    ];
    for &(name, arity, f) in table {
        def(rt, n, cx, name, arity, f);
    }
    ports::install(rt, n, cx);
}

/// The engine's hook for host objects, over one engine's state.
pub(crate) struct Host<'a> {
    pub cx: &'a Cx,
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u32).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}

fn take<'b>(data: &mut &'b [u8], n: usize) -> Option<&'b [u8]> {
    if data.len() < n {
        return None;
    }
    let (a, b) = data.split_at(n);
    *data = b;
    Some(a)
}

fn take_str(data: &mut &[u8]) -> Option<String> {
    let len = u32::from_le_bytes(take(data, 4)?.try_into().ok()?) as usize;
    Some(String::from_utf8_lossy(take(data, len)?).into_owned())
}

impl CloneHost for Host<'_> {
    fn write_host(&mut self, rt: &mut Runtime, obj: Value) -> Option<(u32, Vec<u8>)> {
        let (class, id) = rt.host_id(obj)?;
        let mut st = self.cx.st.borrow_mut();
        let c = &mut st.clone;
        if c.class != Some(class) {
            return None;
        }
        // only the stand-ins of the clone being made now
        let (tok, chan) = c.current?;
        let (owner, item) = c.slots.get(usize::try_from(id).ok()?)?.as_ref()?;
        if *owner != tok {
            return None;
        }
        let module = match item {
            CloneItem::Blob { bytes, mime, file } => {
                let mut out = Vec::with_capacity(bytes.len() + mime.len() + 32);
                put_str(&mut out, mime);
                match file {
                    Some((name, modified)) => {
                        out.push(1);
                        put_str(&mut out, name);
                        out.extend_from_slice(&modified.to_le_bytes());
                    }
                    None => out.push(0),
                }
                out.extend_from_slice(bytes);
                return Some((TAG_BLOB, out));
            }
            CloneItem::Port(id) => return Some((TAG_PORT, id.to_le_bytes().to_vec())),
            CloneItem::ImageData { width, height, space } => {
                let mut out = Vec::with_capacity(12 + space.len());
                out.extend_from_slice(&width.to_le_bytes());
                out.extend_from_slice(&height.to_le_bytes());
                put_str(&mut out, space);
                return Some((TAG_IMAGEDATA, out));
            }
            CloneItem::Bitmap(p) => {
                let mut out = Vec::with_capacity(9 + p.px.len());
                out.extend_from_slice(&p.w.to_le_bytes());
                out.extend_from_slice(&p.h.to_le_bytes());
                out.push(p.clean as u8);
                out.extend_from_slice(&p.px);
                return Some((TAG_BITMAP, out));
            }
            CloneItem::Offscreen { width, height } => {
                let mut out = Vec::with_capacity(16);
                out.extend_from_slice(&width.to_le_bytes());
                out.extend_from_slice(&height.to_le_bytes());
                return Some((TAG_OFFSCREEN, out));
            }
            CloneItem::Module(m) => m.clone(),
        };
        let key = park(module, chan);
        if let Some(o) = c.open.iter_mut().find(|o| o.tok == tok) {
            o.parked.push(key);
        }
        Some((TAG_MODULE, key.to_le_bytes().to_vec()))
    }

    fn read_host(&mut self, rt: &mut Runtime, tag: u32, data: &[u8]) -> Result<Value, JsError> {
        let make = self.cx.st.borrow().clone.make;
        let args: Vec<Value> = match tag {
            TAG_BLOB => {
                let mut d = data;
                let bad = || fail("a Blob in the message is damaged");
                let mime = take_str(&mut d).ok_or_else(bad)?;
                let file = match take(&mut d, 1).ok_or_else(bad)?[0] {
                    0 => None,
                    _ => {
                        let name = take_str(&mut d).ok_or_else(bad)?;
                        let modified = f64::from_le_bytes(take(&mut d, 8).ok_or_else(bad)?.try_into().map_err(|_| bad())?);
                        Some((name, modified))
                    }
                };
                let buf = rt.array_buffer(d);
                let mime = rt.string(&mime);
                let (name, modified) = match file {
                    Some((n, m)) => (rt.string(&n), Value::Number(m)),
                    None => (Value::Null, Value::Number(0.0)),
                };
                vec![Value::Number(1.0), buf, mime, name, modified]
            }
            TAG_MODULE => {
                let key = u128::from_le_bytes(data.try_into().map_err(|_| fail("a WebAssembly.Module in the message is damaged"))?);
                let receiving = self.cx.st.borrow().clone.receiving;
                let m = claim(key, receiving).map_err(fail)?;
                let idx = {
                    let mut ws = self.cx.wasm.borrow_mut();
                    if !ws.module_room() {
                        return Err(fail("this document holds too many WebAssembly modules"));
                    }
                    ws.modules.push(m);
                    ws.modules.len() - 1
                };
                vec![Value::Number(2.0), Value::Number(idx as f64)]
            }
            TAG_PORT => {
                let id = u64::from_le_bytes(data.try_into().map_err(|_| fail("a MessagePort in the message is damaged"))?);
                // only a port this very message brought along
                if !self.cx.st.borrow().clone.ports.landing(id) {
                    return Err(fail("a MessagePort in the message did not come with it"));
                }
                vec![Value::Number(3.0), Value::Number(id as f64)]
            }
            TAG_IMAGEDATA => {
                let mut d = data;
                let bad = || fail("an ImageData in the message is damaged");
                let width = u32::from_le_bytes(take(&mut d, 4).ok_or_else(bad)?.try_into().map_err(|_| bad())?);
                let height = u32::from_le_bytes(take(&mut d, 4).ok_or_else(bad)?.try_into().map_err(|_| bad())?);
                let space = take_str(&mut d).ok_or_else(bad)?;
                let space = rt.string(&space);
                vec![Value::Number(4.0), Value::Number(width as f64), Value::Number(height as f64), space]
            }
            TAG_BITMAP => {
                let mut d = data;
                let bad = || fail("an ImageBitmap in the message is damaged");
                let w = u32::from_le_bytes(take(&mut d, 4).ok_or_else(bad)?.try_into().map_err(|_| bad())?);
                let h = u32::from_le_bytes(take(&mut d, 4).ok_or_else(bad)?.try_into().map_err(|_| bad())?);
                let clean = take(&mut d, 1).ok_or_else(bad)?[0] != 0;
                if d.len() as u64 != super::natives_canvas::px_bytes(w, h) {
                    return Err(bad());
                }
                let pic = crate::page::images::Pic { w, h, px: d.to_vec(), clean };
                let id = self.cx.st.borrow_mut().page.img.add_bitmap(pic).ok_or_else(|| fail("the receiver holds too many ImageBitmap pixels"))?;
                vec![Value::Number(5.0), Value::Number(id as f64), Value::Number(w as f64), Value::Number(h as f64)]
            }
            TAG_OFFSCREEN => {
                let bad = || fail("an OffscreenCanvas in the message is damaged");
                if data.len() != 16 {
                    return Err(bad());
                }
                let w = f64::from_le_bytes(data[0..8].try_into().map_err(|_| bad())?);
                let h = f64::from_le_bytes(data[8..16].try_into().map_err(|_| bad())?);
                vec![Value::Number(6.0), Value::Number(w), Value::Number(h)]
            }
            _ => return Err(fail("the message holds an object of an unknown kind")),
        };
        rt.call(make, Value::Undefined, &args)
    }
}

/// Why a message is not sent: the name of the exception script throws, and its text.
pub(crate) type Refusal = (&'static str, String);

/// `value` (with `transfer`, script's list of buffers, and the ports `clonePorts` listed) as
/// a message to `port` (0: the receiver's global) made under clone token `tok` for `chan`,
/// of at most `limit` bytes (`QuotaExceededError` beyond, when that is less than a clone may
/// be anyway). The modules parked for it are unparked when the message is dropped. On
/// failure nothing is detached and nothing stays parked.
pub(crate) fn clone_out(rt: &mut Runtime, cx: &Cx, value: Value, transfer: Value, tok: u32, chan: Channel, limit: usize, port: u64) -> Result<Message, Refusal> {
    let len = rt.get(transfer, "length").map(|l| rt.to_number(l)).unwrap_or(0.0);
    let len = if len.is_finite() { (len.max(0.0) as u32).min(100_000) } else { 0 };
    let list: Vec<Value> = (0..len).map(|i| rt.get_index(transfer, i).unwrap_or(Value::Undefined)).collect();
    let limit = limit.min(CLONE_LIMIT);
    let prev = {
        let mut st = cx.st.borrow_mut();
        if !st.clone.open.iter().any(|o| o.tok == tok) {
            return Err(("DataCloneError", "no clone is open".to_string()));
        }
        st.clone.current.replace((tok, chan))
    };
    rt.set_max_clone_bytes(limit);
    let r = rt.clone_out(value, &list, &mut Host { cx });
    rt.set_max_clone_bytes(CLONE_LIMIT);
    let (keys, ids) = {
        let mut st = cx.st.borrow_mut();
        st.clone.current = prev;
        st.clone.open.iter_mut().find(|o| o.tok == tok).map(|o| (std::mem::take(&mut o.parked), std::mem::take(&mut o.ports))).unwrap_or_default()
    };
    match r {
        Ok(d) => {
            // the ports leave this engine only now that the message exists
            let carried: Vec<Carried> = cx.st.borrow_mut().clone.ports.detach(&ids);
            Ok(Message::new(port, d, carried, keys))
        }
        Err(e) => {
            unpark(&keys);
            Err(match e {
                CloneFailure::NotClonable(m) if limit < CLONE_LIMIT && m.starts_with("The value is too large") => ("QuotaExceededError", format!("Failed to execute 'postMessage': the messages waiting for this worker would hold more than {} bytes.", super::natives_worker::MAX_FLIGHT_BYTES)),
                CloneFailure::NotClonable(m) => ("DataCloneError", m),
                CloneFailure::Thrown(e) => ("DataCloneError", if e.name.is_empty() { e.message } else { format!("{}: {}", e.name, e.message) }),
            })
        }
    }
}
