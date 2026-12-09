//! One process-wide byte budget for picture decoding.
//!
//! Every decode reserves its worst-case peak (worked out from the header before any pixel is
//! allocated) and waits while the reservations in flight would pass the budget. A picture
//! larger than the whole budget still runs, but only alone. Waiters are served oldest first,
//! with a bounded number of younger (fitting) waiters allowed to pass the oldest, so small
//! pictures keep moving while a large one waits and the large one is never starved forever.
//! A reservation is released by the `Permit`'s `Drop`, so errors and panics release it too.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};

/// Bytes all picture decodes in the process may hold at once.
pub const DECODE_BUDGET_BYTES: u64 = 512 << 20;

/// How many younger waiters may pass the oldest waiter before only the oldest may start.
const MAX_BYPASS: u32 = 32;

struct State {
    in_flight: u64,
    high_water: u64,
    /// Waiting decodes, oldest first: (ticket, bytes wanted).
    queue: VecDeque<(u64, u64)>,
    next_ticket: u64,
    /// Admissions that passed the current oldest waiter.
    bypass: u32,
}

/// A byte budget shared by decoding threads. `global()` is the one the decoder uses.
pub struct DecodeGate {
    budget: u64,
    state: Mutex<State>,
    cv: Condvar,
}

/// A reservation; released when dropped.
pub struct Permit<'a> {
    gate: &'a DecodeGate,
    bytes: u64,
}

impl DecodeGate {
    pub fn new(budget: u64) -> Self {
        DecodeGate {
            budget,
            state: Mutex::new(State { in_flight: 0, high_water: 0, queue: VecDeque::new(), next_ticket: 0, bypass: 0 }),
            cv: Condvar::new(),
        }
    }

    /// The process-wide gate (`DECODE_BUDGET_BYTES`).
    pub fn global() -> &'static DecodeGate {
        static G: OnceLock<DecodeGate> = OnceLock::new();
        G.get_or_init(|| DecodeGate::new(DECODE_BUDGET_BYTES))
    }

    pub fn budget(&self) -> u64 {
        self.budget
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // nothing panics while the lock is held; recover anyway rather than spread a panic
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn fits(&self, s: &State, bytes: u64) -> bool {
        s.in_flight == 0 || s.in_flight.saturating_add(bytes) <= self.budget
    }

    /// Reserve `bytes`, waiting until they fit (or until nothing else runs, for a picture
    /// larger than the whole budget).
    pub fn acquire(&self, bytes: u64) -> Permit<'_> {
        let mut s = self.lock();
        if s.queue.is_empty() && self.fits(&s, bytes) {
            Self::admit(&mut s, bytes);
            return Permit { gate: self, bytes };
        }
        let ticket = s.next_ticket;
        s.next_ticket += 1;
        s.queue.push_back((ticket, bytes));
        loop {
            let head = s.queue.front().map(|q| q.0) == Some(ticket);
            if self.fits(&s, bytes) && (head || s.bypass < MAX_BYPASS) {
                if head {
                    s.bypass = 0;
                } else {
                    s.bypass += 1;
                }
                s.queue.retain(|q| q.0 != ticket);
                Self::admit(&mut s, bytes);
                drop(s);
                // the oldest waiter may have changed: let the others look again
                self.cv.notify_all();
                return Permit { gate: self, bytes };
            }
            s = self.cv.wait(s).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn admit(s: &mut State, bytes: u64) {
        s.in_flight = s.in_flight.saturating_add(bytes);
        s.high_water = s.high_water.max(s.in_flight);
    }

    /// Bytes reserved right now.
    pub fn in_flight(&self) -> u64 {
        self.lock().in_flight
    }

    /// The most bytes ever reserved at once.
    pub fn high_water(&self) -> u64 {
        self.lock().high_water
    }

    /// Decodes waiting for room.
    pub fn waiting(&self) -> usize {
        self.lock().queue.len()
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let mut s = self.gate.lock();
        s.in_flight = s.in_flight.saturating_sub(self.bytes);
        drop(s);
        self.gate.cv.notify_all();
    }
}
