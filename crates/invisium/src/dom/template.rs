//! `<template>` contents: each template element owns a detached document fragment that holds
//! what the parser put inside it. The fragment is not a child of the template, so selectors,
//! `getElementById`, form association, style, layout and resource loading never see it (it is
//! never connected); `template.content` returns it, cloning and serialising use it.

use super::{shadow, Document, NodeId, NO_NODE};
use std::collections::HashMap;

#[derive(Default)]
pub struct Templates {
    /// template element -> its content fragment
    pub content: HashMap<NodeId, NodeId>,
    /// content fragment -> its template element
    pub host: HashMap<NodeId, NodeId>,
}

impl Document {
    /// The content fragment of a template (`NO_NODE` when it has none yet).
    pub fn template_content(&self, template: NodeId) -> NodeId {
        if self.templates.content.is_empty() {
            return NO_NODE;
        }
        self.templates.content.get(&template).copied().unwrap_or(NO_NODE)
    }

    /// The content fragment of a template, created empty on first use.
    pub fn ensure_template_content(&mut self, template: NodeId) -> NodeId {
        let c = self.template_content(template);
        if c != NO_NODE {
            return c;
        }
        let c = self.create_element(shadow::fragment_tag(), Vec::new());
        self.templates.content.insert(template, c);
        self.templates.host.insert(c, template);
        c
    }

    /// True for a template's content fragment.
    pub fn is_template_content(&self, node: NodeId) -> bool {
        !self.templates.host.is_empty() && self.templates.host.contains_key(&node)
    }

    /// The node whose children are `node`'s contents for serialising: a template's content
    /// fragment, otherwise `node` itself.
    pub fn content_or_self(&self, node: NodeId) -> NodeId {
        match self.template_content(node) {
            NO_NODE => node,
            c => c,
        }
    }
}
