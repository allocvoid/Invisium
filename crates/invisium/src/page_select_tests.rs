//! The document's selection: live boundary points, the pointer and keys, copying, painting,
//! and what script sees.

use super::super::{EditKey, Page, PageConfig, PointerButton, UrlJoin};
use crate::dom::live::Point;
use crate::dom::NodeId;
use crate::draw::Item;
use crate::text::FontSystem;
use std::cell::RefCell;
use std::rc::Rc;

// inner scrolling, transforms, slot order, the range-table throttle
#[path = "page_select_tests2.rs"]
mod round2;
// element and range rectangles: the layout shortcut, and what reading them costs
#[path = "page_select_tests3.rs"]
mod rects;

const STYLE: &str = "<style>body{margin:0;font-size:16px;line-height:20px} p,div,ul,table{margin:0}</style>";

fn join() -> UrlJoin {
    Rc::new(|_: &str, r: &str| Some(if r.contains("://") { r.to_string() } else { format!("https://example.test/{}", r.trim_start_matches('/')) }))
}

struct P {
    p: Page,
    fonts: Rc<RefCell<FontSystem>>,
    log: Vec<String>,
}

impl P {
    fn new(body: &str) -> P {
        let cfg = PageConfig { scripting: true, ..PageConfig::default() };
        let p = Page::new("https://example.test/", &format!("{STYLE}{body}"), join(), (800.0, 600.0), cfg);
        let mut t = P { p, fonts: Rc::new(RefCell::new(FontSystem::new())), log: Vec::new() };
        t.p.set_fonts(t.fonts.clone());
        t.step();
        t
    }

    fn step(&mut self) {
        for _ in 0..8 {
            if !self.p.pump(0.0) {
                break;
            }
        }
        self.p.update(&mut self.fonts.borrow_mut());
        self.log.extend(self.p.take_console().into_iter().map(|m| m.text));
    }

    /// The first text node in element `id`.
    fn text(&self, id: &str) -> NodeId {
        let e = self.p.doc.element_by_id(id);
        self.p.doc.descendants(e).find(|&n| self.p.doc.text(n).is_some() && !self.p.doc.is_element(n)).expect("text")
    }

    /// The viewport point of a caret at UTF-16 offset `off` of the text in `id`.
    fn at(&self, id: &str, off: u32) -> (f32, f32) {
        let (x, y, h, _) = self.p.caret_at(Point::new(self.text(id), off)).expect("laid out");
        (x - self.p.scroll.0, y + h / 2.0 - self.p.scroll.1)
    }

    fn drag(&mut self, from: (f32, f32), to: (f32, f32), clicks: u8) {
        self.p.set_click_count(clicks);
        self.p.press(from.0, from.1, PointerButton::Primary);
        self.p.mouse_move(to.0, to.1);
        self.p.release(to.0, to.1, PointerButton::Primary, false);
        self.step();
    }

    fn key(&mut self, k: EditKey, ctrl: bool, shift: bool) {
        self.p.set_modifiers(ctrl, shift, false);
        self.p.edit_key(k, ctrl, shift);
        self.p.set_modifiers(false, false, false);
        self.step();
    }

    fn copy(&mut self) -> Option<String> {
        self.key(EditKey::Copy, true, false);
        self.p.take_copied()
    }

