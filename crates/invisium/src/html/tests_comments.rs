//! Comment nodes from the parser: the tokenizer's comment states, where the tree builder puts
//! comments, the fragment parser, size and depth bounds.

use super::*;
use crate::dom::NodeData;

fn comments(doc: &Document) -> Vec<String> {
    doc.descendants(DOCUMENT_NODE)
        .filter_map(|n| match &doc.node(n).data {
            NodeData::Comment(t) => Some(t.clone()),
            _ => None,
        })
        .collect()
}

fn body_comments(src: &str) -> Vec<String> {
    comments(&parse(src, false))
}

fn outline(src: &str, scripting: bool) -> String {
    let doc = parse(src, scripting);
    let mut s = String::new();
    dump(&doc, DOCUMENT_NODE, 0, &mut s);
    s
}

#[test]
fn comment_states_follow_the_standard() {
    let cases: &[(&str, &[&str])] = &[
        ("<!---->", &[""]),
        ("<!-->x", &[""]),
        ("<!--->x", &[""]),
        ("<!--a-->", &["a"]),
        ("<!-- a b -->", &[" a b "]),
        ("<!--a-b-->", &["a-b"]),
        ("<!--a--b-->", &["a--b"]),
        ("<!--a---->", &["a--"]),
        ("<!--a---b-->", &["a---b"]),
        ("<!--a--!>b", &["a"]),
        ("<!--a--!-->", &["a--!"]),
        ("<!--a--!x-->", &["a--!x"]),
        ("<!--a<!--b-->", &["a<!--b"]),
        ("<!--a<!-b-->", &["a<!-b"]),
        ("<!--a<!b-->", &["a<!b"]),
        ("<!--a<<!--b-->", &["a<<!--b"]),
        ("<!--<!---->", &["<!--"]),
        ("<!--a<!--->", &["a<!-"]),
        ("<!--a\0b-->", &["a\u{FFFD}b"]),
        ("<!--\u{e9}\u{20ac}-\u{1F600}-->", &["\u{e9}\u{20ac}-\u{1F600}"]),
        // cut off by the end of the file
        ("<!--", &[""]),
        ("<!--a", &["a"]),
        ("<!--a-", &["a"]),
        ("<!--a--", &["a"]),
        ("<!--a--!", &["a"]),
        ("<!-", &["-"]),
        // bogus comments
        ("<!x>", &["x"]),
        ("<!>", &[""]),
        ("<!", &[""]),
        ("<?xml version=\"1.0\"?>", &["?xml version=\"1.0\"?"]),
        ("</ x>", &[" x"]),
        ("</3>", &["3"]),
        ("<![CDATA[x<y]]>", &["[CDATA[x<y]]"]),
        ("<!x\0y>", &["x\u{FFFD}y"]),
        ("<!x", &["x"]),
        ("</>", &[]),
    ];
    for (src, want) in cases {
        let got = body_comments(src);
        assert_eq!(got, want.iter().map(|s| s.to_string()).collect::<Vec<_>>(), "input {src:?}");
    }
}

#[test]
fn text_around_comments_and_cut_off_markup() {
    let doc = parse("<p>a<!--a--!>b<!-->c</p>x</", false);
    let p = doc.first_by_tag(DOCUMENT_NODE, a::P);
    let kinds: Vec<String> = doc
        .children(p)
        .map(|c| match &doc.node(c).data {
            NodeData::Text(t) => format!("t:{t}"),
            NodeData::Comment(t) => format!("c:{t}"),
            _ => "?".into(),
        })
        .collect();
    assert_eq!(kinds, ["t:a", "c:a", "t:b", "c:", "t:c"]);
    // `</` at the end of the file is text
    assert!(doc.text_content(doc.body()).ends_with("x</"), "{:?}", doc.text_content(doc.body()));
    // the doctype is still a doctype
    let d = parse("<!DOCTYPE html><!--x--><p>", false);
    assert!(!d.quirks);
    assert!(matches!(d.node(d.node(DOCUMENT_NODE).first_child).data, NodeData::Doctype));
}

#[test]
fn cdata_is_text_in_foreign_content_and_a_comment_in_html() {
    let s = outline("<p><![CDATA[x]]></p><svg><![CDATA[a<b]]><text><![CDATA[c]]></text></svg><math><![CDATA[m]]></math>", true);
    assert!(s.contains("<!-- \"[CDATA[x]]\" -->"), "{s}");
    assert!(s.contains("<svg>\n      \"a<b\""), "{s}");
    assert!(s.contains("<text>\n        \"c\""), "{s}");
    assert!(s.contains("<math>\n      \"m\""), "{s}");
}

