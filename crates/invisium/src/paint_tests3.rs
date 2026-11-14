//! The hit record against fields, the flattened tree, changes that come before the next paint,
//! its size, and invisible boxes.

use super::tests::P;
use crate::draw::Item;
use std::time::Instant;

#[test]
fn a_click_on_field_text_hits_the_field() {
    let t = P::new(
        "<input id=f value='hello world' style='display:block;width:300px;height:30px;font:16px Arial'>\
         <textarea id=ta style='display:block;width:300px;height:60px'>two\nlines</textarea>",
    );
    assert_eq!(t.hit_id(12.0, 15.0), "f");
    assert_eq!(t.hit_id(250.0, 15.0), "f");
    assert_eq!(t.hit_id(10.0, 45.0), "ta");
}

#[test]
fn a_slotted_element_is_hit_where_the_flattened_tree_puts_it() {
    let mut t = P::new("<div id=host><span id=light style='display:block;width:80px;height:20px'>slotted</span></div>");
    t.eval(
        "var r = document.getElementById('host').attachShadow({ mode: 'open' });\
         r.innerHTML = '<div style=\"height:100px\"></div><div style=\"padding-left:200px\"><slot></slot></div>';",
    );
    assert_eq!(t.hit_id(220.0, 110.0), "light");
    assert_ne!(t.hit_id(20.0, 10.0), "light");
}

#[test]
fn element_from_point_sees_changes_made_just_before_it() {
    let mut t = P::new(
        "<div id=back style='position:absolute;top:0;width:400px;height:100px'></div>\
         <div id=el style='position:absolute;top:0;width:100px;height:100px'></div>\
         <div id=a style='position:absolute;top:200px;width:400px;height:100px'></div>",
    );
    t.eval(
        "var el = document.getElementById('el');\
         console.log('before ' + document.elementFromPoint(10, 10).id);\
         el.style.transform = 'translateX(300px)';\
         console.log('moved ' + document.elementFromPoint(10, 10).id + ' ' + document.elementFromPoint(310, 10).id);\
         var x = document.createElement('div'); x.id = 'x';\
         x.style.cssText = 'position:absolute;z-index:5;top:0;width:50px;height:50px';\
         document.getElementById('a').appendChild(x);\
         console.log('added ' + document.elementFromPoint(10, 210).id);",
    );
    for line in ["before el", "moved back el", "added x"] {
        assert!(t.log.iter().any(|l| l == line), "{line}: {:?}", t.log);
    }
}

#[test]
fn hibernating_frees_the_hit_record() {
    let mut t = P::new("<div id=a></div>");
    assert_eq!(t.hit_id(5.0, 5.0), "a");
    assert!(t.p.hit_record_size().0 > 0);
    t.p.hibernate();
    assert_eq!(t.p.hit_record_size(), (0, 0, 0));
    t.update();
    assert_eq!(t.hit_id(5.0, 5.0), "a");
}

#[test]
fn an_invisible_box_draws_nothing_but_takes_the_pointer() {
    let t = P::new(
        "<div id=under style='position:relative;background:rgb(0,0,200)'></div>\
         <div id=ghost style='position:absolute;top:0;width:800px;opacity:0;background:rgb(200,0,0);box-shadow:0 0 4px #000;border:2px solid #000'>\
         some text <span style='display:inline-block;width:20px;height:20px;background:rgb(0,160,0)'></span></div>",
    );
    assert_eq!(t.hit_id(10.0, 10.0), "ghost");
    let items = &t.list().items;
    assert!(!items.iter().any(|i| matches!(i, Item::Glyphs { .. } | Item::Image { .. } | Item::Shadow { .. } | Item::Border { .. })), "{items:?}");
    assert!(!items.iter().any(|i| matches!(i, Item::Rect { color, .. } if (color.r, color.g, color.b) != (0, 0, 200))), "{items:?}");
}

