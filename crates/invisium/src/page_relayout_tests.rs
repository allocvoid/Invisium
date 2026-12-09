//! Partial layout: each change below must be laid out partially, and every partial layout is
//! compared with a full layout of the same document (`relayout::set_check`: a difference panics
//! inside the page with the first box that differs).

use crate::layout::relayout::{self, full_reasons, partial_stats};
use crate::layout::reuse::layout_stats;
use crate::page::{Page, PageConfig, UrlJoin};
use crate::paint::PaintImage;
use crate::text::FontSystem;
use std::cell::RefCell;
use std::rc::Rc;

pub(super) struct R {
    pub(super) p: Page,
    fonts: Rc<RefCell<FontSystem>>,
    clock: f64,
}

impl R {
    pub(super) fn new(css: &str, body: &str) -> R {
        relayout::set_check(true);
        let join: UrlJoin = Rc::new(|base: &str, r: &str| if r.is_empty() { Some(base.to_string()) } else { Some(format!("https://example.test/{}", r.trim_start_matches('/'))) });
        let cfg = PageConfig { scripting: true, ..PageConfig::default() };
        let html = format!(
            "<!doctype html><html><head><style>html,body{{margin:0}} {css}</style></head><body>{body}<script>function g(i){{return document.getElementById(i)}}</script></body></html>"
        );
        let mut p = Page::new("https://example.test/", &html, join, (800.0, 600.0), cfg);
        let fonts = Rc::new(RefCell::new(FontSystem::new()));
        p.set_fonts(fonts.clone());
        let mut r = R { p, fonts, clock: 0.0 };
        r.update();
        r.update();
        r
    }

    pub(super) fn update(&mut self) {
        self.clock += 16.0;
        self.p.pump(self.clock);
        self.p.frame(self.clock);
        self.p.update(&mut self.fonts.borrow_mut());
    }

    /// Run `step`, update; (full layouts, partial layouts, boxes reused) during it.
    pub(super) fn counted(&mut self, step: &mut dyn FnMut(&mut R)) -> (u64, u64, u64) {
        let ((r0, _, _), (p0, _, _, u0)) = (layout_stats(), partial_stats());
        step(self);
        self.update();
        let ((r1, _, _), (p1, _, _, u1)) = (layout_stats(), partial_stats());
        ((r1 - r0) - (p1 - p0), p1 - p0, u1 - u0)
    }

    /// `js` must be laid out partially, never fully (the check compares it with a full layout).
    /// Returns the boxes reused.
    pub(super) fn partial(&mut self, js: &str) -> u64 {
        let (full, part, reused) = self.counted(&mut |r| r.p.eval(js));
        assert!(part >= 1 && full == 0, "{js}: {full} full and {part} partial layouts ({:?})", full_reasons());
        reused
    }

    pub(super) fn ask(&mut self, js: &str) -> Vec<String> {
        self.p.take_console();
        self.p.eval(js);
        self.update();
        self.p.take_console().into_iter().map(|m| m.text).collect()
    }
}

const ARTICLE: &str = "<div id=wrap><h1 id=h>Title</h1>\
    <p id=p1>First paragraph with <b>some</b> words in it.</p>\
    <p id=p2 style='width:200px'>Second paragraph with enough words to wrap over a few lines here.</p>\
    <div id=f style='float:left;width:60px;height:40px'>fl <span id=fs>x</span></div>\
    <p id=p3>Text beside the float, and more text after it to flow around.</p>\
    <div id=ab style='position:absolute;left:300px;top:10px'><span id=abs>abs</span></div>\
    <div id=st style='position:absolute'><i id=sti>static</i></div>\
    <table id=t><tr><td id=c1>cell one</td><td id=c2 style='vertical-align:middle'>two</td></tr><tr><td>three</td><td>four</td></tr></table>\
    <div id=fl style='display:flex'><div id=fi1>item one</div><div id=fi2 style='flex:1'>item two</div></div>\
    <div id=gr style='display:grid;grid-template-columns:100px auto'><div id=gi1>g1</div><div id=gi2>g2 text</div></div>\
    <p>before <span id=ib style='display:inline-block;width:auto'>inline block</span> after</p>\
    <ol id=ol><li>one</li><li>two</li><li id=li3>three</li></ol>\
    <p id=last>last paragraph</p></div>";

