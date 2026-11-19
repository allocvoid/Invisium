//! A conformance corpus written from the standard's text (nothing downloaded): small inputs
//! with the expected tree in the indented dump form of `testdump.rs`, `|` separating lines.
//! Three tables: whole documents (`DOC`), the children of `<body>` for input after `<body>`
//! (`corpus_body.rs`), and the
//! fragment parsing algorithm (`FRAG`, context first). Every insertion mode and every
//! tokenizer state family has cases, so later changes cannot regress silently.

use super::corpus_body::{BODY, BODY2};
use super::testdump::{doc_dump_with, dump_node, frag_dump};
use super::parse;
use crate::dom::DOCUMENT_NODE;

/// Whole documents (scripting off unless the input starts with `#s `).
static DOC: &[(&str, &str)] = &[
    ("", "<html>|  <head>|  <body>"),
    ("<!doctype html>", "<!DOCTYPE html>|<html>|  <head>|  <body>"),
    ("<!DOCTYPE HTML PUBLIC \"-//W3C//DTD HTML 4.01//EN\">x", "<!DOCTYPE html>|<html>|  <head>|  <body>|    \"x\""),
    (
        "<!--a--><!doctype html><!--b--><html><!--c--><head><!--d--></head><!--e--><body><!--f--></body><!--g--></html><!--h-->",
        "<!-- a -->|<!DOCTYPE html>|<!-- b -->|<html>|  <!-- c -->|  <head>|    <!-- d -->|  <!-- e -->|  <body>|    <!-- f -->|  <!-- g -->|<!-- h -->",
    ),
    (" \n x", "<html>|  <head>|  <body>|    \"x\""),
    ("<html> <head> </head> <body>", "<html>|  <head>|    \" \"|  \" \"|  <body>"),
    ("<head></head><meta>", "<html>|  <head>|    <meta>|  <body>"),
    ("<head></head> <title>t</title>", "<html>|  <head>|    <title>|      \"t\"|  \" \"|  <body>"),
    ("<title>a&amp;</title>x", "<html>|  <head>|    <title>|      \"a&\"|  <body>|    \"x\""),
    ("<base><link><meta><style>s</style><script>j</script>", "<html>|  <head>|    <base>|    <link>|    <meta>|    <style>|      \"s\"|    <script>|      \"j\"|  <body>"),
    ("<html a=1><head b=2><body c=3>", "<html>|  a=\"1\"|  <head>|    b=\"2\"|  <body>|    c=\"3\""),
    ("<body a=1><body b=2 a=3>", "<html>|  <head>|  <body>|    a=\"1\"|    b=\"2\""),
    ("<html a=1><p><html a=2 b=3>", "<html>|  a=\"1\"|  b=\"3\"|  <head>|  <body>|    <p>"),
    ("x</html> <!--a-->y", "<html>|  <head>|  <body>|    \"x y\"|<!-- a -->"),
    ("x</body><!--a-->", "<html>|  <head>|  <body>|    \"x\"|  <!-- a -->"),
    ("x</body></body><p>", "<html>|  <head>|  <body>|    \"x\"|    <p>"),
    ("</head>x", "<html>|  <head>|  <body>|    \"x\""),
    ("</html>x", "<html>|  <head>|  <body>|    \"x\""),
    ("</p>x", "<html>|  <head>|  <body>|    \"x\""),
    ("</br>", "<html>|  <head>|  <body>|    <br>"),
    ("</div><!--c-->", "<!-- c -->|<html>|  <head>|  <body>"),
    ("<head><p>x</head>y", "<html>|  <head>|  <body>|    <p>|      \"xy\""),
    ("<head></p><title>x", "<html>|  <head>|    <title>|      \"x\"|  <body>"),
    ("<head><head><title>x", "<html>|  <head>|    <title>|      \"x\"|  <body>"),
    ("<head><noscript><link></noscript>x", "<html>|  <head>|    <noscript>|      <link>|  <body>|    \"x\""),
    ("<head><noscript> <!--c--></noscript>", "<html>|  <head>|    <noscript>|      \" \"|      <!-- c -->|  <body>"),
    ("<head><noscript><noscript></noscript>x", "<html>|  <head>|    <noscript>|  <body>|    \"x\""),
    ("<head><noscript>x", "<html>|  <head>|    <noscript>|  <body>|    \"x\""),
    ("#s <head><noscript><p>x</noscript>", "<html>|  <head>|    <noscript>|      \"<p>x\"|  <body>"),
    ("#s <noscript><p>x</noscript>", "<html>|  <head>|    <noscript>|      \"<p>x\"|  <body>"),
    ("<noscript><p>x</noscript>", "<html>|  <head>|    <noscript>|  <body>|    <p>|      \"x\""),
    ("<template><tr><td>x</template>", "<html>|  <head>|    <template>|      content|        <tr>|          <td>|            \"x\"|  <body>"),
    ("<template><col></template>", "<html>|  <head>|    <template>|      content|        <col>|  <body>"),
    ("<template><caption>c</template>", "<html>|  <head>|    <template>|      content|        <caption>|          \"c\"|  <body>"),
    ("<template><template>x</template></template>", "<html>|  <head>|    <template>|      content|        <template>|          content|            \"x\"|  <body>"),
    ("<template>a</p>b</template>", "<html>|  <head>|    <template>|      content|        \"ab\"|  <body>"),
    ("<body><template><div>x</div></template>", "<html>|  <head>|  <body>|    <template>|      content|        <div>|          \"x\""),
    ("<template><!--c--></template>", "<html>|  <head>|    <template>|      content|        <!-- c -->|  <body>"),
    ("<template><td>a</template><p>", "<html>|  <head>|    <template>|      content|        <td>|          \"a\"|  <body>|    <p>"),
    ("<template><div>", "<html>|  <head>|    <template>|      content|        <div>|  <body>"),
    ("<template><frame></template>", "<html>|  <head>|    <template>|      content|  <body>"),
    ("<template></div>x</template>", "<html>|  <head>|    <template>|      content|        \"x\"|  <body>"),
    ("<frameset><frame></frameset>", "<html>|  <head>|  <frameset>|    <frame>"),
    ("<frameset><frameset><frame></frameset></frameset> x", "<html>|  <head>|  <frameset>|    <frameset>|      <frame>|  \" \""),
    ("<frameset>x<!--c--></frameset></html><!--d-->", "<html>|  <head>|  <frameset>|    <!-- c -->|<!-- d -->"),
    ("<frameset><p>x</frameset>", "<html>|  <head>|  <frameset>"),
    ("<frameset></frameset><noframes>n</noframes>", "<html>|  <head>|  <frameset>|  <noframes>|    \"n\""),
    ("<frameset></frameset></html><noframes>n</noframes>", "<html>|  <head>|  <frameset>|  <noframes>|    \"n\""),
    ("<frameset></frameset>x<p>", "<html>|  <head>|  <frameset>"),
    ("<body><frameset>", "<html>|  <head>|  <body>"),
    ("<span><frameset>", "<html>|  <head>|  <frameset>"),
    ("<pre><frameset>", "<html>|  <head>|  <body>|    <pre>"),
    ("<p>x</p>\n<!--c-->", "<html>|  <head>|  <body>|    <p>|      \"x\"|    \"\n\"|    <!-- c -->"),
    ("<script>a</script>\n<p>", "<html>|  <head>|    <script>|      \"a\"|    \"\n\"|  <body>|    <p>"),
    ("<style>a</style", "<html>|  <head>|    <style>|      \"a</style\"|  <body>"),
    ("<title>a", "<html>|  <head>|    <title>|      \"a\"|  <body>"),
    ("<script>a<!--b", "<html>|  <head>|    <script>|      \"a<!--b\"|  <body>"),
    ("a\r\nb\rc", "<html>|  <head>|  <body>|    \"a\nb\nc\""),
];

