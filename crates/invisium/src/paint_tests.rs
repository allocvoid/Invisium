//! Painting order: stacking contexts (CSS 2.2 appendix E) and the top layer of modal dialogs.

use crate::draw::{DrawList, Item};
use crate::page::{Page, PageConfig, UrlJoin};
use crate::text::FontSystem;
use std::cell::RefCell;
use std::rc::Rc;

fn join() -> UrlJoin {
    Rc::new(|base: &str, r: &str| if r.is_empty() { Some(base.to_string()) } else { Some(format!("https://example.test/{}", r.trim_start_matches('/'))) })
}

pub(super) struct P {
    pub(super) p: Page,
    pub(super) fonts: Rc<RefCell<FontSystem>>,
    pub(super) log: Vec<String>,
}

impl P {
    pub(super) fn new(body: &str) -> P {
        let cfg = PageConfig { scripting: true, ..PageConfig::default() };
        let html = format!("<!doctype html><html><head><style>html,body{{margin:0}} div{{height:50px}}</style></head><body>{body}</body></html>");
        let mut p = Page::new("https://example.test/", &html, join(), (800.0, 600.0), cfg);
        let fonts = Rc::new(RefCell::new(FontSystem::new()));
        p.set_fonts(fonts.clone());
        let mut t = P { p, fonts, log: Vec::new() };
        t.update();
        t
    }

    pub(super) fn update(&mut self) {
        for i in 0..2 {
            self.p.pump(i as f64);
            self.p.update(&mut self.fonts.borrow_mut());
        }
        self.log.extend(self.p.take_console().into_iter().map(|m| m.text));
    }

    pub(super) fn eval(&mut self, js: &str) {
        self.p.eval(js);
        self.update();
    }

    pub(super) fn list(&self) -> &DrawList {
        self.p.display_list()
    }

    /// Index of the first rectangle painted in this colour.
    pub(super) fn at(&self, rgb: (u8, u8, u8)) -> usize {
        self.list()
            .items
            .iter()
            .position(|i| matches!(i, Item::Rect { color, .. } if (color.r, color.g, color.b) == rgb && color.a > 30))
            .unwrap_or_else(|| panic!("no rect in {rgb:?}"))
    }

    /// (open clips, open transforms) at a list index.
    pub(super) fn open_at(&self, at: usize) -> (i32, i32) {
        let (mut c, mut t) = (0, 0);
        for i in &self.list().items[..at] {
            match i {
                Item::PushClip { .. } => c += 1,
                Item::PopClip => c -= 1,
                Item::PushTransform { .. } => t += 1,
                Item::PopTransform => t -= 1,
                _ => {}
            }
        }
        (c, t)
    }

    pub(super) fn rect_of(&self, at: usize) -> (f32, f32, f32, f32) {
        match &self.list().items[at] {
            Item::Rect { rect, .. } => (rect.x, rect.y, rect.w, rect.h),
            _ => unreachable!(),
        }
    }
}

const RED: (u8, u8, u8) = (200, 0, 0);
const GREEN: (u8, u8, u8) = (0, 160, 0);
const BLUE: (u8, u8, u8) = (0, 0, 200);
const GREY: (u8, u8, u8) = (90, 90, 90);
const YELLOW: (u8, u8, u8) = (220, 220, 0);

// ───────────── the top layer ─────────────

#[test]
fn a_modal_dialog_paints_over_later_positioned_content_whatever_its_ancestors() {
    // the dialog sits early in the document, inside a transformed, clipping, translucent box;
    // later positioned boxes would cover it in normal stacking order
    let mut t = P::new(
        "<div id=wrap style='transform:scale(0.5);overflow:hidden;opacity:0.5;height:10px'>\
           <dialog id=d style='background:rgb(0,160,0);width:200px;height:100px;padding:0;border:0'></dialog></div>\
         <div style='position:relative;background:rgb(200,0,0);height:600px'></div>\
         <div style='position:absolute;z-index:50;top:0;left:0;width:800px;background:rgb(0,0,200)'></div>",
    );
    t.eval("document.getElementById('d').showModal(); console.log(document.querySelector(':modal').id)");
    assert!(t.log.iter().any(|l| l == "d"), "{:?}", t.log);
    let (red, blue, green) = (t.at(RED), t.at(BLUE), t.at(GREEN));
    assert!(red < blue && blue < green, "red {red} blue {blue} dialog {green}");
    // the backdrop lies between the document and the dialog
    let backdrop = t.list().items.iter().position(|i| matches!(i, Item::Rect { color, .. } if color.a == 26)).expect("backdrop");
    assert!(blue < backdrop && backdrop < green);
    // not scaled, clipped or faded by its ancestors; centred in the 800x600 viewport
    assert_eq!(t.open_at(green), (0, 0));
    assert_eq!(t.rect_of(green), (300.0, 250.0, 200.0, 100.0));
    assert!(matches!(&t.list().items[green], Item::Rect { color, .. } if color.a == 255));
}

