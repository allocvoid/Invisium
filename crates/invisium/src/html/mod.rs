//! HTML parser: tokenizer + tree builder.
//!
//! The tree builder (`tree.rs`) is the WHATWG tree construction algorithm: the insertion modes,
//! the stack of open elements, the list of active formatting elements, the adoption agency
//! algorithm, foster parenting, template contents and foreign content (`foreign.rs`).

pub mod entities;
mod entities_table;
pub mod foreign;
mod tok_comment;
mod tok_script;
pub(crate) mod work;
pub mod tokenizer;
mod tree;

use crate::atom::{a, Atom};
use crate::dom::{Document, NodeId, DOCUMENT_NODE, NO_NODE, NS_HTML};

/// Most elements open at once. Deeper elements are still created, but as children of the element
/// at this depth (as Chromium does at 512), so the tree's depth and the cost of the scope
/// searches stay bounded whatever the page nests.
pub(crate) const MAX_DEPTH: usize = 512;
/// Most past-the-cap element names remembered for matching their end tags.
const MAX_OVERFLOW: usize = 4096;

/// Input stream preprocessing: CR LF and lone CR become LF.
fn normalize(src: &str) -> std::borrow::Cow<'_, str> {
    if src.as_bytes().contains(&b'\r') {
        std::borrow::Cow::Owned(src.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        std::borrow::Cow::Borrowed(src)
    }
}

/// Parse an HTML document. `scripting` controls whether `<noscript>` content is live markup
/// (scripting off) or inert text (scripting on).
pub fn parse(src: &str, scripting: bool) -> Document {
    parse_impl(src, scripting, true)
}

fn parse_impl(src: &str, scripting: bool, shadow_roots: bool) -> Document {
    let src = normalize(src);
    let mut b = tree::TreeBuilder::new(&src, scripting);
    b.shadow_roots = shadow_roots;
    b.run()
}

/// Parse `src` as the content of an HTML element with tag `context` (the `innerHTML` setter).
/// The new nodes are created in `target`, detached, and returned in order.
pub fn parse_fragment(target: &mut Document, context: Atom, src: &str, scripting: bool) -> Vec<NodeId> {
    parse_fragment_ns(target, context, NS_HTML, src, scripting)
}

/// The fragment parsing algorithm for a context element `context` in namespace `ns`.
pub fn parse_fragment_ns(target: &mut Document, context: Atom, ns: u8, src: &str, scripting: bool) -> Vec<NodeId> {
    parse_fragment_uri(target, context, ns, None, src, scripting)
}

/// The fragment parsing algorithm; `uri` is the namespace URI of a context in no / an unknown
/// namespace (`NS_OTHER`, tag `/name`). Such a context is neither HTML nor an integration
/// point, so the standard's dispatcher sends tokens to the foreign-content rules: ordinary
/// start tags become (inert) elements in the context's namespace, the breakout list pops to
/// the root and gives real HTML elements, and the tokenizer starts in the data state.
pub fn parse_fragment_uri(target: &mut Document, context: Atom, ns: u8, uri: Option<&str>, src: &str, scripting: bool) -> Vec<NodeId> {
    if src.is_empty() {
        return Vec::new();
    }
    if ns == NS_HTML {
        // raw-text elements take the markup as text; RCDATA elements decode references
        if matches!(context, a::SCRIPT | a::STYLE | a::XMP | a::PLAINTEXT | a::NOEMBED | a::NOFRAMES | a::IFRAME)
            || (context == a::NOSCRIPT && scripting)
        {
            return vec![target.create_text(normalize(src).into_owned())];
        }
        if matches!(context, a::TEXTAREA | a::TITLE) {
            return vec![target.create_text(entities::decode(&normalize(src), false))];
        }
    }
    let src = normalize(src);
    let mut b = tree::TreeBuilder::new(&src, scripting);
    // `innerHTML` never attaches declarative shadow roots: the template stays a template
    let root = b.start_fragment(context, ns, uri);
    let tmp = b.run();
    if root == NO_NODE {
        return Vec::new();
    }
    let kids: Vec<NodeId> = tmp.children(root).collect();
    kids.into_iter().map(|k| target.import_subtree(&tmp, k)).collect()
}