/// Fragments: (context, input, expected). The context is a tag name, `svg x` or `math x`.
static FRAG: &[(&str, &str, &str)] = &[
    ("div", "<p>x", "<p>|  \"x\""),
    ("div", "</div>x", "\"x\""),
    ("div", "<!--c-->x", "<!-- c -->|\"x\""),
    ("div", "<html a=1><body b=2>x", "\"x\""),
    ("p", "<p>x", "<p>|  \"x\""),
    ("span", "<td>x", "\"x\""),
    ("table", "<tr><td>x", "<tbody>|  <tr>|    <td>|      \"x\""),
    ("table", " <caption>c", "\" \"|<caption>|  \"c\""),
    ("table", "x<tr>", "\"x\"|<tbody>|  <tr>"),
    ("tbody", "<tr><td>x", "<tr>|  <td>|    \"x\""),
    ("tbody", "<td>x", "<tr>|  <td>|    \"x\""),
    ("tr", "<td>a<td>b", "<td>|  \"a\"|<td>|  \"b\""),
    ("td", "<td>x", "\"x\""),
    ("td", "<p>x</td>y", "<p>|  \"xy\""),
    ("colgroup", "<col> x", "<col>|\" \""),
    ("caption", "<p>x</caption>y", "<p>|  \"xy\""),
    ("select", "<option>a<option>b", "<option>|  \"a\"|<option>|  \"b\""),
    ("select", "<p>x", "\"x\""),
    ("template", "<td>x", "<td>|  \"x\""),
    ("template", "<tr>", "<tr>"),
    ("template", "<col>", "<col>"),
    ("html", "<head><body>x", "<head>|<body>|  \"x\""),
    ("html", "x", "<head>|<body>|  \"x\""),
    ("body", "</body>x", "\"x\""),
    ("pre", "\nx", "\"\nx\""),
    ("textarea", "<p>&amp;", "\"<p>&\""),
    ("title", "a&amp;b", "\"a&b\""),
    ("script", "<p>&amp;", "\"<p>&amp;\""),
    ("style", "a</style>b", "\"a</style>b\""),
    ("plaintext", "<p>", "\"<p>\""),
    ("xmp", "<p>", "\"<p>\""),
    ("noscript", "<p>x", "<p>|  \"x\""),
    ("ul", "<li>a<li>b", "<li>|  \"a\"|<li>|  \"b\""),
    ("svg svg", "<circle/>x", "<svg circle>|\"x\""),
    ("svg svg", "<p>x", "<p>|  \"x\""),
    ("svg foreignObject", "<p>x", "<p>|  \"x\""),
    ("math mi", "<b>x", "<b>|  \"x\""),
    ("math math", "<mi>x", "<math mi>|  \"x\""),
    ("math annotation-xml", "<svg>", "<svg svg>"),
];

