//! Foreign content: SVG / MathML namespaces, the standard's name spellings, integration points,
//! breaking out on HTML start tags, self-closing tags, CDATA.

use super::testdump::{doc_dump, frag_dump, lines};

fn body(src: &str) -> String {
    let d = doc_dump(src);
    let start = d.find("  <body>\n").expect("a body") + "  <body>\n".len();
    d[start..].to_owned()
}

#[test]
fn svg_names_take_the_standard_spelling() {
    assert_eq!(
        body("<svg viewBox='0 0 1 1' preserveAspectRatio=none><linearGradient gradientUnits=u /><clipPath/><textPath/><foreignObject/></svg>"),
        lines(&[
            "    <svg svg>",
            "      preserveAspectRatio=\"none\"",
            "      viewBox=\"0 0 1 1\"",
            "      <svg linearGradient>",
            "        gradientUnits=\"u\"",
            "      <svg clipPath>",
            "      <svg textPath>",
            "      <svg foreignObject>",
        ])
    );
    // MathML keeps its names; definitionURL is the one adjusted attribute
    assert_eq!(
        body("<math definitionurl=x><mi>a</mi></math>"),
        lines(&["    <math math>", "      definitionURL=\"x\"", "      <math mi>", "        \"a\""])
    );
}

#[test]
fn html_start_tags_break_out_of_foreign_content() {
    assert_eq!(body("<svg><g><p>x"), lines(&["    <svg svg>", "      <svg g>", "    <p>", "      \"x\""]));
    assert_eq!(body("<svg><b>x"), lines(&["    <svg svg>", "    <b>", "      \"x\""]));
    // <font> breaks out only with color / face / size
    assert_eq!(body("<svg><font>x</font></svg>"), lines(&["    <svg svg>", "      <svg font>", "        \"x\""]));
    assert_eq!(body("<svg><font color=red>x"), lines(&["    <svg svg>", "    <font>", "      color=\"red\"", "      \"x\""]));
    // </p> and </br> also leave foreign content
    assert_eq!(body("<p><svg></p>x"), lines(&["    <p>", "      <svg svg>", "    \"x\""]));
    // other names stay foreign, even HTML-looking ones
    assert_eq!(body("<svg><div2><span2>x"), lines(&["    <svg svg>", "      <svg div2>", "        <svg span2>", "          \"x\""]));
}

#[test]
fn integration_points_take_html() {
    assert_eq!(
        body("<svg><foreignObject><p>x</p><svg><circle/></svg></foreignObject><desc><b>d</b></desc><title><i>t</i></title></svg>"),
        lines(&[
            "    <svg svg>",
            "      <svg foreignObject>",
            "        <p>",
            "          \"x\"",
            "        <svg svg>",
            "          <svg circle>",
            "      <svg desc>",
            "        <b>",
            "          \"d\"",
            "      <svg title>",
            "        <i>",
            "          \"t\"",
        ])
    );
    assert_eq!(
        body("<math><mi><b>x</b><mglyph/></mi><annotation-xml encoding='text/html'><div>y</div></annotation-xml><annotation-xml><svg/></annotation-xml></math>"),
        lines(&[
            "    <math math>",
            "      <math mi>",
            "        <b>",
            "          \"x\"",
            "        <math mglyph>",
            "      <math annotation-xml>",
            "        encoding=\"text/html\"",
            "        <div>",
            "          \"y\"",
            "      <math annotation-xml>",
            "        <svg svg>",
        ])
    );
    // an annotation-xml without an HTML encoding is not an integration point
    assert_eq!(
        body("<math><annotation-xml><div>z"),
        lines(&["    <math math>", "      <math annotation-xml>", "    <div>", "      \"z\""])
    );
}

#[test]
fn self_closing_counts_only_in_foreign_content() {
    assert_eq!(body("<div/>x"), lines(&["    <div>", "      \"x\""]));
    assert_eq!(body("<svg><circle/>x</svg>y"), lines(&["    <svg svg>", "      <svg circle>", "      \"x\"", "    \"y\""]));
    assert_eq!(body("<svg/>x"), lines(&["    <svg svg>", "    \"x\""]));
    // title / style / script are ordinary elements in SVG (no raw text)
    assert_eq!(
        body("<svg><title>a&amp;b</title><style>p{}</style></svg>"),
        lines(&["    <svg svg>", "      <svg title>", "        \"a&b\"", "      <svg style>", "        \"p{}\""])
    );
}

#[test]
fn cdata_sections_follow_the_adjusted_current_node() {
    assert_eq!(body("<svg><![CDATA[a<b]]></svg>"), lines(&["    <svg svg>", "      \"a<b\""]));
    assert_eq!(body("<math><mi><![CDATA[x]]>"), lines(&["    <math math>", "      <math mi>", "        \"x\""]));
    // the standard asks only whether the adjusted current node is HTML: inside HTML content
    // within an integration point CDATA is a bogus comment; directly in the (SVG) integration
    // point element it is a CDATA section
    assert_eq!(
        body("<svg><foreignObject><div><![CDATA[x]]></div><![CDATA[y]]>"),
        lines(&["    <svg svg>", "      <svg foreignObject>", "        <div>", "          <!-- [CDATA[x]] -->", "        \"y\""])
    );
    assert_eq!(body("<div><![CDATA[x]]>"), lines(&["    <div>", "      <!-- [CDATA[x]] -->"]));
}

#[test]
fn foreign_content_in_tables_and_fragments() {
    assert_eq!(
        body("<table><svg><g/></svg><tr><td>x"),
        lines(&[
            "    <svg svg>",
            "      <svg g>",
            "    <table>",
            "      <tbody>",
            "        <tr>",
            "          <td>",
            "            \"x\"",
        ])
    );
    assert_eq!(
        frag_dump("svg svg", "<circle/><foreignObject><p>x</p></foreignObject><p>y"),
        lines(&["<svg circle>", "<svg foreignObject>", "  <p>", "    \"x\"", "<p>", "  \"y\""])
    );
    assert_eq!(frag_dump("math mi", "<b>x</b>"), lines(&["<b>", "  \"x\""]));
    assert_eq!(frag_dump("svg g", "<rect/>"), lines(&["<svg rect>"]));
}

#[test]
fn foreign_attributes_are_namespaced() {
    assert_eq!(
        body("<svg xmlns:xlink=x xmlns=y><use xlink:href='#a' href='#b' xml:lang=en /></svg><a xlink:href=c></a>"),
        lines(&[
            "    <svg svg>",
            "      xmlns xlink=\"x\"",
            "      xmlns xmlns=\"y\"",
            "      <svg use>",
            "        href=\"#b\"",
            "        xlink href=\"#a\"",
            "        xml lang=\"en\"",
            "    <a>",
            "      xlink:href=\"c\"",
        ])
    );
    // the rasteriser reads `href` and `xlink:href` by their stored names: both still there
    let doc = super::parse("<svg><use xlink:href='#a'/><use href='#b'/></svg>", false);
    let uses: Vec<_> = doc.descendants(crate::dom::DOCUMENT_NODE).filter(|&n| doc.tag(n).as_str() == "use").collect();
    assert_eq!(doc.attr(uses[0], crate::atom::a::XLINK_HREF), Some("#a"));
    assert_eq!(doc.attr(uses[1], crate::atom::a::HREF), Some("#b"));
}
