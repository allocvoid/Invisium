//! Incremental restyle through a real page: animations that lay values over styles between
//! passes (`StyleStore::reanimate`), and page state that must keep a style change pending.

use super::incremental_tests3::check;
use super::*;
use crate::page::{Page, PageConfig, UrlJoin};
use crate::text::FontSystem;
use std::cell::RefCell;

pub(super) fn page(html_src: &str) -> (Page, Rc<RefCell<FontSystem>>) {
    let join: UrlJoin = Rc::new(|b: &str, r: &str| {
        if let Some(f) = r.strip_prefix('#') {
            Some(format!("{}#{}", b.split('#').next().unwrap_or(""), f))
        } else {
            Some(r.to_string())
        }
    });
    let cfg = PageConfig { scripting: true, ..PageConfig::default() };
    let mut p = Page::new("https://example.test/", html_src, join, (800.0, 600.0), cfg);
    let fonts = Rc::new(RefCell::new(FontSystem::new()));
    p.set_fonts(fonts.clone());
    p.update(&mut fonts.borrow_mut());
    (p, fonts)
}

/// A same-document fragment link: `:target` styles follow, and a style change that was already
/// pending is not lost on the way (no dynamic rules on the page).
#[test]
fn fragment_links_keep_pending_style_changes() {
    let (mut p, fonts) = page("<!doctype html><style>.p { color: red }</style><a href=#t style='display: block; height: 100px'>go</a><div id=t>t</div><div id=w>w</div>");
    let w = p.doc.element_by_id("w");
    p.doc.element_mut(w).unwrap().set_attr(a::CLASS, "p");
    p.dirty_style = true;
    let _ = p.click(50.0, 50.0, false);
    assert_eq!(p.target, p.doc.element_by_id("t"));
    p.update(&mut fonts.borrow_mut());
    assert_eq!(p.styles.get(w).unwrap().color, Color::rgb(255, 0, 0));
    check(&p);
}

#[test]
fn target_rules_restyle_on_fragment_navigation() {
    let (mut p, fonts) = page("<!doctype html><style>:target { color: green }</style><a href=#t style='display: block; height: 100px'>go</a><div id=t>t</div>");
    let _ = p.click(50.0, 50.0, false);
    p.update(&mut fonts.borrow_mut());
    let t = p.doc.element_by_id("t");
    assert_eq!(p.target, t);
    assert_eq!(p.styles.get(t).unwrap().color, Color::rgb(0, 128, 0));
    check(&p);
}

/// An element whose opacity is laid on by `reanimate` (a style id past what the cascade wrote)
/// and whose inherited colour then comes from an incremental pass: the new style may get the
/// very same id, and its children must still follow it.
#[test]
fn reanimated_style_ids_are_not_mistaken_for_unchanged_styles() {
    let (mut p, fonts) = page(
        "<!doctype html><style>@keyframes f { from { opacity: 0 } to { opacity: 1 } }
         @keyframes t { from { color: red } to { color: red } }
         .on { animation: f 1s, t 1s 0.5s }</style>
         <div id=a>x<span id=s>y</span></div><script>document.getElementById('a').className = 'on';</script>",
    );
    let s = p.doc.element_by_id("s");
    for k in 0..=10 {
        let now = k as f64 * 100.0;
        for _ in 0..4 {
            if !p.pump(now) {
                break;
            }
        }
        p.frame(now);
        p.update(&mut fonts.borrow_mut());
        if !p.dirty_style {
            check(&p);
        }
        if k == 6 || k == 7 {
            assert_eq!(p.styles.get(s).unwrap().color, Color::rgb(255, 0, 0), "at {now} ms");
        }
    }
}