#[test]
fn text_changes_and_line_breaking() {
    let mut r = R::new("", ARTICLE);
    let reused = r.partial("g('p1').firstChild.data='Changed text '");
    assert!(reused > 20, "most of the page was reused ({reused})");
    // the paragraph wraps onto more lines, then fewer
    r.partial("g('p2').firstChild.data='Now a much longer second paragraph that certainly needs many more lines than before at this width.'");
    r.partial("g('p2').firstChild.data='Short.'");
    r.partial("g('h').textContent='A new title'");
}

#[test]
fn elements_added_and_removed() {
    let mut r = R::new("", ARTICLE);
    r.partial("var e=document.createElement('p'); e.id='n'; e.textContent='inserted'; g('wrap').insertBefore(e, g('p2'))");
    r.partial("g('n').remove()");
    r.partial("g('wrap').appendChild(document.createElement('div')).textContent='at the end'");
    r.partial("g('p1').appendChild(document.createElement('img'))");
}

#[test]
fn class_change_that_changes_size_and_hover() {
    let mut r = R::new(".big{width:400px;padding:7px} #last:hover{padding-left:20px}", ARTICLE);
    r.partial("g('p1').className='big'");
    r.partial("g('p1').className=''");
    r.partial("g('fi1').className='big'");
    // :hover that changes geometry
    let y = r.ask("var b=g('last').getBoundingClientRect(); console.log(b.left+5, b.top+3)");
    let v: Vec<f32> = y[0].split(' ').map(|s| s.parse().unwrap()).collect();
    let (full, part, _) = r.counted(&mut |r| {
        r.p.mouse_move(v[0], v[1]);
    });
    assert!(part >= 1 && full == 0, "hover: {full} full, {part} partial");
    let (full, part, _) = r.counted(&mut |r| {
        r.p.mouse_move(790.0, 590.0);
    });
    assert!(part >= 1 && full == 0, "hover off: {full} full, {part} partial");
}

#[test]
fn changes_inside_float_abs_table_flex_grid_inline_block() {
    let mut r = R::new("", ARTICLE);
    for js in [
        "g('fs').textContent='a wider float text'",
        "g('f').style.height='90px'",
        "g('abs').textContent='absolutely positioned and longer'",
        "g('sti').textContent='static position box'",
        "g('c1').textContent='a much longer first cell'",
        "g('c2').style.paddingTop='9px'",
        "g('fi1').textContent='first item, longer now'",
        "g('fi2').style.fontSize='20px'",
        "g('gi1').textContent='g1 grows'",
        "g('gi2').style.height='50px'",
        "g('ib').textContent='a wider inline block'",
        "g('ib').style.width='150px'",
    ] {
        r.partial(js);
    }
}

#[test]
fn margins_that_collapse_across_the_changed_box() {
    let mut r = R::new(
        "#o{background:#eee} #i{margin-top:10px} #k{margin-bottom:5px} #e{margin:0}",
        "<div id=o><div id=i><p id=q style='margin:0'>inner</p></div></div><div id=k>k</div><div id=e></div><div id=z>z</div>",
    );
    r.partial("g('i').style.marginTop='30px'");
    r.partial("g('q').style.marginTop='25px'");
    r.partial("g('k').style.marginBottom='40px'");
    // an empty box whose margins collapse through it gets content, then loses it
    r.partial("g('e').textContent='now with text'");
    r.partial("g('e').textContent=''");
}

#[test]
fn percent_heights_and_scrollbars() {
    let mut r = R::new(
        "#box{height:200px} #half{height:50%;background:red} #sc{height:60px;overflow:auto;width:200px}",
        "<div id=box><div id=half><span id=hs>half</span></div></div><div id=sc><div id=in style='height:20px'>inner</div></div><p>after</p>",
    );
    r.partial("g('box').style.height='300px'");
    r.partial("g('hs').textContent='half, with longer text'");
    // the scroll container gets more content than it shows, then less again
    r.partial("g('in').style.height='200px'");
    let h = r.ask("console.log(g('sc').scrollHeight)");
    assert_eq!(h, vec!["200".to_string()]);
    r.partial("g('in').style.height='10px'");
    // the document grows past the viewport and back
    r.partial("g('box').style.height='2000px'");
    r.partial("g('box').style.height='100px'");
}