#[test]
fn comments_go_where_the_standard_puts_them() {
    let src = "<!--a--><!doctype html><!--b--><html><!--c--><head><!--d--></head><!--e--><body><!--f--></body><!--g--></html><!--h-->";
    for scripting in [false, true] {
        let s = outline(src, scripting);
        assert_eq!(
            s,
            "<!-- \"a\" -->\n<!doctype>\n<!-- \"b\" -->\n<html>\n  <!-- \"c\" -->\n  <head>\n    <!-- \"d\" -->\n  <!-- \"e\" -->\n  <body>\n    <!-- \"f\" -->\n  <!-- \"g\" -->\n<!-- \"h\" -->\n",
            "scripting {scripting}"
        );
    }
    // after </body>, text and elements go back into the body; whitespace does not end "after body"
    let s = outline("<body><div>x</div></body> <!--a-->y<!--b--></html>\n<!--c-->", false);
    assert_eq!(
        s,
        // " " and "y" both go to the body and merge; the comment after </body> goes to <html>
        "<html>\n  <head>\n  <body>\n    <div>\n      \"x\"\n    \" y\"\n    <!-- \"b\" -->\n    \"\\n\"\n  <!-- \"a\" -->\n<!-- \"c\" -->\n",
        "{s}"
    );
}

#[test]
fn comments_in_tables_templates_and_pre() {
    let doc = parse("<table><!--t--><tr><!--r--><td>x<!--d--></td></tr></table>", false);
    let table = doc.first_by_tag(DOCUMENT_NODE, a::TABLE);
    let first = doc.node(table).first_child;
    assert_eq!(doc.char_data(first), Some("t"), "a comment in a table is not foster parented");
    let tr = doc.first_by_tag(DOCUMENT_NODE, a::TR);
    assert_eq!(doc.char_data(doc.node(tr).first_child), Some("r"));
    let td = doc.first_by_tag(DOCUMENT_NODE, a::TD);
    assert_eq!(doc.char_data(doc.node(td).last_child), Some("d"));

    let doc = parse("<template><!--in--><p>x</p></template>", false);
    let t = doc.first_by_tag(DOCUMENT_NODE, a::TEMPLATE);
    assert_eq!(doc.char_data(doc.node(doc.template_content(t)).first_child), Some("in"));

    // a comment between <pre> and its first newline keeps the newline
    let doc = parse("<pre><!--c-->\nx</pre><pre>\ny</pre>", false);
    let pres: Vec<NodeId> = doc.descendants(DOCUMENT_NODE).filter(|&n| doc.tag(n) == a::PRE).collect();
    assert_eq!(doc.text_content(pres[0]), "\nx");
    assert_eq!(doc.text_content(pres[1]), "y");

    // comments in <script>, <style>, <title>, <textarea> are text
    let doc = parse("<title><!--t--></title><script>a<!--b--></script><textarea><!--x--></textarea>", false);
    assert!(comments(&doc).is_empty());
    assert_eq!(doc.text_content(doc.first_by_tag(DOCUMENT_NODE, a::TITLE)), "<!--t-->");
}

#[test]
fn the_fragment_parser_keeps_comments() {
    let mut doc = parse("<body>", true);
    let nodes = parse_fragment(&mut doc, a::DIV, "<!--a-->x<!--b--><p><!--c--></p></body><!--d--></html><!--e-->", true);
    let got: Vec<String> = nodes
        .iter()
        .map(|&n| match &doc.node(n).data {
            NodeData::Comment(t) => format!("c:{t}"),
            NodeData::Text(t) => format!("t:{t}"),
            NodeData::Element(e) => format!("e:{}", e.tag),
            _ => "?".into(),
        })
        .collect();
    assert_eq!(got, ["c:a", "t:x", "c:b", "e:p", "c:d", "c:e"]);
    let p = nodes[3];
    assert_eq!(doc.char_data(doc.node(p).first_child), Some("c"));
    // in a table context too
    let rows = parse_fragment(&mut doc, a::TABLE, "<!--x--><tr><td>1</td></tr>", true);
    assert_eq!(doc.char_data(rows[0]), Some("x"));
    // innerHTML never attaches declarative shadow roots: the template and its content stay
    let nodes = parse_fragment(&mut doc, a::DIV, "<div><template shadowrootmode=open><!--s--><b>in</b></template></div>", true);
    let t = doc.first_by_tag(nodes[0], a::TEMPLATE);
    assert_ne!(t, NO_NODE);
    assert_eq!(doc.char_data(doc.node(doc.template_content(t)).first_child), Some("s"));
}

