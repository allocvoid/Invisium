//! Content that ran off the right edge on real sites, and the neighbouring cases of each rule:
//! percentage-sized pictures in grid and flex tracks (BBC News), clipped boxes inside flex
//! items (Twitch's cookie banner), and absolutely positioned boxes with no positioned ancestor
//! (OpenStreetMap's map area).

use super::*;
use crate::css::parser::{parse_stylesheet, MediaEnv, MediaQueryList, Origin};
use crate::dom::NO_NODE;
use crate::html;
use crate::style::{StyleInput, Stylist};

struct Doc {
    doc: Document,
    tree: LayoutTree,
    styles: StyleStore,
    fonts: FontSystem,
}

/// Lay out `body` at viewport width `vw` (height 600) with `css`; `imgs` gives the natural
/// sizes of the pictures with these ids.
fn lay(body: &str, css: &str, vw: f32, imgs: &[(&str, (f32, f32))]) -> Doc {
    lay_vp(body, css, vw, 600.0, imgs)
}

/// The same with a viewport of `vw` x `vh` (a frame lays out its document this way, at the
/// frame's size).
fn lay_vp(body: &str, css: &str, vw: f32, vh: f32, imgs: &[(&str, (f32, f32))]) -> Doc {
    let src = format!("<!doctype html><html><head></head><body>{body}</body></html>");
    let doc = html::parse(&src, false);
    let mut stylist = Stylist::new();
    let resolve = |u: &str| Some(u.to_string());
    let base = "html,body{margin:0;padding:0} body{font:16px/20px Arial}";
    stylist.add_sheet(Rc::new(parse_stylesheet(&format!("{base}{css}"), Origin::Author, &resolve)), MediaQueryList::default());
    let input = StyleInput {
        doc: &doc,
        env: MediaEnv { width: vw, height: vh, dark: false },
        hover: &[],
        active: &[],
        focus: NO_NODE,
        target: NO_NODE,
        resolve: &resolve,
        scripting: false,
        animated: None,
    };
    let mut styles = stylist.compute(&input);
    let mut fonts = FontSystem::new();
    let mut images = HashMap::new();
    for (id, size) in imgs {
        images.insert(doc.element_by_id(id), *size);
    }
    let tree = layout_document(LayoutInput { doc: &doc, styles: &mut styles, fonts: &mut fonts, viewport_w: vw, viewport_h: vh, image_sizes: &images });
    Doc { doc, tree, styles, fonts }
}

impl Doc {
    /// Absolute border-box rectangle of the element with this id: (x, y, w, h).
    fn rect(&self, id: &str) -> (f32, f32, f32, f32) {
        let node = self.doc.element_by_id(id);
        assert_ne!(node, NO_NODE, "no element #{id}");
        let b = self.tree.box_for_node(node);
        assert_ne!(b, NO_BOX, "no box for #{id}");
        let (x, y) = self.tree.abs_pos(b);
        let bx = &self.tree.boxes[b as usize];
        (x, y, bx.w, bx.h)
    }
}

macro_rules! assert_rect {
    ($d:expr, $id:expr, $x:expr, $y:expr, $w:expr, $h:expr) => {{
        let (x, y, w, h) = $d.rect($id);
        let close = |a: f32, b: f32| (a - b).abs() < 0.6;
        assert!(
            close(x, $x as f32) && close(y, $y as f32) && close(w, $w as f32) && close(h, $h as f32),
            "#{}: got ({x}, {y}, {w}, {h}), expected ({}, {}, {}, {})",
            $id,
            $x,
            $y,
            $w,
            $h
        );
    }};
}

/// Only the horizontal extent (x, width): line heights depend on the test fonts.
macro_rules! assert_xw {
    ($d:expr, $id:expr, $x:expr, $w:expr) => {{
        let (x, _, w, _) = $d.rect($id);
        assert!((x - $x as f32).abs() < 0.6 && (w - $w as f32).abs() < 0.6, "#{}: got x {x} w {w}, expected x {} w {}", $id, $x, $w);
    }};
}

// ── percentage-sized pictures (BBC News: a 480 px picture widened a 300 px grid column) ──

