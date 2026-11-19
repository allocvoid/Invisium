//! HTML serialisation (`innerHTML` / `outerHTML` getters).

use crate::atom::{a, Atom};
use crate::dom::{Document, NodeData, NodeId, NO_NODE};

fn is_void(t: Atom) -> bool {
    matches!(
        t,
        a::AREA | a::BASE | a::BR | a::COL | a::EMBED | a::HR | a::IMG | a::INPUT | a::LINK | a::META | a::PARAM | a::SOURCE | a::TRACK | a::WBR
    )
}

fn is_raw_text(t: Atom) -> bool {
    matches!(t, a::SCRIPT | a::STYLE | a::XMP | a::IFRAME | a::NOEMBED | a::NOFRAMES | a::PLAINTEXT)
}

fn esc_text(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            c => out.push(c),
        }
    }
}

fn esc_attr(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            c => out.push(c),
        }
    }
}

/// An element's qualified name as scripts see it (`foreignObject`, `svg:rect`).
fn push_name(doc: &Document, n: NodeId, out: &mut String) {
    if let Some(p) = doc.prefix(n) {
        out.push_str(p);
        out.push(':');
    }
    out.push_str(doc.local_name(n));
}

fn open_tag(doc: &Document, n: NodeId, out: &mut String) {
    let Some(el) = doc.element(n) else { return };
    out.push('<');
    push_name(doc, n, out);
    for at in &el.attrs {
        out.push(' ');
        out.push_str(crate::html::foreign::attr_name(el.ns, at.name.as_str()));
        out.push_str("=\"");
        esc_attr(&at.value, out);
        out.push('"');
    }
    out.push('>');
}

/// Serialise the children of `root` (`inner`) or `root` itself. Iterative: depth is page-controlled.
pub fn serialize(doc: &Document, root: NodeId, inner: bool, scripting: bool) -> String {
    let mut out = String::new();
    // (node, entering)
    let mut stack: Vec<(NodeId, bool)> = Vec::new();
    if inner {
        let mut kids: Vec<NodeId> = doc.children(doc.content_or_self(root)).collect();
        kids.reverse();
        stack.extend(kids.into_iter().map(|k| (k, true)));
    } else {
        stack.push((root, true));
    }
    while let Some((n, entering)) = stack.pop() {
        if !entering {
            out.push_str("</");
            push_name(doc, n, &mut out);
            out.push('>');
            continue;
        }
        match &doc.node(n).data {
            NodeData::Text(t) => {
                let p = doc.parent(n);
                let ptag = if p != NO_NODE && doc.ns(p) == crate::dom::NS_HTML { doc.tag(p) } else { Atom::NONE };
                if is_raw_text(ptag) || (ptag == a::NOSCRIPT && scripting) {
                    out.push_str(t);
                } else {
                    esc_text(t, &mut out);
                }
            }
            NodeData::Comment(t) => {
                out.push_str("<!--");
                out.push_str(t);
                out.push_str("-->");
            }
            NodeData::Doctype => out.push_str("<!DOCTYPE html>"),
            NodeData::Document => {
                let mut kids: Vec<NodeId> = doc.children(n).collect();
                kids.reverse();
                stack.extend(kids.into_iter().map(|k| (k, true)));
            }
            NodeData::Element(el) => {
                open_tag(doc, n, &mut out);
                if el.ns == crate::dom::NS_HTML && is_void(el.tag) {
                    continue;
                }
                stack.push((n, false));
                // a template serialises its content
                let mut kids: Vec<NodeId> = doc.children(doc.content_or_self(n)).collect();
                kids.reverse();
                stack.extend(kids.into_iter().map(|k| (k, true)));
            }
        }
        if out.len() > 64 << 20 {
            break; // serialisation bombs
        }
    }
    out
}
