//! The conventional indented tree dump of the HTML parsing tests (the html5lib format without
//! the `| ` prefix): two spaces per level, `<tag>` for HTML elements, `<svg tag>` / `<math tag>`
//! for foreign ones with the standard's spelling, attributes one per line sorted by name,
//! `"text"`, `<!-- data -->`, `<!DOCTYPE html>`, and `content` for a template's contents.

use super::foreign;
use super::{parse, parse_fragment_ns};
use crate::atom::Atom;
use crate::dom::{Document, NodeData, NodeId, DOCUMENT_NODE, NO_NODE, NS_HTML, NS_MATHML, NS_SVG};

fn line(out: &mut String, depth: usize, s: &str) {
    for _ in 0..depth {
        out.push_str("  ");
    }
    out.push_str(s);
    out.push('\n');
}

/// Dump `node` and its subtree at `depth`. Iterative (parsed trees can be deep).
pub fn dump_node(doc: &Document, node: NodeId, depth: usize, out: &mut String) {
    // (node, depth); `content` lines are pushed as (NO_NODE, depth) markers before the content
    let mut stack: Vec<(NodeId, usize, NodeId)> = vec![(node, depth, NO_NODE)];
    while let Some((n, d, content_of)) = stack.pop() {
        if n == NO_NODE {
            line(out, d, "content");
            let c = doc.template_content(content_of);
            let kids: Vec<NodeId> = doc.children(c).collect();
            for &k in kids.iter().rev() {
                stack.push((k, d + 1, NO_NODE));
            }
            continue;
        }
        match &doc.node(n).data {
            NodeData::Document => {}
            NodeData::Doctype => line(out, d, "<!DOCTYPE html>"),
            NodeData::Comment(t) => line(out, d, &format!("<!-- {} -->", t)),
            NodeData::Text(t) => line(out, d, &format!("\"{}\"", t)),
            NodeData::Element(e) => {
                let name = foreign::element_name(e.ns, e.tag.as_str());
                let head = match e.ns {
                    NS_SVG => format!("<svg {}>", name),
                    NS_MATHML => format!("<math {}>", name),
                    _ => format!("<{}>", name),
                };
                line(out, d, &head);
                // namespaced attributes the conventional way: `xlink href`, `xml lang`, `xmlns xlink`
                let shown = |name: &str| match foreign::foreign_attr(name) {
                    Some((p, local)) if e.ns != NS_HTML => format!("{} {}", p.unwrap_or("xmlns"), local),
                    _ => foreign::attr_name(e.ns, name).to_owned(),
                };
                let mut attrs: Vec<(String, &str)> = e.attrs.iter().map(|at| (shown(at.name.as_str()), &*at.value)).collect();
                attrs.sort();
                for (k, v) in attrs {
                    line(out, d + 1, &format!("{}=\"{}\"", k, v));
                }
            }
        }
        let child_depth = if n == DOCUMENT_NODE { d } else { d + 1 };
        let kids: Vec<NodeId> = doc.children(n).collect();
        for &k in kids.iter().rev() {
            stack.push((k, child_depth, NO_NODE));
        }
        if doc.ns(n) == NS_HTML && doc.template_content(n) != NO_NODE && doc.is_element(n) {
            stack.push((NO_NODE, child_depth, n));
        }
    }
}

/// The dump of a whole parsed document (scripting off).
pub fn doc_dump(src: &str) -> String {
    doc_dump_with(src, false)
}

pub fn doc_dump_with(src: &str, scripting: bool) -> String {
    let doc = parse(src, scripting);
    let mut s = String::new();
    dump_node(&doc, DOCUMENT_NODE, 0, &mut s);
    s
}

/// The dump of the fragment parsed for a context element `ctx` (`svg path` / `math mi` for
/// foreign contexts).
pub fn frag_dump(ctx: &str, src: &str) -> String {
    let (ns, tag) = match ctx.split_once(' ') {
        Some(("svg", t)) => (NS_SVG, t),
        Some(("math", t)) => (NS_MATHML, t),
        _ => (NS_HTML, ctx),
    };
    let mut doc = Document::new();
    let nodes = parse_fragment_ns(&mut doc, Atom::lower(tag), ns, src, false);
    let mut s = String::new();
    for n in nodes {
        dump_node(&doc, n, 0, &mut s);
    }
    s
}

/// Join expected lines (each given without the trailing newline).
pub fn lines(ls: &[&str]) -> String {
    let mut s = String::new();
    for l in ls {
        s.push_str(l);
        s.push('\n');
    }
    s
}