#[test]
fn a_picture_with_a_percentage_width_does_not_widen_its_grid_column() {
    let d = lay(
        "<div id=g><div id=a></div><div id=b></div><div id=c><div id=w><img id=i></div></div></div>",
        "#g{display:grid;grid-template-columns:1fr 1fr 1fr;column-gap:15px;width:900px} #i{display:block;width:100%}",
        1280.0,
        &[("i", (480.0, 270.0))],
    );
    assert_rect!(d, "c", 610, 0, 290, 163.125);
    assert_rect!(d, "i", 610, 0, 290, 163.125);
    // the same in a one-column grid with no template (an implicit `auto` column)
    let d = lay("<div id=g><div id=w><img id=i></div></div>", "#g{display:grid;width:300px} #i{display:block;max-width:100%}", 1280.0, &[("i", (480.0, 270.0))]);
    assert_rect!(d, "w", 0, 0, 300, 168.75);
}

#[test]
fn a_picture_with_a_fixed_or_natural_width_still_widens_its_grid_column() {
    let d = lay(
        "<div id=g><div id=a></div><div id=b></div><div id=c><img id=i></div></div>",
        "#g{display:grid;grid-template-columns:1fr 1fr 1fr;column-gap:15px;width:900px} #i{display:block}",
        1280.0,
        &[("i", (480.0, 270.0))],
    );
    assert_rect!(d, "a", 0, 0, 195, 270);
    assert_rect!(d, "c", 420, 0, 480, 270);
}

#[test]
fn a_flex_item_holding_a_percentage_sized_picture_can_shrink() {
    let d = lay(
        "<div id=f><div id=a><img id=i></div><div id=b><img id=j></div></div>",
        "#f{display:flex;width:600px} #a,#b{flex:1 1 auto} #i,#j{display:block;width:100%}",
        1280.0,
        &[("i", (480.0, 270.0)), ("j", (480.0, 270.0))],
    );
    assert_rect!(d, "a", 0, 0, 300, 168.75);
    assert_rect!(d, "b", 300, 0, 300, 168.75);
}

#[test]
fn a_float_holding_a_max_width_picture_fits_its_container() {
    let d = lay("<div id=c><div id=fl><img id=i></div></div>", "#c{width:300px} #fl{float:left} #i{display:block;max-width:100%}", 1280.0, &[("i", (480.0, 270.0))]);
    assert_rect!(d, "fl", 0, 0, 300, 168.75);
}

// ── clipped boxes inside flex items (Twitch: the cookie banner's buttons were squeezed) ──

#[test]
fn a_clipped_box_keeps_its_min_content_contribution_to_a_flex_item() {
    let d = lay(
        "<div id=f><div id=t><span class=w></span><span class=w></span><span class=w></span></div><div id=col><div id=b1 class=btn><span class=k></span></div><div class=btn><span class=k></span></div></div></div>",
        "#f{display:flex;width:600px} #t{flex:1 1 auto} .w{display:inline-block;width:400px;height:10px} #col{display:flex;flex-direction:column} .btn{display:inline-flex;overflow:hidden;padding:0 8px} .k{display:inline-block;width:80px;height:10px}",
        1280.0,
        &[],
    );
    assert_xw!(d, "col", 504, 96);
    assert_xw!(d, "b1", 504, 96);
    assert_xw!(d, "t", 0, 504);
}

#[test]
fn a_clipped_flex_item_itself_still_shrinks_below_its_content() {
    let d = lay(
        "<div id=f><div id=a><span class=w></span></div><div id=b></div></div>",
        "#f{display:flex;width:300px} #a{overflow:hidden;flex:0 1 auto} #b{width:100px;flex-shrink:0} .w{display:inline-block;width:400px;height:10px}",
        1280.0,
        &[],
    );
    assert_xw!(d, "a", 0, 200);
    assert_xw!(d, "b", 200, 100);
}

#[test]
fn a_clipped_grid_item_does_not_widen_an_auto_minimum_column_but_an_open_one_does() {
    let css = "#g{display:grid;grid-template-columns:1fr 1fr;width:400px} .w{display:inline-block;width:500px;height:10px}";
    let d = lay("<div id=g><div id=a style='overflow:hidden'><span class=w></span></div><div id=b></div></div>", css, 1280.0, &[]);
    assert_xw!(d, "a", 0, 200);
    assert_xw!(d, "b", 200, 200);
    let d = lay("<div id=g><div id=a><span class=w></span></div><div id=b></div></div>", css, 1280.0, &[]);
    assert_xw!(d, "a", 0, 500);
}