#[test]
fn fixed_and_sticky() {
    let mut r = R::new(
        "#fx{position:fixed;bottom:0;right:0} #sk{position:sticky;top:0;background:#ccc} #tall{height:1500px}",
        "<div id=fx><span id=fxs>fixed</span></div><div id=sk>sticky <b id=skb>head</b></div><div id=tall><p id=tp>text</p></div>",
    );
    r.p.scroll_to(0.0, 400.0);
    r.update();
    r.partial("g('fxs').textContent='fixed, longer'");
    r.partial("g('skb').textContent='a longer sticky head'");
    r.partial("g('tp').textContent='more text that changes below the sticky box'");
    r.partial("g('tall').style.height='1600px'");
}

#[test]
fn list_numbers_after_an_insert() {
    let mut r = R::new("ol{list-style:decimal}", "<ol id=ol start=8><li>a</li><li id=b>b</li><li>c</li></ol><ul><li id=u>u</li></ul>");
    r.partial("var e=document.createElement('li'); e.textContent='first'; g('ol').insertBefore(e, g('ol').firstChild)");
    r.partial("g('b').remove()");
    r.partial("g('ol').setAttribute('start','99')");
    r.partial("g('u').textContent='longer bullet item'");
}

#[test]
fn image_size_arrives_late() {
    let mut r = R::new("", "<p id=a>before <img id=i src=a.png> after</p><div><img id=j src=b.png style='width:50%'></div><p>last</p>");
    let (full, part, reused) = r.counted(&mut |r| r.p.image_ready("https://example.test/a.png", PaintImage { id: 1, width: 120.0, height: 80.0 }));
    assert!(part == 1 && full == 0, "image: {full} full, {part} partial ({:?})", full_reasons());
    assert!(reused > 0);
    let (full, part, _) = r.counted(&mut |r| r.p.image_ready("https://example.test/b.png", PaintImage { id: 2, width: 300.0, height: 300.0 }));
    assert!(part == 1 && full == 0, "image: {full} full, {part} partial");
    let w = r.ask("console.log(g('i').offsetWidth, g('j').offsetHeight)");
    assert_eq!(w, vec!["120 400".to_string()]);
    // a script gives it another address: its size goes until that one arrives
    r.partial("g('i').src='c.png'");
}

#[test]
fn what_lays_out_fully() {
    let mut r = R::new("", ARTICLE);
    // a new viewport size
    let (full, part, _) = r.counted(&mut |r| r.p.set_viewport(700.0, 500.0));
    assert!(full >= 1 && part == 0, "viewport: {full} full, {part} partial");
    // asked for without saying what changed
    let (full, part, _) = r.counted(&mut |r| r.p.invalidate());
    assert!(full >= 1 && part == 0);
    // switched off
    relayout::set_partial(false);
    let (full, part, _) = r.counted(&mut |r| r.p.eval("g('p1').textContent='x'"));
    relayout::set_partial(true);
    assert!(full == 1 && part == 0);
    let why = full_reasons();
    assert!(why.iter().any(|(w, _)| *w == "viewport size") && why.iter().any(|(w, _)| *w == "partial layout switched off"), "{why:?}");
}

#[test]
#[should_panic(expected = "the partial layout differs from a full layout")]
fn the_check_finds_a_difference() {
    use crate::layout::relayout_check::check_partial_layout;
    use crate::layout::reuse_check::CheckInput;
    let mut r = R::new("", ARTICLE);
    r.partial("g('p1').firstChild.data='Changed text '");
    let last = r.p.tree.boxes.len() - 1;
    r.p.tree.boxes[last].w += 1.0;
    let p = &r.p;
    check_partial_layout(&p.tree, &p.styles, CheckInput { doc: &p.doc, fonts: &mut r.fonts.borrow_mut(), viewport: p.viewport, image_sizes: &p.image_sizes, scroll: p.scroll });
}

