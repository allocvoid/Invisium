//! More style-pass benchmarks (ignored; run with
//! `cargo test -p invisium --release --lib style_bench_ -- --ignored --nocapture`):
//! pages made of many small shadow trees, and a container whose own style changes every frame.

use super::bench::{input, stylist_for};
use super::*;
use crate::css::parser::MediaQueryList;
use crate::dom::shadow::slot_tag;
use crate::html;
use std::time::Instant;

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

const PAGE_CSS: &str = "x-card { display: block; margin: 2px } .c3 { color: navy } .row x-card.c7 { padding: 1px } .hot { color: red }";
const CARD_CSS: &str = ":host { display: block } .w { padding: 2px } ::slotted(span) { color: red } .h { font-weight: 700 } :host(.c1) .h { color: green }";

/// `n` cards (a custom element with a shadow tree: a wrapper, a slot for a title, a heading
/// and a default slot), each with its own copy of the component's sheet, as libraries produce.
pub(super) fn shadow_page(n: usize) -> (Document, Stylist) {
    let mut s = String::from("<!doctype html><html><body>");
    for i in 0..n {
        if i % 20 == 0 {
            s.push_str("<div class=row>");
        }
        s.push_str(&format!("<x-card class=c{}><span slot=t>title {i}</span>body {i}</x-card>", i % 10));
        if i % 20 == 19 {
            s.push_str("</div>");
        }
    }
    s.push_str("</body></html>");
    let mut doc = html::parse(&s, false);
    let mut stylist = stylist_for(PAGE_CSS);
    let resolve = |u: &str| Some(u.to_string());
    let sheet = Rc::new(parse_stylesheet(CARD_CSS, Origin::Author, &resolve));
    let hosts: Vec<NodeId> = (0..doc.nodes.len() as NodeId).filter(|&e| doc.tag(e).as_str() == "x-card").collect();
    for h in hosts {
        let root = doc.attach_shadow(h, false, false);
        let w = doc.create_element(a::DIV, vec![(a::CLASS, "w".to_string())]);
        doc.append_child(root, w);
        let st = doc.create_element(slot_tag(), vec![(a::NAME, "t".to_string())]);
        doc.append_child(w, st);
        let hd = doc.create_element(a::B, vec![(a::CLASS, "h".to_string())]);
        let t = doc.create_text("head".to_string());
        doc.append_child(hd, t);
        doc.append_child(w, hd);
        let sd = doc.create_element(slot_tag(), Vec::new());
        doc.append_child(w, sd);
        stylist.sheets.push(SheetEntry { sheet: sheet.clone(), media: MediaQueryList::default(), scope: root });
    }
    stylist.invalidate();
    (doc, stylist)
}

#[test]
#[ignore]
fn style_bench_shadow() {
    let resolve = |u: &str| Some(u.to_string());
    println!("cards | elements | full pass ms | one-class pass ms, light element (restyled) | one-class pass ms, host (restyled)");
    for &n in &[5_000usize, 20_000] {
        let (mut doc, mut stylist) = shadow_page(n);
        let mut store = stylist.compute(&input(&doc, &resolve, &[]));
        let mut full = f64::MAX;
        for _ in 0..3 {
            let t = Instant::now();
            store = stylist.compute(&input(&doc, &resolve, &[]));
            full = full.min(ms(t));
        }
        let _ = doc.take_changes();
        let elements = (0..doc.nodes.len() as NodeId).filter(|&e| doc.is_element(e)).count();
        let rows: Vec<NodeId> = (0..doc.nodes.len() as NodeId).filter(|&e| doc.attr(e, a::CLASS) == Some("row")).collect();
        let hosts: Vec<NodeId> = (0..doc.nodes.len() as NodeId).filter(|&e| doc.tag(e).as_str() == "x-card").collect();
        let mut res = [(f64::MAX, 0usize); 2];
        for k in 0..10 {
            for (j, target) in [rows[rows.len() / 2 + k], hosts[hosts.len() / 2 + k]].into_iter().enumerate() {
                let cls = if j == 0 { "row hot" } else { "c1 hot" };
                doc.element_mut(target).unwrap().set_attr(a::CLASS, cls);
                let t = Instant::now();
                let changes = doc.take_changes();
                store = stylist.restyle(&input(&doc, &resolve, &[]), &store, changes);
                let m = ms(t);
                if m < res[j].0 {
                    res[j] = (m, stylist.last_pass().1);
                }
                assert!(!stylist.last_pass().0, "the pass was a full one");
            }
        }
        println!("{n:>5} | {elements:>8} | {full:>12.2} | {:>8.3} ({}) | {:>8.3} ({})", res[0].0, res[0].1, res[1].0, res[1].1);
    }
}

/// A wrapper with about 5,000 descendants whose own inline style changes 60 times.
#[test]
#[ignore]
fn style_bench_container() {
    let resolve = |u: &str| Some(u.to_string());
    let mut s = String::from("<!doctype html><html><body><div id=wrap>");
    for i in 0..1250 {
        s.push_str(&format!("<div class='item c{}'><span>t</span><b>u</b><i>v</i></div>", i % 7));
    }
    s.push_str("</div></body></html>");
    let mut doc = html::parse(&s, false);
    let mut stylist = stylist_for(".item { padding: 1px } .c3 span { color: red } b { font-weight: 700 } #wrap { display: block }");
    let mut store = stylist.compute(&input(&doc, &resolve, &[]));
    let _ = doc.take_changes();
    let wrap = doc.element_by_id("wrap");
    println!("property | passes | ms per pass (mean) | elements restyled per pass | full passes");
    for prop in ["transform: translateX({}px)", "opacity: 0.{}", "width: {}px", "color: rgb({}, 0, 0)"] {
        let (mut total, mut restyled, mut fulls) = (0.0, 0usize, 0);
        for k in 0..60 {
            let v = prop.replace("{}", &(if prop.starts_with("opacity") { k % 9 + 1 } else { k + 1 }).to_string());
            doc.element_mut(wrap).unwrap().set_attr(a::STYLE, &v);
            let t = Instant::now();
            let changes = doc.take_changes();
            store = stylist.restyle(&input(&doc, &resolve, &[]), &store, changes);
            total += ms(t);
            let (full, n) = stylist.last_pass();
            restyled += n;
            fulls += full as usize;
        }
        println!("{:<10} | 60 | {:>8.3} | {:>6} | {}", prop.split(':').next().unwrap_or(""), total / 60.0, restyled / 60, fulls);
    }
}
