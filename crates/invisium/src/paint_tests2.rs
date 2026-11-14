//! Hit testing follows the painting order; normal-flow phases; `::backdrop`; the top layer's
//! bounds and removal paths; deep nesting.

use super::tests::P;
use crate::draw::Item;
use crate::dom::NO_NODE;
use crate::page::PageAction;
use std::time::Instant;

impl P {
    /// The id of the element hit at a viewport point (or its tag, or "-" for nothing).
    pub(super) fn hit_id(&self, x: f32, y: f32) -> String {
        let doc = self.p.document();
        let first = self.p.element_at(x, y);
        if first == NO_NODE {
            return "-".into();
        }
        let mut n = first;
        while n != NO_NODE && doc.is_element(n) {
            if let Some(id) = doc.attr(n, crate::atom::a::ID) {
                return id.to_string();
            }
            n = doc.parent(n);
        }
        doc.tag(first).as_str().to_string()
    }

    fn glyphs_at(&self) -> usize {
        self.list().items.iter().position(|i| matches!(i, Item::Glyphs { .. })).expect("text")
    }
}

#[test]
fn what_is_drawn_on_top_is_what_is_hit() {
    // a z:9999 button inside a translucent box stays under a later z:1 sibling
    let t = P::new(
        "<div style='opacity:.99;height:100px'><div id=a style='position:relative;z-index:9999;width:100px'></div></div>\
         <div id=cover style='position:relative;z-index:1;margin-top:-100px;height:100px;background:#00c'></div>",
    );
    assert_eq!(t.hit_id(10.0, 10.0), "cover");
    // a flex item's z-index lifts it over a later item
    let t = P::new("<div style='display:flex'><div id=y style='z-index:2;width:100px'></div><div id=x style='margin-left:-50px;width:100px'></div></div>");
    assert_eq!(t.hit_id(75.0, 10.0), "y");
    assert_eq!(t.hit_id(120.0, 10.0), "x");
    // a fixed header is painted under later positioned content, and so is hit under it
    let t = P::new("<header id=h style='position:fixed;top:0;width:800px;height:50px'></header><div id=c style='position:relative'></div>");
    assert_eq!(t.hit_id(10.0, 10.0), "c");
}

#[test]
fn each_stacking_rule_hits_as_it_paints() {
    let t = P::new(
        "<div id=p style='position:relative'><div id=g style='position:absolute;z-index:2;width:50px'></div></div>\
         <div id=s style='position:relative;z-index:1;top:-50px'></div>",
    );
    assert_eq!(t.hit_id(10.0, 10.0), "g");
    assert_eq!(t.hit_id(100.0, 10.0), "s");
    let t = P::new(
        "<div id=ctx style='position:relative;z-index:0;height:120px'><div id=flow style='width:100px'></div>\
         <div id=neg style='position:absolute;top:0;z-index:-1;width:200px'></div></div>",
    );
    assert_eq!(t.hit_id(10.0, 10.0), "flow");
    assert_eq!(t.hit_id(150.0, 10.0), "neg");
    assert_eq!(t.hit_id(150.0, 100.0), "ctx");
    for prop in ["opacity:0.9", "transform:rotate(0.1deg)", "filter:blur(1px)", "isolation:isolate", "will-change:transform", "position:sticky;top:0"] {
        let t = P::new(&format!(
            "<div id=r style='{prop}'><div id=g style='position:absolute;z-index:5;width:50px'></div></div>\
             <div id=b style='position:relative;z-index:1;top:-50px'></div>"
        ));
        assert_eq!(t.hit_id(10.0, 10.0), "b", "{prop}");
    }
    let t = P::new(
        "<div style='position:relative;z-index:1'><div id=g style='position:absolute;z-index:9999;width:50px'></div></div>\
         <div id=b style='position:relative;z-index:2;top:-50px'></div>",
    );
    assert_eq!(t.hit_id(10.0, 10.0), "b");
}

#[test]
fn hit_testing_keeps_clips_transforms_pointer_events_and_invisible_boxes() {
    // clipped away outside its overflow:hidden parent
    let t = P::new("<div id=clip style='overflow:hidden;width:100px'><div id=wide style='width:300px'></div></div>");
    assert_eq!(t.hit_id(50.0, 10.0), "wide");
    assert_eq!(t.hit_id(200.0, 10.0), "body");
    // pointer-events: none and visibility: hidden let the point through; opacity 0 does not
    let t = P::new(
        "<div id=under style='position:relative'></div>\
         <div id=pe style='position:absolute;top:0;width:800px;pointer-events:none'></div>\
         <div id=vis style='position:absolute;top:0;width:400px;visibility:hidden'></div>",
    );
    assert_eq!(t.hit_id(10.0, 10.0), "under");
    let t = P::new("<div id=under style='position:relative'></div><div id=ghost style='position:absolute;top:0;width:800px;opacity:0'></div>");
    assert_eq!(t.hit_id(10.0, 10.0), "ghost");
    assert!(!t.list().items.iter().any(|i| matches!(i, Item::Rect { color, .. } if color.a == 0)));
    // a rotated box is hit where it is drawn
    let t = P::new("<div style='height:200px'></div><div id=rot style='transform:rotate(45deg);width:100px;height:100px;margin-left:100px'></div>");
    assert_eq!(t.hit_id(150.0, 250.0), "rot");
    assert_eq!(t.hit_id(105.0, 205.0), "body");
    // fixed boxes stay put when the document scrolls
    let mut t = P::new("<div id=bar style='position:fixed;top:0;width:800px;height:30px'></div><div style='height:3000px'></div>");
    t.p.scroll_by(0.0, 500.0);
    t.update();
    assert_eq!(t.hit_id(10.0, 10.0), "bar");
}

