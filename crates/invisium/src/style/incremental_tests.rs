//! Incremental restyle: targeted cases and randomised DOM / class / state changes, each pass
//! compared with a full one (`restyle::compare`).

use super::bench::{gen_css, gen_html, input, stylist_for, Rng};
use super::restyle::compare;
use super::*;
use crate::css::properties::Value;
use crate::dom::DOCUMENT_NODE;
use crate::html;

pub(super) struct State {
    pub hover: Vec<NodeId>,
    pub focus: NodeId,
    pub target: NodeId,
    pub animated: Overrides,
}

/// One pass over `doc` from `prev`, compared with a full pass; returns the new store.
pub(super) fn pass(stylist: &mut Stylist, doc: &mut Document, prev: &StyleStore, st: &State) -> StyleStore {
    let resolve = |u: &str| Some(u.to_string());
    let changes = doc.take_changes();
    let mut inp = input(doc, &resolve, &st.hover);
    inp.focus = st.focus;
    inp.target = st.target;
    inp.animated = if st.animated.is_empty() { None } else { Some(&st.animated) };
    let mut store = stylist.restyle(&inp, prev, changes);
    let full = stylist.detached_full(&inp);
    compare(doc, &store, &full);
    super::slots::compare_slotting(store.slotting.as_deref(), full.slotting.as_deref());
    // animations lay values on between passes (`page_anim.rs`), giving ids past the cascade's
    for (&n, over) in &st.animated {
        if !over.is_empty() {
            let half: Vec<(PropId, Value)> = over.iter().map(|(p, _)| (*p, Value::Num(0.25))).collect();
            store.reanimate(doc, n, &half);
        }
    }
    // layout appends anonymous-box styles after every pass
    for _ in 0..3 {
        store.push(ComputedStyle::inherit_from(&ComputedStyle::initial()));
    }
    store
}

pub(super) fn elements(doc: &Document) -> Vec<NodeId> {
    let body = doc.body();
    doc.descendants(body).filter(|&n| doc.is_element(n)).collect()
}

const EXTRA_CSS: &str = "
    .k0 { color: red } .k1 .k2 { margin: 3px } .k1 > .k3 { padding: 2px } .k2 + .k3 { color: blue }
    .k3 ~ .k4 { font-size: 20px } .k4:empty { display: none } li:first-child { font-weight: 700 }
    li:nth-child(2n) .k0 { color: green } .k5:hover { color: purple } .k5:hover .k6 { padding: 9px }
    .k6:focus-within { margin: 1px } :focus { outline: 1px solid red } :target { color: orange }
    .k7:has(> .k8) { padding: 5px } .k8:has(+ .k9) { margin: 6px } .k9:not(.k0) { font-size: 11px }
    :is(.k1, .k2) .k5 { line-height: 2 } [data-state=open] > * { display: flex } .k10 { display: none }
    .k11 { --pad: 13px } .k12 { padding-left: var(--pad) } .k12::before { content: 'x'; padding: var(--pad) }
    .k13::after { content: '>' } .k1:first-of-type::after { content: '<' } .k6 { font-size: 2em }
    div:only-child { margin: 7px } p:last-child { margin-left: 3px } .k2:nth-last-child(1) { color: teal }
    table td { color: gray } .k9 { transition: color 1s } .k13 .k0 { margin-top: 8px }
    .k12 ~ .k2 .k6 { color: navy } .k8 > li + li { padding-top: 4px } :not(.k3) > .k11 { margin-right: 2px }
    .k7:has(.k9) .k3 { color: maroon } .k1:has(+ .k0) > .k4 { margin-bottom: 9px } :has(> .k10) + * { padding: 1px }";

fn random_classes(rng: &mut Rng) -> String {
    let n = rng.below(3);
    (0..n).map(|_| if rng.chance(70) { format!("k{}", rng.below(14)) } else { format!("c{}", rng.below(30)) }).collect::<Vec<_>>().join(" ")
}

