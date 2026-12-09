//! Messages between the documents of a tab: `postMessage` to `parent`, `top`, a frame's
//! `contentWindow` or a message's `source`.
//!
//! Every document has a script engine of its own and nothing is shared between them. A message
//! is cloned out of the sender's engine (`script/natives_frames.rs`, the structured clone the
//! workers use too) into plain data, waits in the sender's `outbox`, and is carried one
//! document at a time by the documents' `pump`s: up through the document that embeds each one,
//! down through the frame elements of a route. Its receiver rebuilds it and dispatches the
//! `message` event in a task of its own (its `pump`), never while the sender waits.
//!
//! The rules (each has a test in `script/tests_frames.rs`):
//! - the receiver must be of the target origin: `*`, `/` (the sender's own origin) or an exact
//!   origin; an opaque origin is the same as no other document's. Otherwise the message is
//!   dropped without a word;
//! - `event.origin` is the sender's origin as this side knows it (`Page::origin`), `null` for
//!   an opaque one; the sender has no say in it;
//! - messages waiting anywhere in the tab are charged to the document that sent them (at most
//!   `MAX_OUT` messages and `MAX_OUT_BYTES` bytes) and to the tab (`MAX_TAB_MSGS`,
//!   `MAX_TAB_BYTES`) until they are delivered or dropped, wherever they wait; beyond that a
//!   sender's messages are dropped and it gets one console warning;
//! - a message whose frame is gone (or whose sender's frame is gone) is dropped; the
//!   MessagePorts it carried close;
//! - the browser's own (`invis:`) documents and web documents never exchange messages.
//!
//! A frame's sandbox flags (`XDoc::sandbox`) are those of its element joined with those of the
//! document it is in: a sandboxed document cannot make a less restricted frame.

use super::{Page, UrlJoin};
use crate::dom::NodeId;
use crate::script::natives_worker::Message;
use std::cell::Cell;
use std::rc::Rc;

/// Messages, and bytes, one document's sent messages may hold while they wait.
pub(crate) const MAX_OUT: usize = 4096;
pub(crate) const MAX_OUT_BYTES: usize = 64 << 20;
/// The same for every document of a tab together.
pub(crate) const MAX_TAB_MSGS: usize = 16_384;
pub(crate) const MAX_TAB_BYTES: usize = 128 << 20;
/// The address of a frame that shows nothing.
pub(crate) const BLANK: &str = "about:blank";
/// Frame elements a route may pass (frames nest at most a few deep).
pub(crate) const MAX_ROUTE: usize = 8;
pub(crate) const FLOOD_WARNING: &str =
    "postMessage: too many messages are waiting for other documents; messages from this document are being dropped.";

/// Sandbox flags: what a sandboxed frame is still allowed (`allow-*`).
pub(crate) const SB_SCRIPTS: u16 = 1;
pub(crate) const SB_SAME_ORIGIN: u16 = 1 << 1;
pub(crate) const SB_FORMS: u16 = 1 << 2;
pub(crate) const SB_POPUPS: u16 = 1 << 3;
pub(crate) const SB_TOP_NAVIGATION: u16 = 1 << 4;
pub(crate) const SB_DOWNLOADS: u16 = 1 << 5;
const SB_NAMES: [(&str, u16); 14] = [
    ("allow-scripts", SB_SCRIPTS),
    ("allow-same-origin", SB_SAME_ORIGIN),
    ("allow-forms", SB_FORMS),
    ("allow-popups", SB_POPUPS),
    ("allow-top-navigation", SB_TOP_NAVIGATION),
    ("allow-downloads", SB_DOWNLOADS),
    ("allow-modals", 1 << 6),
    ("allow-top-navigation-by-user-activation", 1 << 7),
    ("allow-popups-to-escape-sandbox", 1 << 8),
    ("allow-pointer-lock", 1 << 9),
    ("allow-orientation-lock", 1 << 10),
    ("allow-presentation", 1 << 11),
    ("allow-storage-access-by-user-activation", 1 << 12),
    ("allow-top-navigation-to-custom-protocols", 1 << 13),
];

