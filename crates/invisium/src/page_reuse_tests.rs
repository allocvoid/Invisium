//! Layout reuse: what lays out and what only repaints, and that a kept layout paints, hits and
//! answers scripts like a fresh one.

use crate::layout::reuse::{self, classify, layout_stats, R_ATTR, R_STYLE, R_TREE};
use crate::layout::reuse_check::{check_kept, first_difference, CheckInput};
use crate::page::{Page, PageConfig, UrlJoin};
use crate::style::ComputedStyle;
use crate::text::FontSystem;
use std::cell::RefCell;
use std::rc::Rc;

fn join() -> UrlJoin {
    Rc::new(|base: &str, r: &str| if r.is_empty() { Some(base.to_string()) } else { Some(format!("https://example.test/{}", r.trim_start_matches('/'))) })
}

pub(super) struct T {
    pub(super) p: Page,
    fonts: Rc<RefCell<FontSystem>>,
    clock: f64,
}

impl T {
    pub(super) fn new(css: &str, body: &str) -> T {
        let cfg = PageConfig { scripting: true, ..PageConfig::default() };
        let html = format!(
            "<!doctype html><html><head><style>html,body{{margin:0}} {css}</style></head><body>{body}<script>function g(i){{return document.getElementById(i)}}</script></body></html>"
        );
        let mut p = Page::new("https://example.test/", &html, join(), (800.0, 600.0), cfg);
        let fonts = Rc::new(RefCell::new(FontSystem::new()));
        p.set_fonts(fonts.clone());
        let mut t = T { p, fonts, clock: 0.0 };
        t.update();
        t.update();
        t
    }

    pub(super) fn update(&mut self) {
        self.clock += 16.0;
        self.p.pump(self.clock);
        self.p.frame(self.clock);
        self.p.update(&mut self.fonts.borrow_mut());
    }

    pub(super) fn eval(&mut self, js: &str) {
        self.p.eval(js);
        self.update();
    }

    /// Console output of `js` (run, then the page updated).
    pub(super) fn ask(&mut self, js: &str) -> Vec<String> {
        self.p.take_console();
        self.eval(js);
        self.p.take_console().into_iter().map(|m| m.text).collect()
    }

    pub(super) fn picture(&self) -> Vec<String> {
        self.p.display_list().items.iter().map(|i| format!("{i:?}")).collect()
    }

    /// The picture is the one a fresh full style pass and layout give.
    pub(super) fn assert_fresh(&mut self, what: &str) {
        let kept = self.picture();
        self.p.invalidate();
        // (no clock step: running animations stay where they are)
        self.p.update(&mut self.fonts.borrow_mut());
        let fresh = self.picture();
        if kept != fresh {
            let i = kept.iter().zip(&fresh).position(|(a, b)| a != b).unwrap_or(kept.len().min(fresh.len()));
            panic!("{what}: the picture differs from a fresh layout at item {i} of {} / {}: {:?} / {:?}", kept.len(), fresh.len(), kept.get(i), fresh.get(i));
        }
    }

    /// Run `js`; return (layouts run, layouts skipped) during it.
    pub(super) fn count(&mut self, js: &str) -> (u64, u64) {
        let (r, s, _) = layout_stats();
        self.eval(js);
        let (r2, s2, _) = layout_stats();
        (r2 - r, s2 - s)
    }
}

const BODY: &str = "<div id=a style='width:100px'>hello <span id=s>world</span></div><p id=b>text <b>bold</b></p>\
    <table><tr><td id=c>cell</td><td>two</td></tr></table><ul><li>one<li>two</ul>";

#[test]
fn paint_only_changes_do_not_lay_out() {
    let mut t = T::new("", BODY);
    for js in [
        "g('a').style.color='red'",
        "g('a').style.backgroundColor='blue'",
        "g('a').style.opacity='0.5'",
        "g('a').style.boxShadow='2px 2px 3px black'",
        "g('a').style.visibility='hidden'",
        "g('a').style.visibility='visible'",
        "g('a').style.zIndex='3'",
        "g('a').style.outlineColor='red'",
        "g('b').style.borderColor='green'",
        "g('b').style.borderRadius='4px'",
        "g('c').style.backgroundColor='yellow'",
        "g('a').setAttribute('data-x','1'); g('a').title='t'",
        "document.body.style.color='navy'",
    ] {
        let (runs, skips) = t.count(js);
        assert_eq!(runs, 0, "{js}: laid out ({})", reuse::last_layout_cause());
        assert!(skips >= 1, "{js}: no style pass kept the layout");
        t.assert_fresh(js);
    }
    // switched off, every style pass lays out again (how "before" is measured)
    reuse::set_reuse(false);
    let (runs, _) = t.count("g('a').style.color='green'");
    reuse::set_reuse(true);
    assert_eq!(runs, 1);
}