fn mutate(rng: &mut Rng, doc: &mut Document, st: &mut State) {
    let els = elements(doc);
    if els.is_empty() {
        return;
    }
    let pick = |rng: &mut Rng| els[rng.below(els.len() as u32) as usize];
    match rng.below(14) {
        0..=3 => {
            let n = pick(rng);
            let c = random_classes(rng);
            doc.element_mut(n).unwrap().set_attr(a::CLASS, &c);
        }
        4 => {
            let n = pick(rng);
            let name = [a::ID, a::STYLE, a::DISABLED, a::HREF, a::HIDDEN, Atom::new("data-state")][rng.below(6) as usize];
            if rng.chance(30) {
                doc.element_mut(n).unwrap().remove_attr(name);
            } else {
                let v = ["open", "color: red; --pad: 21px", "x", "font-size: 30px", "i3"][rng.below(5) as usize];
                doc.element_mut(n).unwrap().set_attr(name, v);
            }
        }
        5 => {
            let n = pick(rng);
            doc.detach(n);
        }
        6 | 7 => {
            let tag = [a::DIV, a::LI, a::SPAN, a::P][rng.below(4) as usize];
            let c = random_classes(rng);
            let e = doc.create_element(tag, vec![(a::CLASS, c)]);
            if rng.chance(50) {
                let t = doc.create_text("t".into());
                doc.append_child(e, t);
            }
            let parent = pick(rng);
            let before = doc.children(parent).nth(rng.below(4) as usize).unwrap_or(NO_NODE);
            doc.insert_before(parent, e, before);
        }
        8 => {
            // move a subtree somewhere outside itself
            let n = pick(rng);
            let to = pick(rng);
            if !doc.contains(n, to) {
                doc.append_child(to, n);
            }
        }
        9 => {
            // text: empty, fill or drop (for `:empty`)
            let n = pick(rng);
            match doc.children(n).find(|&c| doc.text(c).is_some()) {
                Some(t) if rng.chance(50) => doc.detach(t),
                Some(t) => {
                    let v = if rng.chance(50) { "" } else { "zz" };
                    doc.set_char_data(t, v);
                }
                None => doc.append_text(n, "y"),
            }
        }
        10 => {
            let n = pick(rng);
            st.hover = std::iter::successors(Some(n), |&p| Some(doc.parent(p))).take_while(|&p| p != NO_NODE && p != DOCUMENT_NODE).collect();
        }
        11 => st.focus = if rng.chance(20) { NO_NODE } else { pick(rng) },
        12 => st.target = if rng.chance(20) { NO_NODE } else { pick(rng) },
        _ => {
            let n = pick(rng);
            if rng.chance(30) {
                st.animated.clear();
            } else {
                st.animated.insert(n, vec![(PropId::Opacity, Value::Num(0.5))]);
            }
        }
    }
}

#[test]
fn random_changes_restyle_like_a_full_pass() {
    let mut incremental = 0;
    for seed in 1..=60u64 {
        let mut rng = Rng::new(seed);
        let n = 120 + rng.below(200) as usize;
        let html_src = gen_html(&mut rng, n, 30);
        let mut css = gen_css(&mut rng, 150, 30);
        css.push_str(EXTRA_CSS);
        let mut doc = html::parse(&html_src, false);
        let mut stylist = stylist_for(&css);
        let mut st = State { hover: Vec::new(), focus: NO_NODE, target: NO_NODE, animated: Overrides::new() };
        let mut store = pass(&mut stylist, &mut doc, &StyleStore::empty(), &st);
        for _ in 0..40 {
            for _ in 0..1 + rng.below(3) {
                mutate(&mut rng, &mut doc, &mut st);
            }
            store = pass(&mut stylist, &mut doc, &store, &st);
            if !stylist.last_pass().0 {
                incremental += 1;
            }
        }
    }
    // most passes must have been incremental, or the test proves nothing
    assert!(incremental > 60 * 40 / 2, "only {incremental} incremental passes");
}

