//! Tables: whitespace kept where the standard puts it, the "in table text" pending characters,
//! foster parenting, captions, column groups, implied sections and rows, forms and selects.

use super::testdump::{doc_dump, lines};

fn body(src: &str) -> String {
    let d = doc_dump(src);
    let start = d.find("  <body>\n").expect("a body") + "  <body>\n".len();
    d[start..].lines().map(|l| format!("{}\n", &l[4..])).collect()
}

#[test]
fn whitespace_in_tables_stays_in_place() {
    assert_eq!(
        body("<table> <tr> <td>x</td> </tr> </table>"),
        lines(&[
            "<table>",
            "  \" \"",
            "  <tbody>",
            "    <tr>",
            "      \" \"",
            "      <td>",
            "        \"x\"",
            "      \" \"",
            "    \" \"",
        ])
    );
    assert_eq!(body("<table>\t \t</table>"), lines(&["<table>", "  \"\t \t\""]));
}

#[test]
fn pending_table_text_with_letters_is_foster_parented_whole() {
    assert_eq!(body("<table> x <tr></table>"), lines(&["\" x \"", "<table>", "  <tbody>", "    <tr>"]));
    assert_eq!(body("<table>a<tr>b</table>"), lines(&["\"ab\"", "<table>", "  <tbody>", "    <tr>"]));
    // a comment ends the pending run; the comment itself stays in the table
    assert_eq!(body("<table>a<!--c-->b<tr>"), lines(&["\"ab\"", "<table>", "  <!-- c -->", "  <tbody>", "    <tr>"]));
    // fostered text reconstructs formatting
    assert_eq!(
        body("<b><table>x<td>y</table>"),
        lines(&["<b>", "  \"x\"", "  <table>", "    <tbody>", "      <tr>", "        <td>", "          \"y\""])
    );
}

#[test]
fn captions_and_column_groups() {
    assert_eq!(
        body("<table><caption>c<td>x</table>"),
        lines(&["<table>", "  <caption>", "    \"c\"", "  <tbody>", "    <tr>", "      <td>", "        \"x\""])
    );
    assert_eq!(
        body("<table><col><col span=2><colgroup><col></colgroup><tr>"),
        lines(&[
            "<table>",
            "  <colgroup>",
            "    <col>",
            "    <col>",
            "      span=\"2\"",
            "  <colgroup>",
            "    <col>",
            "  <tbody>",
            "    <tr>",
        ])
    );
    assert_eq!(
        body("<table><colgroup> <col> x</table>"),
        lines(&["\"x\"", "<table>", "  <colgroup>", "    \" \"", "    <col>", "    \" \""])
    );
    // </caption> without one, stray </td> and </tr> in table: ignored
    assert_eq!(body("<table></caption></td></tr><tr>"), lines(&["<table>", "  <tbody>", "    <tr>"]));
}

#[test]
fn implied_sections_rows_and_nested_tables() {
    assert_eq!(body("<table><td>x"), lines(&["<table>", "  <tbody>", "    <tr>", "      <td>", "        \"x\""]));
    assert_eq!(body("<table><th>x"), lines(&["<table>", "  <tbody>", "    <tr>", "      <th>", "        \"x\""]));
    assert_eq!(
        body("<table><thead><tr><tbody><td>x<tfoot>"),
        lines(&["<table>", "  <thead>", "    <tr>", "  <tbody>", "    <tr>", "      <td>", "        \"x\"", "  <tfoot>"])
    );
    assert_eq!(body("<table><table>"), lines(&["<table>", "<table>"]));
    assert_eq!(
        body("<table><td><table><td>x</table>y</table>"),
        lines(&[
            "<table>",
            "  <tbody>",
            "    <tr>",
            "      <td>",
            "        <table>",
            "          <tbody>",
            "            <tr>",
            "              <td>",
            "                \"x\"",
            "        \"y\"",
        ])
    );
}

#[test]
fn forms_inputs_scripts_in_tables() {
    assert_eq!(
        body("<table><form><tr><td><input></td></tr></form></table>"),
        lines(&["<table>", "  <form>", "  <tbody>", "    <tr>", "      <td>", "        <input>"])
    );
    assert_eq!(
        body("<table><input type=hidden><input></table>"),
        lines(&["<input>", "<table>", "  <input>", "    type=\"hidden\""])
    );
    assert_eq!(
        body("<table><style>x</style><script>y</script></table>"),
        lines(&["<table>", "  <style>", "    \"x\"", "  <script>", "    \"y\""])
    );
    // a second form in a table is ignored while the first is open
    assert_eq!(body("<form><table><form></table>"), lines(&["<form>", "  <table>"]));
}

#[test]
fn selects_in_tables() {
    assert_eq!(
        body("<table><tr><td><select><option>a<td>b</table>"),
        lines(&[
            "<table>",
            "  <tbody>",
            "    <tr>",
            "      <td>",
            "        <select>",
            "          <option>",
            "            \"a\"",
            "      <td>",
            "        \"b\"",
        ])
    );
    assert_eq!(
        body("<table><select><option>x</select><tr>"),
        lines(&["<select>", "  <option>", "    \"x\"", "<table>", "  <tbody>", "    <tr>"])
    );
    // </table> inside a select in a table closes both
    assert_eq!(
        body("<table><td><select><option>a</table>b"),
        lines(&[
            "<table>",
            "  <tbody>",
            "    <tr>",
            "      <td>",
            "        <select>",
            "          <option>",
            "            \"a\"",
            "\"b\"",
        ])
    );
}