#[test]
fn floats_move_and_text_flows_around_them_again() {
    let mut r = R::new("", ARTICLE);
    // the paragraph before the float grows: the float and the text beside it move
    r.partial("g('p1').firstChild.data='A much longer first paragraph that now takes several lines, pushing the float and everything after it down the page, '");
    // the float grows: the text beside it wraps differently
    r.partial("g('f').style.width='300px'");
    r.partial("g('p3').firstChild.data='Other text beside the float. '");
    r.partial("g('f').style.float='right'");
}

#[test]
fn generated_content_select_table_rows_button_and_body() {
    let mut r = R::new(
        "#gc::before{content:attr(data-n) ': '} #bt{height:60px}",
        "<p id=gc data-n=one>text</p><select id=se><option id=o1>a</option><optgroup><option id=o2>b</option></optgroup></select>\
         <table><tbody id=tb><tr><td id=x1>1</td><td>2</td></tr></tbody></table><button id=bt>press</button><p>end</p>",
    );
    r.partial("g('gc').setAttribute('data-n','a longer label')");
    r.partial("g('o2').textContent='a much wider option'");
    r.partial("var tr=document.createElement('tr'); tr.innerHTML='<td>new</td><td>row</td><td>three</td>'; g('tb').appendChild(tr)");
    r.partial("g('x1').setAttribute('colspan','2')");
    r.partial("g('bt').textContent='press here now'");
    r.partial("document.body.style.padding='12px'");
    r.partial("document.body.appendChild(document.createElement('br'))");
}

#[test]
fn static_positions_of_absolute_boxes_follow_the_flow() {
    let mut r = R::new(
        "#rel{position:relative;width:300px} #a1{position:absolute} #a2{position:absolute;right:0;bottom:0}",
        "<div id=rel><p id=t>top</p><div id=a1>static</div><p>between <span id=ia style='position:absolute'>inline abs</span> text</p><div id=a2>corner</div></div>",
    );
    r.partial("g('t').textContent='top text long enough to wrap over two lines in this narrow container here'");
    r.partial("g('rel').style.width='500px'");
    r.partial("g('t').textContent='x'");
}

#[test]
fn slotted_text_changes() {
    let mut r = R::new("", "<div id=h><span id=s>slotted</span></div><p>after</p>");
    r.p.eval("var sr=g('h').attachShadow({mode:'open'}); sr.innerHTML='<b>shadow </b><slot></slot><i> end</i>';");
    r.update();
    r.update();
    r.partial("g('s').textContent='slotted, and much longer now'");
}

#[test]
fn layout_property_transitions_lay_out_partially() {
    let mut r = R::new("#g{height:10px;transition:height 1s linear;background:red} #w{transition:width 1s linear;width:100px}", "<div id=g>grows</div><div id=w>w</div><p>after</p>");
    r.p.eval("g('g').style.height='300px'; g('w').style.width='400px'");
    for _ in 0..5 {
        let (full, part, _) = r.counted(&mut |_| {});
        assert!(full == 0 && part >= 1, "transition frame: {full} full, {part} partial ({:?})", full_reasons());
    }
}

#[test]
fn centring_read_from_the_parent() {
    let mut r = R::new("", "<center id=c><div id=d style='width:100px;text-align:left'>x</div></center><p>after</p>");
    r.partial("g('c').style.textAlign='left'");
    r.partial("g('c').style.textAlign=''");
}

#[test]
fn a_reused_box_that_adds_floats_to_the_context_around_it() {
    let mut r = R::new(
        "",
        "<div id=wrap><p id=pre>pre</p><div id=b><div style='float:left;width:100px;height:100px'></div></div><p id=after>text that wraps around the float beside it</p></div>",
    );
    r.partial("g('pre').textContent='pre changed'");
    r.partial("g('after').textContent='other text that wraps around the float'");
}

#[test]
fn a_row_shrinks_when_its_tallest_cell_does() {
    let mut r = R::new(
        "table{table-layout:fixed;width:200px} td{width:100px;vertical-align:middle}",
        "<table style='width:200px'><tr><td id=c1>long text that wraps over many lines in this narrow cell of the table</td><td id=c2>b</td></tr></table>",
    );
    r.partial("g('c1').textContent='short'");
    r.partial("g('c1').textContent='long text again that wraps over many lines in this narrow cell'");
}

