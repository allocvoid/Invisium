//! Element names that the lower-case `tag` atom cannot carry: elements in no namespace or an
//! unknown one (`createElementNS(null, 'script')`), a prefix (`svg:rect`), or a foreign name
//! written in a case the standard's tables do not give (`fooBar`). Only such elements (made
//! by script) have an entry, so ordinary elements cost nothing.
//!
//! An element in no or an unknown namespace has namespace `NS_OTHER` and the tag atom `/name`:
//! no parsed or `createElement` name can start with `/`, so everything in the engine that
//! decides behaviour by tag (scripts, images, frames, style sheets, links, forms, the UA style
//! sheet, selectors) treats it as an inert element it does not know.

use super::{Document, NodeId, NS_HTML, NS_OTHER};
use crate::atom::Atom;
use std::collections::HashMap;

pub struct ElName {
    /// The namespace URI of an `NS_OTHER` element (`None`: no namespace).
    pub uri: Option<Box<str>>,
    pub prefix: Option<Box<str>>,
    /// The local name as written.
    pub local: Box<str>,
}

#[derive(Default)]
pub struct ElementNames {
    pub map: HashMap<NodeId, ElName>,
}

impl Document {
    /// Create an element as `createElementNS` does: `ns` is the namespace kind (`NS_OTHER`
    /// with `uri` for no / unknown namespaces), `local` and `prefix` as written.
    pub fn create_element_ns(&mut self, ns: u8, uri: Option<&str>, prefix: Option<&str>, local: &str) -> NodeId {
        let tag = match ns {
            NS_OTHER => Atom::new(&format!("/{local}")),
            // an HTML element named with capitals is an unknown element of that name
            NS_HTML => Atom::new(local),
            _ => Atom::lower(local),
        };
        let n = self.create_element(tag, Vec::new());
        self.set_ns(n, ns);
        let shown = crate::html::foreign::element_name(ns, tag.as_str());
        if ns == NS_OTHER || prefix.is_some() || (ns != NS_HTML && shown != local) {
            let uri = if ns == NS_OTHER { uri.map(Into::into) } else { None };
            self.names.map.insert(n, ElName { uri, prefix: prefix.map(Into::into), local: local.into() });
        }
        n
    }

    /// `localName`: as written for script-made names, else the standard's spelling.
    pub fn local_name(&self, n: NodeId) -> &str {
        if let Some(e) = self.names.map.get(&n) {
            return &e.local;
        }
        crate::html::foreign::element_name(self.ns(n), self.tag(n).as_str())
    }

    pub fn prefix(&self, n: NodeId) -> Option<&str> {
        self.names.map.get(&n).and_then(|e| e.prefix.as_deref())
    }

    /// The qualified name (`prefix:local` or `local`).
    pub fn qualified_name(&self, n: NodeId) -> String {
        match self.prefix(n) {
            Some(p) => format!("{p}:{}", self.local_name(n)),
            None => self.local_name(n).to_owned(),
        }
    }

    /// `namespaceURI` (`None`: no namespace).
    pub fn ns_uri(&self, n: NodeId) -> Option<&str> {
        match self.ns(n) {
            NS_OTHER => self.names.map.get(&n).and_then(|e| e.uri.as_deref()),
            ns => Some(crate::html::foreign::ns_uri(ns)),
        }
    }

    /// Copy `from`'s name entry (in `src`) to `to` (in `self`): clones and imports.
    pub(crate) fn copy_name(&mut self, src: &Document, from: NodeId, to: NodeId) {
        if let Some(e) = src.names.map.get(&from) {
            let copy = ElName { uri: e.uri.clone(), prefix: e.prefix.clone(), local: e.local.clone() };
            self.names.map.insert(to, copy);
        }
    }
}