#[test]
fn normal_flow_paints_block_backgrounds_then_floats_then_inline_content() {
    // a float covers the background of a later block; that block's text covers the float
    let t = P::new(
        "<div style='float:left;width:50px;height:50px;background:rgb(200,0,0)'></div>\
         <div style='background:rgb(0,0,200)'>text</div>",
    );
    let (red, blue, text) = (t.at((200, 0, 0)), t.at((0, 0, 200)), t.glyphs_at());
    assert!(blue < red && red < text, "block {blue} float {red} text {text}");
    // an earlier block's text stays over a later block's background
    let t = P::new("<div style='height:20px'>text</div><div style='margin-top:-20px;height:20px;background:rgb(0,0,200)'></div>");
    assert!(t.at((0, 0, 200)) < t.glyphs_at());
}

#[test]
fn author_backdrop_styles_are_painted() {
    let mut t = P::new("<style>dialog::backdrop { background: rgb(0, 160, 0) }</style><dialog id=d>x</dialog>");
    t.eval("document.getElementById('d').showModal()");
    let at = t.at((0, 160, 0));
    assert!(matches!(&t.list().items[at], Item::Rect { rect, .. } if rect.w == 800.0 && rect.h == 600.0));
    assert!(matches!(t.list().items[at - 1], Item::PushFixed));
    assert!(!t.list().items.iter().any(|i| matches!(i, Item::Rect { color, .. } if color.a == 26)));
}

#[test]
fn removing_a_modal_dialog_any_way_takes_it_off_the_top_layer() {
    let mut t = P::new("<div id=box><dialog id=d>x</dialog></div><dialog id=e>y</dialog>");
    t.eval(
        "document.getElementById('d').showModal(); document.getElementById('box').innerHTML = '<p>gone</p>';\
         console.log('inner ' + document.querySelectorAll(':modal').length);\
         var e = document.getElementById('e'); e.showModal(); e.replaceWith(document.createElement('p'));\
         console.log('replaced ' + document.querySelectorAll(':modal').length + ' ' + e.matches(':modal'));",
    );
    assert!(t.log.iter().any(|l| l == "inner 0"), "{:?}", t.log);
    assert!(t.log.iter().any(|l| l == "replaced 0 false"), "{:?}", t.log);
    assert!(t.p.document().top_layer.is_empty());
}

#[test]
fn the_top_layer_is_bounded_and_256_dialogs_paint_and_hit_quickly() {
    let mut t = P::new("");
    t.eval(
        "for (var i = 0; i < 257; i++) { var d = document.createElement('dialog'); d.id = 'd' + i; document.body.appendChild(d); d.showModal(); }\
         console.log('open ' + document.querySelectorAll(':modal').length + ' ' + document.getElementById('d256').open);",
    );
    assert!(t.log.iter().any(|l| l == "open 256 false"), "{:?}", t.log);
    let t0 = Instant::now();
    t.p.invalidate();
    t.update();
    let hit = t.hit_id(400.0, 300.0);
    assert_eq!(hit, "d255");
    assert!(t0.elapsed().as_secs_f32() < 5.0, "{:?}", t0.elapsed());
    assert!(matches!(t.p.click(1.0, 1.0, false), PageAction::None | PageAction::Redraw));
}

/// Deep nesting (each level is a box inside the previous one), in a thread with the stack a
/// page thread has.
fn deep(style: &str) -> (String, f32) {
    let style = style.to_string();
    std::thread::Builder::new()
        .stack_size(32 << 20)
        .spawn(move || {
            let n = 20_000;
            let mut body = String::with_capacity(n * 40);
            for _ in 0..n {
                body.push_str(&format!("<div style='{style}'>"));
            }
            body.push_str("<span id=leaf>leaf</span>");
            let t0 = Instant::now();
            let mut t = P::new(&body);
            t.update();
            let hit = t.hit_id(5.0, 5.0);
            (hit, t0.elapsed().as_secs_f32())
        })
        .unwrap()
        .join()
        .expect("no stack overflow")
}

#[test]
fn deep_nesting_does_not_overflow_or_crawl() {
    for style in ["position:relative", "opacity:0.99", "margin:0"] {
        let (hit, secs) = deep(style);
        assert!(secs < 5.0, "{style}: {secs}s");
        assert_ne!(hit, "", "{style}");
        eprintln!("{style}: hit {hit} in {secs:.2}s");
    }
}