// fix round 1

#[test]
fn empty_inline_blocks_after_a_changed_paragraph() {
    // blocks whose inline content makes no fragment (an empty inline element, an empty
    // inline-level box): their empty fragment range must be numbered the same either way
    let mut r = R::new(
        "",
        "<p id=a>text <b>bold</b> and <i>more</i></p><div id=e1><span></span></div><div id=e2><b><i></i></b>\n</div>\
         <p id=b>after</p><div id=e3><span style='font-size:20px'></span></div><p id=c>end</p>",
    );
    r.partial("g('a').firstChild.data='changed text that is longer than before '");
    r.partial("g('c').textContent='end changed'");
    r.partial("g('b').textContent='after, with more'");
    // nothing that needs a full layout because of how ranges are numbered
    assert!(full_reasons().iter().all(|(w, _)| !w.contains("out of bounds")), "{:?}", full_reasons());
}

#[test]
fn out_of_flow_boxes_inside_out_of_flow_boxes_keep_their_static_position() {
    let mut r = R::new(
        "",
        "<div id=fx style='position:fixed;top:0;left:0;right:0;padding:30px'>menu <div id=badge style='position:absolute;right:0'>badge</div></div>\
         <div id=ab style='position:absolute;left:10px;top:100px;padding:20px'>box <span id=inner style='position:absolute'>inner</span>\
         <div style='position:absolute;left:5px'>left five</div></div><p id=t>x</p>",
    );
    for js in ["g('t').textContent='y'", "g('t').textContent='z z'", "g('t').style.width='200px'"] {
        r.partial(js);
        let at = r.ask("var b=g('badge').getBoundingClientRect(), i=g('inner').getBoundingClientRect(); console.log(b.top+' '+i.top)");
        assert_eq!(at, vec!["30 120".to_string()], "{js}");
    }
}

#[test]
fn changes_no_style_pass_took_yet_lay_out_partially() {
    // (the document changed without asking for a style pass, then an image size arrives)
    let mut r = R::new("", "<p id=a>before <img id=i src=a.png> after</p><p id=b>text</p><table><tr><td id=c>c</td><td>d</td></tr></table><p id=e>e</p>");
    let image = |r: &mut R, id: u32| {
        let (full, part, _) = r.counted(&mut |r| r.p.image_ready("https://example.test/a.png", PaintImage { id, width: 60.0 + id as f32, height: 20.0 }));
        assert!(part == 1 && full == 0, "{full} full, {part} partial ({:?})", full_reasons());
    };
    // nodes built outside the document
    let d = r.p.doc.create_element(crate::atom::a::DIV, Vec::new());
    let t = r.p.doc.create_text("built outside".into());
    r.p.doc.append_child(d, t);
    image(&mut r, 1);
    // text added inside the document
    let b = r.p.doc.element_by_id("b");
    let t2 = r.p.doc.create_text(" more text".into());
    r.p.doc.append_child(b, t2);
    image(&mut r, 2);
    // text changed in place, and the width attribute of a picture
    let tb = r.p.doc.nodes[b as usize].first_child;
    r.p.doc.set_char_data(tb, "changed in place, and long enough now to need a second line in the paragraph, or more than that");
    let i = r.p.doc.element_by_id("i");
    r.p.doc.element_mut(i).unwrap().set_attr(crate::atom::a::WIDTH, "33");
    image(&mut r, 4);
    // an element with no style yet, an attribute layout reads, a node taken out
    let span = r.p.doc.create_element(crate::atom::a::SPAN, Vec::new());
    let t3 = r.p.doc.create_text("unstyled".into());
    r.p.doc.append_child(span, t3);
    r.p.doc.append_child(b, span);
    let c = r.p.doc.element_by_id("c");
    r.p.doc.element_mut(c).unwrap().set_attr(crate::atom::a::COLSPAN, "2");
    let e = r.p.doc.element_by_id("e");
    r.p.doc.remove_children(e);
    image(&mut r, 3);
    // and the style pass that follows
    r.partial("g('b').style.color='red'; g('a').textContent='a'");
}

