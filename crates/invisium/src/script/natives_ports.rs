//! MessagePorts whose two ends may live in different engines (a document, a framed document,
//! a worker), and the message every engine sends to another.
//!
//! A `MessageChannel` whose ports never leave their engine stays in script (`js/47_misc.js`).
//! The moment one of its ports is transferred, the pair gets ids (`portPair`; the partner of
//! `id` is `id ^ 1`) and every end still here a slot in this engine's `PortTable`. A slot keeps
//! the messages that arrived for its port as `Message`s, not yet rebuilt, until script starts
//! the port and takes them (`portTake`); a transferred port takes its slot's queue along
//! (`Carried`), so what was posted before it started arrives in order wherever it lands.
//!
//! Messages between engines travel the existing page/worker path: a worker's go out with its
//! own posts to the owner, a document's wait in `out` for the tab's router
//! (`page_ports.rs`), which knows where each port went and passes messages on. A message for
//! a port that left this engine is sent back out (`hops` bounds the round trips); closing an
//! end sends the other a close.

use super::super::natives::{arg, def, Cx, NRes, Native};
use super::super::natives_worker::{MAX_FLIGHT_BYTES, MAX_QUEUED};
use super::{clone_out, rebind, refusal, unpark, Channel, Host, CLONE_LIMIT};
use invisium_js::{CloneData, JsError, Runtime, Value};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Entangled ports one document or worker may hold.
pub(crate) const MAX_PORTS: usize = 1024;
/// How often a message may be sent back out because its port had moved on.
const MAX_HOPS: u8 = 8;
/// Ports remembered as moved away (for sending their late messages on).
const MAX_GONE: usize = 4096;
/// Messages one `portTake` rebuilds (one: a listener may transfer the port, and what is
/// not rebuilt yet then travels along).
const TAKE_BATCH: usize = 1;

static NEXT_PORT: AtomicU64 = AtomicU64::new(2);
/// Engine keys: above the worker ids, so a key's channel is nobody else's.
static NEXT_KEY: AtomicU32 = AtomicU32::new(0x8000_0000);

/// The other end of port `id`.
pub(crate) fn partner(id: u64) -> u64 {
    id ^ 1
}

/// The channel modules travel on to engine `key`'s ports.
pub(crate) fn port_chan(key: u32) -> Channel {
    Channel { worker: key, to_worker: true }
}

/// A message on its way to another engine: to its global (`port` 0: a worker's owner or a
/// worker) or to one of its MessagePorts. Plain `Send` data.
pub struct Message {
    pub(crate) port: u64,
    /// The sender closed its end (no data).
    pub(crate) close: bool,
    data: Option<CloneData>,
    ports: Vec<Carried>,
    /// Modules parked for it (unparked when it is dropped).
    keys: Vec<u128>,
    pub(crate) hops: u8,
    size: usize,
}

/// A port a message carries, with what arrived for it and was not taken yet.
pub(crate) struct Carried {
    pub id: u64,
    pub queue: Vec<Message>,
}

/// The ids of the ports in `list`, also of those inside their queues.
pub(crate) fn carried_ids(list: &[Carried], out: &mut Vec<u64>) {
    for c in list {
        out.push(c.id);
        for m in &c.queue {
            m.carried_ids(out);
        }
    }
}

/// Closes for the partners of the ports in `list` (they are dropped undelivered).
pub(crate) fn lost_closes(list: &[Carried]) -> Vec<Message> {
    let mut ids = Vec::new();
    carried_ids(list, &mut ids);
    ids.into_iter().map(|id| Message::closing(partner(id))).collect()
}

impl Message {
    pub(crate) fn new(port: u64, data: CloneData, ports: Vec<Carried>, keys: Vec<u128>) -> Message {
        let carried: usize = ports.iter().map(|c| 16 + c.queue.iter().map(|m| m.size).sum::<usize>()).sum();
        let size = data.byte_size() + 64 + carried;
        Message { port, close: false, data: Some(data), ports, keys, hops: 0, size }
    }

    /// Port `port`'s other end was closed.
    pub(crate) fn closing(port: u64) -> Message {
        Message { port, close: true, data: None, ports: Vec::new(), keys: Vec::new(), hops: 0, size: 64 }
    }