#[test]
fn a_float_is_as_wide_as_the_clipped_content_inside_it() {
    let d = lay("<div id=c><div id=fl><div id=k style='overflow:hidden'><span class=w></span></div></div></div>", "#c{width:100px} #fl{float:left} .w{display:inline-block;width:200px;height:10px}", 1280.0, &[]);
    assert_xw!(d, "fl", 0, 200);
}

// ── the initial containing block (OpenStreetMap: the map area was 0 px high) ──

#[test]
fn an_absolute_box_with_no_positioned_ancestor_fills_the_viewport_not_the_root_box() {
    let d = lay(
        "<header id=h></header><div id=c><div id=m></div></div>",
        "#h{height:55px} #c{position:absolute;top:55px;bottom:0;left:0;right:0;display:flex} #m{flex-grow:1}",
        1280.0,
        &[],
    );
    assert_rect!(d, "c", 0, 55, 1280, 545);
    assert_rect!(d, "m", 0, 55, 1280, 545);
    // `bottom` alone also measures from the bottom of the viewport; percentages use its height
    let d = lay("<div id=a></div><div id=b></div>", "html{margin:10px} #a{position:absolute;left:0;bottom:0;width:10px;height:100px} #b{position:absolute;top:0;left:0;width:10px;height:50%}", 1280.0, &[]);
    assert_rect!(d, "a", 0, 500, 10, 100);
    assert_rect!(d, "b", 0, 0, 10, 300);
}

#[test]
fn a_positioned_root_element_is_the_containing_block() {
    let d = lay("<div id=s></div><div id=a></div>", "html{position:relative} #s{height:100px} #a{position:absolute;top:20px;bottom:0;left:0;width:10px}", 1280.0, &[]);
    assert_rect!(d, "a", 0, 20, 10, 80);
}

#[test]
fn a_bottom_box_in_a_tall_document_sits_at_the_bottom_of_the_first_screen() {
    // the initial containing block is viewport-sized at the document origin: the box scrolls
    // with the page (it is not fixed) and does not move to the end of the 3000 px document
    let d = lay("<div id=t></div><div id=a></div>", "#t{height:3000px} #a{position:absolute;bottom:0;left:0;width:10px;height:100px}", 1280.0, &[]);
    assert_rect!(d, "a", 0, 500, 10, 100);
    let (_, ty, _, th) = d.rect("t");
    assert_eq!((ty, th), (0.0, 3000.0));
}

#[test]
fn inside_a_frame_the_initial_containing_block_is_the_frames_viewport() {
    // tested at the layout level: a frame's document is laid out with the frame's size as its
    // viewport. A real <iframe> cannot be built by this harness, so that path is untested here.
    let d = lay_vp("<div id=a></div>", "#a{position:absolute;top:0;bottom:0;left:0;right:0}", 300.0, 150.0, &[]);
    assert_rect!(d, "a", 0, 0, 300, 150);
}

#[test]
fn a_picture_with_a_percentage_width_still_honours_its_min_width() {
    let d = lay(
        "<div id=g><div></div><div></div><div id=c><img id=i></div></div>",
        "#g{display:grid;grid-template-columns:1fr 1fr 1fr;width:900px} #i{display:block;width:100%;min-width:400px}",
        1280.0,
        &[("i", (480.0, 270.0))],
    );
    assert_xw!(d, "c", 500, 400);
    // a calc() of plain lengths is a fixed width, not a compressible one
    let d = lay(
        "<div id=g><div></div><div></div><div id=c><img id=i></div></div>",
        "#g{display:grid;grid-template-columns:1fr 1fr 1fr;width:900px} #i{display:block;width:calc(200px + 280px)}",
        1280.0,
        &[("i", (480.0, 270.0))],
    );
    assert_xw!(d, "c", 420, 480);
}

#[test]
fn overflow_clip_is_not_a_scroll_container_and_keeps_its_content_minimum() {
    let d = lay(
        "<div id=g><div id=a style='overflow:clip'><span class=w></span></div><div></div></div>",
        "#g{display:grid;grid-template-columns:1fr 1fr;width:400px} .w{display:inline-block;width:500px;height:10px}",
        1280.0,
        &[],
    );
    assert_xw!(d, "a", 0, 500);
    let d = lay(
        "<div id=f><div id=a><span class=w></span></div><div id=b></div></div>",
        "#f{display:flex;width:300px} #a{overflow:clip;flex:0 1 auto} #b{width:100px;flex-shrink:0} .w{display:inline-block;width:400px;height:10px}",
        1280.0,
        &[],
    );
    assert_xw!(d, "a", 0, 400);
    assert_xw!(d, "b", 400, 100);
}