/// Item 5: what the record costs on a large page (printed with `--nocapture`).
#[test]
fn the_hit_record_of_a_large_page_stays_small_and_quick() {
    let n = 50_000;
    let mut body = String::with_capacity(n * 60);
    for i in 0..n {
        // every box clips, every tenth is transformed (a stacking context with its own node)
        if i % 10 == 0 {
            body.push_str("<div style='overflow:hidden;height:2px;transform:rotate(1deg)'><i></i></div>");
        } else {
            body.push_str("<div style='overflow:hidden;height:2px'><i></i></div>");
        }
    }
    let t0 = Instant::now();
    let mut t = P::new(&body);
    let load = t0.elapsed().as_secs_f32();
    let t1 = Instant::now();
    t.p.invalidate();
    t.update();
    let repaint = t1.elapsed().as_secs_f32();
    let (entries, nodes, bytes) = t.p.hit_record_size();
    let t2 = Instant::now();
    t.p.hits_moved();
    let _ = t.hit_id(10.0, 10.0);
    let rebuild = t2.elapsed().as_secs_f32();
    let t3 = Instant::now();
    for k in 0..100 {
        let _ = t.hit_id(5.0 + k as f32, 300.0);
    }
    let lookups = t3.elapsed().as_secs_f32() / 100.0;
    eprintln!(
        "{n} boxes: load {load:.2}s, restyle+layout+paint {repaint:.3}s, record-only rebuild {rebuild:.3}s, \
         lookup {:.3}ms; record {entries} entries, {nodes} nodes, {bytes} bytes; list {} items",
        lookups * 1000.0,
        t.list().items.len()
    );
    assert!(entries >= n && nodes >= n);
    assert!(bytes < 64 << 20);
    assert!(rebuild < 2.0 && lookups < 0.05);
}

/// Item 7: a deep document, one stage at a time (run alone with `--ignored`: a stack overflow
/// ends the process). STAGE=parse|drop|style|layout|paint, DEPTH (default 100000).
#[test]
#[ignore]
fn very_deep_document_stages() {
    use crate::css::parser::MediaEnv;
    use crate::dom::NO_NODE;
    use crate::layout::{layout_document, LayoutInput};
    use crate::style::{StyleInput, Stylist};
    use std::collections::HashMap;
    let stage = std::env::var("STAGE").unwrap_or_else(|_| "paint".into());
    let n: usize = std::env::var("DEPTH").ok().and_then(|d| d.parse().ok()).unwrap_or(100_000);
    std::thread::Builder::new()
        .stack_size(32 << 20)
        .spawn(move || {
            let mut src = String::from("<!doctype html><body>");
            for _ in 0..n {
                src.push_str("<div style='position:relative'>");
            }
            let t0 = Instant::now();
            let doc = crate::html::parse(&src, false);
            eprintln!("{n}: parse ok {:.2}s, {} nodes", t0.elapsed().as_secs_f32(), doc.nodes.len());
            if stage == "drop" {
                drop(doc);
                eprintln!("drop ok");
                return;
            }
            if stage == "parse" {
                std::mem::forget(doc);
                return;
            }
            let resolve = |u: &str| Some(u.to_string());
            let mut stylist = Stylist::new();
            let input = StyleInput {
                doc: &doc,
                env: MediaEnv { width: 800.0, height: 600.0, dark: false },
                hover: &[],
                active: &[],
                focus: NO_NODE,
                target: NO_NODE,
                resolve: &resolve,
                scripting: false,
                animated: None,
            };
            let t1 = Instant::now();
            let mut styles = stylist.compute(&input);
            eprintln!("style ok {:.2}s", t1.elapsed().as_secs_f32());
            if stage == "style" {
                std::mem::forget((doc, styles));
                return;
            }
            let mut fonts = crate::text::FontSystem::new();
            let images = HashMap::new();
            let t2 = Instant::now();
            let mut tree = layout_document(LayoutInput { doc: &doc, styles: &mut styles, fonts: &mut fonts, viewport_w: 800.0, viewport_h: 600.0, image_sizes: &images });
            eprintln!("layout ok {:.2}s, {} boxes", t2.elapsed().as_secs_f32(), tree.boxes.len());
            if stage == "paint" {
                let (im, bg, fv) = (HashMap::new(), HashMap::new(), HashMap::new());
                let t3 = Instant::now();
                let out = crate::paint::paint(
                    &mut tree,
                    crate::paint::PaintInput {
                        doc: &doc,
                        styles: &styles,
                        fonts: &mut fonts,
                        images: &im,
                        bg_images: &bg,
                        form_values: &fv,
                        focus: NO_NODE,
                        caret_on: false,
                        fields: None,
                        viewport_w: 800.0,
                        viewport_h: 600.0,
                    },
                );
                eprintln!("paint ok {:.2}s, {} hit entries", t3.elapsed().as_secs_f32(), out.hits.size().0);
                std::mem::forget(out);
            }
            std::mem::forget((doc, styles, tree));
        })
        .unwrap()
        .join()
        .expect("no overflow");
}