    /// Approximate bytes it holds (the ports it carries and their queues included).
    pub fn byte_size(&self) -> usize {
        self.size
    }

    /// The ids of the ports it carries, also inside their queues.
    pub(crate) fn carried_ids(&self, out: &mut Vec<u64>) {
        carried_ids(&self.ports, out);
    }

    /// Closes for the other ends of every port it carries (it is dropped undelivered).
    pub(crate) fn orphan_closes(&self) -> Vec<Message> {
        lost_closes(&self.ports)
    }

    fn take_data(&mut self) -> Option<CloneData> {
        self.data.take()
    }

    fn take_ports(&mut self) -> Vec<Carried> {
        std::mem::take(&mut self.ports)
    }

    pub(crate) fn rebind(&self, chan: Channel) {
        rebind(&self.keys, chan);
    }
}

impl Drop for Message {
    fn drop(&mut self) {
        if !self.keys.is_empty() {
            unpark(&self.keys);
        }
    }
}

impl std::fmt::Debug for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Message(port {}, {} ports, {} bytes{})", self.port, self.ports.len(), self.size, if self.close { ", close" } else { "" })
    }
}

#[derive(Default)]
struct Slot {
    queue: VecDeque<Message>,
    started: bool,
}

/// What became of a message for one of this engine's ports.
pub(crate) enum Arrival {
    /// Queued; the port is started: script should take it (its id).
    Queued(Option<u64>),
    /// The port moved on: send it out again.
    Bounce(Message),
    /// Nobody here wants it.
    Dropped(Message),
}

/// One engine's entangled ports.
pub(crate) struct PortTable {
    /// This engine's key (its channel for modules in port messages).
    pub key: u32,
    slots: HashMap<u64, Slot>,
    gone: VecDeque<u64>,
    /// A document's messages for ports elsewhere, for the tab's router.
    out: Vec<Message>,
    out_bytes: usize,
    /// Messages and bytes in the slots.
    held: (usize, usize),
    hook: Value,
    /// The ports the message being rebuilt brought (only those may appear in it).
    landing: Vec<u64>,
    /// The ports of the message to another document being posted (`framePorts`).
    pub frame_ports: Vec<Carried>,
    /// Messages on channels whose ports are both here (never transferred), by handle, not
    /// rebuilt until their port takes them (`localPut`, `localTake`). Counted in `held`.
    local: HashMap<u32, Message>,
    next_local: u32,
    /// Ports held when garbage was last collected for room (`port_pressure`).
    gc_at: usize,
}

impl Default for PortTable {
    fn default() -> Self {
        PortTable {
            key: NEXT_KEY.fetch_add(1, Ordering::Relaxed),
            slots: HashMap::new(),
            gone: VecDeque::new(),
            out: Vec::new(),
            out_bytes: 0,
            held: (0, 0),
            hook: Value::Undefined,
            landing: Vec::new(),
            frame_ports: Vec::new(),
            local: HashMap::new(),
            next_local: 1,
            gc_at: 0,
        }
    }
}

impl PortTable {
    pub(crate) fn holds(&self, id: u64) -> bool {
        self.slots.contains_key(&id)
    }

    pub(crate) fn landing(&self, id: u64) -> bool {
        self.landing.contains(&id)
    }

    /// Ports held here.
    pub(crate) fn count(&self) -> usize {
        self.slots.len()
    }

    /// Messages and bytes waiting here (in slots and local queues).
    #[cfg(test)]
    pub(crate) fn held(&self) -> (usize, usize) {
        self.held
    }

    /// Room for one more message waiting here: bytes, or the refusal's text.
    fn room_here(&self) -> Result<usize, String> {
        let (n, bytes) = self.held;
        if n >= MAX_QUEUED || bytes >= MAX_FLIGHT_BYTES {
            return Err(format!("Failed to execute 'postMessage': the messages waiting for ports here would hold more than {MAX_FLIGHT_BYTES} bytes or {MAX_QUEUED} messages."));
        }
        Ok(MAX_FLIGHT_BYTES - bytes)
    }

