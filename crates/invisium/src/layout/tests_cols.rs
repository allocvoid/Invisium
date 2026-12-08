//! Column widths from `col` / `colgroup` (width attribute, CSS width, span) in automatic and
//! fixed table layout.

use super::*;

const CELLS: &str = "<tr><td id=a>x</td><td id=b>y</td><td id=c>z</td></tr>";

fn table(attrs: &str, cols: &str, css: &str) -> Doc {
    lay(&format!("<table id=t {attrs} cellspacing=0 cellpadding=0>{cols}{CELLS}</table>"), css, 800.0)
}

#[test]
fn col_width_attribute_sets_a_column_in_automatic_layout() {
    let d = table("", "<col width=200><col><col width=100>", "");
    let (a, _, c) = (d.rect("a").2, d.rect("b").2, d.rect("c").2);
    assert!(close(a, 200.0), "a {a}");
    assert!(close(c, 100.0), "c {c}");
    // the column without a width keeps the width its content gives it
    let plain = table("", "", "");
    assert!(close(d.rect("b").2, plain.rect("b").2), "b {} against {}", d.rect("b").2, plain.rect("b").2);
}

#[test]
fn css_width_on_col_and_on_colgroup_with_span() {
    let d = table("", "<colgroup span=2 style='width:80px'></colgroup><col style='width:50px'>", "");
    assert!(close(d.rect("a").2, 80.0) && close(d.rect("b").2, 80.0), "{:?} {:?}", d.rect("a"), d.rect("b"));
    assert!(close(d.rect("c").2, 50.0));
    // col inside a group; its own width beats the group's, span repeats it
    let d = table("", "<colgroup width=60><col span=2><col width=90></colgroup>", "");
    assert!(close(d.rect("a").2, 60.0) && close(d.rect("b").2, 60.0) && close(d.rect("c").2, 90.0));
    // a span covers columns in order: two of 70 px, the third as its content is
    let d = table("", "<col span=2 width=70><col>", "");
    let plain = table("", "", "");
    assert!(close(d.rect("a").2, 70.0) && close(d.rect("b").2, 70.0) && close(d.rect("c").2, plain.rect("c").2), "{:?}", d.rect("c"));
}

#[test]
fn col_widths_in_fixed_layout() {
    let d = table("style='table-layout:fixed;width:600px'", "<col width=100><col><col width=200>", "");
    assert!(close(d.rect("a").2, 100.0), "{:?}", d.rect("a"));
    assert!(close(d.rect("b").2, 300.0), "{:?}", d.rect("b"));
    assert!(close(d.rect("c").2, 200.0), "{:?}", d.rect("c"));
    // a percentage of the table
    let d = table("style='table-layout:fixed;width:600px'", "<col style='width:50%'><col><col>", "");
    assert!(close(d.rect("a").2, 300.0) && close(d.rect("b").2, 150.0), "{:?} {:?}", d.rect("a"), d.rect("b"));
}

#[test]
fn a_column_never_gets_narrower_than_its_content() {
    let plain = table("", "", "");
    let d = table("", "<col width=5>", "");
    assert!(close(d.rect("a").2, plain.rect("a").2), "{} against {}", d.rect("a").2, plain.rect("a").2);
    let d = table("", "<col width=60>", "");
    assert!(close(d.rect("a").2, 60.0));
}

#[test]
fn a_spanning_cells_width_does_not_cancel_the_col_widths_under_it() {
    let d = lay(
        "<table id=t cellspacing=0 cellpadding=0><col width=200><col width=100><col width=50>         <tr><td colspan=3 width=100%>head</td></tr><tr><td id=a>x</td><td id=b>y</td><td id=c>z</td></tr></table>",
        "",
        800.0,
    );
    assert!(close(d.rect("a").2, 200.0) && close(d.rect("b").2, 100.0) && close(d.rect("c").2, 50.0), "{:?} {:?} {:?}", d.rect("a"), d.rect("b"), d.rect("c"));
}

#[test]
fn a_cell_with_a_width_and_a_col_width_in_one_column_take_the_larger() {
    let d = lay("<table cellspacing=0 cellpadding=0><col width=80><tr><td id=a width=120>x</td><td id=b>y</td></tr></table>", "", 800.0);
    assert!(close(d.rect("a").2, 120.0), "{:?}", d.rect("a"));
    let d = lay("<table cellspacing=0 cellpadding=0><col width=150><tr><td id=a width=100>x</td><td id=b>y</td></tr></table>", "", 800.0);
    assert!(close(d.rect("a").2, 150.0), "{:?}", d.rect("a"));
}

#[test]
fn fixed_layout_a_spanning_cell_shares_what_the_col_widths_leave() {
    let d = lay(
        "<table style='table-layout:fixed;width:400px' cellspacing=0 cellpadding=0><col width=100><col><col>         <tr><td id=h colspan=3 width=400>head</td></tr><tr><td id=a>x</td><td id=b>y</td><td id=c>z</td></tr></table>",
        "",
        800.0,
    );
    // 100 from the col; the cell's 400 leaves 300 for the other two: 150 each
    assert!(close(d.rect("a").2, 100.0) && close(d.rect("b").2, 150.0) && close(d.rect("c").2, 150.0), "{:?} {:?} {:?}", d.rect("a"), d.rect("b"), d.rect("c"));
}