#[test]
fn a_scroll_container_is_one_by_its_inline_axis() {
    // `overflow-x: hidden` with `overflow-y: visible`: the inline axis decides, so the item is
    // a scroll container and its automatic minimum is zero
    let d = lay(
        "<div id=g><div id=a style='overflow-x:hidden;overflow-y:visible'><span class=w></span></div><div></div></div>",
        "#g{display:grid;grid-template-columns:1fr 1fr;width:400px} .w{display:inline-block;width:500px;height:10px}",
        1280.0,
        &[],
    );
    assert_xw!(d, "a", 0, 200);
}

#[test]
fn a_spanning_scroll_container_does_not_widen_the_tracks_it_spans() {
    let d = lay(
        "<div id=g><div id=a style='grid-column:1/3;overflow:hidden'><span class=w></span></div></div>",
        "#g{display:grid;grid-template-columns:auto auto;width:400px} .w{display:inline-block;width:900px;height:10px}",
        1280.0,
        &[],
    );
    assert_xw!(d, "a", 0, 400);
}

// ── scrollable overflow (YouTube: the whole page sits in an absolute box, document height 0) ──

impl Doc {
    fn doc_size(&self) -> (f32, f32) {
        (self.tree.width, self.tree.height)
    }
    /// Scrollable overflow size of a clipping box, from its padding box.
    fn scroll_size(&self, id: &str) -> (f32, f32) {
        let b = self.tree.box_for_node(self.doc.element_by_id(id));
        *self.tree.scroll_sizes.get(&b).unwrap_or_else(|| panic!("#{id} is not a scroll container"))
    }
}

#[test]
fn a_document_made_only_of_an_absolute_box_is_as_tall_as_the_box() {
    let d = lay("<div id=a></div>", "#a{position:absolute;top:0;left:0;width:100px;height:3000px}", 1280.0, &[]);
    assert_eq!(d.doc_size(), (1280.0, 3000.0));
    // the body's overflow goes to the viewport: the body does not cut its absolute content off
    let d = lay("<div id=a></div>", "body{overflow-y:scroll} #a{position:absolute;top:0;left:0;width:100px;height:3000px}", 1280.0, &[]);
    assert_eq!(d.doc_size(), (1280.0, 3000.0));
    assert_eq!(d.tree.user_scroll, (true, true));
    // hidden boxes still take room
    let d = lay("<div id=a></div>", "#a{position:absolute;top:0;width:10px;height:3000px;visibility:hidden}", 1280.0, &[]);
    assert_eq!(d.doc_size().1, 3000.0);
}

#[test]
fn a_scroll_container_measures_the_absolute_content_it_contains() {
    let d = lay(
        "<div id=s><div id=a></div></div>",
        "#s{position:relative;overflow:auto;width:300px;height:200px} #a{position:absolute;top:0;left:0;width:900px;height:3000px}",
        1280.0,
        &[],
    );
    assert_eq!(d.scroll_size("s"), (900.0, 3000.0));
    assert_eq!(d.doc_size(), (1280.0, 200.0));
    // an absolute box whose containing block is outside the scroller escapes it
    let d = lay(
        "<div id=s><div id=a></div></div>",
        "#s{overflow:hidden;width:300px;height:100px} #a{position:absolute;top:0;left:0;width:10px;height:3000px}",
        1280.0,
        &[],
    );
    assert_eq!(d.scroll_size("s"), (300.0, 100.0));
    assert_eq!(d.doc_size().1, 3000.0);
}

#[test]
fn a_fixed_box_below_the_fold_does_not_extend_the_page() {
    let d = lay("<div id=c></div><div id=f></div>", "#c{height:100px} #f{position:fixed;top:2000px;left:0;width:10px;height:100px}", 1280.0, &[]);
    assert_eq!(d.doc_size(), (1280.0, 100.0));
}

#[test]
fn a_translated_box_extends_the_page_only_towards_the_end() {
    let d = lay("<div id=c></div>", "#c{height:100px;transform:translate(0,2000px)}", 1280.0, &[]);
    assert_eq!(d.doc_size(), (1280.0, 2100.0));
    let d = lay("<div id=c></div>", "#c{height:100px;width:100px;transform:translate(-500px,-500px)}", 1280.0, &[]);
    assert_eq!(d.doc_size(), (1280.0, 100.0));
    // a relatively positioned box counts where it ends up
    let d = lay("<div id=c></div>", "#c{height:100px;position:relative;top:400px}", 1280.0, &[]);
    assert_eq!(d.doc_size().1, 500.0);
}

