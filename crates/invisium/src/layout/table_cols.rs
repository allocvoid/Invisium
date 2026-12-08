//! Column widths from `<col>` and `<colgroup>` (`width` attribute or CSS `width`, `span`).
//! These elements have no boxes: the table's DOM children are read here and give one width
//! per column, `Size::Auto` where nothing is set.

use super::*;
use crate::atom::a;
use crate::dom::NO_NODE;

/// The columns a table may declare: more are ignored.
const MAX_DECLARED: usize = 1000;

/// A column element's `span` (1 when absent or invalid, at most `MAX_DECLARED`).
fn span_of(doc: &Document, node: NodeId) -> usize {
    doc.attr(node, a::SPAN).and_then(|v| v.trim().parse::<usize>().ok()).filter(|&n| n > 0).unwrap_or(1).min(MAX_DECLARED)
}

/// `n` columns of width `w`, as many as the bound leaves room for (the loop stops there).
fn push_n(out: &mut Vec<Size>, w: &Size, n: usize) {
    for _ in 0..n.min(MAX_DECLARED.saturating_sub(out.len())) {
        out.push(w.clone());
    }
}

/// The width of each declared column, in order. A `col` uses its own width, else its group's;
/// a group with no `col` children stands for `span` columns of its own width.
pub(super) fn column_specs(l: &Layout, table: BoxId) -> Vec<Size> {
    let node = l.bx(table).node;
    let mut out: Vec<Size> = Vec::new();
    if node == NO_NODE || !l.doc.is_element(node) {
        return out;
    }
    let disp = |n: NodeId| -> Option<Display> { l.styles.get(n).map(|st| st.display) };
    let width_of = |n: NodeId| -> Size {
        match l.styles.get(n).map(|st| &st.width) {
            Some(w @ (Size::Px(_) | Size::Pct(_))) => w.clone(),
            _ => Size::Auto,
        }
    };
    for c in l.doc.children(node) {
        if !l.doc.is_element(c) {
            continue;
        }
        match disp(c) {
            Some(Display::TableColumn) => {
                let w = width_of(c);
                push_n(&mut out, &w, span_of(l.doc, c));
            }
            Some(Display::TableColumnGroup) => {
                let gw = width_of(c);
                let mut any = false;
                for k in l.doc.children(c) {
                    if l.doc.is_element(k) && disp(k) == Some(Display::TableColumn) {
                        any = true;
                        let own = width_of(k);
                        let w = if matches!(own, Size::Auto) { gw.clone() } else { own };
                        push_n(&mut out, &w, span_of(l.doc, k));
                    }
                }
                if !any {
                    push_n(&mut out, &gw, span_of(l.doc, c));
                }
            }
            _ => {}
        }
    }
    out
}