/// Is the layout of the box of element `id` kept for a later call (`layout_box`'s key)?
fn keyed(r: &R, id: &str) -> bool {
    let n = r.p.doc.element_by_id(id);
    r.p.tree.boxes.iter().find(|b| b.node == n).map_or(false, relayout::keyed)
}

#[test]
fn blocks_below_every_float_are_kept() {
    let mut r = R::new(
        "",
        "<div id=fl style='float:right;width:200px;height:60px'>floated</div><p id=beside>text beside the float that wraps around it</p>\
         <p id=below style='margin-top:80px'>a paragraph below the float</p><p id=last>last</p>",
    );
    assert!(!keyed(&r, "beside"), "a block beside a float is laid out again each time");
    assert!(keyed(&r, "below") && keyed(&r, "last"), "blocks below every float are kept");
    r.partial("g('last').textContent='last, changed'");
    // the float grows down beside the paragraph below it
    r.partial("g('fl').style.height='200px'");
    assert!(!keyed(&r, "below"));
    r.partial("g('fl').style.height='20px'");
    assert!(keyed(&r, "below"));
    r.partial("g('beside').textContent='short'");
}

#[test]
fn content_pulled_up_beside_a_float_above_its_box() {
    // the box starts below the float, but a negative margin pulls its text up beside it
    let mut r = R::new(
        "",
        "<div id=fl style='float:left;width:100px;height:50px'></div><div style='height:60px'></div><div id=x style='padding-top:1px'>\
         <p id=up style='margin-top:-40px'>text pulled up beside the float, long enough to wrap</p></div><p id=t>after</p>",
    );
    r.partial("g('t').textContent='after, changed'");
    r.partial("g('fl').style.height='30px'");
    r.partial("g('t').textContent='after'");
    r.partial("g('fl').style.height='55px'");
    r.partial("g('t').textContent='after again'");
    r.partial("g('fl').style.width='200px'");
    assert!(!keyed(&r, "x"), "its text asks about floats above its top");
}

#[test]
fn a_kept_box_pulled_up_above_its_parent_then_a_float_arrives() {
    // `x` is pulled up above the top of `y`; there are no floats yet
    let body = "<div style='height:60px'></div><div id=y style='padding-top:1px'><div id=x style='margin:-40px 0 60px'>text pulled up, long enough to wrap beside a float</div>\
         <p id=s>sibling</p></div><p id=t>after</p>";
    let mut r = R::new("", body);
    let float = "var f=document.createElement('div'); f.id='fl'; f.style.cssText='float:left;width:100px;height:50px'; document.body.insertBefore(f, document.body.firstChild)";
    // `y` is laid out again, `x` is kept
    r.partial("g('s').textContent='sibling, changed'");
    // a float that ends above `y` but beside the text of `x`
    r.partial(float);
    r.partial("g('fl').style.height='30px'");
    r.partial("g('t').textContent='after, changed'");
    r.partial("g('fl').style.height='58px'");
    // the float as the first change after a layout without floats
    let mut r = R::new("", body);
    r.partial(float);
}


#[test]
fn a_cleared_box_and_a_new_context_pulled_up_then_a_float_arrives() {
    let float = "var f=document.createElement('div'); f.id='fl'; f.style.cssText='float:left;width:100px;height:50px'; document.body.insertBefore(f, document.body.firstChild)";
    for inner in [
        "<div style='clear:left;margin:-40px 0 60px'>cleared</div>",
        "<div style='overflow:hidden;margin:-40px 0 60px'>a new formatting context</div>",
    ] {
        let body = format!("<div style='height:60px'></div><div id=y style='padding-top:1px'>{inner}<p id=s>sibling</p></div><p id=t>after</p>");
        let mut r = R::new("", &body);
        r.partial(float);
        r.partial("g('fl').style.height='30px'");
    }
}

// fix round 2: a value a partial layout read before the style pass, then set back

/// Set attribute `name` of element `id` without asking for a style pass, as the page's own
/// changes do (the change log records it).
fn set_quietly(r: &mut R, id: &str, name: crate::atom::Atom, value: &str) {
    let n = r.p.doc.element_by_id(id);
    r.p.doc.element_mut(n).unwrap().set_attr(name, value);
}