#[test]
fn show_modal_close_and_the_modal_state() {
    let mut t = P::new("<dialog id=d>x</dialog><dialog id=n>y</dialog>");
    t.eval(
        "var d = document.getElementById('d'), n = document.getElementById('n');\
         d.addEventListener('close', function () { console.log('close ' + d.returnValue); });\
         d.showModal();\
         try { d.showModal(); } catch (e) { console.log('again ' + e.name); }\
         var loose = document.createElement('dialog');\
         try { loose.showModal(); } catch (e) { console.log('loose ' + e.name); }\
         n.show();\
         console.log('modal ' + document.querySelectorAll(':modal').length + ' ' + d.matches(':modal') + ' ' + n.matches(':modal'));\
         console.log('pos ' + getComputedStyle(d).position + ' ' + getComputedStyle(n).position);\
         d.close('done');\
         console.log('after ' + d.open + ' ' + document.querySelectorAll(':modal').length);\
         d.showModal(); d.removeAttribute('open');\
         console.log('attr ' + document.querySelectorAll(':modal').length);\
         d.setAttribute('open', ''); console.log('reopened ' + d.matches(':modal'));\
         d.removeAttribute('open'); d.showModal(); d.remove();\
         console.log('removed ' + d.matches(':modal'));",
    );
    for line in ["again InvalidStateError", "loose InvalidStateError", "modal 1 true false", "pos fixed absolute", "close done", "after false 0", "attr 0", "reopened false", "removed false"] {
        assert!(t.log.iter().any(|l| l == line), "{line}: {:?}", t.log);
    }
}

#[test]
fn a_modal_dialog_makes_the_document_inert_and_escape_closes_it() {
    let mut t = P::new(
        "<button id=under style='position:absolute;left:0;top:0;width:200px;height:200px'>under</button>\
         <dialog id=d style='width:100px;height:60px;padding:0;border:0'><button id=in style='width:100px;height:60px'>in</button></dialog>",
    );
    t.eval(
        "document.addEventListener('click', function (e) { console.log('click ' + e.target.id); });\
         var d = document.getElementById('d'); var veto = true;\
         d.addEventListener('cancel', function (e) { console.log('cancel'); if (veto) { veto = false; e.preventDefault(); } });\
         d.addEventListener('close', function () { console.log('closed'); });\
         d.showModal();",
    );
    t.p.click(10.0, 10.0, false); // on `under`, which is inert now: the click lands on the dialog
    t.p.click(400.0, 300.0, false); // the button inside the centred dialog
    t.update();
    assert!(t.log.iter().any(|l| l == "click d"), "{:?}", t.log);
    assert!(t.log.iter().any(|l| l == "click in"), "{:?}", t.log);
    assert!(!t.log.iter().any(|l| l == "click under"), "{:?}", t.log);
    t.p.escape(); // cancelled by the page
    t.update();
    assert!(t.p.document().is_modal(t.p.document().element_by_id("d")));
    t.p.escape();
    t.update();
    assert_eq!(t.log.iter().filter(|l| *l == "cancel").count(), 2);
    assert!(t.log.iter().any(|l| l == "closed"), "{:?}", t.log);
    assert!(t.p.document().top_layer.is_empty());
    t.p.click(10.0, 10.0, false);
    t.update();
    assert!(t.log.iter().any(|l| l == "click under"), "{:?}", t.log);
}

#[test]
fn a_dialog_form_closes_its_dialog() {
    let mut t = P::new("<dialog id=d><form method=dialog><button id=ok style='width:80px;height:40px'>ok</button></form></dialog>");
    t.eval("var d = document.getElementById('d'); d.addEventListener('close', function () { console.log('closed'); }); d.showModal();");
    t.p.click(400.0, 300.0, false);
    t.update();
    assert!(t.log.iter().any(|l| l == "closed"), "{:?}", t.log);
    assert!(t.p.document().top_layer.is_empty());
}

// ───────────── stacking contexts ─────────────

#[test]
fn a_positioned_box_with_z_index_auto_is_not_a_stacking_context() {
    // the green child (z 2) of a z:auto parent stacks against the blue sibling (z 1)
    let t = P::new(
        "<div style='position:relative;background:rgb(200,0,0)'><div style='position:absolute;z-index:2;background:rgb(0,160,0);width:50px'></div></div>\
         <div style='position:relative;z-index:1;top:-50px;background:rgb(0,0,200)'></div>",
    );
    let (red, green, blue) = (t.at(RED), t.at(GREEN), t.at(BLUE));
    assert!(red < blue && blue < green, "red {red} blue {blue} green {green}");
}

#[test]
fn z_index_auto_boxes_and_their_positioned_descendants_paint_in_tree_order() {
    let t = P::new(
        "<div style='position:relative;background:rgb(200,0,0)'><div style='position:absolute;background:rgb(0,160,0);width:50px'></div></div>\
         <div style='position:relative;top:-50px;background:rgb(0,0,200)'></div>",
    );
    let (red, green, blue) = (t.at(RED), t.at(GREEN), t.at(BLUE));
    assert!(red < green && green < blue, "red {red} green {green} blue {blue}");
}

