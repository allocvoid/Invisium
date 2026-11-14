//! The tab's router for MessagePort messages between its engines: the documents of the tab
//! (on this thread) and their dedicated workers (on threads of their own).
//!
//! Every message that carries a port passes through this thread (a worker talks only to its
//! owner, and documents live here), so the router sees each port move and keeps where it is
//! now. A port's partner it has not seen yet is where the port came from (a channel is made
//! in one engine, and anything leaving a worker passes here). Messages for a port go where it
//! is: into a document's engine, or out to a worker with the owner's other posts (and so
//! inside the per-worker bounds). When an engine ends, its ports are released and their
//! partners hear a close; when a close has been routed, the closed end is forgotten.
//!
//! A message an engine sends back because its port had already left (`hops` > 0) while the
//! router still has the port there is parked until the router learns where the port went
//! (the message that carries it is still on its way here), then routed again.

use super::{TabWorkers, WorkerId};
use crate::page::Page;
use crate::script::natives_worker::{carried_ids, lost_closes, Carried, Message};
use std::collections::HashMap;

/// Where a port is: in the engine of the document with this port key, or in a worker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Loc {
    Doc(u32),
    Worker(WorkerId),
}

/// Ports one tab keeps track of.
pub(crate) const MAX_ROUTES: usize = 65_536;
/// Messages waiting to be routed, and parked messages (each bound).
const MAX_PENDING: usize = 4096;
/// Rounds of routing per call (closes may cause more closes).
const ROUNDS: usize = 4;
/// Entangled ports in a document from which the router asks it to collect garbage first.
const PRESSURE: usize = 512;

#[derive(Default)]
pub(crate) struct Router {
    at: HashMap<u64, Loc>,
    /// Closes of released ports (and anything else to route on the next turn), with where
    /// they come from.
    pending: Vec<(Loc, Message)>,
    /// Closes with a known destination (to, from): for ports the router could not track.
    direct: Vec<(Loc, Loc, Message)>,
    /// Sent-back messages waiting for their port's new place, by port.
    parked: HashMap<u64, Vec<(Loc, Message)>>,
    parked_n: usize,
    /// The cap was hit and ports were closed for it (for tests).
    refused: usize,
}

fn partner(id: u64) -> u64 {
    id ^ 1
}

impl Router {
    /// `msg` goes from `from` to `to`: so do the ports it carries.
    fn note(&mut self, msg: &Message, to: Loc, from: Loc) {
        let mut ids = Vec::new();
        msg.carried_ids(&mut ids);
        self.note_ids(ids, to, from);
    }

    fn note_ids(&mut self, ids: Vec<u64>, to: Loc, from: Loc) {
        for id in ids {
            let need = usize::from(!self.at.contains_key(&id)) + usize::from(!self.at.contains_key(&partner(id)));
            if self.at.len() + need > MAX_ROUTES {
                // not tracked: both ends are closed at once, so script on either side can tell
                self.refused += 1;
                let other = self.at.get(&partner(id)).copied().unwrap_or(from);
                self.push_direct(to, from, Message::closing(id));
                self.push_direct(other, to, Message::closing(partner(id)));
                continue;
            }
            if self.at.insert(id, to) != Some(to) {
                self.unpark(id);
            }
            self.at.entry(partner(id)).or_insert(from);
        }
    }

    fn push_direct(&mut self, to: Loc, from: Loc, m: Message) {
        if self.direct.len() < MAX_PENDING {
            self.direct.push((to, from, m));
        }
    }

    fn pend(&mut self, from: Loc, m: Message) {
        if self.pending.len() < MAX_PENDING {
            self.pending.push((from, m));
        }
    }

    /// The port moved on: what waited for that is routed again.
    fn unpark(&mut self, id: u64) {
        if let Some(list) = self.parked.remove(&id) {
            self.parked_n -= list.len();
            self.pending.extend(list);
        }
    }

    /// False if there is no room (the message is dropped).
    fn park(&mut self, from: Loc, m: Message) -> Result<(), Message> {
        if self.parked_n >= MAX_PENDING {
            return Err(m);
        }
        self.parked_n += 1;
        self.parked.entry(m.port).or_default().push((from, m));
        Ok(())
    }

    /// Port `id` is closed (its close was routed) or released: forgotten.
    fn release(&mut self, id: u64) {
        self.at.remove(&id);
        if let Some(list) = self.parked.remove(&id) {
            self.parked_n -= list.len();
        }
    }

    /// Engine `loc` is over: its ports are released, their partners told.
    fn forget(&mut self, loc: Loc) {
        let ids: Vec<u64> = self.at.iter().filter(|(_, l)| **l == loc).map(|(k, _)| *k).collect();
        for id in &ids {
            self.release(*id);
        }
        for id in ids {
            if self.at.contains_key(&partner(id)) {
                self.pend(loc, Message::closing(partner(id)));
            }
        }
    }
}

impl Page {
    fn with_router<R>(&self, f: impl FnOnce(&mut Router) -> R) -> Option<R> {
        self.with_tab(|t: &mut TabWorkers| f(&mut t.ports))
    }

    /// This document's port key (None while its engine is lent out or before it exists).
    pub(crate) fn doc_port_key(&self) -> Option<u32> {
        self.script.as_ref().map(|e| e.port_key())
    }