#[test]
fn content_inside_overflow_hidden_does_not_leak_out() {
    let d = lay("<div id=c><div id=k></div></div>", "#c{overflow:hidden;height:100px} #k{height:3000px;width:5000px}", 1280.0, &[]);
    assert_eq!(d.doc_size(), (1280.0, 100.0));
    assert_eq!(d.scroll_size("c"), (5000.0, 3000.0));
    // the same with overflow: clip (cuts content off without being a scroller)
    let d = lay("<div id=c><div id=k></div></div>", "#c{overflow:clip;height:100px} #k{height:3000px}", 1280.0, &[]);
    assert_eq!(d.doc_size(), (1280.0, 100.0));
}

#[test]
fn the_roots_overflow_hidden_keeps_the_size_but_stops_the_user() {
    let d = lay("<div id=k></div>", "html{overflow:hidden} #k{height:3000px}", 1280.0, &[]);
    assert_eq!(d.doc_size().1, 3000.0);
    assert_eq!(d.tree.user_scroll, (false, false));
    // the body's overflow goes to the viewport when the root's is visible
    let d = lay("<div id=k></div>", "body{overflow:hidden} #k{height:3000px}", 1280.0, &[]);
    assert_eq!(d.tree.user_scroll, (false, false));
    assert_eq!(d.doc_size().1, 3000.0);
    // when the root's is not visible, the body keeps its own and clips like any box
    let d = lay("<div id=k></div>", "html{overflow:auto} body{overflow:hidden;height:200px} #k{height:3000px}", 1280.0, &[]);
    assert_eq!(d.tree.user_scroll, (true, true));
    assert_eq!(d.doc_size().1, 200.0);
}

#[test]
fn a_wide_absolute_box_makes_the_page_scroll_sideways() {
    let d = lay("<div id=a></div>", "#a{position:absolute;top:0;left:100px;width:5000px;height:10px}", 1280.0, &[]);
    assert_eq!(d.doc_size(), (5100.0, 10.0));
}

#[test]
fn in_flow_documents_keep_their_height() {
    // the last child's bottom margin collapses through the root and still counts
    let d = lay("<div id=a></div>", "#a{height:100px;margin-bottom:50px}", 1280.0, &[]);
    assert_eq!(d.doc_size(), (1280.0, 150.0));
    // a sticky footer fills the viewport exactly
    let d = lay(
        "<main id=m></main><footer id=f></footer>",
        "html,body{height:100%} body{display:flex;flex-direction:column} #m{flex:1} #f{height:50px}",
        1280.0,
        &[],
    );
    assert_eq!(d.doc_size(), (1280.0, 600.0));
    assert_rect!(d, "f", 0, 550, 1280, 50);
}

#[test]
fn a_body_whose_overflow_goes_to_the_viewport_does_not_clip_its_absolute_content() {
    // checked on the display list: the red box's rectangle covers y = 700, and no clip in force
    // when it is drawn leaves y = 700 out
    use crate::draw::Item;
    use crate::paint::{paint, PaintInput};
    let mut d = lay_vp("<div id=r></div>", "body{overflow-y:scroll} #r{position:absolute;top:0;height:3000px;width:50px;background:red}", 1000.0, 800.0, &[]);
    let body = d.tree.box_for_node(d.doc.body());
    assert_eq!(d.tree.boxes[body as usize].flags & F_CLIP, 0, "the body's box carries no clip");
    assert!(!d.tree.scroll_sizes.contains_key(&body));
    let (images, bg, forms) = (HashMap::new(), HashMap::new(), HashMap::new());
    let out = paint(
        &mut d.tree,
        PaintInput { doc: &d.doc, styles: &d.styles, fonts: &mut d.fonts, images: &images, bg_images: &bg, form_values: &forms, focus: NO_NODE, caret_on: false, fields: None, viewport_w: 1000.0, viewport_h: 800.0 },
    );
    let mut clips: Vec<crate::draw::Rect> = Vec::new();
    let mut red_at_700 = false;
    for i in &out.list.items {
        match i {
            Item::PushClip { rect, .. } => clips.push(*rect),
            Item::PopClip => {
                clips.pop();
            }
            Item::Rect { rect, color, .. } if color.r == 255 && color.g == 0 && color.b == 0 => {
                let covers = |r: &crate::draw::Rect| r.y <= 700.0 && r.y + r.h > 700.0;
                if covers(rect) && clips.iter().all(covers) {
                    red_at_700 = true;
                }
            }
            _ => {}
        }
    }
    assert!(red_at_700, "red must be drawn at y = 700: {:?}", out.list.items);
    assert_eq!(d.tree.height, 3000.0);
}