/// Small dense documents where every class is one the combinator rules use.
#[test]
fn random_changes_in_small_documents() {
    let mut incremental = 0;
    for seed in 100..140u64 {
        let mut rng = Rng::new(seed);
        let pool: Vec<String> = (0..20).map(|_| random_classes(&mut rng)).collect();
        let mut body = String::new();
        for _ in 0..4 {
            super::bench::gen_subtree(&mut rng, &pool, 12, 4, &mut body);
        }
        let mut doc = html::parse(&format!("<!doctype html><html><body>{body}</body></html>"), false);
        let mut stylist = stylist_for(EXTRA_CSS);
        let mut st = State { hover: Vec::new(), focus: NO_NODE, target: NO_NODE, animated: Overrides::new() };
        let mut store = pass(&mut stylist, &mut doc, &StyleStore::empty(), &st);
        for _ in 0..120 {
            mutate(&mut rng, &mut doc, &mut st);
            store = pass(&mut stylist, &mut doc, &store, &st);
            if !stylist.last_pass().0 {
                incremental += 1;
            }
        }
    }
    assert!(incremental > 40 * 120 / 2, "only {incremental} incremental passes");
}

#[test]
fn one_class_change_restyles_only_what_it_can_reach() {
    let mut rng = Rng::new(7);
    let html_src = gen_html(&mut rng, 3000, 400);
    let css = gen_css(&mut rng, 2000, 400);
    let mut doc = html::parse(&html_src, false);
    let mut stylist = stylist_for(&css);
    let st = State { hover: Vec::new(), focus: NO_NODE, target: NO_NODE, animated: Overrides::new() };
    let mut store = pass(&mut stylist, &mut doc, &StyleStore::empty(), &st);
    let els = elements(&doc);
    let total = els.len();
    // a leaf element
    let leaf = *els.iter().rev().find(|&&n| doc.children(n).all(|c| !doc.is_element(c))).unwrap();
    doc.element_mut(leaf).unwrap().set_attr(a::CLASS, "c1 c2");
    store = pass(&mut stylist, &mut doc, &store, &st);
    let (full, processed) = stylist.last_pass();
    assert!(!full);
    assert!(processed < total / 10, "{processed} of {total} restyled");
    // nothing changed: nothing restyled
    let _ = pass(&mut stylist, &mut doc, &store, &st);
    assert_eq!(stylist.last_pass(), (false, 0));
}

