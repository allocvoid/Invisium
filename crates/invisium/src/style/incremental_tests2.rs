//! Incremental restyle with shadow trees, slots, the top layer, custom-element definitions,
//! `:dir()` / `:lang()`, text below `dir=auto` and custom properties: randomised changes, each
//! pass compared with a full one, and targeted cases that must stay incremental.

use super::bench::{stylist_for, Rng};
use super::incremental_tests::{pass, State};
use super::*;
use crate::css::parser::MediaQueryList;
use crate::dom::shadow::slot_tag;
use crate::html;

pub(super) const DOC_CSS: &str = "
    .k0 { color: red } .k1 .k2 { margin: 3px } .k1 > .k3 { padding: 2px } x-b.k3::part(p) { margin-right: 3px }
    :defined { --d: 1px } x-a:not(:defined) { display: none } x-b:defined { padding: 4px }
    :modal { color: green } dialog::backdrop { background-color: red } dialog:not([open]) { display: none }
    .k3:dir(rtl) { margin-left: 5px } .k5:lang(fr) { font-size: 12px }
    x-a::part(p) { color: orange } .k1 x-b::part(q) { padding: 7px }
    .k4 { --c: 3px } .k5 { padding-left: var(--c, 1px) } .k5::before { content: 'x'; margin: var(--c) }
    x-a, x-b, div { display: block } bdi { padding-right: 1px }";

/// Added for two thirds of the random documents: sibling combinators restyle every child of a
/// changed parent, which would hide a missing `:has(+ ...)` reach.
const SIB_CSS: &str = ".k2 + .k3 { color: blue } .k7 + x-a { margin: 9px }";

/// Added for half the random documents: `:has()` marks the ancestors of every tree change and
/// these `:dir()` / `:lang()` rules reach descendants anyway, which would hide a missing reach
/// elsewhere if every document had them.
const HAS_CSS: &str = ".k6:has(> .k0) { border: 1px solid } .k2:has(+ .k7) { padding-bottom: 3px }
    .k2:dir(rtl) .k3 { color: navy } .k1:lang(en) > * { margin-top: 2px }
    .k6:has(.k3:dir(rtl)) { margin-top: 1px } .k7:has(> :lang(fr)) .k0 { color: pink }
    .k4:has(.k0:has(> .k1)) { padding-top: 1px } .k2:has(~ .k5:has(.k6)) { margin-bottom: 2px }";

pub(super) const SHADOW_CSS: &str = "
    :host { color: purple } :host(.k1) { padding: 3px } :host(.k2) .k3 { margin: 4px }
    :host-context(.dark) { font-weight: 700 } :host-context(.k6) .k0 { color: lime }
    ::slotted(.k2) { margin-left: 6px } slot[name=a]::slotted(*) { padding-top: 2px }
    slot.k2::slotted(*) { padding-right: 4px } slot { color: teal } slot[name=b] { font-size: 20px } .k3 { color: maroon } [part] { border-top: 1px solid }
    .k4 > .k5 { margin-right: 8px } :host(:defined) .k0 { padding-bottom: 1px } .k1 ~ slot { margin-bottom: 3px }
    .k5 { padding-left: var(--c, 2px) }";

fn shadow_sheet() -> Rc<Stylesheet> {
    let resolve = |u: &str| Some(u.to_string());
    Rc::new(parse_stylesheet(SHADOW_CSS, Origin::Author, &resolve))
}

/// Every element below `<body>`, shadow trees included (not the shadow roots themselves).
pub(super) fn all_elements(doc: &Document) -> Vec<NodeId> {
    let body = doc.body();
    doc.shadow_including_descendants(body).into_iter().filter(|&n| doc.is_element(n) && !doc.is_shadow_root(n)).collect()
}

const TAGS: [&str; 8] = ["div", "span", "p", "x-a", "x-b", "slot", "dialog", "bdi"];

fn classes(rng: &mut Rng) -> String {
    let n = rng.below(3);
    (0..n).map(|_| if rng.chance(85) { format!("k{}", rng.below(8)) } else { "dark".to_string() }).collect::<Vec<_>>().join(" ")
}

fn new_element(rng: &mut Rng, doc: &mut Document) -> NodeId {
    let tag = TAGS[rng.below(TAGS.len() as u32) as usize];
    let mut attrs = vec![(a::CLASS, classes(rng))];
    if tag == "slot" && rng.chance(60) {
        attrs.push((a::NAME, ["a", "b"][rng.below(2) as usize].to_string()));
    }
    if rng.chance(25) {
        attrs.push((Atom::new("slot"), ["a", "b", "c"][rng.below(3) as usize].to_string()));
    }
    if rng.chance(15) {
        attrs.push((Atom::new("part"), ["p", "q"][rng.below(2) as usize].to_string()));
    }
    let e = doc.create_element(Atom::new(tag), attrs);
    if rng.chance(50) {
        let t = doc.create_text(if rng.chance(30) { "\u{5e9}\u{5dc}\u{5d5}\u{5dd}".into() } else { "abc".into() });
        doc.append_child(e, t);
    }
    e
}