    fn put_local(&mut self, m: Message) -> u32 {
        let h = self.next_local;
        self.next_local = self.next_local.wrapping_add(1).max(1);
        self.held.0 += 1;
        self.held.1 += m.size;
        self.local.insert(h, m);
        h
    }

    fn take_local(&mut self, h: u32) -> Option<Message> {
        let m = self.local.remove(&h)?;
        self.held.0 -= 1;
        self.held.1 = self.held.1.saturating_sub(m.size);
        Some(m)
    }

    fn adopt(&mut self, id: u64, started: bool) -> bool {
        if !self.slots.contains_key(&id) && self.slots.len() >= MAX_PORTS {
            return false;
        }
        self.slots.entry(id).or_default().started |= started;
        true
    }

    /// The ports `ids` leave with a message: their slots go along.
    pub(crate) fn detach(&mut self, ids: &[u64]) -> Vec<Carried> {
        let mut out = Vec::with_capacity(ids.len());
        for &id in ids {
            let queue: Vec<Message> = match self.slots.remove(&id) {
                Some(s) => {
                    for m in &s.queue {
                        self.held.0 -= 1;
                        self.held.1 = self.held.1.saturating_sub(m.size);
                    }
                    s.queue.into()
                }
                // (closed meanwhile: it arrives closed)
                None => vec![Message::closing(id)],
            };
            if self.gone.len() >= MAX_GONE {
                self.gone.pop_front();
            }
            self.gone.push_back(id);
            out.push(Carried { id, queue });
        }
        out
    }

    /// Ports a message brought: each gets a slot (not started) with its queue. Returns the
    /// ids that landed, and closes for the partners of those that found no room.
    fn land(&mut self, carried: Vec<Carried>) -> (Vec<u64>, Vec<Message>) {
        let (mut landed, mut closes) = (Vec::new(), Vec::new());
        for c in carried {
            if self.slots.len() >= MAX_PORTS || self.slots.contains_key(&c.id) {
                closes.push(Message::closing(partner(c.id)));
                for m in &c.queue {
                    closes.extend(m.orphan_closes());
                }
                continue;
            }
            self.gone.retain(|&g| g != c.id);
            let mut slot = Slot::default();
            for m in c.queue {
                m.rebind(port_chan(self.key));
                self.held.0 += 1;
                self.held.1 += m.size;
                slot.queue.push_back(m);
            }
            self.slots.insert(c.id, slot);
            landed.push(c.id);
        }
        (landed, closes)
    }

    /// A message for one of the ports here (or one that was here).
    pub(crate) fn enqueue(&mut self, mut msg: Message) -> Arrival {
        let id = msg.port;
        let key = self.key;
        let full = self.held.0 >= MAX_QUEUED || self.held.1.saturating_add(msg.size) > MAX_FLIGHT_BYTES;
        match self.slots.get_mut(&id) {
            Some(_) if full && !msg.close => Arrival::Dropped(msg),
            Some(s) => {
                msg.rebind(port_chan(key));
                self.held.0 += 1;
                self.held.1 += msg.size;
                let wake = s.started.then_some(id);
                s.queue.push_back(msg);
                Arrival::Queued(wake)
            }
            None if msg.hops < MAX_HOPS && self.gone.contains(&id) => {
                msg.hops += 1;
                Arrival::Bounce(msg)
            }
            None => Arrival::Dropped(msg),
        }
    }

    fn take(&mut self, id: u64) -> Option<Message> {
        let s = self.slots.get_mut(&id)?;
        let m = s.queue.pop_front()?;
        self.held.0 -= 1;
        self.held.1 = self.held.1.saturating_sub(m.size);
        if m.close {
            self.drop_slot(id);
        }
        Some(m)
    }

    fn drop_slot(&mut self, id: u64) {
        if let Some(s) = self.slots.remove(&id) {
            for m in &s.queue {
                self.held.0 -= 1;
                self.held.1 = self.held.1.saturating_sub(m.size);
            }
        }
    }