fn body_dump(src: &str) -> String {
    // parsed after a <body> start tag, so head-able elements (title, style, script) stay in it
    let doc = parse(&format!("<body>{src}"), false);
    let body = doc.descendants(DOCUMENT_NODE).find(|&n| doc.tag(n) == crate::atom::a::BODY);
    let mut s = String::new();
    if let Some(b) = body {
        for c in doc.children(b) {
            dump_node(&doc, c, 0, &mut s);
        }
    }
    s
}

fn expect(e: &str) -> String {
    if e.is_empty() {
        return String::new();
    }
    let mut s = e.replace('|', "\n");
    s.push('\n');
    s
}

#[test]
fn conformance_corpus() {
    let mut failures = Vec::new();
    let mut n = 0;
    for &(src, want) in DOC {
        n += 1;
        let (scripting, src) = match src.strip_prefix("#s ") {
            Some(rest) => (true, rest),
            None => (false, src),
        };
        let got = doc_dump_with(src, scripting);
        if got != expect(want) {
            failures.push(format!("DOC {src:?}\n  want: {:?}\n  got:  {:?}", expect(want), got));
        }
    }
    for &(src, want) in BODY.iter().chain(BODY2) {
        n += 1;
        let got = body_dump(src);
        if got != expect(want) {
            failures.push(format!("BODY {src:?}\n  want: {:?}\n  got:  {:?}", expect(want), got));
        }
    }
    for &(ctx, src, want) in FRAG {
        n += 1;
        let got = frag_dump(ctx, src);
        if got != expect(want) {
            failures.push(format!("FRAG {ctx} {src:?}\n  want: {:?}\n  got:  {:?}", expect(want), got));
        }
    }
    assert!(n >= 300, "{n} cases");
    assert!(failures.is_empty(), "{} of {n} cases fail:\n{}", failures.len(), failures.join("\n"));
}