/// Give `host` a shadow root with a few elements and slots (and, sometimes, the shadow sheet).
fn attach(rng: &mut Rng, doc: &mut Document, stylist: &mut Stylist, host: NodeId) {
    if doc.can_attach_shadow(host).is_err() || doc.shadow.root_of.contains_key(&host) {
        return;
    }
    let root = doc.attach_shadow(host, false, false);
    for _ in 0..1 + rng.below(4) {
        let e = new_element(rng, doc);
        doc.append_child(root, e);
        if rng.chance(40) {
            let inner = new_element(rng, doc);
            doc.append_child(e, inner);
        }
    }
    let s = doc.create_element(slot_tag(), Vec::new());
    doc.append_child(root, s);
    if rng.chance(70) {
        stylist.sheets.push(SheetEntry { sheet: shadow_sheet(), media: MediaQueryList::default(), scope: root });
        stylist.invalidate();
    }
}

fn mutate(rng: &mut Rng, doc: &mut Document, stylist: &mut Stylist, st: &mut State) {
    let els = all_elements(doc);
    if els.is_empty() {
        return;
    }
    let pick = |rng: &mut Rng| els[rng.below(els.len() as u32) as usize];
    let n = pick(rng);
    match rng.below(22) {
        0..=3 => {
            let c = classes(rng);
            doc.element_mut(n).unwrap().set_attr(a::CLASS, &c);
        }
        4 => {
            // re-slot a host's child
            let name = Atom::new("slot");
            if rng.chance(30) {
                doc.element_mut(n).unwrap().remove_attr(name);
            } else {
                let v = ["a", "b", "c"][rng.below(3) as usize];
                doc.element_mut(n).unwrap().set_attr(name, v);
            }
        }
        5 => {
            // rename a slot
            if let Some(&s) = els.iter().find(|&&e| doc.tag(e) == slot_tag() && rng.chance(50)) {
                if rng.chance(30) {
                    doc.element_mut(s).unwrap().remove_attr(a::NAME);
                } else {
                    let v = ["a", "b"][rng.below(2) as usize];
                    doc.element_mut(s).unwrap().set_attr(a::NAME, v);
                }
            }
        }
        6 | 7 => {
            let e = new_element(rng, doc);
            // into an element or straight into a shadow root
            let parent = match doc.shadow.root_of.get(&n) {
                Some(&r) if rng.chance(50) => r,
                _ => n,
            };
            let before = doc.children(parent).nth(rng.below(3) as usize).unwrap_or(NO_NODE);
            doc.insert_before(parent, e, before);
        }
        8 => doc.detach(n),
        9 => {
            let to = pick(rng);
            if !doc.composed_contains(n, to) {
                doc.append_child(to, n);
            }
        }
        10 => attach(rng, doc, stylist, n),
        11 => {
            // showModal() / close()
            let dialog = els.iter().copied().find(|&e| doc.tag(e) == a::DIALOG && rng.chance(60));
            if let Some(d) = dialog {
                // (now and then the top layer alone: a dialog `show()`n before)
                let with_attr = rng.chance(60);
                if doc.top_layer.contains(&d) {
                    doc.top_layer.retain(|&t| t != d);
                    if with_attr {
                        doc.element_mut(d).unwrap().remove_attr(a::OPEN);
                    }
                } else {
                    if with_attr || rng.chance(50) {
                        doc.element_mut(d).unwrap().set_attr(a::OPEN, "");
                    }
                    doc.top_layer.push(d);
                }
            }
        }
        12 => {
            // customElements.define() upgrading an element
            if doc.is_undefined_custom(n) && doc.shadow.defined.insert(n) {
                doc.changes.note_state(n);
            }
        }
        13 | 14 if rng.chance(70) && doc.is_element(doc.parent(n)) && doc.parent(n) != doc.body() => {
            // on an ancestor: what inherits the direction or language must follow
            let p = doc.parent(n);
            let (name, v) = if rng.chance(50) { (a::DIR, ["rtl", "ltr", "auto"][rng.below(3) as usize]) } else { (a::LANG, ["fr", "en"][rng.below(2) as usize]) };
            if rng.chance(25) {
                doc.element_mut(p).unwrap().remove_attr(name);
            } else {
                doc.element_mut(p).unwrap().set_attr(name, v);
            }
        }
        13 => {
            if rng.chance(25) {
                doc.element_mut(n).unwrap().remove_attr(a::DIR);
            } else {
                let v = ["rtl", "ltr", "auto", "AUTO"][rng.below(4) as usize];
                doc.element_mut(n).unwrap().set_attr(a::DIR, v);
            }
        }
        14 => {
            if rng.chance(30) {
                doc.element_mut(n).unwrap().remove_attr(a::LANG);
            } else {
                let v = ["en", "fr", "en-GB"][rng.below(3) as usize];
                doc.element_mut(n).unwrap().set_attr(a::LANG, v);
            }
        }
        15 | 16 => {
            // text changes (the first strong character of a `dir=auto` element may flip)
            let text = doc.descendants(n).find(|&t| doc.text(t).is_some());
            let v = ["\u{5d0}\u{5d1}", "xyz", "", "1 \u{5d2}"][rng.below(4) as usize];
            match text {
                Some(t) if rng.chance(70) => {
                    doc.set_char_data(t, v);
                }
                Some(t) => doc.detach(t),
                None => doc.append_text(n, v),
            }
        }
        17 => {
            // custom properties on an ancestor
            if rng.chance(30) {
                doc.element_mut(n).unwrap().remove_attr(a::STYLE);
            } else {
                let v = format!("--c: {}px", rng.below(20));
                doc.element_mut(n).unwrap().set_attr(a::STYLE, &v);
            }
        }
        18 => {
            let p = Atom::new("part");
            if rng.chance(40) {
                doc.element_mut(n).unwrap().remove_attr(p);
            } else {
                let v = ["p", "q"][rng.below(2) as usize];
                doc.element_mut(n).unwrap().set_attr(p, v);
            }
        }
        19 => st.hover = doc.composed_ancestors(n).filter(|&p| doc.is_element(p)).chain(std::iter::once(n)).collect(),
        20 => st.focus = if rng.chance(20) { NO_NODE } else { n },
        _ => st.target = if rng.chance(20) { NO_NODE } else { n },
    }
}