#[test]
fn document_nodes_for_domparser() {
    let mut doc = parse("<body>", true);
    let nodes = parse_document_nodes(&mut doc, "<!--top--><!DOCTYPE html><html><head><title>T</title></head><body><noscript><b>n</b></noscript></body></html><!--end-->");
    assert_eq!(nodes.len(), 4);
    assert_eq!(doc.char_data(nodes[0]), Some("top"));
    assert!(matches!(doc.node(nodes[1]).data, NodeData::Doctype));
    assert_eq!(doc.tag(nodes[2]), a::HTML);
    assert_eq!(doc.char_data(nodes[3]), Some("end"));
    // scripting is off: <noscript> content is markup
    assert_ne!(doc.first_by_tag(nodes[2], a::B), NO_NODE);
    assert_ne!(doc.first_by_tag(nodes[2], a::TITLE), NO_NODE);
}

#[test]
fn a_50_mib_comment_costs_what_a_50_mib_text_does() {
    let body = "abc-def<g ".repeat(5 << 20);
    let as_comment = format!("<body><!--{body}-->");
    let as_text = format!("<body>{}", body.replace('<', "x"));
    let t0 = std::time::Instant::now();
    let c = parse(&as_comment, true);
    let tc = t0.elapsed();
    let t0 = std::time::Instant::now();
    let t = parse(&as_text, true);
    let tt = t0.elapsed();
    let cd = comments(&c);
    assert_eq!(cd.len(), 1);
    assert_eq!(cd[0].len(), body.len());
    assert_eq!(cd[0], body);
    let (mc, mt) = (c.memory_bytes(), t.memory_bytes());
    assert!(mc <= mt + 4096, "comment doc {mc} bytes, text doc {mt} bytes");
    assert!(tc.as_secs_f64() < tt.as_secs_f64() * 4.0 + 1.0, "comment {tc:?} text {tt:?}");
}

#[test]
fn deep_documents_do_not_overflow_the_stack() {
    // runs on a small stack on purpose: nothing in the parser may recurse per level
    let h = std::thread::Builder::new()
        .stack_size(256 << 10)
        .spawn(|| {
            for tag in ["div", "span", "b", "table", "svg", "ul><li", "p"] {
                let depth = 100_000;
                let mut src = String::with_capacity(depth * 12);
                for _ in 0..depth {
                    src.push('<');
                    src.push_str(tag);
                    src.push_str("><!--x-->");
                }
                src.push_str("end");
                let t0 = std::time::Instant::now();
                let doc = parse(&src, true);
                let el = t0.elapsed();
                assert!(doc.text_content(DOCUMENT_NODE).ends_with("end"), "{tag}");
                assert_eq!(comments(&doc).len(), depth, "{tag}");
                let copy = { let mut d = doc; let c = d.clone_subtree(d.document_element()); (d, c) };
                let doc = copy.0;
                let mut deepest = 0;
                for n in doc.descendants(DOCUMENT_NODE) {
                    deepest = deepest.max(doc.ancestors(n).count());
                }
                assert!(deepest <= MAX_DEPTH + 8, "{tag}: depth {deepest}");
                assert!(el.as_secs_f64() < 20.0, "{tag}: {el:?}");
                drop(doc);
            }
        })
        .unwrap();
    h.join().unwrap();
}

