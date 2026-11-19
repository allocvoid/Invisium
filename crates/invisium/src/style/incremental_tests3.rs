//! Incremental restyle, targeted: each state change below must give the full pass's result
//! AND stay incremental (real pages use these states all the time). Then the same through a
//! real page: script (`customElements.define`, `attachShadow`, `showModal()`, text, custom
//! properties, form controls) and the page's own editing paths.

use super::bench::stylist_for;
use super::incremental_tests::{pass, State};
use super::incremental_tests2::{DOC_CSS, SHADOW_CSS};
use super::restyle::compare;
use super::*;
use crate::css::parser::MediaQueryList;
use crate::dom::shadow::slot_tag;
use crate::html;

fn px(s: &Size) -> f32 {
    match s {
        Size::Px(v) => *v,
        _ => -1.0,
    }
}

#[test]
fn state_changes_stay_incremental() {
    let mut doc = html::parse(
        "<!doctype html><html><body><x-b id=xb class=k1><i>in</i></x-b><dialog id=dlg>d</dialog>
         <div id=auto dir=auto><span id=txt>abc</span><b id=deep class=k3>b</b></div>
         <div id=host class=k2><span id=l1 slot=a class=k2>one</span><span id=l2>two</span></div>
         <div id=anc><p id=v class=k5>v</p></div><p id=plain>p</p></body></html>",
        false,
    );
    let mut stylist = stylist_for(DOC_CSS);
    let st = State { hover: Vec::new(), focus: NO_NODE, target: NO_NODE, animated: Overrides::new() };
    let mut store = pass(&mut stylist, &mut doc, &StyleStore::empty(), &st);
    let id = |doc: &Document, s: &str| doc.element_by_id(s);
    let incremental = |stylist: &Stylist, what: &str| {
        let (full, n) = stylist.last_pass();
        assert!(!full, "{what}: the pass was a full one");
        n
    };
    // `customElements.define`
    let xb = id(&doc, "xb");
    assert_eq!(px(&store.get(xb).unwrap().padding[0]), 0.0);
    doc.shadow.defined.insert(xb);
    doc.changes.note_state(xb);
    store = pass(&mut stylist, &mut doc, &store, &st);
    assert_eq!(px(&store.get(xb).unwrap().padding[0]), 4.0);
    assert!(incremental(&stylist, "define") <= 4);
    // `showModal()` and `close()`: `:modal` and `::backdrop`
    let dlg = id(&doc, "dlg");
    doc.element_mut(dlg).unwrap().set_attr(a::OPEN, "");
    doc.top_layer.push(dlg);
    store = pass(&mut stylist, &mut doc, &store, &st);
    assert_eq!(store.get(dlg).unwrap().color, Color::rgb(0, 128, 0));
    assert!(store.backdrop.contains_key(&dlg));
    assert!(incremental(&stylist, "showModal") <= 4);
    doc.top_layer.clear();
    store = pass(&mut stylist, &mut doc, &store, &st);
    assert!(!store.backdrop.contains_key(&dlg));
    incremental(&stylist, "close");
    // text below `dir=auto` flips its direction (and that of everything inside)
    let txt = doc.children(id(&doc, "txt")).next().unwrap();
    doc.set_char_data(txt, "\u{5e9}\u{5dc}\u{5d5}\u{5dd}");
    store = pass(&mut stylist, &mut doc, &store, &st);
    assert_eq!(px(&store.get(id(&doc, "deep")).unwrap().margin[3]), 5.0);
    assert!(incremental(&stylist, "dir=auto text") <= 6);
    // a custom property on an ancestor
    let anc = id(&doc, "anc");
    doc.element_mut(anc).unwrap().set_attr(a::STYLE, "--c: 9px");
    store = pass(&mut stylist, &mut doc, &store, &st);
    assert_eq!(px(&store.get(id(&doc, "v")).unwrap().padding[3]), 9.0);
    assert!(incremental(&stylist, "custom property") <= 3);
    // `lang` on an ancestor
    doc.element_mut(anc).unwrap().set_attr(a::LANG, "fr");
    store = pass(&mut stylist, &mut doc, &store, &st);
    assert_eq!(store.get(id(&doc, "v")).unwrap().font_size, 12.0);
    assert!(incremental(&stylist, "lang") <= 3);
    // a shadow tree with slots (a new sheet: one full pass), then re-slotting
    let host = id(&doc, "host");
    let root = doc.attach_shadow(host, false, false);
    let sa = doc.create_element(slot_tag(), vec![(a::NAME, "a".to_string())]);
    let sd = doc.create_element(slot_tag(), vec![(a::CLASS, "k1".to_string())]);
    doc.append_child(root, sa);
    doc.append_child(root, sd);
    let resolve = |u: &str| Some(u.to_string());
    let sheet = Rc::new(parse_stylesheet(SHADOW_CSS, Origin::Author, &resolve));
    stylist.sheets.push(SheetEntry { sheet, media: MediaQueryList::default(), scope: root });
    stylist.invalidate();
    store = pass(&mut stylist, &mut doc, &store, &st);
    let l1 = id(&doc, "l1");
    assert_eq!(px(&store.get(l1).unwrap().margin[3]), 6.0); // ::slotted(.k2)
    assert_eq!(px(&store.get(l1).unwrap().padding[0]), 2.0); // slot[name=a]::slotted(*)
    doc.element_mut(sa).unwrap().set_attr(a::NAME, "b");
    store = pass(&mut stylist, &mut doc, &store, &st);
    assert!(store.get(l1).is_none(), "an unassigned host child has no style");
    assert!(incremental(&stylist, "re-slot") < 10);
    doc.element_mut(l1).unwrap().set_attr(Atom::new("slot"), "b");
    store = pass(&mut stylist, &mut doc, &store, &st);
    assert_eq!(store.get(l1).unwrap().font_size, 20.0); // inherited from slot[name=b]
    incremental(&stylist, "slot attribute");
    // a class on the slot reaches what is assigned to it (`slot.k2::slotted(*)`)
    let l2 = id(&doc, "l2");
    doc.element_mut(sd).unwrap().set_attr(a::CLASS, "k1 k2");
    store = pass(&mut stylist, &mut doc, &store, &st);
    assert_eq!(px(&store.get(l2).unwrap().padding[1]), 4.0);
    incremental(&stylist, "slot class");
    // a class on a host reaches its parts (`x-b.k3::part(p)`)
    let xroot = doc.attach_shadow(xb, false, false);
    let part = doc.create_element(a::B, vec![(Atom::new("part"), "p".to_string())]);
    doc.append_child(xroot, part);
    store = pass(&mut stylist, &mut doc, &store, &st);
    assert_eq!(px(&store.get(part).unwrap().margin[1]), 0.0);
    doc.element_mut(xb).unwrap().set_attr(a::CLASS, "k1 k3");
    store = pass(&mut stylist, &mut doc, &store, &st);
    assert_eq!(px(&store.get(part).unwrap().margin[1]), 3.0);
    incremental(&stylist, "host class for ::part");
    // `:host-context()` follows a class on an ancestor of the host
    let body = doc.body();
    doc.element_mut(body).unwrap().set_attr(a::CLASS, "dark");
    store = pass(&mut stylist, &mut doc, &store, &st);
    assert_eq!(store.get(host).unwrap().font_weight, 700);
    incremental(&stylist, "host-context");
    // nothing changed: nothing restyled
    let _ = pass(&mut stylist, &mut doc, &store, &st);
    assert_eq!(stylist.last_pass(), (false, 0));
    let _ = id(&doc, "plain");
}