#[test]
fn geometry_changes_lay_out() {
    let mut t = T::new(".wide{margin-left:30px} #b::before{content:attr(data-n)}", BODY);
    for (js, why, cause) in [
        ("g('a').style.width='120px'", R_STYLE, "width"),
        ("g('a').style.padding='3px'", R_STYLE, "padding"),
        ("g('c').style.fontSize='30px'", R_STYLE, "font_size"),
        ("g('a').className='wide'", R_STYLE, "margin"),
        ("g('a').style.position='absolute'", R_STYLE, "position"),
        ("g('a').style.overflow='hidden'", R_STYLE, "overflow_x"),
        ("g('a').style.transform='translateX(5px)'", R_STYLE, "transform (set or removed)"),
        ("g('s').style.backgroundColor='red'", R_STYLE, "background / border / outline of an inline box (shown or gone)"),
        ("g('c').setAttribute('colspan','2')", R_ATTR, "colspan"),
        ("g('b').setAttribute('data-n','x')", R_ATTR, "data-n"),
        // (text a script sets reaches layout through the change log: page_relayout.rs)
        ("g('a').firstChild.data='bye '", R_TREE, ""),
        ("g('b').appendChild(document.createElement('i'))", R_TREE, ""),
    ] {
        let before = reuse::layout_reasons();
        let (runs, _) = t.count(js);
        assert!(runs >= 1, "{js}: did not lay out");
        let after = reuse::layout_reasons();
        assert!(after[why] > before[why], "{js}: laid out for another reason: {before:?} -> {after:?}");
        if !cause.is_empty() && matches!(why, R_STYLE | R_ATTR) {
            assert_eq!(reuse::last_layout_cause(), cause, "{js}");
        }
        t.assert_fresh(js);
    }
    // shown and hidden
    for js in ["g('b').style.display='none'", "g('b').style.display=''", "g('a').hidden=true"] {
        let (runs, _) = t.count(js);
        assert!(runs >= 1, "{js}: did not lay out");
        t.assert_fresh(js);
    }
}

#[test]
fn transform_moves_and_stacking_boundaries() {
    let mut t = T::new("#m{transform:translateX(0)} #f{position:fixed;top:0;left:0;width:10px;height:10px;background:red}", "<div id=m style='width:50px;height:50px'><div id=f></div></div><div id=o style='width:50px;height:50px;background:blue'><i>x</i></div>");
    // a transform that only changes value does not lay out, but the scrollable area follows it
    let (runs, _) = t.count("g('m').style.transform='translateX(3000px)'");
    assert_eq!(runs, 0, "{}", reuse::last_layout_cause());
    let w = t.ask("console.log(document.documentElement.scrollWidth)");
    assert_eq!(w, vec!["3050".to_string()]);
    t.assert_fresh("transform value");
    // transform set or removed: a fixed descendant changes its containing block
    let (runs, _) = t.count("g('m').style.transform='none'");
    assert_eq!(runs, 1);
    t.assert_fresh("transform removed with a fixed descendant");
    // opacity 1 -> 0.5 makes a stacking context: painting finds it from the styles, the tree
    // has nothing to update
    let (runs, _) = t.count("g('o').style.opacity='0.5'; g('o').style.zIndex='2'; g('o').style.position=''");
    assert_eq!(runs, 0);
    t.assert_fresh("opacity below 1");
    let (runs, _) = t.count("g('o').style.position='relative'");
    assert_eq!(runs, 1);
    t.assert_fresh("position");
}

