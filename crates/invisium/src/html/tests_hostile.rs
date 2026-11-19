//! Hostile input: every pattern below parses in work linear in its size and creates a bounded
//! number of nodes. Linearity is proved twice: by COUNTING the builder's and entity decoder's
//! work (`work.rs`: the length of every list they scan), which no machine load can disturb -
//! 4x the input may cost at most 5x the work, quadratic work would cost 16x - and by timing,
//! where noise is ruled out by repeating the whole measurement up to five times (quadratic
//! work is slow on every attempt, a busy machine is not).

use super::parse;
use super::work::work;
use std::time::{Duration, Instant};

fn run(src: &str) -> (Duration, usize, u64) {
    let w = work();
    let t = Instant::now();
    let doc = parse(src, false);
    (t.elapsed(), doc.nodes.len(), work() - w)
}

/// Parse `make(n)` and `make(4n)`: the larger must not cost much more than 4x, in counted work
/// and in time. Returns the node count of the larger document.
fn linear(name: &str, make: impl Fn(usize) -> String, n: usize) -> usize {
    let small = make(n);
    let big = make(4 * n);
    let (_, _, ws) = run(&small);
    let (_, nodes, wb) = run(&big);
    let wratio = wb as f64 / ws.max(1) as f64;
    eprintln!("{name}: work {ws} -> {wb} ({wratio:.2}x), {nodes} nodes");
    assert!(wratio < 5.0, "{name}: {wratio:.2}x the counted work for 4x the input ({ws} -> {wb})");
    let mut last = String::new();
    for attempt in 1..=5 {
        let ts = run(&small).0;
        let tb = run(&big).0;
        let ratio = tb.as_secs_f64() / ts.as_secs_f64().max(1e-4);
        eprintln!("{name}: attempt {attempt}: {} bytes {ts:?}, {} bytes {tb:?}, ratio {ratio:.1}", small.len(), big.len());
        if ratio < 9.0 || tb < Duration::from_millis(40) {
            return nodes;
        }
        last = format!("{ratio:.1}x ({ts:?} -> {tb:?})");
    }
    panic!("{name}: over 9x the time for 4x the input on all 5 attempts, last {last}");
}

fn rep(s: &str, n: usize) -> String {
    s.repeat(n)
}

#[test]
fn unclosed_formatting_tags() {
    linear("<b>", |n| rep("<b>", n), 100_000);
    linear("<b><i><u><s>x", |n| rep("<b><i><u><s>x", n / 4), 100_000);
    linear("<a>", |n| rep("<a>x", n), 100_000);
    linear("<nobr>", |n| rep("<nobr>x", n), 100_000);
}

#[test]
fn reconstruction_cannot_multiply_the_document() {
    // every <p> pops the <b>s; every new one reconstructs all the distinct <b>s before it
    let nodes = linear("<p><b id=N>", |n| (0..n).map(|i| format!("<p><b id={i}>x")).collect(), 20_000);
    assert!(nodes < 80_000 * 40, "{nodes} nodes");
    linear("<p><b class=a><b class=b>x</p>", |n| rep("<p><b class=a><b class=b>x</p>", n), 40_000);
}

#[test]
fn tables_and_cells() {
    linear("<table>", |n| rep("<table>", n), 100_000);
    linear("<table><td>", |n| rep("<table><td>", n), 50_000);
    linear("<tr><td>x", |n| format!("<table>{}", rep("<tr><td>x", n)), 50_000);
    linear("<table>x", |n| rep("<table>x", n), 50_000);
    linear("<select><table>", |n| rep("<select><table><td>", n), 50_000);
}

#[test]
fn entity_like_text() {
    linear("&&&", |n| rep("&", n), 400_000);
    linear("&a&a", |n| rep("&a", n), 200_000);
    linear("&amp", |n| rep("&ampx", n), 100_000);
    linear("&#", |n| rep("&#x99999999999", n), 30_000);
    linear("attr &", |n| format!("<p title=\"{}\">", rep("&a", n)), 200_000);
}

#[test]
fn end_tags_against_a_full_stack() {
    let deep = rep("<span>", 600);
    linear("</x> at the cap", |n| format!("{deep}{}", rep("</x>", n)), 100_000);
    linear("</div> at the cap", |n| format!("{deep}{}", rep("</div>", n)), 100_000);
    linear("</p> at the cap", |n| format!("{deep}{}", rep("</p>", n)), 100_000);
    linear("past the cap", |n| format!("{deep}{}{}", rep("<i>", n), rep("</i>", n)), 50_000);
    let svg = format!("<svg>{}", rep("<g>", 600));
    linear("</x> in svg", |n| format!("{svg}{}", rep("</x>", n)), 100_000);
    linear("table reset", |n| format!("{}{}", rep("<span>", 500), rep("<table></table>", n)), 30_000);
}

#[test]
fn misnested_formatting_and_blocks() {
    linear("<b><div>", |n| format!("{}{}", rep("<b><div>", n), rep("</b>", n)), 20_000);
    linear("<a><p>", |n| rep("<a><p>x</a>", n), 30_000);
    linear("<b><p></b>", |n| rep("<b>1<p>2</b>3</p>", n), 30_000);
}

#[test]
fn long_names_and_many_attributes() {
    linear("long attr name", |n| format!("<p {}=1>", rep("a", n)), 1_000_000);
    linear("many attrs", |n| (0..n).map(|i| format!("<p a{i}=1 b{i}=2>")).collect(), 20_000);
    linear("one tag, many attrs", |n| format!("<p {}>", (0..n).map(|i| format!("a{} ", i % 300)).collect::<String>()), 50_000);
}

