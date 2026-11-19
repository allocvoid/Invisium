//! What a right click hit (`page_context.rs`).

use super::super::{EditKey, Page, PageConfig, PointerButton, UrlJoin};
use super::{ContextInfo, MAX_CONTEXT_URL};
use crate::dom::live::Point;
use crate::text::FontSystem;
use std::cell::RefCell;
use std::rc::Rc;

const STYLE: &str = "<style>body{margin:0;font-size:16px} .at{position:absolute;display:block;margin:0;padding:0;border:0}</style>";

fn join() -> UrlJoin {
    Rc::new(|base: &str, r: &str| {
        Some(if r.contains(':') {
            r.to_string()
        } else {
            let root = base.find("://").and_then(|i| base[i + 3..].find('/').map(|j| &base[..i + 3 + j])).unwrap_or(base);
            format!("{root}/{}", r.trim_start_matches('/'))
        })
    })
}

struct T {
    p: Page,
    fonts: Rc<RefCell<FontSystem>>,
}

impl T {
    fn new(body: &str, scripting: bool) -> T {
        let cfg = PageConfig { scripting, ..PageConfig::default() };
        let p = Page::new("https://example.test/", &format!("{STYLE}{body}"), join(), (800.0, 600.0), cfg);
        let mut t = T { p, fonts: Rc::new(RefCell::new(FontSystem::new())) };
        t.p.set_fonts(t.fonts.clone());
        t.step();
        t
    }

    fn step(&mut self) {
        for i in 0..8 {
            if !self.p.pump(i as f64) {
                break;
            }
        }
        self.p.update(&mut self.fonts.borrow_mut());
    }

    /// A right click as the window sends it: down, up, then the question.
    fn right_click(&mut self, x: f32, y: f32) -> ContextInfo {
        self.p.press(x, y, PointerButton::Secondary);
        self.p.release(x, y, PointerButton::Secondary, false);
        let info = self.p.context_at(x, y, false);
        self.step();
        info
    }
}

#[test]
fn a_link_and_an_image_are_reported_resolved() {
    let mut t = T::new(
        "<a class=at href='/next.html?q=1' style='left:10px;top:10px;width:100px;height:20px'>go</a>\
         <a href='https://other.test/x'><img class=at src='pic.png' style='left:10px;top:50px;width:50px;height:50px'></a>\
         <img class=at srcset='b.png 2x, a.png 1x' style='left:100px;top:50px;width:50px;height:50px'>",
        false,
    );
    let i = t.right_click(20.0, 20.0);
    assert_eq!(i.link.as_deref(), Some("https://example.test/next.html?q=1"));
    assert_eq!(i.image, None);
    assert!(!i.editable && !i.in_selection && !i.cancelled && !i.in_frame);
    let i = t.right_click(30.0, 70.0);
    assert_eq!(i.link.as_deref(), Some("https://other.test/x"));
    assert_eq!(i.image.as_deref(), Some("https://example.test/pic.png"));
    // the srcset candidate the engine shows
    let i = t.right_click(120.0, 70.0);
    assert_eq!((i.link, i.image.as_deref()), (None, Some("https://example.test/a.png")));
    // nothing there
    assert_eq!(t.right_click(500.0, 500.0), ContextInfo::default());
}

#[test]
fn an_address_longer_than_the_bound_is_left_out_not_cut() {
    let long = format!("/{}", "a".repeat(MAX_CONTEXT_URL + 10));
    let mut t = T::new(&format!("<a class=at href='{long}' style='left:0;top:0;width:100px;height:20px'>x</a>"), false);
    assert_eq!(t.right_click(5.0, 5.0).link, None);
}