#[test]
fn templates_keep_table_rows_and_line_ends_are_normalised() {
    let doc = parse("<template id=t><tr><td>a</td><td>b</td></tr><!--m--></template><template><td>c</template><p>after", false);
    let s = {
        let mut s = String::new();
        dump(&doc, DOCUMENT_NODE, 0, &mut s);
        s
    };
    assert!(s.contains("<template id=\"t\">\n      content\n        <tr>\n          <td>\n            \"a\"\n          <td>\n            \"b\"\n        <!-- \"m\" -->"), "{s}");
    assert!(s.contains("<template>\n      content\n        <td>\n          \"c\"\n  <body>\n    <p>\n      \"after\""), "{s}");
    // the fragment parser with a <template> context (Lit: template.innerHTML = '<tr>...')
    let mut doc = parse("<body>", true);
    let nodes = parse_fragment(&mut doc, a::TEMPLATE, "<tr><td>x</td></tr><!--c-->", true);
    assert_eq!(nodes.len(), 2);
    assert_eq!(doc.tag(nodes[0]), a::TR);
    assert_eq!(doc.char_data(nodes[1]), Some("c"));
    // CR LF and lone CR are LF before tokenizing
    let doc = parse("<pre>a\r\nb\rc</pre><!--x\r\ny--><textarea>\r\nz</textarea>", false);
    assert_eq!(doc.text_content(doc.first_by_tag(DOCUMENT_NODE, a::PRE)), "a\nb\nc");
    assert_eq!(comments(&doc), ["x\ny"]);
    assert_eq!(doc.text_content(doc.first_by_tag(DOCUMENT_NODE, a::TEXTAREA)), "z");
}

fn max_depth(doc: &Document) -> usize {
    doc.descendants(DOCUMENT_NODE).map(|n| doc.ancestors(n).count()).max().unwrap_or(0)
}

#[test]
fn the_cap_counts_markup_that_only_looks_like_raw_text() {
    // <noscript> with scripting off and <title>/<style>/<script> inside SVG are markup
    for (src, scripting) in [("<noscript>", false), ("<title>", false), ("<style>", false)] {
        let doc = if src == "<noscript>" {
            parse(&src.repeat(100_000), scripting)
        } else {
            parse(&format!("<svg>{}", src.repeat(100_000)), scripting)
        };
        assert!(max_depth(&doc) <= MAX_DEPTH + 4, "{src}: {}", max_depth(&doc));
    }
    // real raw text past the cap is still raw text
    let doc = parse(&format!("{}<script>a<b>c</script><p>after", "<div>".repeat(600)), true);
    let s = doc.first_by_tag(DOCUMENT_NODE, a::SCRIPT);
    assert_eq!(doc.text_content(s), "a<b>c");
    assert!(max_depth(&doc) <= MAX_DEPTH + 4);
}

#[test]
fn end_tags_past_the_cap_match_their_own_elements() {
    // 2 (html, body) + 509 divs + ul = 512 open elements; the next div is past the cap
    let src = format!("{}<ul><div><li>a<li>b</div></ul>after", "<div>".repeat(509));
    let doc = parse(&src, false);
    let ul = doc.first_by_tag(DOCUMENT_NODE, a::UL);
    assert_eq!(doc.ancestors(ul).count(), 512, "ul is the last open element");
    let lis: Vec<NodeId> = doc.descendants(ul).filter(|&n| doc.tag(n) == a::LI).collect();
    assert_eq!(lis.len(), 2);
    // "after" is a sibling of the ul, not inside it
    let after = doc.descendants(DOCUMENT_NODE).find(|&n| doc.text(n) == Some("after")).unwrap();
    assert_eq!(doc.parent(after), doc.parent(ul));
    // a stale entry never swallows an unrelated end tag
    // (510 divs fill the cap; the span and p are past it)
    let src = format!("{}<span><p>x</div>{}y", "<div>".repeat(510), "</div>".repeat(5));
    let doc = parse(&src, false);
    let x = doc.descendants(DOCUMENT_NODE).find(|&n| doc.text(n) == Some("x")).unwrap();
    let y = doc.descendants(DOCUMENT_NODE).find(|&n| doc.text(n) == Some("y")).unwrap();
    assert_eq!(doc.ancestors(x).count(), MAX_DEPTH + 1);
    assert_eq!(doc.ancestors(y).count(), MAX_DEPTH - 5, "real end tags still close real elements");
}

#[test]
fn table_parts_past_the_cap_stay_where_they_are() {
    let src = format!("{}<table><tr><td>x", "<table><tr><td>".repeat(200));
    let doc = parse(&src, false);
    let x = doc.descendants(DOCUMENT_NODE).find(|&n| doc.text(n) == Some("x")).unwrap();
    assert!(doc.ancestors(x).count() <= MAX_DEPTH + 4, "{}", doc.ancestors(x).count());
    // no row was bound to an outer table
    for n in doc.descendants(DOCUMENT_NODE) {
        // (past the cap everything is flat inside the element at the cap)
        if doc.tag(n) == a::TBODY && doc.ancestors(n).count() < MAX_DEPTH - 1 {
            assert!(doc.children(n).filter(|&c| doc.tag(c) == a::TR).count() <= 1);
        }
    }
}