    /// Run script and read back what it put in the title.
    fn js(&mut self, code: &str) -> String {
        // (encoded: the title collapses white space)
        self.p.eval(&format!("document.title = encodeURIComponent(String((function(){{ {code} }})()));"));
        self.step();
        let t = self.p.title.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < t.len() {
            if t[i] == b'%' && i + 2 < t.len() {
                out.push(u8::from_str_radix(std::str::from_utf8(&t[i + 1..i + 3]).unwrap_or("3F"), 16).unwrap_or(b'?'));
                i += 3;
            } else {
                out.push(t[i]);
                i += 1;
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    /// Highlight rectangles in the display list.
    fn highlights(&self) -> Vec<crate::draw::Rect> {
        self.p.display_list().items.iter().filter_map(|i| match i {
            Item::Rect { rect, color, .. } if (color.r, color.g, color.b, color.a) == (0x33, 0x8f, 0xff, 0x66) => Some(*rect),
            _ => None,
        }).collect()
    }
}

#[test]
fn boundary_points_move_with_the_tree() {
    let mut t = P::new("<div id=d><b id=b>bold</b><i id=i>italic</i></div>");
    let d = t.p.doc.element_by_id("d");
    let i = t.p.doc.element_by_id("i");
    let it = t.text("i");
    let id = t.p.doc.live.alloc(d).unwrap();
    t.p.doc.live.set(id, Point::new(d, 1), Point::new(it, 3));
    // an insertion before the start moves it, inside the text it does not
    let x = t.p.doc.create_element(crate::atom::a::SPAN, Vec::new());
    t.p.doc.insert_before(d, x, i);
    assert_eq!(t.p.doc.live.get(id).unwrap().start, Point::new(d, 1));
    let b = t.p.doc.element_by_id("b");
    let y = t.p.doc.create_element(crate::atom::a::SPAN, Vec::new());
    t.p.doc.insert_before(d, y, b);
    assert_eq!(t.p.doc.live.get(id).unwrap().start, Point::new(d, 2));
    // text replaced in the middle: a point after the change moves by its length
    t.p.doc.set_char_data(it, "itXXalic");
    assert_eq!(t.p.doc.live.get(id).unwrap().end, Point::new(it, 5));
    t.p.doc.set_char_data(it, "Hello itXXalic");
    assert_eq!(t.p.doc.live.get(id).unwrap().end, Point::new(it, 11));
    // a change around a point puts it where the change starts
    t.p.doc.set_char_data(it, "Hello Z");
    assert_eq!(t.p.doc.live.get(id).unwrap().end, Point::new(it, 6));
    // removing the node that holds a point puts it where the node was
    t.p.doc.detach(i);
    assert_eq!(t.p.doc.live.get(id).unwrap().end, Point::new(d, 3));
    t.p.doc.detach(b);
    assert_eq!(t.p.doc.live.get(id).unwrap().start, Point::new(d, 1));
    assert_eq!(t.p.doc.live.get(id).unwrap().end, Point::new(d, 2));
    t.p.doc.remove_children(d);
    assert_eq!(t.p.doc.live.get(id).unwrap().end, Point::new(d, 0));
    t.p.doc.live.release(id);
    assert!(t.p.doc.live.get(id).is_none());
}

#[test]
fn script_ranges_are_live_and_complete() {
    let mut t = P::new("<p id=p>Hello <b>big</b> world</p><p id=q>second</p>");
    let out = t.js(
        "var p = document.getElementById('p'), r = document.createRange();
         r.setStart(p.firstChild, 2); r.setEnd(p.lastChild, 3);
         var s1 = r.toString();
         p.insertBefore(document.createElement('i'), p.firstChild);
         var o = [r.startContainer === p.childNodes[1], r.startOffset, r.endOffset, r.collapsed];
         p.childNodes[1].splitText(4);
         var o2 = [r.startContainer === p.childNodes[1], r.endContainer === p.lastChild];
         var c = r.cloneContents(); var cl = c.childNodes.length;
         var r2 = r.cloneRange(); r2.collapse(true);
         var cmp = r.compareBoundaryPoints(Range.START_TO_START, r2) + ',' + r.compareBoundaryPoints(Range.END_TO_START, r2);
         var inr = r.isPointInRange(p.querySelector('b').firstChild, 1) + ',' + r.comparePoint(document.getElementById('q'), 0);
         var x = r.extractContents();
         return [s1, o.join(':'), o2.join(':'), cl, cmp, inr, x.textContent, p.textContent, r.collapsed, r.commonAncestorContainer === p].join('|');",
    );
    assert_eq!(out, "llo big wo|true:2:3:false|true:true|4|0,0|true,1|llo big wo|Herld|true|true", "{:?}", t.log);
    let out = t.js(
        "var q = document.getElementById('q'), r = document.createRange();
         r.selectNodeContents(q.firstChild); r.setStart(q.firstChild, 1); r.setEnd(q.firstChild, 4);
         var s = document.createElement('u'); r.surroundContents(s);
         var a = q.innerHTML;
         var r3 = document.createRange(); r3.selectNode(s); r3.deleteContents();
         var e; try { r3.setStart(q, 9); } catch (err) { e = err.name; }
         r3.insertNode(document.createTextNode('[x]'));
         return [a, q.innerHTML, e].join('|');",
    );
    assert_eq!(out, "s<u>eco</u>nd|s[x]nd|IndexSizeError", "{:?}", t.log);
}

#[test]
fn dragging_selects_across_elements_and_copies_as_shown() {
    let mut t = P::new("<p id=a>First paragraph here</p><p id=b>Second <em id=e>one</em> too</p>");
    let from = t.at("a", 6);
    let to = t.at("e", 2);
    t.drag(from, to, 1);
    let sel = t.p.sel_points().expect("a selection");
    assert_eq!(sel.0, Point::new(t.text("a"), 6));
    assert_eq!(sel.1, Point::new(t.text("e"), 2));
    assert_eq!(t.copy().as_deref(), Some("paragraph here\n\nSecond on"));
    // the selection toString() is the copied text
    assert_eq!(t.js("return getSelection().toString()"), "paragraph here\n\nSecond on");
    assert_eq!(t.js("var s = getSelection(); return [s.type, s.rangeCount, s.anchorOffset, s.focusOffset, s.direction].join()"), "Range,1,6,2,forward");
    // the highlight: one rectangle per line part, starting at the start's caret
    let h = t.highlights();
    assert_eq!(h.len(), 3, "{h:?}");
    assert!((h[0].x - from.0).abs() < 0.5 && (h[2].x + h[2].w - to.0).abs() < 0.5, "{h:?} {from:?} {to:?}");
    // dragging backwards: the anchor is the end
    t.drag(to, from, 1);
    assert!(t.p.sel.backward);
    assert_eq!(t.js("return getSelection().direction"), "backward");
    // a click elsewhere collapses it, Escape takes it away
    let c = t.at("b", 1);
    t.drag(c, c, 1);
    assert!(!t.p.has_selection());
    assert_eq!(t.js("return getSelection().type"), "Caret");
    assert!(t.p.clear_selection());
    assert_eq!(t.js("return getSelection().rangeCount"), "0");
    assert!(t.highlights().is_empty());
}

#[test]
fn words_blocks_and_shift_click() {
    let mut t = P::new("<p id=a>alpha beta gamma</p><p id=b>delta</p>");
    let w = t.at("a", 7);
    t.drag(w, w, 2);
    assert_eq!(t.copy().as_deref(), Some("beta"));
    t.drag(w, w, 3);
    assert_eq!(t.copy().as_deref(), Some("alpha beta gamma"));
    // a press with Shift extends what is there
    let s = t.at("a", 0);
    t.drag(s, s, 1);
    t.p.set_modifiers(false, true, false);
    let e = t.at("b", 3);
    t.drag(e, e, 1);
    t.p.set_modifiers(false, false, false);
    assert_eq!(t.copy().as_deref(), Some("alpha beta gamma\n\ndel"));
    // Shift with the arrows moves the focus
    t.key(EditKey::Right, false, true);
    assert_eq!(t.copy().as_deref(), Some("alpha beta gamma\n\ndelt"));
    t.key(EditKey::Left, true, true);
    // (line breaks at the very end are not copied)
    assert_eq!(t.copy().as_deref(), Some("alpha beta gamma"));
    t.key(EditKey::Left, false, true);
    assert_eq!(t.copy().as_deref(), Some("alpha beta gamm"));
    t.key(EditKey::End, false, true);
    assert_eq!(t.copy().as_deref(), Some("alpha beta gamma"));
}

#[test]
fn select_all_copies_text_as_browsers_do() {
    let mut t = P::new(
        "<div>one<br>two</div><ul><li>item A</li><li>item B</li></ul>
         <table><tr><td>a1</td><td>b1</td></tr><tr><td>a2</td><td>b2</td></tr></table>
         <div style='display:none'>gone</div><div style='visibility:hidden'>hidden</div>
         <p>pic <img alt=ALT src=x.png> and <input value=field> end</p>
         <div style='user-select:none'>no select</div><pre>  keep   this</pre>   <span>last   word</span>",
    );
    t.key(EditKey::SelectAll, true, false);
    let c = t.copy().expect("copied");
    assert_eq!(c, "one\ntwo\nitem A\nitem B\na1\tb1\na2\tb2\n\npic and end\n\n  keep   this\nlast word");
    assert_eq!(t.js("return getSelection().toString()"), c);
}

#[test]
fn user_select_all_and_none() {
    let mut t = P::new("<p id=a>before <span id=s style='user-select:all'>whole unit</span> after</p><p id=n style='-webkit-user-select:none'>nothing here</p>");
    let s = t.at("s", 3);
    t.drag(s, s, 1);
    assert_eq!(t.copy().as_deref(), Some("whole unit"));
    // a press in content that cannot be selected keeps the selection
    let n = t.at("n", 3);
    t.drag(n, n, 1);
    assert_eq!(t.copy().as_deref(), Some("whole unit"));
    // a drag that starts there selects nothing
    t.drag(n, t.at("n", 9), 1);
    assert_eq!(t.copy().as_deref(), Some("whole unit"));
    // a drag that ends in the middle of the unit takes all of it
    let from = t.at("a", 1);
    t.drag(from, t.at("s", 2), 1);
    assert_eq!(t.copy().as_deref(), Some("efore whole unit"));
}

#[test]
fn selection_events_and_text_fields() {
    let mut t = P::new(
        "<p id=a>some text</p><input id=f value='field text'>
         <script>var log = []; document.addEventListener('selectstart', function (e) { log.push('start'); if (window.block) e.preventDefault(); });
         document.addEventListener('selectionchange', function (e) { log.push('change:' + e.bubbles); });</script>",
    );
    let a = t.at("a", 0);
    let b = t.at("a", 4);
    t.drag(a, b, 1);
    assert_eq!(t.js("return log.join()"), "start,change:false");
    t.js("window.block = true; log = []; return 1");
    let c = t.at("a", 6);
    t.drag(c, t.at("a", 8), 1);
    // cancelled: the old selection stays
    assert_eq!(t.copy().as_deref(), Some("some"));
    assert_eq!(t.js("return log.join()"), "start");
    // script changes are announced too (after the script is done)
    t.js("log = []; getSelection().selectAllChildren(document.getElementById('a')); return 1");
    t.step();
    assert_eq!(t.js("return log.join()"), "change:false");
    // a press in a text field leaves the document selection to the field
    let f = t.p.doc.element_by_id("f");
    let (fx, fy) = {
        let b = t.p.tree.box_for_node(f);
        let (x, y) = t.p.tree.abs_pos(b);
        (x + 5.0, y + 5.0)
    };
    t.drag((fx, fy), (fx, fy), 1);
    assert_eq!(t.js("return getSelection().rangeCount"), "0");
    // Ctrl+C there copies the field's selection, not the page's
    t.key(EditKey::SelectAll, true, false);
    assert_eq!(t.copy().as_deref(), Some("field text"));
}

#[test]
fn script_selection_api() {
    let mut t = P::new("<p id=a>abc<b id=b>def</b>ghi</p><div id=h></div>");
    let out = t.js(
        "var s = getSelection(), a = document.getElementById('a'), b = document.getElementById('b');
         var o = [s.rangeCount, s.type];
         s.setBaseAndExtent(b.firstChild, 2, a.firstChild, 1);
         o.push(s.anchorOffset, s.focusOffset, s.isCollapsed, s.toString(), s.direction, s.containsNode(b, true), s.containsNode(b, false));
         var r = s.getRangeAt(0); o.push(r === s.getRangeAt(0), r.startOffset, r.endOffset);
         s.collapseToEnd(); o.push(s.type, s.anchorNode === b.firstChild, s.anchorOffset);
         s.extend(a.lastChild, 2); o.push(s.toString());
         s.collapse(a, 1); o.push(s.anchorNode === a, s.anchorOffset, s.isCollapsed);
         s.selectAllChildren(b); o.push(s.toString(), s.containsNode(b.firstChild));
         var r2 = document.createRange(); r2.setStart(a.firstChild, 0); r2.setEnd(a.firstChild, 2);
         s.removeAllRanges(); s.addRange(r2); o.push(s.getRangeAt(0) === r2, s.toString());
         r2.setEnd(a.lastChild, 1); o.push(s.toString());
         s.deleteFromDocument(); o.push(a.textContent, s.isCollapsed);
         var e; try { s.removeAllRanges(); s.getRangeAt(0); } catch (x) { e = x.name; } o.push(e, document.getSelection() === s);
         return o.join();",
    );
    assert_eq!(out, "0,None,2,1,false,bcde,backward,true,false,true,1,2,Caret,true,2,fgh,true,1,true,def,true,true,ab,abcdefg,hi,true,IndexSizeError,true", "{:?}", t.log);
    // a shadow tree's content is seen at its host from outside
    let out = t.js(
        "var h = document.getElementById('h'), sr = h.attachShadow({mode:'open'}); sr.innerHTML = '<span>inside</span>';
         window.tx = sr.firstChild.firstChild; var s = getSelection(); var r = document.createRange();
         r.setStart(tx, 1); r.setEnd(tx, 3); s.removeAllRanges(); s.addRange(r);
         return s.rangeCount;",
    );
    // (a range in a shadow tree is not the document's: addRange ignores it)
    assert_eq!(out, "0", "{:?}", t.log);
    // the user may select into it; script outside sees the host
    let h = t.p.doc.element_by_id("h");
    let tx = t.p.doc.descendants(t.p.doc.shadow_root(h)).find(|&n| !t.p.doc.is_element(n)).expect("shadow text");
    let a = t.text("a");
    t.p.set_sel(Point::new(a, 0), Point::new(tx, 2));
    let out = t.js("var s = getSelection(), h = document.getElementById('h'); return [s.focusNode === h.parentNode, s.focusOffset === Array.prototype.indexOf.call(h.parentNode.childNodes, h), s.anchorNode === document.getElementById('a').firstChild].join();");
    assert_eq!(out, "true,true,true", "{:?}", t.log);
}

#[test]
fn many_ranges_are_freed_and_bounded() {
    let mut t = P::new("<p>x</p>");
    for _ in 0..3 {
        t.js("for (var i = 0; i < 3000; i++) document.createRange(); return 1");
    }
    assert!(t.p.doc.live.count() <= crate::dom::live::MAX_LIVE);
    let mut live = t.p.doc.live.count();
    for _ in 0..20 {
        t.p.eval("for (var i = 0; i < 2000; i++) ({ a: [i, i] });");
        t.step();
        live = t.p.doc.live.count();
    }
    // the collector let the ranges go (no Range object is reachable any more)
    assert!(live < 9000, "{live}");
}

#[test]
fn text_that_is_never_shown_is_never_copied() {
    let mut t = P::new("<p>a</p><canvas>SECRET</canvas><video>V</video>");
    t.key(EditKey::SelectAll, true, false);
    assert_eq!(t.copy().as_deref(), Some("a"));
    assert_eq!(t.js("return getSelection().toString()"), "a");
    let mut t = P::new(
        "<p>a</p><canvas>C1</canvas><video>V1</video><audio>A1</audio><iframe>I1</iframe><object>O1</object>
         <embed><svg><text x=0 y=10>S1</text></svg><div id=h>UNSLOTTED<i>U2</i></div><p>z</p>",
    );
    t.js("document.getElementById('h').attachShadow({mode:'open'}).innerHTML = '<b>shown</b>'; return 1");
    t.key(EditKey::SelectAll, true, false);
    let c = t.copy().expect("copied");
    for hidden in ["C1", "V1", "A1", "I1", "O1", "S1", "UNSLOTTED", "U2"] {
        assert!(!c.contains(hidden), "{hidden} in {c:?}");
    }
    assert!(c.starts_with('a') && c.contains("shown") && c.ends_with('z'), "{c:?}");
    assert_eq!(t.js("return getSelection().toString()"), c);
}

#[test]
fn split_text_and_replace_data_move_points_as_the_standard_says() {
    let mut t = P::new("<p id=p>hello</p><p id=q>abcdef</p>");
    let out = t.js(
        "var p = document.getElementById('p'), r = document.createRange();
         r.selectNode(p.firstChild); p.firstChild.splitText(2);
         var o = [r.toString(), r.startOffset, r.endOffset, r.endContainer === p];
         var t = document.getElementById('q').firstChild, r2 = document.createRange();
         r2.setStart(t, 2); r2.setEnd(t, 5); t.data = t.data; o.push(r2.startOffset, r2.endOffset);
         r2.setStart(t, 2); r2.setEnd(t, 5); t.nodeValue = 'abcdef'; o.push(r2.startOffset + '-' + r2.endOffset);
         r2.setStart(t, 2); r2.setEnd(t, 5); t.textContent = 'abcdef'; o.push(r2.startOffset + '-' + r2.endOffset);
         r2.setStart(t, 2); r2.setEnd(t, 5); t.replaceData(1, 2, 'XYZW'); o.push(r2.startOffset + '-' + r2.endOffset);
         r2.setStart(t, 2); r2.setEnd(t, 5); t.insertData(5, 'ab'); o.push(r2.startOffset + '-' + r2.endOffset);
         t.insertData(2, '--'); o.push(r2.startOffset + '-' + r2.endOffset);
         t.deleteData(0, 3); o.push(r2.startOffset + '-' + r2.endOffset);
         t.appendData('!'); o.push(r2.startOffset + '-' + r2.endOffset);
         var e; try { t.deleteData(99, 1); } catch (x) { e = x.name; } o.push(e);
         return o.join();",
    );
    assert_eq!(out, "hello,0,2,true,0,0,0-0,0-0,1-7,2-5,2-7,0-4,0-4,IndexSizeError", "{:?}", t.log);
    // removing an element moves the points deep inside it to where it was
    let out = t.js(
        "var q = document.getElementById('q'); q.innerHTML = 'x<b><i><u>deep</u></i></b>y';
         var r = document.createRange(); r.setStart(q.querySelector('u').firstChild, 1); r.setEnd(q.lastChild, 1);
         q.querySelector('b').remove(); return [r.startContainer === q, r.startOffset, r.endOffset].join();",
    );
    assert_eq!(out, "true,1,1", "{:?}", t.log);
}

/// The copied text of a drag between two viewport points, and the first rectangle (top,
/// height) of a range over the contents of the first text in `id`.
fn drag_and_rect(t: &mut P, from: (f32, f32), to: (f32, f32), id: &str) -> (Option<String>, String) {
    t.drag(from, to, 1);
    let copied = t.copy();
    let rect = t.js(&format!(
        "var r = document.createRange(); r.selectNodeContents(document.getElementById('{id}').firstChild);
         var a = r.getClientRects()[0], b = r.getBoundingClientRect(); return [a.top, a.height, b.top].join();"
    ));
    (copied, rect)
}

#[test]
fn fixed_and_sticky_content_is_selected_where_it_is_painted() {
    let mut t = P::new("<div id=f style='position:fixed;top:0;left:0'>l1<br>l2<br>l3</div><div style='height:3000px'></div>");
    t.p.scroll_to(0.0, 500.0);
    t.step();
    assert_eq!(t.p.scroll.1, 500.0);
    // (the box is as wide as its lines: the drag ends just inside it, after "l1")
    let end = t.at("f", 2).0 - 0.5;
    let (copied, rect) = drag_and_rect(&mut t, (0.5, 10.0), (end, 10.0), "f");
    assert_eq!(copied.as_deref(), Some("l1"));
    at_top(&rect, 0.0);
    // a press on the third line, and the caret there as a range rectangle
    t.drag((0.5, 50.0), (0.5, 50.0), 1);
    let out = t.js("var s = getSelection(); return [s.anchorNode.data, s.anchorOffset, s.getRangeAt(0).getBoundingClientRect().top].join()");
    assert!(out.starts_with("l3,0,"), "{out}");
    at_top(&out[5..], 40.0);
    // sticky: layout moves the box for the scroll position
    let mut t = P::new("<div style='height:300px'></div><div id=s style='position:sticky;top:0'>s1 s1</div><div style='height:3000px'></div>");
    t.p.scroll_to(0.0, 500.0);
    t.step();
    let end = t.at("s", 5).0 - 0.5;
    let (copied, rect) = drag_and_rect(&mut t, (0.5, 10.0), (end, 10.0), "s");
    assert_eq!(copied.as_deref(), Some("s1 s1"));
    at_top(&rect, 0.0);
}

#[test]
fn slotted_content_is_in_order_at_its_slot() {
    let mut t = P::new("<p id=b>before</p><x-c id=c>TITLE</x-c>");
    t.js("document.getElementById('c').attachShadow({mode:'open'}).innerHTML = '<header><slot></slot></header><footer>foot</footer>'; return 1");
    let (body, c) = (t.p.doc.body(), t.p.doc.element_by_id("c"));
    let title = t.text("c");
    t.p.set_sel(Point::new(body, t.p.doc.index_of(c)), Point::new(title, 3));
    t.step();
    assert_eq!(t.copy().as_deref(), Some("TIT"));
    assert_eq!(t.js("return getSelection().toString()"), "TIT");
    let h = t.highlights();
    assert_eq!(h.len(), 1, "{h:?}");
    assert!(h[0].y >= 20.0 && h[0].y < 40.0, "{h:?}");
    // a drag from the paragraph before into the title
    let (from, to) = (t.at("b", 0), t.at("c", 3));
    t.drag(from, to, 1);
    assert_eq!(t.copy().as_deref(), Some("before\n\nTIT"));
    assert!(t.highlights().iter().all(|r| r.y < 40.0), "{:?}", t.highlights());
}

#[test]
fn script_selection_of_unselectable_content_copies_nothing() {
    let mut t = P::new("<p>a</p><div id=n style='user-select:none'>secret <b>bold</b></div>");
    assert_eq!(t.js("getSelection().selectAllChildren(document.getElementById('n')); return getSelection().rangeCount"), "1");
    assert_eq!(t.copy(), None);
    assert_eq!(t.js("return getSelection().toString()"), "");
}

#[test]
fn many_dropped_ranges_in_one_script_run_do_not_throw() {
    let mut t = P::new("<p>x</p>");
    let out = t.js("var e = 'none'; try { for (var i = 0; i < 70000; i++) document.createRange(); } catch (x) { e = x.name + ' at ' + i; } return e;");
    assert_eq!(out, "none", "{:?}", t.log);
    assert!(t.p.doc.live.count() <= crate::dom::live::MAX_LIVE);
    // ranges script keeps still hit the cap, with an error
    let out = t.js("var keep = [], e = 'none'; try { for (var i = 0; i < 5000; i++) keep.push(document.createRange()); } catch (x) { e = x.name; } window.keep = keep; return e + ' ' + (keep.length <= 4096 && keep.length > 4000);");
    assert_eq!(out, "NotSupportedError true", "{:?}", t.log);
}

/// The first number of `list` lies within the line box that starts at `top` (20px lines).
fn at_top(list: &str, top: f32) {
    let v: f32 = list.split(',').next().and_then(|s| s.parse().ok()).expect("a number");
    assert!(v >= top && v < top + 5.0, "{list} (line at {top})");
}

/// `rounds` times: a small subtree appended at the bottom of a 200-deep chain and removed,
/// with the most live ranges there may be spread over the chain. Returns the seconds taken.
fn removals_with_many_ranges(rounds: usize) -> f64 {
    use crate::atom::a;
    let mut t = P::new("<div id=top></div>");
    let doc = &mut t.p.doc;
    let mut chain = vec![doc.element_by_id("top")];
    for _ in 0..200 {
        let d = doc.create_element(a::DIV, Vec::new());
        doc.append_child(*chain.last().unwrap(), d);
        chain.push(d);
    }
    let max = crate::dom::live::MAX_LIVE - doc.live.count();
    for i in 0..max {
        let id = doc.live.alloc(chain[0]).expect("a range");
        let (s, e) = (chain[i % chain.len()], chain[(i * 7 + 3) % chain.len()]);
        doc.live.set(id, Point::new(s, 0), Point::new(e, 0));
    }
    assert!(doc.live.alloc(chain[0]).is_none(), "the cap");
    let deep = *chain.last().unwrap();
    let t0 = std::time::Instant::now();
    for _ in 0..rounds {
        let sub = doc.create_element(a::SPAN, Vec::new());
        let txt = doc.create_text("x".into());
        doc.append_child(sub, txt);
        doc.append_child(deep, sub);
        doc.detach(sub);
    }
    t0.elapsed().as_secs_f64()
}

#[test]
fn removals_cost_little_whatever_the_live_ranges() {
    assert_eq!(crate::dom::live::MAX_LIVE, 4096);
    let secs = removals_with_many_ranges(10_000);
    eprintln!("10,000 append + remove with 4,096 live ranges over a 200-deep chain: {secs:.3} s");
    // (measured: about 0.3 s; before, with a walk up the tree per point and removal, 200
    // rounds took 0.31 s, so 10,000 about 15 s)
    assert!(secs < 3.0, "{secs} s");
}

#[test]
fn a_pointer_move_on_a_large_document_does_not_lay_it_out_again() {
    let mut body = String::from("<div id=top>start</div>");
    for i in 0..50_000 {
        body.push_str(&format!("<span>w{i} </span>"));
    }
    let mut t = P::new(&body);
    t.key(EditKey::SelectAll, true, false);
    assert!(t.p.has_selection());
    let from = t.at("top", 1);
    t.p.press(from.0, from.1, PointerButton::Primary);
    t.step();
    let gen = t.p.doc.live.tree_gen;
    let mut worst = 0.0f32;
    for k in 0..10 {
        let t0 = std::time::Instant::now();
        t.p.mouse_move(300.0 + k as f32 * 20.0, 300.0 + k as f32 * 10.0);
        assert!(!t.p.dirty_layout && !t.p.dirty_style);
        t.p.update(&mut t.fonts.borrow_mut());
        worst = worst.max(t0.elapsed().as_secs_f32() * 1000.0);
        assert!(t.p.pass_times()[1] >= 0.0);
    }
    t.p.release(500.0, 400.0, PointerButton::Primary, false);
    assert_eq!(t.p.doc.live.tree_gen, gen, "no DOM change");
    eprintln!("pointer move during a drag over 50,000 spans (hit + paint): worst {worst:.1} ms");
    assert!(t.p.has_selection());
}