#[test]
fn huge_or_infinite_transforms_give_a_finite_capped_size() {
    for css in ["#c{height:100px;transform:translateY(1e30px)}", "#c{height:100px;width:100px;transform:scale(1e30)}"] {
        let d = lay("<div id=c></div>", css, 1280.0, &[]);
        let (w, h) = d.doc_size();
        assert!(w.is_finite() && h.is_finite() && w <= overflow::MAX_SCROLL_SIZE && h <= overflow::MAX_SCROLL_SIZE, "{css}: {w} x {h}");
        assert!(h >= 100.0);
    }
    let d = lay("<div id=s><div id=c></div></div>", "#s{overflow:auto;height:50px} #c{height:100px;transform:translateY(1e30px)}", 1280.0, &[]);
    let (w, h) = d.scroll_size("s");
    assert!(w.is_finite() && h.is_finite() && h <= overflow::MAX_SCROLL_SIZE, "{w} x {h}");
}

#[test]
fn a_scroll_containers_end_padding_counts_and_a_childs_end_margin_does_not() {
    let d = lay("<div id=s><div id=k></div></div>", "#s{overflow:auto;height:100px} #k{height:100px;margin-bottom:100px}", 1280.0, &[]);
    assert_eq!(d.scroll_size("s").1, 100.0);
    let d = lay("<div id=s><div id=k></div></div>", "#s{overflow:auto;height:100px;padding-bottom:20px;box-sizing:border-box} #k{height:300px}", 1280.0, &[]);
    assert_eq!(d.scroll_size("s").1, 320.0);
    // a flex item's end margin does count
    let d = lay("<div id=s><div id=k></div></div>", "#s{overflow:auto;height:100px;display:flex;flex-direction:column} #k{flex:none;height:150px;margin-bottom:30px}", 1280.0, &[]);
    assert_eq!(d.scroll_size("s").1, 180.0);
}

#[test]
fn a_box_far_to_the_left_does_not_widen_the_page() {
    let d = lay("<div id=a></div><div id=b></div>", "#a{position:absolute;left:-9999px;top:0;width:100px;height:10px} #b{height:50px}", 1280.0, &[]);
    assert_eq!(d.doc_size(), (1280.0, 50.0));
}

#[test]
fn nested_clipping_boxes_each_measure_their_own_content() {
    let d = lay(
        "<div id=o><div id=i><div id=k></div></div></div>",
        "#o{overflow:hidden;height:100px} #i{overflow:auto;height:200px} #k{height:3000px}",
        1280.0,
        &[],
    );
    assert_eq!(d.scroll_size("i"), (1280.0, 3000.0));
    assert_eq!(d.scroll_size("o"), (1280.0, 200.0));
    assert_eq!(d.doc_size(), (1280.0, 100.0));
}

#[test]
fn twenty_thousand_nested_boxes_do_not_overflow_the_stack() {
    // a chain hung under one box by hand (the parser and layout have their own depth limits);
    // the pass keeps its own stack, so the test thread's 2 MiB stack is enough
    let mut d = lay("<div id=a></div>", "#a{height:10px}", 1280.0, &[]);
    let a = d.tree.box_for_node(d.doc.element_by_id("a"));
    let (node, style) = (d.tree.boxes[a as usize].node, d.tree.boxes[a as usize].style);
    let mut parent = a;
    for _ in 0..20_000 {
        let id = d.tree.boxes.len() as BoxId;
        let mut b = new_box(BoxKind::Block, node, style, 0);
        b.parent = parent;
        b.y = 1.0;
        b.w = 10.0;
        b.h = 10.0;
        d.tree.boxes.push(b);
        let p = &mut d.tree.boxes[parent as usize];
        p.first_child = id;
        p.last_child = id;
        parent = id;
    }
    overflow::compute(&mut d.tree, &d.styles, &d.doc, 1280.0);
    assert_eq!(d.tree.height, 20_010.0);
}