    /// Room for a message to `dest` from here: bytes, or the text of the refusal.
    fn room(&self, dest: u64, worker: Option<(usize, usize)>) -> Result<usize, String> {
        let (n, bytes) = if self.slots.contains_key(&dest) {
            self.held
        } else {
            worker.unwrap_or((self.out.len(), self.out_bytes))
        };
        if n >= MAX_QUEUED || bytes >= MAX_FLIGHT_BYTES {
            return Err(format!("Failed to execute 'postMessage': the messages waiting for this port would hold more than {MAX_FLIGHT_BYTES} bytes or {MAX_QUEUED} messages."));
        }
        Ok(MAX_FLIGHT_BYTES - bytes)
    }

    /// A document's messages for the tab's router.
    pub(crate) fn take_out(&mut self) -> Vec<Message> {
        self.out_bytes = 0;
        std::mem::take(&mut self.out)
    }

    fn push_out(&mut self, m: Message) {
        self.out_bytes += m.size;
        self.out.push(m);
    }
}

/// Sends `msg` from this engine: to a port here, or out (with a worker's posts, or to the
/// router). Ports to wake go to `wakes`.
pub(crate) fn post(cx: &Cx, msg: Message, wakes: &mut Vec<u64>) {
    let mut todo = vec![msg];
    while let Some(msg) = todo.pop() {
        let mut st = cx.st.borrow_mut();
        let st = &mut *st;
        let msg = if st.clone.ports.holds(msg.port) {
            match st.clone.ports.enqueue(msg) {
                Arrival::Queued(w) => {
                    wakes.extend(w);
                    continue;
                }
                Arrival::Bounce(m) => m,
                Arrival::Dropped(m) => {
                    todo.extend(m.orphan_closes());
                    continue;
                }
            }
        } else {
            msg
        };
        match st.worker.as_mut() {
            Some(w) => {
                w.post_bytes += msg.size;
                w.posts.push_back(msg);
            }
            None => st.clone.ports.push_out(msg),
        }
    }
}

/// A message that came in for one of this engine's ports: queued, sent on, or dropped.
pub(crate) fn arrive(cx: &Cx, msg: Message, wakes: &mut Vec<u64>) {
    let r = cx.st.borrow_mut().clone.ports.enqueue(msg);
    match r {
        Arrival::Queued(w) => wakes.extend(w),
        Arrival::Bounce(m) => {
            let mut st = cx.st.borrow_mut();
            let st = &mut *st;
            match st.worker.as_mut() {
                Some(w) => {
                    w.post_bytes += m.size;
                    w.posts.push_back(m);
                }
                None => st.clone.ports.push_out(m),
            }
        }
        Arrival::Dropped(m) => {
            for c in m.orphan_closes() {
                post(cx, c, wakes);
            }
        }
    }
}

/// Rebuilds `msg` here: lands the ports it carries (closes for those that cannot) and clones
/// its data in with `chan` as the channel modules came on (`None`: as set already). The
/// value (or why it could not be rebuilt) and the ids of the ports that landed.
pub(crate) fn receive(rt: &mut Runtime, cx: &Cx, mut msg: Message, chan: Option<Channel>, wakes: &mut Vec<u64>) -> (Result<Value, JsError>, Vec<u64>) {
    let carried = msg.take_ports();
    let (landed, closes) = cx.st.borrow_mut().clone.ports.land(carried);
    for c in closes {
        post(cx, c, wakes);
    }
    let data = msg.take_data();
    let prev = {
        let mut st = cx.st.borrow_mut();
        st.clone.ports.landing = landed.clone();
        match chan {
            Some(c) => st.clone.receiving.replace(c),
            None => st.clone.receiving,
        }
    };
    let r = match data {
        Some(d) => rt.clone_in(d, &mut Host { cx }),
        None => Ok(Value::Undefined),
    };
    let mut st = cx.st.borrow_mut();
    st.clone.ports.landing.clear();
    st.clone.receiving = prev;
    (r, landed)
}

/// Ports that came with a message from another document: each gets a slot here. Their ids.
pub(crate) fn land_carried(cx: &Cx, carried: Vec<Carried>, wakes: &mut Vec<u64>) -> Vec<u64> {
    let (landed, closes) = cx.st.borrow_mut().clone.ports.land(carried);
    for c in closes {
        post(cx, c, wakes);
    }
    landed
}