/// The flags a `sandbox` attribute allows.
pub(crate) fn parse_sandbox(attr: &str) -> u16 {
    attr.split_ascii_whitespace().fold(0, |f, t| f | SB_NAMES.iter().find(|(n, _)| t.eq_ignore_ascii_case(n)).map_or(0, |(_, b)| *b))
}

/// A frame's effective flags: its parent document's and its element's together (`None`: not
/// sandboxed).
pub(crate) fn sandbox_join(parent: Option<u16>, own: Option<u16>) -> Option<u16> {
    match (parent, own) {
        (Some(a), Some(b)) => Some(a & b),
        (a, b) => a.or(b),
    }
}

pub(crate) fn sandbox_allows(flags: Option<u16>, bit: u16) -> bool {
    flags.map_or(true, |f| f & bit != 0)
}

/// Where a message goes.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Dest {
    /// The document this many levels above the sender (1: the parent).
    Up(u8),
    /// Down through these frame elements: the first in the sender's document, the next in the
    /// document shown in it, and so on.
    Down(Vec<NodeId>),
}

/// Whom a message is for.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Target {
    /// `*`: any document.
    Any,
    /// A document of exactly this origin.
    Origin(String),
    /// Nobody (`/` from an opaque origin, or an address whose origin is opaque).
    Never,
}

/// Messages and bytes waiting, counted for a sender or for a whole tab.
#[derive(Clone, Default)]
pub(crate) struct Tally {
    n: Rc<Cell<usize>>,
    bytes: Rc<Cell<usize>>,
}

impl Tally {
    /// Bytes one more message may hold, or `None` if no more may wait.
    fn room(&self, max_n: usize, max_bytes: usize) -> Option<usize> {
        (self.n.get() < max_n && self.bytes.get() < max_bytes).then(|| max_bytes - self.bytes.get())
    }

    #[cfg(test)]
    pub(crate) fn held(&self) -> (usize, usize) {
        (self.n.get(), self.bytes.get())
    }
}

/// What a waiting message holds of its sender's and its tab's tallies, given back when it is
/// delivered or dropped, wherever it waits by then.
pub(crate) struct Charge {
    size: usize,
    tallies: [Tally; 2],
}

impl Charge {
    fn new(size: usize, tallies: [Tally; 2]) -> Charge {
        for t in &tallies {
            t.n.set(t.n.get() + 1);
            t.bytes.set(t.bytes.get() + size);
        }
        Charge { size, tallies }
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        for t in &self.tallies {
            t.n.set(t.n.get().saturating_sub(1));
            t.bytes.set(t.bytes.get().saturating_sub(self.size));
        }
    }
}

pub(crate) struct FrameMsg {
    pub dest: Dest,
    /// Levels it went down so far, and the frame elements it came up through (the one in the
    /// document it is at now first): the receiver's way back to the sender.
    pub down: u8,
    pub up_path: Vec<NodeId>,
    pub msg: Message,
    /// The sender's origin, and the receiver it is meant for.
    pub origin: String,
    pub target: Target,
    /// The sender's port key (its MessagePorts' way home), and whether it is one of the
    /// browser's own documents.
    pub from: u32,
    pub internal: bool,
    /// Set when it is queued (`queue_out`).
    pub charge: Option<Charge>,
}

/// A document's side of messaging, and what it inherited from the document that made it.
#[derive(Default)]
pub(crate) struct XDoc {
    /// What this document sent and is still waiting somewhere in the tab.
    pub sent: Tally,
    /// The flood warning was given.
    pub warned: bool,
    /// The origin of a blank or inline (`srcdoc`) document: its creator's.
    pub inherited: Option<String>,
    /// A blank or inline document made by one of the browser's own documents.
    pub internal: bool,
    /// The effective sandbox flags (`None`: not sandboxed).
    pub sandbox: Option<u16>,
    /// The origins of the documents above this one, nearest first.
    pub above: Vec<String>,
    /// A navigation of another document's window was ignored (said once).
    pub nav_told: bool,
    /// Bytes of `data:` addresses held for this document's frames while they are asked for,
    /// and for this document's own `data:` address.
    pub data_held: std::collections::HashMap<NodeId, super::frames::DataCharge>,
    pub data_charge: Option<super::frames::DataCharge>,
    /// A blank, inline or `data:` document: no response said where it came from, so it is in
    /// the address space of the document that embeds it (`Page::set_served_local`).
    pub inherits_space: bool,
    /// This document's referrer policy words (`page_referrer.rs`).
    pub referrer: super::referrer::RefState,
    /// The framed document that asked for the new tab this page's last action returned.
    pub opener: Option<super::frames::FrameOpener>,
}