// ── fixed table layout (a code host's file list: a `table-layout: fixed; width: 100%` table
//    grew to the min-content of its longest `nowrap` commit message and ran under the sidebar) ──

const FILE_LIST: &str = "<div id=page><div id=main><div id=col><div id=wrap><table id=t>\
    <thead><tr><th class=small colspan=2>Name</th><th id=h1 class=name>Name</th><th id=h2>Message</th><th id=h3 class=date>Date</th></tr></thead>\
    <tbody><tr><td class=small colspan=2>file</td><td id=c1>file</td><td id=c2><div id=m class=msg>LONGMESSAGE</div></td><td id=c3>Nov 17, 2026</td></tr></tbody>\
    </table></div></div></div><div id=side></div></div>";
const FILE_LIST_CSS: &str = "#page{display:flex;width:1280px} #main{flex:1 1 auto;min-width:1px;padding:0 16px}\
    #col{display:flex;flex-direction:column} #side{flex:none;width:296px}\
    table{width:100%;table-layout:fixed;box-sizing:border-box;border:1px solid;border-spacing:0}\
    th,td{box-sizing:border-box;padding:0 0 0 16px} .small{display:none} .name{width:40%} .date{width:136px}\
    .msg{overflow:hidden;white-space:nowrap;text-overflow:ellipsis;max-width:100%}";

fn file_list(message: &str) -> Doc {
    lay(&FILE_LIST.replace("LONGMESSAGE", message), FILE_LIST_CSS, 1280.0, &[])
}

#[test]
fn a_fixed_layout_table_keeps_its_width_whatever_its_cells_hold() {
    let words = "Merge of a long branch name into the main line, reviewed by several people ".repeat(4);
    for msg in ["", words.as_str()] {
        let d = file_list(msg);
        // main: 1280 - 296 = 984, content 952; the table fills it and the columns come from the
        // first row: 40% of 950, 136 px, and the rest for the message column
        assert_xw!(d, "t", 16, 952);
        assert_xw!(d, "h1", 17, 380);
        assert_xw!(d, "h2", 397, 434);
        assert_xw!(d, "h3", 831, 136);
        assert_xw!(d, "c2", 397, 434);
        assert_xw!(d, "m", 413, 418);
        assert_xw!(d, "side", 984, 296);
    }
}

#[test]
fn fixed_layout_columns_come_from_the_first_row_only() {
    let d = lay(
        "<table id=t><tr><td id=a style='width:100px'></td><td id=b></td><td id=c></td></tr>\
         <tr><td><div style='width:500px'></div></td><td id=d colspan=2></td></tr></table>",
        "table{table-layout:fixed;width:400px;border-spacing:0} td{padding:0}",
        1280.0,
        &[],
    );
    // later rows never widen a column; the columns without a width share what is left
    assert_xw!(d, "t", 0, 400);
    assert_xw!(d, "a", 0, 100);
    assert_xw!(d, "b", 100, 150);
    assert_xw!(d, "c", 250, 150);
    assert_xw!(d, "d", 100, 300);
}

#[test]
fn a_fixed_layout_table_grows_to_its_columns_and_spreads_spare_room() {
    let d = lay(
        "<table id=t><tr><td id=a style='width:150px'></td><td id=b colspan=2 style='width:200px'></td></tr></table>\
         <table id=u><tr><td id=e style='width:100px'></td><td id=f style='width:300px'></td></tr></table>",
        "table{table-layout:fixed;border-spacing:0} td{padding:0} #t{width:200px} #u{width:800px}",
        1280.0,
        &[],
    );
    // the specified widths win over a narrower table width ...
    assert_xw!(d, "t", 0, 350);
    assert_xw!(d, "a", 0, 150);
    assert_xw!(d, "b", 150, 200);
    // ... and a wider table hands its spare room to the columns in proportion
    assert_xw!(d, "u", 0, 800);
    assert_xw!(d, "e", 0, 200);
    assert_xw!(d, "f", 200, 600);
}

#[test]
fn a_fixed_layout_table_with_an_auto_width_uses_the_automatic_algorithm() {
    let d = lay(
        "<div style='width:300px'><table id=t><tr><td id=a><div style='width:500px'></div></td></tr></table></div>",
        "table{table-layout:fixed;border-spacing:0} td{padding:0}",
        1280.0,
        &[],
    );
    assert_xw!(d, "t", 0, 500);
    assert_xw!(d, "a", 0, 500);
}
