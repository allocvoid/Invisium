//! The adoption agency algorithm, the list of active formatting elements (markers, the Noah's
//! Ark clause) and their reconstruction, with the standard's own examples.

use super::testdump::{doc_dump, lines};

fn body(src: &str) -> String {
    let d = doc_dump(src);
    let start = d.find("  <body>\n").expect("a body") + "  <body>\n".len();
    // strip the body's indentation (two levels) so the expectations read naturally
    d[start..].lines().map(|l| format!("{}\n", &l[4..])).collect()
}

#[test]
fn the_standards_misnested_examples() {
    // 13.2.10.1 misnested tags: <b><i></b></i>
    assert_eq!(
        body("<p>1<b>2<i>3</b>4</i>5</p>"),
        lines(&["<p>", "  \"1\"", "  <b>", "    \"2\"", "    <i>", "      \"3\"", "  <i>", "    \"4\"", "  \"5\""])
    );
    // 13.2.10.2 misnested tags: <b><p></b></p>
    assert_eq!(
        body("<b>1<p>2</b>3</p>"),
        lines(&["<b>", "  \"1\"", "<p>", "  <b>", "    \"2\"", "  \"3\""])
    );
    // 13.2.10.3 unexpected markup in tables
    assert_eq!(
        body("<table><b><tr><td>aaa</td></tr>bbb</table>ccc"),
        lines(&[
            "<b>",
            "<b>",
            "  \"bbb\"",
            "<table>",
            "  <tbody>",
            "    <tr>",
            "      <td>",
            "        \"aaa\"",
            "<b>",
            "  \"ccc\"",
        ])
    );
}

#[test]
fn furthest_blocks_and_formatting_across_blocks() {
    assert_eq!(body("<a>1<p>2</a>3</p>"), lines(&["<a>", "  \"1\"", "<p>", "  <a>", "    \"2\"", "  \"3\""]));
    assert_eq!(body("<b><p>x</b>y"), lines(&["<b>", "<p>", "  <b>", "    \"x\"", "  \"y\""]));
    assert_eq!(body("<a>1<a>2"), lines(&["<a>", "  \"1\"", "<a>", "  \"2\""]));
    assert_eq!(
        body("<b><i><u></b>x</i>"),
        lines(&["<b>", "  <i>", "    <u>", "<i>", "  <u>", "    \"x\""])
    );
    // a <div> between: the formatting element is closed around the block
    assert_eq!(
        body("<b>1<div>2</b>3</div>4"),
        lines(&["<b>", "  \"1\"", "<div>", "  <b>", "    \"2\"", "  \"3\"", "\"4\""])
    );
}

#[test]
fn the_inner_loop_drops_formatting_elements_after_three() {
    // a, b, i, u, s over a <div>: the inner loop reparents s, u, i and then removes b from the
    // list (its counter passed three), so b is not recreated around the block
    assert_eq!(
        body("<a><b><i><u><s><div>x</a>y"),
        lines(&[
            "<a>",
            "  <b>",
            "    <i>",
            "      <u>",
            "        <s>",
            "<i>",
            "  <u>",
            "    <s>",
            "      <div>",
            "        <a>",
            "          \"x\"",
            "        \"y\"",
        ])
    );
}

#[test]
fn markers_and_tables_with_formatting() {
    // the cell's marker keeps <i> from leaking out of the table
    assert_eq!(
        body("<b><table><td><i>x</table>y"),
        lines(&[
            "<b>",
            "  <table>",
            "    <tbody>",
            "      <tr>",
            "        <td>",
            "          <i>",
            "            \"x\"",
            "  \"y\"",
        ])
    );
    // formatting inside nested tables
    assert_eq!(
        body("<table><tr><td><b><table><tr><td>x</b>y</table>z</td></tr></table>w"),
        lines(&[
            "<table>",
            "  <tbody>",
            "    <tr>",
            "      <td>",
            "        <b>",
            "          <table>",
            "            <tbody>",
            "              <tr>",
            "                <td>",
            "                  \"xy\"",
            "          \"z\"",
            "\"w\"",
        ])
    );
    // <object> and <marquee> push markers too
    assert_eq!(body("<b><object><i>x</object>y"), lines(&["<b>", "  <object>", "    <i>", "      \"x\"", "  \"y\""]));
}

#[test]
fn noahs_ark_compares_attributes() {
    // four identical <b>: only the last three are reconstructed
    assert_eq!(
        body("<p><b><b><b><b>x</p>y"),
        lines(&[
            "<p>", "  <b>", "    <b>", "      <b>", "        <b>", "          \"x\"",
            "<b>", "  <b>", "    <b>", "      \"y\"",
        ])
    );
    // different attributes make different entries
    assert_eq!(
        body("<p><b class=a><b class=b><b class=a><b class=a><b class=a>x</p>y"),
        lines(&[
            "<p>",
            "  <b>", "    class=\"a\"",
            "    <b>", "      class=\"b\"",
            "      <b>", "        class=\"a\"",
            "        <b>", "          class=\"a\"",
            "          <b>", "            class=\"a\"", "            \"x\"",
            "<b>", "  class=\"b\"",
            "  <b>", "    class=\"a\"",
            "    <b>", "      class=\"a\"",
            "      <b>", "        class=\"a\"", "        \"y\"",
        ])
    );
}

#[test]
fn nobr_and_reconstruction() {
    assert_eq!(body("<nobr>a<nobr>b"), lines(&["<nobr>", "  \"a\"", "<nobr>", "  \"b\""]));
    assert_eq!(body("<p><i>a<p>b"), lines(&["<p>", "  <i>", "    \"a\"", "<p>", "  <i>", "    \"b\""]));
    // an <a> inside a table cell does not close an <a> outside the table
    assert_eq!(
        body("<a>1<table><td><a>2</a></td></table>3"),
        lines(&["<a>", "  \"1\"", "  <table>", "    <tbody>", "      <tr>", "        <td>", "          <a>", "            \"2\"", "  \"3\""])
    );
}