/// `:has(+ x)` / `:has(~ x)`: inserting or removing `x` restyles the siblings before it.
#[test]
fn has_with_siblings_follows_insertions() {
    let mut doc = html::parse("<!doctype html><html><body><div id=p><i class=a id=a1>1</i><i class=a id=a2>2</i><i id=z>3</i></div></body></html>", false);
    let mut stylist = stylist_for(".a:has(+ .b) { color: red } .a:has(~ .c) { padding-left: 2px }");
    let st = State { hover: Vec::new(), focus: NO_NODE, target: NO_NODE, animated: Overrides::new() };
    let mut store = pass(&mut stylist, &mut doc, &StyleStore::empty(), &st);
    let p = doc.element_by_id("p");
    let (a1, a2, z) = (doc.element_by_id("a1"), doc.element_by_id("a2"), doc.element_by_id("z"));
    let b = doc.create_element(a::I, vec![(a::CLASS, "b".to_string())]);
    doc.insert_before(p, b, z);
    store = pass(&mut stylist, &mut doc, &store, &st);
    assert_eq!(store.get(a2).unwrap().color, Color::rgb(255, 0, 0));
    assert!(!stylist.last_pass().0);
    let c = doc.create_element(a::I, vec![(a::CLASS, "c".to_string())]);
    doc.append_child(p, c);
    store = pass(&mut stylist, &mut doc, &store, &st);
    assert_eq!(px(&store.get(a1).unwrap().padding[3]), 2.0);
    doc.detach(b);
    doc.detach(c);
    store = pass(&mut stylist, &mut doc, &store, &st);
    assert_ne!(store.get(a2).unwrap().color, Color::rgb(255, 0, 0));
    assert!(!stylist.last_pass().0);
}