/// `framePorts(ids)`: the ports of a message to another document leave this engine; the
/// next `framePost` takes them along. False (nothing taken) if one is not here or listed twice.
fn n_frame_ports(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let list = arg(args, 0);
    let len = rt.get(list, "length").map(|l| rt.to_number(l)).unwrap_or(0.0);
    let len = if len.is_finite() { (len.max(0.0) as u32).min(MAX_PORTS as u32) } else { 0 };
    let mut ids = Vec::new();
    for i in 0..len {
        let v = rt.get_index(list, i).unwrap_or(Value::Undefined);
        let x = rt.to_number(v);
        if x.is_finite() && x >= 0.0 {
            ids.push(x as u64);
        }
    }
    let mut st = cx.st.borrow_mut();
    let t = &mut st.clone.ports;
    if ids.iter().enumerate().any(|(i, id)| !t.holds(*id) || ids[..i].contains(id)) {
        return Ok(Value::Bool(false));
    }
    let carried = t.detach(&ids);
    t.frame_ports = carried;
    Ok(Value::Bool(true))
}

/// Tells script that ports `ids` have messages to take (from inside a native).
fn wake_all(rt: &mut Runtime, cx: &Cx, ids: Vec<u64>) {
    let hook = cx.st.borrow().clone.ports.hook;
    for id in ids {
        let _ = rt.call(hook, Value::Undefined, &[Value::Number(id as f64)]);
    }
}

fn id_arg(rt: &mut Runtime, args: &[Value], i: usize) -> u64 {
    let x = rt.to_number(arg(args, i));
    if x.is_finite() && x >= 0.0 && x < 9.0e15 {
        x as u64
    } else {
        0
    }
}

/// `portPair()`: ids for a channel whose ports are about to be entangled across engines.
fn n_port_pair(rt: &mut Runtime, _cx: &Cx, _args: &[Value]) -> NRes {
    let a = NEXT_PORT.fetch_add(2, Ordering::Relaxed);
    Ok(rt.array(&[Value::Number(a as f64), Value::Number(partner(a) as f64)]))
}

/// `portAdopt(id, started)`: a slot here for port `id`. False when this engine holds too many.
fn n_port_adopt(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let id = id_arg(rt, args, 0);
    let started = rt.to_boolean(arg(args, 1));
    Ok(Value::Bool(id != 0 && cx.st.borrow_mut().clone.ports.adopt(id, started)))
}

/// `portPost(dest, value, transfer, tok, transferBytes)`: a message to port `dest` (the
/// partner of the sender, or the sender itself to put back what it held). Null, or
/// [exception name, text].
fn n_port_post(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let dest = id_arg(rt, args, 0);
    let tok = rt.to_number(arg(args, 3)) as u32;
    let tbytes = rt.to_number(arg(args, 4));
    let tbytes = if tbytes.is_finite() && tbytes > 0.0 { tbytes as usize } else { 0 };
    let (room, key) = {
        let st = cx.st.borrow();
        let worker = st.worker.as_ref().map(|w| (w.posts.len(), w.post_bytes));
        (st.clone.ports.room(dest, worker), st.clone.ports.key)
    };
    let limit = match room {
        Err(text) => return Ok(refusal(rt, "QuotaExceededError", &text)),
        Ok(r) if tbytes > r => return Ok(refusal(rt, "QuotaExceededError", &format!("Failed to execute 'postMessage': the messages waiting for this port would hold more than {MAX_FLIGHT_BYTES} bytes."))),
        Ok(r) => r - tbytes,
    };
    match clone_out(rt, cx, arg(args, 1), arg(args, 2), tok, port_chan(key), limit, dest) {
        Ok(msg) => {
            let mut wakes = Vec::new();
            post(cx, msg, &mut wakes);
            wake_all(rt, cx, wakes);
            Ok(Value::Null)
        }
        Err((name, text)) => Ok(refusal(rt, name, &text)),
    }
}

/// `portStart(id)`: the port takes messages from now on. How many wait.
fn n_port_start(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let id = id_arg(rt, args, 0);
    let mut st = cx.st.borrow_mut();
    let n = match st.clone.ports.slots.get_mut(&id) {
        Some(s) => {
            s.started = true;
            s.queue.len()
        }
        None => 0,
    };
    Ok(Value::Number(n as f64))
}