#[test]
fn animations_and_transitions_lay_out_only_at_their_start() {
    let css = "@keyframes spin{from{transform:rotate(0deg)}to{transform:rotate(360deg)}} @keyframes fade{from{opacity:1}to{opacity:0.2}} \
        #a{animation:spin 1s linear infinite} #b{animation:fade 1s linear infinite} \
        #c{transform:translateX(0);transition:transform 300ms linear, background-color 300ms linear} #c.on{transform:translateX(40px);background-color:red}";
    let mut t = T::new(css, "<div id=a style='width:40px;height:40px;background:blue'></div><div id=b>fading</div><div id=c style='width:40px;height:40px'></div>");
    let (r0, s0, _) = layout_stats();
    let p0 = t.picture();
    for _ in 0..20 {
        t.update();
    }
    let (r1, s1, _) = layout_stats();
    assert_eq!(r1, r0, "the running animations laid out ({})", reuse::last_layout_cause());
    assert!(s1 > s0);
    assert_ne!(t.picture(), p0, "the animations moved nothing");
    // a transition started by a class toggle
    let (runs, _) = t.count("g('c').classList.add('on')");
    assert_eq!(runs, 0, "{}", reuse::last_layout_cause());
    for _ in 0..30 {
        t.update();
    }
    let (r2, _, _) = layout_stats();
    assert_eq!(r2, r1, "the transition laid out ({})", reuse::last_layout_cause());
    t.assert_fresh("after the transition");
}

#[test]
fn hover_and_class_toggles_keep_layout_and_scripts_read_it() {
    let mut t = T::new(
        "#a{transform:translateX(0)} #a:hover{color:red;background:#eee} .hot{color:green;background:yellow;box-shadow:0 0 3px black;visibility:hidden;transform:translateX(30px) !important}",
        BODY,
    );
    let (r, _, _) = layout_stats();
    t.p.mouse_move(10.0, 5.0);
    t.update();
    t.p.mouse_move(10.0, 6.0);
    t.update();
    assert_eq!(layout_stats().0, r, "hover laid out ({})", reuse::last_layout_cause());
    t.assert_fresh("hover");
    t.p.mouse_leave();
    t.update();
    // a script toggles a paint-only class and reads styles, geometry and hits at once: each
    // answer differs if the kept boxes still pointed at the old styles
    let read = "var a=g('a'); console.log(getComputedStyle(a).color, Math.round(a.getBoundingClientRect().left), document.elementFromPoint(5,5)===a)";
    assert_eq!(t.ask(read), vec!["rgb(0, 0, 0) 0 true".to_string()]);
    let forced = t.p.forced_layouts();
    let (r, _, _) = layout_stats();
    let out = t.ask(&format!("g('a').classList.toggle('hot'); {read}"));
    assert_eq!(out, vec!["rgb(0, 128, 0) 30 false".to_string()]);
    assert!(t.p.forced_layouts() > forced, "the script did not ask for layout");
    assert_eq!(layout_stats().0, r, "reading geometry after a colour change laid out ({})", reuse::last_layout_cause());
    t.assert_fresh("class toggle");
    // and after a geometry change the script sees the new geometry
    let out = t.ask("g('a').style.width='150px'; console.log(g('a').getBoundingClientRect().width)");
    assert_eq!(out, vec!["150".to_string()]);
}

#[test]
fn scroll_positions_sticky_selection_and_find_survive() {
    let body = "<div id=box style='height:60px;overflow:auto'><div style='height:400px'>inner text</div></div>\
        <div id=st style='position:sticky;top:0;background:#ccc'>sticky</div><p id=p>find me here</p><div style='height:2000px'></div>";
    let mut t = T::new("", body);
    t.eval("g('box').scrollTop=100; getSelection().selectAllChildren(g('p'))");
    t.p.scroll_to(0.0, 300.0);
    t.update();
    t.p.find_query("find", false);
    t.update();
    let rects = t.p.find_current_rects();
    assert!(!rects.is_empty());
    let read = "console.log(g('box').scrollTop, String(getSelection()).trim(), Math.round(g('st').getBoundingClientRect().top), scrollY)";
    let before = t.ask(read);
    assert_eq!(before.len(), 1);
    assert!(before[0].starts_with("100 find me here "), "{before:?}");
    let (runs, _) = t.count("g('box').style.color='red'; g('st').style.backgroundColor='orange'; g('p').style.color='blue'");
    assert_eq!(runs, 0, "{}", reuse::last_layout_cause());
    assert_eq!(t.p.find_current_rects(), rects);
    assert_eq!(t.ask(read), before);
    t.assert_fresh("scrolled box, sticky box, selection and find highlights");
}