/// Parse `src` as a whole document with scripting off and no declarative shadow roots (what
/// `DOMParser` does); the document's children (doctype, comments, `<html>`) are created in
/// `target`, detached, and returned in order.
pub fn parse_document_nodes(target: &mut Document, src: &str) -> Vec<NodeId> {
    let tmp = parse_impl(src, false, false);
    let kids: Vec<NodeId> = tmp.children(DOCUMENT_NODE).collect();
    kids.into_iter().map(|k| target.import_subtree(&tmp, k)).collect()
}

/// Debug helper: serialise a subtree as an indented outline.
pub fn dump(doc: &Document, node: NodeId, depth: usize, out: &mut String) {
    use crate::dom::NodeData;
    let pad = "  ".repeat(depth);
    match &doc.node(node).data {
        NodeData::Document => {}
        NodeData::Doctype => out.push_str("<!doctype>\n"),
        NodeData::Comment(t) => {
            out.push_str(&pad);
            out.push_str(&format!("<!-- {:?} -->\n", t));
        }
        NodeData::Text(t) => {
            out.push_str(&pad);
            out.push_str(&format!("{:?}\n", t));
        }
        NodeData::Element(e) => {
            out.push_str(&pad);
            out.push('<');
            out.push_str(e.tag.as_str());
            for at in &e.attrs {
                out.push_str(&format!(" {}={:?}", at.name, at.value));
            }
            out.push_str(">\n");
        }
    }
    let d = if matches!(doc.node(node).data, NodeData::Document) { depth } else { depth + 1 };
    let content = doc.template_content(node);
    if content != NO_NODE {
        out.push_str(&"  ".repeat(d));
        out.push_str("content\n");
        for c in doc.children(content) {
            dump(doc, c, d + 1, out);
        }
    }
    for c in doc.children(node) {
        dump(doc, c, d, out);
    }
}

#[cfg(test)]
mod tests_comments;
#[cfg(test)]
mod tests_entities;
#[cfg(test)]
pub(crate) mod testdump;
#[cfg(test)]
mod tests_foreign;
#[cfg(test)]
mod tests_adoption;
#[cfg(test)]
mod tests_tables;
#[cfg(test)]
mod tests_modes;
#[cfg(test)]
mod tests_hostile;
#[cfg(test)]
mod corpus;
#[cfg(test)]
mod corpus_body;
#[cfg(test)]
mod tests {
    use super::*;

    fn outline(src: &str) -> String {
        let doc = parse(src, false);
        let mut s = String::new();
        dump(&doc, DOCUMENT_NODE, 0, &mut s);
        s
    }

    #[test]
    fn implied_structure() {
        let s = outline("<title>Hi</title><p>One<p>Two");
        assert!(s.contains("<head>"));
        assert!(s.contains("<body>"));
        assert_eq!(s.matches("<p>").count(), 2);
        // second <p> is a sibling, not a child, of the first
        assert!(s.contains("    <p>\n      \"One\"\n    <p>\n      \"Two\""));
    }

    #[test]
    fn table_repair() {
        let s = outline("<table><tr><td>a<td>b<tr><td>c</table>x");
        assert!(s.contains("<tbody>"));
        assert_eq!(s.matches("<tr>").count(), 2);
        assert_eq!(s.matches("<td>").count(), 3);
    }

    #[test]
    fn formatting_reconstruct() {
        let s = outline("<p><b>bold<p>still bold");
        assert_eq!(s.matches("<b>").count(), 2);
    }

    #[test]
    fn lists_and_void() {
        let s = outline("<ul><li>a<li>b<br>c</ul><img src=x>");
        assert_eq!(s.matches("<li>").count(), 2);
        assert!(s.contains("<img src=\"x\">"));
    }

    #[test]
    fn svg_self_closing() {
        let s = outline("<svg viewBox='0 0 1 1'><path d='M0 0'/><path d='M1 1'/></svg><p>after");
        assert!(s.contains("    <svg viewbox=\"0 0 1 1\">\n      <path d=\"M0 0\">\n      <path d=\"M1 1\">\n    <p>"));
    }
}