#[test]
fn negative_z_index_paints_over_the_context_background_and_under_its_flow() {
    let t = P::new(
        "<div style='position:relative;z-index:0;background:rgb(90,90,90);height:120px'>\
           <div style='background:rgb(220,220,0)'></div>\
           <div style='position:absolute;top:0;z-index:-1;background:rgb(0,160,0);width:50px'></div>\
           <div style='position:absolute;top:0;z-index:-5;background:rgb(0,0,200);width:60px'></div></div>",
    );
    let (grey, yellow, green, blue) = (t.at(GREY), t.at(YELLOW), t.at(GREEN), t.at(BLUE));
    assert!(grey < blue && blue < green && green < yellow, "grey {grey} -5 {blue} -1 {green} flow {yellow}");
}

#[test]
fn properties_that_create_stacking_contexts_keep_their_children_inside() {
    for prop in [
        "opacity:0.9",
        "transform:rotate(1deg)",
        "filter:blur(1px)",
        "isolation:isolate",
        "will-change:transform",
        "position:fixed;top:0;left:0;width:300px",
        "position:sticky;top:0",
        "contain:paint",
        "mix-blend-mode:multiply",
    ] {
        let t = P::new(&format!(
            "<div style='{prop};background:rgb(200,0,0)'><div style='position:absolute;z-index:5;background:rgb(0,160,0);width:50px'></div></div>\
             <div style='position:relative;z-index:1;top:-50px;background:rgb(0,0,200)'></div>"
        ));
        let (red, green, blue) = (t.at(RED), t.at(GREEN), t.at(BLUE));
        assert!(red < green && green < blue, "{prop}: red {red} green {green} blue {blue}");
    }
    // without one of them the z:5 child goes over the z:1 sibling
    let t = P::new(
        "<div style='background:rgb(200,0,0)'><div style='position:absolute;z-index:5;background:rgb(0,160,0);width:50px'></div></div>\
         <div style='position:relative;z-index:1;top:-50px;background:rgb(0,0,200)'></div>",
    );
    assert!(t.at(BLUE) < t.at(GREEN));
}

#[test]
fn a_translucent_or_transformed_block_paints_over_later_normal_flow() {
    let t = P::new("<div style='opacity:0.5;background:rgb(200,0,0)'></div><div style='margin-top:-20px;background:rgb(0,0,200)'></div>");
    assert!(t.at(BLUE) < t.at(RED));
}

#[test]
fn flex_and_grid_items_with_z_index_are_stacked() {
    for display in ["flex", "grid"] {
        let t = P::new(&format!(
            "<div style='display:{display}'><div style='z-index:1;background:rgb(200,0,0);width:100px'></div>\
             <div style='background:rgb(0,0,200);width:100px'></div></div>"
        ));
        assert!(t.at(BLUE) < t.at(RED), "{display}");
    }
}

#[test]
fn nested_contexts_and_ties() {
    // a z:9999 child of a z:1 parent stays under the parent's z:2 sibling
    let t = P::new(
        "<div style='position:relative;z-index:1;background:rgb(200,0,0)'><div style='position:absolute;z-index:9999;background:rgb(0,160,0);width:50px'></div></div>\
         <div style='position:relative;z-index:2;top:-50px;background:rgb(0,0,200)'></div>",
    );
    let (red, green, blue) = (t.at(RED), t.at(GREEN), t.at(BLUE));
    assert!(red < green && green < blue);
    // smallest z first, tree order within a tie
    let t = P::new(
        "<div style='position:absolute;z-index:3;background:rgb(200,0,0);width:10px'></div>\
         <div style='position:absolute;z-index:1;background:rgb(0,160,0);width:10px'></div>\
         <div style='position:absolute;z-index:1;background:rgb(0,0,200);width:10px'></div>",
    );
    let (red, green, blue) = (t.at(RED), t.at(GREEN), t.at(BLUE));
    assert!(green < blue && blue < red);
}

#[test]
fn fixed_bars_sticky_headers_and_menus_in_transformed_parents() {
    // a fixed bar earlier in the document covers the normal flow after it
    let t = P::new("<div style='position:fixed;top:0;width:800px;background:rgb(200,0,0)'></div><div style='background:rgb(0,0,200)'></div>");
    assert!(t.at(BLUE) < t.at(RED));
    assert!(matches!(t.list().items[t.at(RED) - 1], Item::PushFixed));
    // a sticky header covers the content after it
    let t = P::new("<div style='position:sticky;top:0;background:rgb(200,0,0)'></div><div style='margin-top:-10px;background:rgb(0,0,200)'></div>");
    assert!(t.at(BLUE) < t.at(RED));
    // a menu inside a transformed parent moves with it and covers the content after it
    let t = P::new(
        "<div style='transform:rotate(10deg);background:rgb(90,90,90)'><div style='position:absolute;top:40px;background:rgb(0,160,0);width:80px;height:200px'></div></div>\
         <div style='background:rgb(0,0,200)'></div>",
    );
    let (grey, green, blue) = (t.at(GREY), t.at(GREEN), t.at(BLUE));
    assert!(blue < grey && grey < green);
    assert_eq!(t.open_at(green).1, 1);
}