#[test]
fn check_mode_finds_a_difference() {
    let mut t = T::new("", BODY);
    let other = T::new("", "<div>something else</div>");
    assert!(first_difference(&t.p.tree, &t.p.styles, &other.p.tree, &other.p.styles, &t.p.doc).is_some());
    let mut fonts = t.fonts.borrow_mut();
    // the tree as laid out passes
    check_kept(&t.p.tree, &t.p.styles, CheckInput { doc: &t.p.doc, fonts: &mut fonts, viewport: t.p.viewport, image_sizes: &t.p.image_sizes, scroll: t.p.scroll });
    // a box one pixel off does not
    let i = t.p.tree.boxes.len() / 2;
    t.p.tree.boxes[i].w += 1.0;
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        check_kept(&t.p.tree, &t.p.styles, CheckInput { doc: &t.p.doc, fonts: &mut fonts, viewport: t.p.viewport, image_sizes: &t.p.image_sizes, scroll: t.p.scroll });
    }));
    assert!(r.is_err(), "a changed box was not found");
}

#[test]
fn classification_follows_what_layout_reads() {
    // Every `ComputedStyle` field is classified in `classify` (a field missing there does not
    // compile); spot checks of both lists and the boundary rules.
    let base = (*ComputedStyle::initial()).clone();
    let with = |f: &dyn Fn(&mut ComputedStyle)| {
        let mut s = base.clone();
        f(&mut s);
        classify(&base, &s)
    };
    assert_eq!(with(&|s| s.width = crate::css::values::Size::Px(3.0)), Err("width"));
    assert_eq!(with(&|s| s.font_size = 20.0), Err("font_size"));
    assert_eq!(with(&|s| s.display = crate::style::Display::Block), Err("display"));
    assert_eq!(with(&|s| s.opacity = 0.5), Ok(false));
    assert_eq!(with(&|s| s.z_index = Some(4)), Ok(false));
    assert_eq!(with(&|s| s.visibility = crate::style::Visibility::Hidden), Ok(false));
    assert_eq!(with(&|s| s.rotate = 10.0), Err("transform (set or removed)"));
    // initial display is inline: a background appearing gives the box line fragments
    assert!(with(&|s| s.background_color = crate::css::values::Color::BLACK).is_err());
    let mut turned = base.clone();
    turned.rotate = 10.0;
    let mut more = turned.clone();
    more.rotate = 20.0;
    assert_eq!(classify(&turned, &more), Ok(true));
}

#[test]
fn hit_testing_follows_kept_layouts() {
    let css = "#a,#b{position:absolute;left:0;top:0;width:100px;height:100px} #a{background:red} #b{background:blue}";
    let mut t = T::new(css, "<div id=a></div><div id=b></div>");
    let at = "console.log(document.elementFromPoint(50,50).id)";
    assert_eq!(t.ask(at), vec!["b".to_string()]);
    for (js, want) in [
        ("g('a').style.zIndex='5'", "a"),
        ("g('a').style.visibility='hidden'", "b"),
        ("g('a').style.visibility=''; g('b').style.zIndex='9'; g('b').style.pointerEvents='none'", "a"),
        ("g('b').style.pointerEvents=''", "b"),
    ] {
        let (runs, _) = t.count(js);
        assert_eq!(runs, 0, "{js}: laid out ({})", reuse::last_layout_cause());
        assert_eq!(t.ask(at), vec![want.to_string()], "{js}");
        t.assert_fresh(js);
    }
}

#[test]
fn inline_background_transition_from_transparent_gets_its_fragments() {
    // the first animated value is still transparent: the inline box has no line fragment yet;
    // when the colour shows, the fragment must come (before layout reuse, animated values
    // never laid out again and the background was never painted)
    let css = "#s{transition:background-color 300ms linear} #s.on{background-color:red}";
    let mut t = T::new(css, "<p>some <span id=s>inline words</span> here</p>");
    t.eval("g('s').classList.add('on')");
    for _ in 0..30 {
        t.update();
    }
    t.assert_fresh("inline background after its transition");
    assert!(t.picture().iter().any(|i| i.contains("Rect") && i.contains("r: 255, g: 0, b: 0")), "no red background painted");
}