/// `portTake(id)`: up to `TAKE_BATCH` messages of port `id`, rebuilt: each [0, data, port
/// ids], [1, null, port ids] (could not be rebuilt: `messageerror`) or [2] (the other end
/// closed). A last element `true` means more wait.
fn n_port_take(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let id = id_arg(rt, args, 0);
    let key = cx.st.borrow().clone.ports.key;
    let mut entries = Vec::new();
    let mut roots = Vec::new();
    let mut wakes = Vec::new();
    for _ in 0..TAKE_BATCH {
        let Some(msg) = cx.st.borrow_mut().clone.ports.take(id) else { break };
        if msg.close {
            entries.push(rt.array(&[Value::Number(2.0)]));
            roots.push(rt.root(*entries.last().unwrap_or(&Value::Undefined)));
            break;
        }
        let (r, landed) = receive(rt, cx, msg, Some(port_chan(key)), &mut wakes);
        let ids: Vec<Value> = landed.iter().map(|&i| Value::Number(i as f64)).collect();
        let (kind, v) = match r {
            Ok(v) => (0.0, v),
            Err(_) => (1.0, Value::Null),
        };
        roots.push(rt.root(v));
        let ids = rt.array(&ids);
        let e = rt.array(&[Value::Number(kind), v, ids]);
        roots.push(rt.root(e));
        entries.push(e);
    }
    if cx.st.borrow().clone.ports.slots.get(&id).is_some_and(|s| !s.queue.is_empty()) {
        entries.push(Value::Bool(true));
    }
    let out = rt.array(&entries);
    for r in roots {
        rt.unroot(r);
    }
    // (ports here that a refused landing closed; this one's own are taken already)
    let root = rt.root(out);
    wake_all(rt, cx, wakes);
    rt.unroot(root);
    Ok(out)
}

/// `portClose(id)`: script closed its end; the other end hears of it.
fn n_port_close(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let id = id_arg(rt, args, 0);
    if id == 0 {
        return Ok(Value::Undefined);
    }
    cx.st.borrow_mut().clone.ports.drop_slot(id);
    let mut wakes = Vec::new();
    post(cx, Message::closing(partner(id)), &mut wakes);
    wake_all(rt, cx, wakes);
    Ok(Value::Undefined)
}

/// `portHooks(wake)`: the script function told that a started port has messages.
fn n_port_hooks(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let f = arg(args, 0);
    rt.root(f);
    cx.st.borrow_mut().clone.ports.hook = f;
    Ok(Value::Undefined)
}


/// [kind, value, port ids] for a message rebuilt here: 0 a message, 1 one that could not be
/// rebuilt (`messageerror`). The value and the entry are rooted in `roots`.
fn rebuilt(rt: &mut Runtime, cx: &Cx, msg: Message, roots: &mut Vec<invisium_js::RootId>, wakes: &mut Vec<u64>) -> Value {
    let key = cx.st.borrow().clone.ports.key;
    let (r, landed) = receive(rt, cx, msg, Some(port_chan(key)), wakes);
    let ids: Vec<Value> = landed.iter().map(|&i| Value::Number(i as f64)).collect();
    let (kind, v) = match r {
        Ok(v) => (0.0, v),
        Err(_) => (1.0, Value::Null),
    };
    roots.push(rt.root(v));
    let ids = rt.array(&ids);
    let e = rt.array(&[Value::Number(kind), v, ids]);
    roots.push(rt.root(e));
    e
}

/// `cloneLocal(value, transfer, tok, transferBytes)`: `structuredClone` for values the engine
/// cannot clone alone (Blobs, ImageData, MessagePorts): out and back in here. [null, value,
/// ids of the ports that landed], or [exception name, text].
fn n_clone_local(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let tok = rt.to_number(arg(args, 2)) as u32;
    let key = cx.st.borrow().clone.ports.key;
    let msg = match clone_out(rt, cx, arg(args, 0), arg(args, 1), tok, port_chan(key), CLONE_LIMIT, 0) {
        Ok(m) => m,
        Err((name, text)) => return Ok(refusal(rt, name, &text)),
    };
    let mut wakes = Vec::new();
    let mut roots = Vec::new();
    let e = rebuilt(rt, cx, msg, &mut roots, &mut wakes);
    wake_all(rt, cx, wakes);
    let kind = rt.get_index(e, 0).map(|k| rt.to_number(k)).unwrap_or(1.0);
    let out = if kind == 0.0 {
        let v = rt.get_index(e, 1).unwrap_or(Value::Undefined);
        let ids = rt.get_index(e, 2).unwrap_or(Value::Undefined);
        rt.array(&[Value::Null, v, ids])
    } else {
        refusal(rt, "DataCloneError", "The value could not be rebuilt.")
    };
    for r in roots {
        rt.unroot(r);
    }
    Ok(out)
}