/// `:dir()` / `:lang()` inside `:has()`: a `dir` change on an ancestor flips `:has()` subjects
/// below it, and text below a `dir=auto` element does the same.
#[test]
fn dir_and_lang_inside_has_reach_subjects_below_the_change() {
    let mut doc = html::parse(
        "<!doctype html><html><body><div id=e><section class=s id=s><p><b class=x>abc</b></p></section></div>
         <div id=f dir=auto><section class=s id=s2><i class=x id=t>abc</i></section></div></body></html>",
        false,
    );
    let mut stylist = stylist_for(".s:has(.x:dir(rtl)) { color: red } .s:has(.x:lang(fr)) { padding-left: 3px }");
    let st = State { hover: Vec::new(), focus: NO_NODE, target: NO_NODE, animated: Overrides::new() };
    let mut store = pass(&mut stylist, &mut doc, &StyleStore::empty(), &st);
    let (e, s, s2) = (doc.element_by_id("e"), doc.element_by_id("s"), doc.element_by_id("s2"));
    doc.element_mut(e).unwrap().set_attr(a::DIR, "rtl");
    store = pass(&mut stylist, &mut doc, &store, &st);
    assert_eq!(store.get(s).unwrap().color, Color::rgb(255, 0, 0));
    doc.element_mut(e).unwrap().set_attr(a::LANG, "fr");
    store = pass(&mut stylist, &mut doc, &store, &st);
    assert_eq!(px(&store.get(s).unwrap().padding[3]), 3.0);
    let t = doc.children(doc.element_by_id("t")).next().unwrap();
    doc.set_char_data(t, "\u{5d0}\u{5d1}");
    store = pass(&mut stylist, &mut doc, &store, &st);
    assert_eq!(store.get(s2).unwrap().color, Color::rgb(255, 0, 0));
    assert!(!stylist.last_pass().0);
}

/// Compare a page's styles with a full pass over its document as it is now.
pub(super) fn check(p: &crate::page::Page) {
    let join = p.join.clone();
    let base = p.base_url.clone();
    let resolve = move |u: &str| join(&base, u);
    let input = StyleInput {
        doc: &p.doc,
        env: MediaEnv { width: p.viewport.0, height: p.viewport.1, dark: p.cfg.dark },
        hover: &p.hover,
        active: &[],
        focus: p.focus,
        target: p.target,
        resolve: &resolve,
        scripting: p.cfg.scripting,
        animated: if p.anim_over.is_empty() { None } else { Some(&p.anim_over) },
    };
    let full = p.stylist.detached_full(&input);
    compare(&p.doc, &p.styles, &full);
}