/// True for an address that names the blank document (`about:blank`, with any query or
/// fragment).
pub(crate) fn is_about_blank(url: &str) -> bool {
    let u = url.trim();
    u.get(..6).is_some_and(|s| s.eq_ignore_ascii_case("about:")) && u.get(6..11) == Some("blank") && matches!(u.as_bytes().get(11), None | Some(b'?' | b'#'))
}

/// The `targetOrigin` argument of `postMessage`: `*`, `/` (the sender's origin, `own`), or an
/// absolute address whose origin it is. `None` if it is none of these (a `SyntaxError`).
pub(crate) fn parse_target(join: &UrlJoin, target: &str, own: &str) -> Option<Target> {
    match target {
        "*" => return Some(Target::Any),
        "/" => return Some(if own == "null" { Target::Never } else { Target::Origin(own.to_string()) }),
        _ => {}
    }
    let scheme_ok = target.split_once(':').is_some_and(|(s, _)| {
        s.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    });
    if !scheme_ok || target.trim() != target {
        return None;
    }
    let o = super::frames::origin_of(join, target);
    // (an address of a scheme without hosts has an opaque origin: valid, but nobody's)
    Some(if o == "null" { Target::Never } else { Target::Origin(o) })
}

impl Page {
    /// One of the browser's own documents (or a blank one such a document made).
    pub(crate) fn is_internal(&self) -> bool {
        self.url.get(..6).is_some_and(|s| s.eq_ignore_ascii_case("invis:")) || self.xdoc.internal
    }

    /// Bytes one more message of this document may hold while it waits (its own share and the
    /// tab's), or `None` if it may not send one now.
    pub(crate) fn msg_room(&self) -> Option<usize> {
        let own = self.xdoc.sent.room(MAX_OUT, MAX_OUT_BYTES)?;
        let tab = self.blob.share.msgs.room(MAX_TAB_MSGS, MAX_TAB_BYTES)?;
        Some(own.min(tab))
    }

    /// Queue a message this document sent, charged to it and to the tab. False if there was no
    /// room: it is dropped (its ports close), and the caller says so once (`flood_warned`).
    pub(crate) fn queue_out(&mut self, mut m: FrameMsg) -> bool {
        let size = m.msg.byte_size();
        if self.msg_room().map_or(true, |r| size > r) {
            self.drop_msg(m);
            return false;
        }
        m.charge = Some(Charge::new(size, [self.xdoc.sent.clone(), self.blob.share.msgs.clone()]));
        self.outbox.push(m);
        true
    }

    /// True the first time a message of this document was dropped for room.
    pub(crate) fn flood_warned(&mut self) -> bool {
        !std::mem::replace(&mut self.xdoc.warned, true)
    }

    /// A message passing through this document: it stays charged to its sender.
    fn relay_out(&mut self, m: FrameMsg) {
        self.outbox.push(m);
    }

    /// A message nobody will receive: the MessagePorts it carries close.
    pub(crate) fn drop_msg(&self, m: FrameMsg) {
        let FrameMsg { mut msg, from, .. } = m;
        self.frame_ports_lost(from, msg.take_carried());
    }

    /// Drop every message waiting in this document and in the documents framed in it (they
    /// are going away).
    pub(crate) fn discard_outboxes(&mut self) {
        for m in std::mem::take(&mut self.outbox) {
            self.drop_msg(m);
        }
        for f in self.frames.values_mut() {
            f.page.discard_outboxes();
        }
    }