fn start_doc(rng: &mut Rng, with_has: bool, with_sib: bool) -> (Document, Stylist) {
    let mut body = String::new();
    for i in 0..12 + rng.below(12) {
        let tag = TAGS[rng.below(TAGS.len() as u32) as usize];
        let dir = match rng.below(6) {
            0 => " dir=auto",
            1 => " dir=rtl",
            _ => "",
        };
        let lang = if rng.chance(15) { " lang=en" } else { "" };
        body.push_str(&format!("<{tag} class='{}'{dir}{lang}>t{i}<span class='{}'>\u{5d0} x</span><b>u</b></{tag}>", classes(rng), classes(rng)));
    }
    let mut doc = html::parse(&format!("<!doctype html><html><body class=k1>{body}<dialog class=k3>d</dialog></body></html>"), false);
    let mut stylist = stylist_for(&format!("{DOC_CSS}{}{}", if with_has { HAS_CSS } else { "" }, if with_sib { SIB_CSS } else { "" }));
    let hosts: Vec<NodeId> = all_elements(&doc).into_iter().filter(|&e| doc.can_attach_shadow(e).is_ok()).collect();
    for h in hosts {
        if rng.chance(40) {
            attach(rng, &mut doc, &mut stylist, h);
        }
    }
    (doc, stylist)
}

#[test]
fn random_shadow_modal_dir_and_text_changes_restyle_like_a_full_pass() {
    let (mut incremental, mut passes) = (0, 0);
    for seed in 1..=50u64 {
        let mut rng = Rng::new(seed * 7919);
        let (mut doc, mut stylist) = start_doc(&mut rng, seed % 2 == 0, seed % 3 != 0);
        let mut st = State { hover: Vec::new(), focus: NO_NODE, target: NO_NODE, animated: Overrides::new() };
        let mut store = pass(&mut stylist, &mut doc, &StyleStore::empty(), &st);
        for _ in 0..60 {
            for _ in 0..1 + rng.below(2) {
                mutate(&mut rng, &mut doc, &mut stylist, &mut st);
            }
            store = pass(&mut stylist, &mut doc, &store, &st);
            passes += 1;
            if !stylist.last_pass().0 {
                incremental += 1;
            }
        }
    }
    // most passes must have been incremental, or the test proves little
    println!("{incremental} of {passes} passes incremental");
    assert!(incremental * 10 > passes * 7, "only {incremental} of {passes} passes incremental");
}