/// `localPut(value, transfer, tok, transferBytes)`: a message on a channel whose ports are
/// both here, cloned now and kept outside the script heap (inside this engine's bounds) until
/// its port takes it. [null, handle], or [exception name, text].
fn n_local_put(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let tok = rt.to_number(arg(args, 2)) as u32;
    let tbytes = rt.to_number(arg(args, 3));
    let tbytes = if tbytes.is_finite() && tbytes > 0.0 { tbytes as usize } else { 0 };
    let (room, key) = {
        let st = cx.st.borrow();
        (st.clone.ports.room_here(), st.clone.ports.key)
    };
    let limit = match room {
        Err(text) => return Ok(refusal(rt, "QuotaExceededError", &text)),
        Ok(r) if tbytes > r => return Ok(refusal(rt, "QuotaExceededError", &format!("Failed to execute 'postMessage': the messages waiting for ports here would hold more than {MAX_FLIGHT_BYTES} bytes."))),
        Ok(r) => r - tbytes,
    };
    match clone_out(rt, cx, arg(args, 0), arg(args, 1), tok, port_chan(key), limit, 0) {
        Ok(msg) => {
            let h = cx.st.borrow_mut().clone.ports.put_local(msg);
            Ok(rt.array(&[Value::Null, Value::Number(h as f64)]))
        }
        Err((name, text)) => Ok(refusal(rt, name, &text)),
    }
}

fn handle_arg(rt: &mut Runtime, args: &[Value], i: usize) -> u32 {
    let x = rt.to_number(arg(args, i));
    if x.is_finite() && x >= 0.0 && x <= u32::MAX as f64 {
        x as u32
    } else {
        0
    }
}

/// `localTake(handle)`: that message, rebuilt ([kind, value, port ids] as `portTake` gives
/// them), or null if it is gone.
fn n_local_take(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let h = handle_arg(rt, args, 0);
    let Some(msg) = cx.st.borrow_mut().clone.ports.take_local(h) else { return Ok(Value::Null) };
    let mut wakes = Vec::new();
    let mut roots = Vec::new();
    let e = rebuilt(rt, cx, msg, &mut roots, &mut wakes);
    wake_all(rt, cx, wakes);
    for r in roots {
        rt.unroot(r);
    }
    Ok(e)
}

/// `localDrop(handle)`: nobody will take that message (its port was collected or closed).
fn n_local_drop(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let h = handle_arg(rt, args, 0);
    let m = cx.st.borrow_mut().clone.ports.take_local(h);
    if let Some(m) = m {
        // the ports it carried will never land: their partners hear a close
        let mut wakes = Vec::new();
        for c in m.orphan_closes() {
            post(cx, c, &mut wakes);
        }
        wake_all(rt, cx, wakes);
    }
    Ok(Value::Undefined)
}

/// `localMove(handle, id)`: a message a port held before it was entangled goes to its slot
/// (in order, ahead of what comes later).
fn n_local_move(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let h = handle_arg(rt, args, 0);
    let id = id_arg(rt, args, 1);
    let mut st = cx.st.borrow_mut();
    let t = &mut st.clone.ports;
    let Some(mut m) = t.take_local(h) else { return Ok(Value::Bool(false)) };
    m.port = id;
    match t.enqueue(m) {
        Arrival::Queued(_) => Ok(Value::Bool(true)),
        _ => Ok(Value::Bool(false)),
    }
}