#[test]
fn targeted_cases() {
    let css = ".open .item { color: red } .a + .b { color: blue } li:first-child { margin: 1px }
               .box:has(.hot) { padding: 4px } .x { --c: 3px } .y { padding-left: var(--c) }
               .s1 ~ .s2 .s3 { color: green } .s2 { margin: 2px } .card:has(.on) .label { color: blue }";
    let mut doc = html::parse(
        "<div id=m><span class=item id=i1>a</span><span class=item>b</span></div>
         <p class=a id=pa>x</p><p class=b id=pb>y</p><ul id=l><li id=l1>1</li><li id=l2>2</li></ul>
         <div class=box id=bx><div><em id=deep>d</em></div></div><div class=x><div><b class=y id=yv>v</b></div></div>
         <p id=s1>s</p><p>t</p><div class=s2><b class=s3 id=s3>u</b></div>
         <div class=card><span class=label id=lab>l</span><i><b id=sw>s</b></i></div>",
        false,
    );
    let mut stylist = stylist_for(css);
    let st = State { hover: Vec::new(), focus: NO_NODE, target: NO_NODE, animated: Overrides::new() };
    let mut store = pass(&mut stylist, &mut doc, &StyleStore::empty(), &st);
    let id = |doc: &Document, s: &str| doc.element_by_id(s);
    // descendant combinator: the subtree follows the container's class
    let m = id(&doc, "m");
    doc.element_mut(m).unwrap().set_attr(a::CLASS, "open");
    store = pass(&mut stylist, &mut doc, &store, &st);
    assert_eq!(store.get(id(&doc, "i1")).unwrap().color, Color::rgb(255, 0, 0));
    // sibling combinator
    let pa = id(&doc, "pa");
    doc.element_mut(pa).unwrap().remove_attr(a::CLASS);
    store = pass(&mut stylist, &mut doc, &store, &st);
    // a new first child moves :first-child
    let l = id(&doc, "l");
    let first = doc.children(l).next().unwrap();
    let li = doc.create_element(a::LI, vec![]);
    doc.insert_before(l, li, first);
    store = pass(&mut stylist, &mut doc, &store, &st);
    assert_eq!(store.get(li).unwrap().margin[0], Size::Px(1.0));
    // :has() reacts to a class deep below
    let deep = id(&doc, "deep");
    doc.element_mut(deep).unwrap().set_attr(a::CLASS, "hot");
    store = pass(&mut stylist, &mut doc, &store, &st);
    assert_eq!(store.get(id(&doc, "bx")).unwrap().padding[0], Size::Px(4.0));
    // a custom property re-derived for a cascade below an untouched ancestor
    let yv = id(&doc, "yv");
    doc.element_mut(yv).unwrap().set_attr(a::STYLE, "color: red");
    store = pass(&mut stylist, &mut doc, &store, &st);
    assert_eq!(store.get(yv).unwrap().padding[3], Size::Px(3.0));
    // a sibling combinator reaching into a later sibling's subtree
    let s1 = id(&doc, "s1");
    doc.element_mut(s1).unwrap().set_attr(a::CLASS, "s1");
    store = pass(&mut stylist, &mut doc, &store, &st);
    assert_eq!(store.get(id(&doc, "s3")).unwrap().color, Color::rgb(0, 128, 0));
    // `:has()` away from the subject: the card's subtree follows a change deep inside it
    let sw = id(&doc, "sw");
    doc.element_mut(sw).unwrap().set_attr(a::CLASS, "on");
    store = pass(&mut stylist, &mut doc, &store, &st);
    assert_eq!(store.get(id(&doc, "lab")).unwrap().color, Color::rgb(0, 0, 255));
    assert!(!stylist.last_pass().0);
    // removed elements lose their styles
    doc.detach(m);
    store = pass(&mut stylist, &mut doc, &store, &st);
    assert!(store.get(id(&doc, "pb")).is_some());
    assert_eq!(store.id_of(m), NO_STYLE);
    assert!(!stylist.last_pass().0);
}

/// A script that changes one class and reads geometry, over and over: after the first, every
/// forced layout restyles a handful of elements, not the document.
#[test]
fn forced_layouts_after_class_changes_are_incremental() {
    use crate::page::{Page, PageConfig, UrlJoin};
    use crate::text::FontSystem;
    use std::cell::RefCell;
    let join: UrlJoin = Rc::new(|_: &str, r: &str| Some(r.to_string()));
    let items: String = (0..400).map(|i| format!("<li class=item id=i{i}><span>item {i}</span></li>")).collect();
    let html_src = format!(
        "<style>.item {{ padding: 2px }} .sel {{ color: red; padding: 6px }} .sel span {{ font-weight: 700 }}</style>
         <ul id=list>{items}</ul><script>
         var w = 0;
         for (var k = 0; k < 20; k++) {{
           var el = document.getElementById('i' + (k * 7));
           el.classList.add('sel');
           w += el.offsetWidth + el.firstChild.offsetHeight;
         }}
         console.log(w > 0);
         </script>"
    );
    let cfg = PageConfig { scripting: true, ..PageConfig::default() };
    let mut p = Page::new("https://example.test/", &html_src, join, (800.0, 600.0), cfg);
    let fonts = Rc::new(RefCell::new(FontSystem::new()));
    p.set_fonts(fonts.clone());
    p.update(&mut fonts.borrow_mut());
    for _ in 0..8 {
        if !p.pump(0.0) {
            break;
        }
    }
    p.update(&mut fonts.borrow_mut());
    assert!(p.forced_layouts() >= 19, "{} forced layouts", p.forced_layouts());
    // the last forced layout changed one item: an incremental pass over a few elements
    let (full, processed) = p.stylist.last_pass();
    assert!(!full && processed < 20, "last pass full={full}, {processed} elements");
    let sel = p.document().element_by_id("i133");
    assert_eq!(p.styles.get(sel).unwrap().color, Color::rgb(255, 0, 0));
}