#[test]
fn through_a_scrolled_box_and_a_transform() {
    let mut t = T::new(
        "<div class=at id=box style='left:0;top:0;width:200px;height:100px;overflow:auto'>\
           <div style='height:300px'></div><a href='/deep.html' style='display:block;height:20px'>deep</a></div>\
         <div class=at style='left:300px;top:0;width:100px;height:40px;transform:translate(200px,100px)'>\
           <a href='/moved.html' style='display:block;height:40px'>moved</a></div>",
        false,
    );
    // under the box's top before scrolling: no link
    assert_eq!(t.right_click(50.0, 10.0).link, None);
    // scrolled to its end (220 px): the link (laid out at 300) is drawn at 80..100
    t.p.wheel_at(50.0, 50.0, 0.0, 400.0);
    let mut now = 0.0;
    for _ in 0..200 {
        now += 16.0;
        t.p.frame(now);
        t.step();
        if !t.p.wants_frame() {
            break;
        }
    }
    assert_eq!(t.right_click(50.0, 90.0).link.as_deref(), Some("https://example.test/deep.html"));
    assert_eq!(t.right_click(50.0, 40.0).link, None);
    // drawn moved: found where it is drawn, not where it was laid out
    assert_eq!(t.right_click(510.0, 120.0).link.as_deref(), Some("https://example.test/moved.html"));
    assert_eq!(t.right_click(310.0, 20.0).link, None);
}

#[test]
fn the_selection_is_reported_only_when_the_point_is_on_it() {
    let mut t = T::new("<p class=at id=p style='left:0;top:200px;width:700px'>hello world and more</p>", false);
    let text = t.p.doc.children(t.p.doc.element_by_id("p")).next().expect("the text");
    t.p.set_sel(Point { node: text, off: 0 }, Point { node: text, off: 5 });
    t.step();
    let on = t.right_click(4.0, 208.0);
    assert!(on.in_selection, "{on:?}");
    assert_eq!(on.selection.as_deref(), Some("hello"));
    let off = t.right_click(600.0, 208.0);
    assert!(!off.in_selection && off.selection.is_none(), "{off:?}");
    assert!(t.p.has_selection(), "a right click keeps the selection");
}

#[test]
fn a_text_field_takes_the_keyboard_and_says_what_it_is() {
    let mut t = T::new(
        "<input class=at id=a value='some text' style='left:0;top:0;width:200px;height:24px'>\
         <input class=at id=pw type=password value='secret' style='left:0;top:40px;width:200px;height:24px'>\
         <textarea class=at id=ro readonly style='left:0;top:80px;width:200px;height:40px'>fixed</textarea>",
        false,
    );
    assert!(!t.p.has_text_focus());
    let a = t.right_click(10.0, 10.0);
    assert!(a.editable && !a.password && !a.read_only && !a.field_selection, "{a:?}");
    assert!(t.p.has_text_focus(), "the field has the keyboard after the right click");
    t.p.edit_key(EditKey::SelectAll, false, false);
    assert!(t.right_click(10.0, 10.0).field_selection);
    let pw = t.right_click(10.0, 50.0);
    assert!(pw.editable && pw.password, "{pw:?}");
    let ro = t.right_click(10.0, 90.0);
    assert!(ro.editable && ro.read_only, "{ro:?}");
}

#[test]
fn a_cancelled_contextmenu_is_told_once_and_shift_or_the_menu_key_decide_firing() {
    let mut t = T::new(
        "<div class=at id=d style='left:0;top:0;width:100px;height:100px'>x</div>\
         <script>var n = 0; document.getElementById('d').addEventListener('contextmenu', e => { n++; e.preventDefault(); });</script>",
        true,
    );
    let i = t.right_click(10.0, 10.0);
    assert!(i.cancelled);
    // the question again (no new click): not cancelled any more
    assert!(!t.p.context_at(10.0, 10.0, false).cancelled);
    // outside the listener's element: not cancelled
    assert!(!t.right_click(300.0, 300.0).cancelled);
    // the menu key fires the event itself
    assert!(t.p.context_at(10.0, 10.0, true).cancelled);
    // a question without firing (Shift+right-click: the window sends no click) fires nothing
    t.p.eval("n = 0");
    t.p.press(10.0, 10.0, PointerButton::Secondary);
    t.p.release_outside(PointerButton::Secondary);
    assert!(!t.p.context_at(10.0, 10.0, false).cancelled);
    t.p.eval("console.log('n=' + n)");
    let log: Vec<String> = t.p.take_console().into_iter().map(|m| m.text).collect();
    assert!(log.iter().any(|l| l == "n=0"), "{log:?}");
}