pub(crate) fn install(rt: &mut Runtime, n: Value, cx: &Rc<Cx>) {
    let table: &[(&str, u32, Native)] = &[
        ("portPair", 0, n_port_pair),
        ("portAdopt", 2, n_port_adopt),
        ("portPost", 5, n_port_post),
        ("portStart", 1, n_port_start),
        ("portTake", 1, n_port_take),
        ("portClose", 1, n_port_close),
        ("portHooks", 1, n_port_hooks),
        ("cloneLocal", 4, n_clone_local),
        ("framePorts", 1, n_frame_ports),
        ("localPut", 4, n_local_put),
        ("localTake", 1, n_local_take),
        ("localDrop", 1, n_local_drop),
        ("localMove", 2, n_local_move),
    ];
    for &(name, arity, f) in table {
        def(rt, n, cx, name, arity, f);
    }
}

/// Entangled ports held from which collecting garbage is worth a try (the ports script let
/// go of are released by their finalizers), and how many more must come before the next try.
const PRESSURE_AT: usize = MAX_PORTS * 3 / 4;
const PRESSURE_STEP: usize = 64;

impl crate::script::ScriptEngine {
    /// A message for one of this engine's ports (from the tab's router, or a worker's inbox).
    pub(crate) fn port_arrive(&mut self, msg: Message) {
        let mut wakes = Vec::new();
        arrive(&self.cx, msg, &mut wakes);
        self.port_wake(wakes);
    }

    /// Script hears that ports `ids` have messages to take.
    pub(crate) fn port_wake(&mut self, ids: Vec<u64>) {
        if ids.is_empty() || self.live().is_none() {
            return;
        }
        let hook = self.cx.st.borrow().clone.ports.hook;
        for id in ids {
            self.call_export(hook, &[Value::Number(id as f64)], "message listener");
        }
    }

    /// Calls script function `f` (a hook a native registered) as a task of its own.
    pub(crate) fn call_hook(&mut self, f: Value, context: &str) {
        if f == Value::Undefined || self.live().is_none() {
            return;
        }
        self.call_export(f, &[], context);
    }

    /// Many entangled ports are held: collect garbage, so the ports script let go of are
    /// released (their finalizers close them) before the cap is reached. Called between tasks.
    pub(crate) fn port_pressure(&mut self) {
        let (n, at) = {
            let st = self.cx.st.borrow();
            (st.clone.ports.count(), st.clone.ports.gc_at)
        };
        if n < at {
            self.cx.st.borrow_mut().clone.ports.gc_at = n;
        }
        if n < PRESSURE_AT || n < at + PRESSURE_STEP || self.live().is_none() {
            return;
        }
        self.rt.gc();
        self.drain_jobs();
        let left = self.cx.st.borrow().clone.ports.count();
        self.cx.st.borrow_mut().clone.ports.gc_at = left;
    }

    /// Entangled ports this engine holds.
    pub(crate) fn port_count(&self) -> usize {
        self.cx.st.borrow().clone.ports.count()
    }

    /// A message to this engine's global, rebuilt: its value (None: it could not be rebuilt)
    /// and the ids of the ports it brought, as script values kept until `release`.
    pub(crate) fn port_receive(&mut self, msg: Message, chan: Option<Channel>, wakes: &mut Vec<u64>) -> (Option<Value>, Value) {
        self.new_entry();
        let (r, landed) = receive(&mut self.rt, &self.cx, msg, chan, wakes);
        let v = match r {
            Ok(v) => Some(self.keep(v)),
            Err(_) => None,
        };
        let ids: Vec<Value> = landed.iter().map(|&i| Value::Number(i as f64)).collect();
        let ids = self.rt.array(&ids);
        (v, self.keep(ids))
    }

    /// A document's messages for ports in other engines (for the tab's router).
    pub(crate) fn take_port_out(&mut self) -> Vec<Message> {
        self.cx.st.borrow_mut().clone.ports.take_out()
    }

    /// This engine's key (`PortTable::key`).
    pub(crate) fn port_key(&self) -> u32 {
        self.cx.st.borrow().clone.ports.key
    }

    /// Collects garbage and runs what that queued (finalizers) now (for tests).
    #[cfg(test)]
    pub(crate) fn collect_now(&mut self) {
        self.rt.gc();
        self.drain_jobs();
    }
}