#[test]
fn a_page_with_components_dialogs_and_fields_restyles_incrementally() {
    use crate::page::{Page, PageConfig, UrlJoin};
    use crate::text::FontSystem;
    use std::cell::RefCell;
    let join: UrlJoin = Rc::new(|_: &str, r: &str| Some(r.to_string()));
    let html_src = "<!doctype html><style>
        x-card:not(:defined) { opacity: 0.5 } x-card:defined { padding: 3px } :modal { color: green }
        dialog::backdrop { background-color: red } :dir(rtl) { margin-left: 4px } .on { --w: 7px }
        .use { padding-left: var(--w, 1px) } input:checked + label { color: red } input:disabled { opacity: 0.3 }
        :focus { outline: 1px solid blue } form:focus-within { margin-top: 2px } x-card::part(t) { color: navy }
        </style>
        <form id=f><input type=checkbox id=cb><label id=lb>c</label><input id=tx><input id=dis></form>
        <x-card id=card class=k1><span slot=title id=ti>T</span><span id=body>B</span></x-card>
        <dialog id=dlg>hi</dialog><div id=auto dir=auto><span id=t>abc</span></div>
        <div id=anc><p class=use id=u>u</p></div><script>
        var card = document.getElementById('card');
        var root = card.attachShadow({ mode: 'open' });
        root.innerHTML = '<style>:host { color: purple } ::slotted(span) { margin: 1px } slot[name=title] { font-size: 18px }</style>' +
          '<b part=t>head</b><slot name=title></slot><div><slot></slot></div>';
        var steps = [
          function () { customElements.define('x-card', class extends HTMLElement {}); },
          function () { document.getElementById('dlg').showModal(); },
          function () { document.getElementById('t').firstChild.data = 'שלום'; },
          function () { document.getElementById('anc').className = 'on'; },
          function () { document.getElementById('cb').checked = true; },
          function () { document.getElementById('ti').setAttribute('slot', 'none'); },
          function () { document.getElementById('dlg').close(); },
          function () { document.getElementById('dis').disabled = true; },
          function () { root.querySelector('b').setAttribute('part', 'x'); },
          function () { document.getElementById('tx').focus(); }
        ];
        var k = 0, w = 0;
        function next() {
          if (k < steps.length) { steps[k++](); w += card.offsetWidth; setTimeout(next, 10); }
        }
        setTimeout(next, 10);
        </script>";
    let cfg = PageConfig { scripting: true, ..PageConfig::default() };
    let mut p = Page::new("https://example.test/", html_src, join, (800.0, 600.0), cfg);
    let fonts = Rc::new(RefCell::new(FontSystem::new()));
    p.set_fonts(fonts.clone());
    p.update(&mut fonts.borrow_mut());
    let (_, inc0, _, _) = pass_stats();
    for step in 0..30 {
        let now = step as f64 * 10.0;
        for _ in 0..8 {
            if !p.pump(now) {
                break;
            }
        }
        p.update(&mut fonts.borrow_mut());
        check(&p);
        if step == 14 {
            // typing through the page's editing path, into the focused field
            let _ = p.type_text("hello");
            p.update(&mut fonts.borrow_mut());
            check(&p);
        }
    }
    let (_, inc1, _, _) = pass_stats();
    assert!(inc1 - inc0 >= 10, "only {} incremental passes", inc1 - inc0);
    let id = |s: &str| p.doc.element_by_id(s);
    assert_eq!(p.styles.get(id("lb")).unwrap().color, Color::rgb(255, 0, 0));
    assert!(p.styles.get(id("ti")).is_none(), "a child of the host assigned to no slot is not rendered");
    assert_eq!(px(&p.styles.get(id("u")).unwrap().padding[3]), 7.0);
    assert!(p.doc.top_layer.is_empty() && p.styles.backdrop.is_empty());
}