#[test]
fn an_image_counts_as_loaded_only_once_it_was_decoded_for_the_element() {
    let mut t = T::new("<img class=at src='https://x.test/setup.exe' style='left:0;top:0;width:50px;height:50px'>", false);
    let i = t.right_click(10.0, 10.0);
    assert_eq!((i.image.as_deref(), i.image_loaded), (Some("https://x.test/setup.exe"), false));
    let img = crate::paint::PaintImage { id: 7, width: 50.0, height: 50.0 };
    t.p.image_ready("https://x.test/setup.exe", img);
    t.step();
    assert!(t.right_click(10.0, 10.0).image_loaded);
}

#[test]
fn the_field_is_named_and_only_it_matches_the_keyboard() {
    let mut t = T::new(
        "<input class=at id=a style='left:0;top:0;width:200px;height:24px'>\
         <input class=at id=b style='left:0;top:40px;width:200px;height:24px'>",
        true,
    );
    let a = t.right_click(10.0, 10.0);
    assert!(a.field != 0 && t.p.focused_field() == a.field);
    let b = t.right_click(10.0, 50.0);
    assert!(b.field != 0 && b.field != a.field);
    // script moves the keyboard: the name no longer matches
    t.p.eval("document.getElementById('a').focus()");
    assert_eq!(t.p.focused_field(), a.field);
    assert_ne!(t.p.focused_field(), b.field);
    t.p.eval("document.activeElement.blur()");
    assert_eq!(t.p.focused_field(), 0);
}

#[test]
fn the_menu_key_over_a_field_in_a_frame_gives_the_frame_the_keyboard() {
    let mut t = T::new(
        "<input class=at id=top style='left:0;top:0;width:90px;height:24px'>\
         <iframe class=at src='https://framed.test/f.html' style='left:100px;top:100px;width:300px;height:200px'></iframe>",
        false,
    );
    let reqs = t.p.take_frame_requests();
    t.p.frame_loaded(reqs[0].node, &reqs[0].url, "<body style='margin:0'><input id=in style='display:block;margin:0;width:200px;height:24px'>", false);
    t.step();
    t.step();
    // the top document's field has the keyboard first
    let top = t.p.context_at(10.0, 10.0, true);
    assert_eq!(t.p.focused_field(), top.field);
    // no press: the menu key over the framed field
    let i = t.p.context_at(110.0, 110.0, true);
    assert!(i.in_frame && i.editable && i.field != 0, "{i:?}");
    assert_eq!(t.p.focused_field(), i.field, "edits reach the frame's field");
    // and back: the top field again
    let again = t.p.context_at(10.0, 10.0, true);
    assert_eq!(t.p.focused_field(), again.field);
    assert_eq!(again.field, top.field);
}

#[test]
fn inside_a_frame_the_answer_is_the_frames_document() {
    let mut t = T::new("<iframe class=at src='https://framed.test/f.html' style='left:100px;top:100px;width:300px;height:200px'></iframe>", false);
    let reqs = t.p.take_frame_requests();
    assert_eq!(reqs.len(), 1);
    t.p.frame_loaded(reqs[0].node, &reqs[0].url, "<body style='margin:0'><a href='/in.html' style='display:block;height:30px'>in</a>", false);
    t.step();
    t.step();
    let i = t.right_click(110.0, 110.0);
    assert!(i.in_frame, "{i:?}");
    assert_eq!(i.link.as_deref(), Some("https://framed.test/in.html"));
    let outside = t.right_click(10.0, 10.0);
    assert!(!outside.in_frame && outside.link.is_none());
}