#[test]
fn names_are_capped() {
    let long = "a".repeat(5000);
    let doc = parse(&format!("<p {long}=1 b=2><{long}>x"), false);
    let p = doc.descendants(crate::dom::DOCUMENT_NODE).find(|&n| doc.tag(n) == crate::atom::a::P).unwrap();
    // the over-long attribute is dropped, the next one kept; the tag name is cut to 1 KiB
    assert_eq!(doc.element(p).unwrap().attrs.len(), 1);
    let el = doc.node(p).first_child;
    assert_eq!(doc.tag(el).as_str().len(), 1024);
    // at most 256 attributes per tag
    let many: String = (0..1000).map(|i| format!(" a{i}")).collect();
    let doc = parse(&format!("<p{many}>"), false);
    let p = doc.descendants(crate::dom::DOCUMENT_NODE).find(|&n| doc.tag(n) == crate::atom::a::P).unwrap();
    assert_eq!(doc.element(p).unwrap().attrs.len(), 256);
}

#[test]
fn fifty_mib_documents() {
    // 50 MiB where it is quick in a debug build; the node-heavy patterns at 12 MiB (measured at
    // 50 MiB in a debug build: `<b>` 16.5 s / 17.5 M nodes, the reconstruction pattern 9.1 s)
    for (name, unit, mib) in [("<table>", "<table>", 50), ("&a", "&a", 50), ("<b>", "<b>", 12), ("<p><b id=1>x", "<p><b id=1>x<p><b id=2>y", 12)] {
        let src = unit.repeat((mib << 20) / unit.len());
        let t = Instant::now();
        let doc = parse(&src, false);
        let el = t.elapsed();
        eprintln!("{name} x {mib} MiB: {el:?}, {} nodes", doc.nodes.len());
        assert!(el < Duration::from_secs(60), "{name}: {el:?}");
        // at most one node per input byte, reconstruction included
        assert!(doc.nodes.len() < src.len(), "{name}: {} nodes", doc.nodes.len());
    }
}

/// The document's element children and all its text, after checking the tree is sound.
fn sound(src: &str) -> String {
    let doc = parse(src, false);
    let root_elements: Vec<_> = doc.children(crate::dom::DOCUMENT_NODE).filter(|&n| doc.is_element(n)).collect();
    assert_eq!(root_elements.len(), 1, "{}", &src[src.len().saturating_sub(80)..]);
    assert_eq!(doc.tag(root_elements[0]), crate::atom::a::HTML);
    let mut text = String::new();
    for n in doc.descendants(crate::dom::DOCUMENT_NODE) {
        if let crate::dom::NodeData::Text(t) = &doc.node(n).data {
            text.push_str(t);
        }
    }
    text
}

#[test]
fn mode_switches_at_the_cap_keep_the_root() {
    let deep = "<div>".repeat(504);
    for tail in ["</td>x<p>y<!--c-->", "</select></td>x<p>y<!--c-->", "<tr>x<p>y<!--c-->"] {
        let text = sound(&format!("{deep}<table><tr><td><p><b></p><div><select>{tail}"));
        assert!(text.contains('x') && text.contains('y'), "{tail}: {text:?}");
    }
}

#[test]
fn every_mode_switching_start_tag_at_and_past_the_cap() {
    // (what comes before the tag, the tag): body tags, after a reconstructed <b> so that the
    // reconstruction itself reaches the cap; table parts inside a table
    let cases: &[(&str, &str)] = &[
        ("<p><b></p><div>", "select"),
        ("<p><b></p><div>", "table"),
        ("<p><b></p><div>", "textarea"),
        ("<p><b></p><div>", "xmp"),
        ("<p><b></p><div>", "template"),
        ("<p><b></p><div>", "frameset"),
        ("<p><b></p><div>", "noscript"),
        ("<p><b></p><div>", "svg"),
        ("<p><b></p><div>", "math"),
        ("<p><b></p><div>", "plaintext"),
        ("<p><b></p><div>", "applet"),
        ("<p><b></p><div>", "marquee"),
        ("<p><b></p><div>", "object"),
        ("<table>", "caption"),
        ("<table>", "colgroup"),
        ("<table>", "col"),
        ("<table>", "tbody"),
        ("<table>", "tr"),
        ("<table>", "td"),
        ("<table><tr>", "th"),
        ("<table><td>", "select"),
        ("<select>", "optgroup"),
        ("", "head"),
        ("", "body"),
        ("", "html"),
    ];
    for k in 500..=514 {
        let deep = "<span>".repeat(k);
        for &(before, tag) in cases {
            let src = format!("{deep}{before}<{tag}>a</{tag}>x<p>y<!--c-->z");
            let text = sound(&src);
            // a frameset replaces the body (frameset-ok is still set): its text goes, rightly
            assert!(tag == "frameset" || (text.contains('x') && text.contains('z')), "{k} {before}<{tag}>: {text:?}");
        }
    }
}

#[test]
fn svg_past_the_cap_keeps_its_namespace() {
    let doc = parse(&format!("{}<svg><circle/></svg>", "<span>".repeat(600)), false);
    let svg = doc.descendants(crate::dom::DOCUMENT_NODE).find(|&n| doc.tag(n) == crate::atom::a::SVG).unwrap();
    assert_eq!(doc.ns(svg), crate::dom::NS_SVG);
}