    /// Messages wait in this document for the next `pump` of it or of its embedder.
    pub(crate) fn messages_waiting(&self) -> bool {
        !self.outbox.is_empty()
    }

    /// The messages in this document's outbox for documents below it go one level down; those
    /// for documents above stay for the embedding document (a tab's own document drops them:
    /// there is nobody above it). Returns true if a document's scripts ran.
    pub(crate) fn route_down(&mut self) -> bool {
        if self.outbox.is_empty() {
            return false;
        }
        let all = std::mem::take(&mut self.outbox);
        let mut ran = false;
        for m in all {
            match m.dest {
                Dest::Up(_) if self.frame_depth == 0 => self.drop_msg(m),
                Dest::Up(_) => self.outbox.push(m),
                Dest::Down(_) => ran |= self.send_down(m),
            }
        }
        ran
    }

    fn send_down(&mut self, mut m: FrameMsg) -> bool {
        let Dest::Down(path) = &mut m.dest else { return false };
        if path.is_empty() || !self.frames.contains_key(&path[0]) || !self.doc.is_connected(path[0]) {
            self.drop_msg(m);
            return false;
        }
        let n = path.remove(0);
        let last = path.is_empty();
        m.down = m.down.saturating_add(1);
        // a document without scripting is never pumped: nothing passes through it
        if !last && !self.frames.get(&n).is_some_and(|f| f.page.cfg.scripting) {
            self.drop_msg(m);
            return false;
        }
        let Some(f) = self.frames.get_mut(&n) else {
            self.drop_msg(m);
            return false;
        };
        if last {
            f.page.deliver(m)
        } else {
            f.page.relay_out(m);
            false
        }
    }

    /// The messages the document in frame `n` sent upwards go one level up: to this document,
    /// or on towards the documents above it. Returns true if this document's scripts ran.
    pub(crate) fn take_from_frame(&mut self, n: NodeId) -> bool {
        let up = match self.frames.get_mut(&n) {
            Some(f) => f.page.take_up(),
            None => return false,
        };
        let mut ran = false;
        for mut m in up {
            let Dest::Up(k) = m.dest else {
                self.drop_msg(m);
                continue;
            };
            if m.up_path.len() >= MAX_ROUTE {
                self.drop_msg(m);
                continue;
            }
            m.up_path.insert(0, n);
            if k <= 1 {
                ran |= self.deliver(m);
            } else if self.frame_depth == 0 {
                self.drop_msg(m);
            } else {
                m.dest = Dest::Up(k - 1);
                self.relay_out(m);
            }
        }
        ran
    }

    fn take_up(&mut self) -> Vec<FrameMsg> {
        if !self.outbox.iter().any(|m| matches!(m.dest, Dest::Up(_))) {
            return Vec::new();
        }
        let (up, keep): (Vec<FrameMsg>, Vec<FrameMsg>) = std::mem::take(&mut self.outbox).into_iter().partition(|m| matches!(m.dest, Dest::Up(_)));
        self.outbox = keep;
        up
    }

    /// Hand a message to this document's scripts if it is meant for this document.
    fn deliver(&mut self, m: FrameMsg) -> bool {
        let mine = self.origin();
        let meant = match &m.target {
            Target::Any => true,
            Target::Origin(o) => mine != "null" && *o == mine,
            Target::Never => false,
        };
        // the browser's own documents and web content never talk
        let walled = m.internal != self.is_internal();
        if !meant || walled || self.script.is_none() {
            self.drop_msg(m);
            return false;
        }
        self.frame_ports_landing(m.from, m.msg.ports());
        let FrameMsg { msg, origin, down, up_path, .. } = m;
        let up = if up_path.is_empty() { down.max(1) } else { 0 };
        self.script(|e| e.frame_message(msg, &origin, up, &up_path));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_addresses() {
        for u in ["about:blank", "ABOUT:blank", " about:blank ", "about:blank#x", "about:blank?y"] {
            assert!(is_about_blank(u), "{u}");
        }
        for u in ["about:blankish", "about:BLANK", "about:srcdoc", "about:", "https://a.test/about:blank", ""] {
            assert!(!is_about_blank(u), "{u}");
        }
    }
}
