//! Event-handler attributes (`onclick`, `onmouseover`, `<body onload>` ...) run in the script
//! engine, which a document without a `<script>` element never started: its handlers were
//! dead. The parsed document is looked at once, at its first script turn (`pump`); if an
//! element carries such an attribute, the engine starts there, so the document's lifecycle
//! (`load`) and every later event reach the handlers. A document with neither scripts nor
//! handlers starts no engine.

use super::*;

impl Page {
    /// Start the script engine for the document's handler attributes, once. Returns true if
    /// the engine is running.
    pub(crate) fn boot_for_handler_attrs(&mut self) -> bool {
        self.scan_key_attrs();
        if self.script.is_some() {
            return true;
        }
        if !self.cfg.scripting {
            return false;
        }
        if !self.inner.attrs_looked {
            self.inner.attrs_looked = true;
            let (mut any, mut keys) = (false, false);
            for n in 0..self.doc.nodes.len() as NodeId {
                let Some(e) = self.doc.element(n) else { continue };
                for a in &e.attrs {
                    let name = a.name.as_str();
                    any |= is_handler_name(name);
                    keys |= name == "onkeydown" || name == "onkeypress";
                }
            }
            self.inner.attr_handlers |= any;
            self.inner.keys_cancel |= keys;
        }
        self.boot_for_attrs();
        self.script.is_some()
    }
}

impl Page {
    /// `onkeydown` / `onkeypress` on elements parsed since the last look: the page may cancel
    /// keys (`keys_may_cancel`), whether its engine started for them or for a `<script>`.
    fn scan_key_attrs(&mut self) {
        let end = self.doc.nodes.len();
        if self.inner.keys_cancel || self.inner.keys_scanned >= end {
            self.inner.keys_scanned = self.inner.keys_scanned.max(end);
            return;
        }
        for n in self.inner.keys_scanned..end {
            let Some(e) = self.doc.element(n as NodeId) else { continue };
            if e.attrs.iter().any(|a| matches!(a.name.as_str(), "onkeydown" | "onkeypress")) {
                self.inner.keys_cancel = true;
                break;
            }
        }
        self.inner.keys_scanned = end;
    }
}

/// `on` followed by an event name (letters only): `onclick`, not `on` or `on-off`.
fn is_handler_name(name: &str) -> bool {
    name.len() > 2 && name.starts_with("on") && name.bytes().skip(2).all(|b| b.is_ascii_lowercase())
}