    /// `msg` is on its way from `from` to `to`.
    pub(crate) fn port_note(&self, msg: &Message, to: Loc, from: Loc) {
        self.with_router(|r| r.note(msg, to, from));
    }

    /// The ports of a message from the document with port key `from` land in this one.
    pub(crate) fn frame_ports_landing(&self, from: u32, ports: &[Carried]) {
        let Some(k) = self.doc_port_key() else { return };
        let mut ids = Vec::new();
        carried_ids(ports, &mut ids);
        if !ids.is_empty() {
            self.with_router(|r| r.note_ids(ids, Loc::Doc(k), Loc::Doc(from)));
        }
    }

    /// The ports of a message to another document that nobody takes: their partners hear a
    /// close.
    pub(crate) fn frame_ports_lost(&self, from: u32, ports: Vec<Carried>) {
        if ports.is_empty() {
            return;
        }
        let mut ids = Vec::new();
        carried_ids(&ports, &mut ids);
        let closes = lost_closes(&ports);
        self.with_router(|r| {
            // (their partners stayed where the message came from, unless the router knows better)
            for id in ids {
                if r.at.len() < MAX_ROUTES {
                    r.at.entry(partner(id)).or_insert(Loc::Doc(from));
                }
            }
            for c in closes {
                r.pend(Loc::Doc(from), c);
            }
        });
    }

    /// Engine `loc` of this tab is over.
    pub(crate) fn port_forget(&self, loc: Loc) {
        self.with_router(|r| r.forget(loc));
    }

    /// Ports the tab's router knows, and how many it had to close for its cap (for tests).
    #[cfg(test)]
    pub(crate) fn routed_ports(&self) -> (usize, usize) {
        self.with_router(|r| (r.at.len(), r.refused)).unwrap_or((0, 0))
    }

    /// The document of this tab whose engine has port key `key`.
    fn doc_by_key(&mut self, key: u32) -> Option<&mut Page> {
        if self.doc_port_key() == Some(key) {
            return Some(self);
        }
        self.frames.values_mut().find_map(|f| f.page.doc_by_key(key))
    }

    /// A message nobody can take: the partners of the ports it carries hear a close.
    pub(crate) fn port_orphan(&self, from: Loc, msg: Message) {
        let closes = msg.orphan_closes();
        self.with_router(|r| {
            for c in closes {
                r.pend(from, c);
            }
        });
    }

    /// The tab's document: passes on what its documents left for ports elsewhere, and the
    /// closes of released ports. True if script ran.
    pub(crate) fn route_ports(&mut self) -> bool {
        if self.frame_depth != 0 {
            return false;
        }
        // documents holding many entangled ports collect garbage first (dropped ports close)
        self.for_each_page(&mut |p| {
            if p.script.as_ref().is_some_and(|e| e.port_count() >= PRESSURE) {
                p.script(|e| e.port_pressure());
            }
        });
        let mut ran = false;
        for _ in 0..ROUNDS {
            let (mut batch, direct) = self.with_router(|r| (std::mem::take(&mut r.pending), std::mem::take(&mut r.direct))).unwrap_or_default();
            self.for_each_page(&mut |p| {
                if let Some(e) = p.script.as_mut() {
                    let k = e.port_key();
                    batch.extend(e.take_port_out().into_iter().map(|m| (Loc::Doc(k), m)));
                }
            });
            if batch.is_empty() && direct.is_empty() {
                break;
            }
            for (to, from, m) in direct {
                ran |= self.port_deliver(to, from, m);
            }
            for (from, m) in batch {
                ran |= self.route_port(from, m);
            }
        }
        ran
    }

    /// Passes a message for a port on to where the port is. True if script ran.
    pub(crate) fn route_port(&mut self, from: Loc, msg: Message) -> bool {
        let dest = self.with_router(|r| r.at.get(&msg.port).copied()).flatten();
        // sent back by the engine the router still has the port in: it is on its way here
        if msg.hops > 0 && dest == Some(from) {
            let refused = self.with_router(|r| r.park(from, msg)).and_then(|r| r.err());
            if let Some(m) = refused {
                self.port_orphan(from, m);
            }
            return false;
        }
        let closed = msg.close.then(|| partner(msg.port));
        let ran = match dest {
            Some(to) => self.port_deliver(to, from, msg),
            None => {
                self.port_orphan(from, msg);
                false
            }
        };
        // the sender of a close is closed: nothing goes to it any more
        if let Some(id) = closed {
            self.with_router(|r| r.release(id));
        }
        ran
    }

    /// Hands `msg` to engine `to`. True if script ran.
    fn port_deliver(&mut self, to: Loc, from: Loc, msg: Message) -> bool {
        self.port_note(&msg, to, from);
        match to {
            Loc::Doc(k) => match self.doc_by_key(k) {
                Some(p) => p.script(|e| e.port_arrive(msg)).is_some(),
                None => {
                    self.port_orphan(from, msg);
                    false
                }
            },
            Loc::Worker(w) => {
                let refused = match self.worker_owner(w) {
                    Some(p) => p.worker_forward(w, msg),
                    None => Some(msg),
                };
                if let Some(m) = refused {
                    self.port_orphan(from, m);
                }
                false
            }
        }
    }
}