/// Lay out partially now (an image size arrives).
fn image_now(r: &mut R, k: u32) {
    let (full, part, _) = r.counted(&mut |r| r.p.image_ready("https://example.test/a.png", PaintImage { id: k, width: 10.0 + k as f32, height: 10.0 }));
    assert!(part == 1 && full == 0, "{full} full, {part} partial ({:?})", full_reasons());
}

fn size(r: &mut R, id: &str) -> String {
    r.ask(&format!("var b=g('{id}').getBoundingClientRect(); console.log(b.width+' '+b.height)")).join("")
}

#[test]
fn attributes_set_back_after_a_partial_layout_are_laid_out_again() {
    use crate::atom::a;
    let body = "<p><img src=a.png> <input id=b type=submit value=Save> <svg id=s width=100 viewBox='0 0 100 50'></svg> <textarea id=ta rows=2></textarea></p><p id=t>text</p>";
    for revert_by_script in [false, true] {
        let mut r = R::new("", body);
        let (b0, s0, t0) = (size(&mut r, "b"), size(&mut r, "s"), size(&mut r, "ta"));
        set_quietly(&mut r, "b", a::VALUE, "Saving the document...");
        set_quietly(&mut r, "s", a::VIEWBOX, "0 0 100 100");
        set_quietly(&mut r, "ta", a::ROWS, "6");
        image_now(&mut r, 1);
        assert_ne!(size(&mut r, "b"), b0, "the partial layout read the new value");
        if revert_by_script {
            r.partial("g('b').setAttribute('value','Save'); g('s').setAttribute('viewBox','0 0 100 50'); g('ta').setAttribute('rows','2')");
        } else {
            set_quietly(&mut r, "b", a::VALUE, "Save");
            set_quietly(&mut r, "s", a::VIEWBOX, "0 0 100 50");
            set_quietly(&mut r, "ta", a::ROWS, "2");
            image_now(&mut r, 2);
        }
        assert_eq!((size(&mut r, "b"), size(&mut r, "s"), size(&mut r, "ta")), (b0.clone(), s0.clone(), t0.clone()), "set back (by script: {revert_by_script})");
    }
}

#[test]
fn text_set_back_after_a_partial_layout_is_laid_out_again() {
    for revert_by_script in [false, true] {
        let mut r = R::new("", "<p><img src=a.png></p><p><span id=t>short</span></p><p>after</p>");
        let w0 = size(&mut r, "t");
        let n = r.p.doc.element_by_id("t");
        let tn = r.p.doc.nodes[n as usize].first_child;
        r.p.doc.set_char_data(tn, "a much longer text than before");
        image_now(&mut r, 1);
        assert_ne!(size(&mut r, "t"), w0);
        if revert_by_script {
            r.partial("g('t').firstChild.data='short'");
        } else {
            r.p.doc.set_char_data(tn, "short");
            image_now(&mut r, 2);
        }
        assert_eq!(size(&mut r, "t"), w0, "set back (by script: {revert_by_script})");
    }
}

// round 3: a frame's tree compared under its own fonts

#[test]
fn a_frame_with_nothing_to_do_is_checked_with_its_own_fonts() {
    // the top page has a web font named like a family the frame asks for but does not have
    let mut r = R::new("", "<iframe id=f width=300 height=150 srcdoc='<p style=\"font-family:ex,sans-serif;font-size:21px\">text in the frame</p>'></iframe><p id=t>top</p>");
    let scope = r.p.font_scope;
    let geist: &[u8] = include_bytes!("../../invis-chrome/assets/fonts/geist-latin-var.woff2");
    assert!(r.fonts.borrow_mut().add_web_font(scope, "ex", (100, 900), false, &[], geist));
    for _ in 0..4 {
        r.update();
    }
    assert!(!r.p.frames.is_empty(), "the frame is there");
    // updates with nothing to do in the frame: its tree is compared with a full layout of it
    // (check mode), which must use the frame's fonts, not the top page's
    r.partial("g('t').textContent='top, changed'");
    r.update();
}
