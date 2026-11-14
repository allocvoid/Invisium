//! Text fields: caret, selection, editing, clipboard and undo through the page.

use super::field::{fit_maxlength, EditKind, Field, UNDO_BYTES, UNDO_STEPS};
use super::{EditKey, Page, PageConfig, PointerButton, UrlJoin, MAX_PASTE};
use crate::dom::NodeId;
use crate::text::FontSystem;
use crate::text_geom;
use std::cell::RefCell;
use std::rc::Rc;

const STYLE: &str = "<style>body{margin:0} input,textarea{display:block;margin:0;border:0;padding:0;font-size:16px}
    input{width:300px;height:24px} textarea{width:300px;height:100px}</style>";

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

    fn id(&self, id: &str) -> NodeId {
        self.p.doc.element_by_id(id)
    }

    fn value(&self, id: &str) -> String {
        self.p.current_value(self.id(id))
    }

    fn sel(&self, id: &str) -> (usize, usize) {
        self.p.edit.fields.get(&self.id(id)).map_or((usize::MAX, usize::MAX), |f| f.sel())
    }

    /// The viewport point of a caret at `off` in field `id`.
    fn at(&self, id: &str, off: usize) -> (f32, f32) {
        let n = self.id(id);
        let (content, lines) = self.p.field_geometry(n).expect("the field is laid out");
        let (sx, sy) = self.p.edit.fields.get(&n).map_or((0.0, 0.0), |f| f.scroll);
        let c = text_geom::caret_rect(&lines, off).expect("a caret");
        (content.x + c.x - sx - self.p.scroll.0, content.y + c.y + c.h / 2.0 - sy - self.p.scroll.1)
    }

    fn click_at(&mut self, id: &str, off: usize, clicks: u8) {
        let (x, y) = self.at(id, off);
        self.p.set_click_count(clicks);
        self.p.click(x, y, false);
        self.step();
    }

    fn key(&mut self, k: EditKey, ctrl: bool, shift: bool) {
        self.p.edit_key(k, ctrl, shift);
        self.step();
    }

    fn keys(&mut self, k: EditKey, n: usize) {
        for _ in 0..n {
            self.key(k, false, false);
        }
    }

    fn typ(&mut self, t: &str) {
        self.p.text_input(t);
        self.step();
    }
}

#[test]
fn click_puts_the_caret_in_the_gap_and_typing_goes_there() {
    let mut t = P::new("<input id=a value='hello world'>");
    t.click_at("a", 5, 1);
    assert!(t.p.has_text_focus());
    assert_eq!(t.sel("a"), (5, 5));
    t.typ(",");
    assert_eq!(t.value("a"), "hello, world");
    t.keys(EditKey::Left, 2);
    assert_eq!(t.sel("a"), (4, 4));
    t.key(EditKey::Right, true, false);
    assert_eq!(t.sel("a"), (5, 5));
    t.key(EditKey::Home, false, false);
    assert_eq!(t.sel("a"), (0, 0));
    t.key(EditKey::End, false, false);
    assert_eq!(t.sel("a"), (12, 12));
    t.key(EditKey::Left, true, false);
    assert_eq!(t.sel("a"), (7, 7));
    t.key(EditKey::End, false, true);
    assert_eq!(t.sel("a"), (7, 12));
    // a plain Left collapses a selection to its start
    t.key(EditKey::Left, false, false);
    assert_eq!(t.sel("a"), (7, 7));
    t.key(EditKey::Right, true, true);
    t.typ("there");
    assert_eq!(t.value("a"), "hello, there");
}

#[test]
fn caret_never_splits_clusters() {
    let mut t = P::new("<input id=a value='e\u{301}\u{1F600}x'>");
    t.click_at("a", 0, 1);
    t.key(EditKey::Right, false, false);
    assert_eq!(t.sel("a"), (3, 3));
    t.key(EditKey::Right, false, false);
    assert_eq!(t.sel("a"), (7, 7));
    t.key(EditKey::Backspace, false, false);
    assert_eq!(t.value("a"), "e\u{301}x");
    t.key(EditKey::Backspace, false, false);
    assert_eq!(t.value("a"), "x");
}

#[test]
fn mouse_selects_words_lines_ranges() {
    let mut t = P::new("<input id=a value='one two three'><textarea id=t>first line\nsecond line</textarea>");
    t.click_at("a", 5, 2);
    assert_eq!(t.sel("a"), (4, 7), "double click selects the word under the pointer");
    t.click_at("a", 5, 3);
    assert_eq!(t.sel("a"), (0, 13), "triple click selects everything in an input");
    t.click_at("a", 2, 1);
    t.p.set_modifiers(false, true, false);
    t.click_at("a", 9, 1);
    t.p.set_modifiers(false, false, false);
    assert_eq!(t.sel("a"), (2, 9), "shift+click extends");
    // press, drag, release
    let (x1, y) = t.at("a", 1);
    let (x2, _) = t.at("a", 6);
    t.p.press(x1, y, PointerButton::Primary);
    t.p.mouse_move(x2, y);
    t.p.release(x2, y, PointerButton::Primary, false);
    t.step();
    assert_eq!(t.sel("a"), (1, 6));
    t.key(EditKey::SelectAll, true, false);
    assert_eq!(t.sel("a"), (0, 13));
    // a textarea's triple click takes the line
    t.click_at("t", 13, 3);
    assert_eq!(t.sel("t"), (11, 22));
}

#[test]
fn deleting_by_characters_words_and_selection() {
    let mut t = P::new("<input id=a value='one two three'>");
    t.click_at("a", 13, 1);
    t.key(EditKey::Backspace, false, false);
    assert_eq!(t.value("a"), "one two thre");
    t.key(EditKey::Backspace, true, false);
    assert_eq!(t.value("a"), "one two ");
    t.key(EditKey::Home, false, false);
    t.key(EditKey::Delete, false, false);
    assert_eq!(t.value("a"), "ne two ");
    t.key(EditKey::Delete, true, false);
    assert_eq!(t.value("a"), "two ");
    t.key(EditKey::Right, false, true);
    t.key(EditKey::Right, false, true);
    t.key(EditKey::Delete, false, false);
    assert_eq!(t.value("a"), "o ");
}

#[test]
fn textarea_lines_up_down_and_enter() {
    let mut t = P::new("<textarea id=t>abc\ndefgh\nij</textarea>");
    t.click_at("t", 0, 1);
    t.keys(EditKey::Right, 2);
    t.key(EditKey::Down, false, false);
    let (s, _) = t.sel("t");
    assert!((5..=7).contains(&s), "down keeps the column: {s}");
    t.key(EditKey::Down, false, false);
    assert!((10..=12).contains(&t.sel("t").0));
    t.key(EditKey::Up, false, false);
    assert_eq!(t.sel("t").0, s, "the column is kept across a shorter line");
    t.key(EditKey::Home, false, false);
    assert_eq!(t.sel("t"), (4, 4));
    t.key(EditKey::End, false, false);
    assert_eq!(t.sel("t"), (9, 9));
    t.p.enter();
    t.step();
    assert_eq!(t.value("t"), "abc\ndefgh\n\nij");
    t.key(EditKey::End, true, false);
    assert_eq!(t.sel("t"), (13, 13));
    t.key(EditKey::Home, true, true);
    assert_eq!(t.sel("t"), (0, 13));
}

#[test]
fn maxlength_readonly_and_disabled_are_honoured() {
    let mut t = P::new("<input id=m maxlength=5><input id=r readonly value=fixed><input id=d disabled value=off>");
    t.click_at("m", 0, 1);
    t.typ("abcdefg");
    assert_eq!(t.value("m"), "abcde");
    t.key(EditKey::Left, false, true);
    t.key(EditKey::Left, false, true);
    t.p.paste("xyz");
    t.step();
    assert_eq!(t.value("m"), "abcxy");
    t.click_at("r", 2, 1);
    t.typ("!");
    t.key(EditKey::Backspace, false, false);
    assert_eq!(t.value("r"), "fixed");
    t.key(EditKey::SelectAll, true, false);
    t.key(EditKey::Copy, true, false);
    assert_eq!(t.p.take_copied().as_deref(), Some("fixed"), "read-only text can still be copied");
    t.key(EditKey::Cut, true, false);
    assert_eq!(t.value("r"), "fixed");
    assert_eq!(t.p.take_copied(), None, "a cut in a read-only field does nothing at all");
    let (x, y) = t.at("r", 0);
    t.p.click(x, y + 24.0, false);
    t.step();
    assert_ne!(t.p.focus, t.id("d"), "a disabled field takes no focus");
}

#[test]
fn clipboard_copy_cut_paste_and_password() {
    let mut t = P::new("<input id=a value='copy me'><input id=p type=password value=secret><textarea id=t></textarea>");
    t.click_at("a", 0, 1);
    t.key(EditKey::Right, true, true);
    t.key(EditKey::Copy, true, false);
    assert_eq!(t.p.take_copied().as_deref(), Some("copy "));
    assert_eq!(t.p.take_copied(), None);
    t.key(EditKey::Cut, true, false);
    assert_eq!(t.p.take_copied().as_deref(), Some("copy "));
    assert_eq!(t.value("a"), "me");
    t.p.paste("line one\r\nline two");
    t.step();
    assert_eq!(t.value("a"), "line oneline twome", "a single-line field drops line breaks");
    // a password field never gives its text away
    t.click_at("p", 0, 1);
    t.key(EditKey::SelectAll, true, false);
    t.key(EditKey::Copy, true, false);
    t.key(EditKey::Cut, true, false);
    assert_eq!(t.p.take_copied(), None);
    assert_eq!(t.value("p"), "secret");
    // pastes are bounded
    t.click_at("t", 0, 1);
    t.p.paste(&"a\r\n".repeat(MAX_PASTE));
    t.step();
    let v = t.value("t");
    assert!(v.len() <= MAX_PASTE && v.len() > MAX_PASTE / 2 && !v.contains('\r'), "{}", v.len());
}

#[test]
fn undo_and_redo_group_typing() {
    let mut t = P::new("<input id=a>");
    t.click_at("a", 0, 1);
    for c in ["a", "b", "c"] {
        t.typ(c);
    }
    t.key(EditKey::Left, false, false);
    t.key(EditKey::Right, false, false);
    t.typ("d");
    t.key(EditKey::Undo, true, false);
    assert_eq!(t.value("a"), "abc");
    t.key(EditKey::Undo, true, false);
    assert_eq!(t.value("a"), "");
    t.key(EditKey::Redo, true, false);
    assert_eq!(t.value("a"), "abc");
    t.key(EditKey::Redo, true, false);
    assert_eq!(t.value("a"), "abcd");
    t.key(EditKey::Backspace, false, false);
    t.key(EditKey::Backspace, false, false);
    assert_eq!(t.value("a"), "ab");
    t.key(EditKey::Undo, true, false);
    assert_eq!(t.value("a"), "abcd", "a run of deletes is one step");
    // script setting the value drops the history and puts the caret at the end
    t.p.eval("document.getElementById('a').value = 'set';");
    t.step();
    t.key(EditKey::Undo, true, false);
    assert_eq!(t.value("a"), "set");
    assert_eq!(t.sel("a"), (3, 3));
}

#[test]
fn fields_scroll_to_keep_the_caret_in_view() {
    let long = "word ".repeat(40);
    let lines = "line\n".repeat(30);
    let mut t = P::new(&format!("<input id=a value='{long}'><textarea id=t>{lines}</textarea>"));
    let scroll = |t: &P, id: &str| t.p.edit.fields.get(&t.id(id)).map_or((0.0, 0.0), |f| f.scroll);
    t.click_at("a", 0, 1);
    t.key(EditKey::End, false, false);
    let (sx, _) = scroll(&t, "a");
    assert!(sx > 100.0, "an input scrolls sideways to its end: {sx}");
    let (x, _) = t.at("a", long.len());
    assert!(x <= 300.0, "the caret is inside the field: {x}");
    t.key(EditKey::Home, false, false);
    assert_eq!(scroll(&t, "a").0, 0.0);
    t.click_at("t", 0, 1);
    t.key(EditKey::End, true, false);
    let (_, sy) = scroll(&t, "t");
    assert!(sy > 100.0, "a textarea scrolls down to its caret: {sy}");
    t.key(EditKey::Home, true, false);
    assert_eq!(scroll(&t, "t").1, 0.0);
}

#[test]
fn undo_history_is_bounded() {
    let mut f = Field::default();
    let mut v = String::new();
    for i in 0..(UNDO_STEPS + 50) {
        let at = v.len();
        f.replace(&mut v, (at, at), if i % 2 == 0 { "x" } else { "y" }, EditKind::Other);
    }
    assert_eq!(f.history().0, UNDO_STEPS);
    let big = "z".repeat(UNDO_BYTES / 2 + 10);
    for _ in 0..3 {
        let at = v.len();
        f.replace(&mut v, (at, at), &big, EditKind::Other);
    }
    assert!(f.history().1 <= UNDO_BYTES, "{:?}", f.history());
    assert!(f.undo(&mut v));
    // a step bigger than the whole budget is not kept at all
    let mut g = Field::default();
    let mut w = String::new();
    g.replace(&mut w, (0, 0), &"q".repeat(UNDO_BYTES + 1), EditKind::Other);
    assert_eq!(g.history(), (0, 0));
}

#[test]
fn maxlength_counts_utf16_and_keeps_clusters() {
    assert_eq!(fit_maxlength("abc", (0, 0), "defg", Some(5)), "de");
    assert_eq!(fit_maxlength("abc", (1, 3), "defg", Some(5)), "defg");
    assert_eq!(fit_maxlength("abc", (3, 3), "\u{1F600}", Some(4)), "");
    assert_eq!(fit_maxlength("ab", (2, 2), "e\u{301}x", Some(3)), "");
    assert_eq!(fit_maxlength("ab", (2, 2), "xyz", None), "xyz");
}

#[test]
fn script_sees_selection_and_input_events() {
    let mut t = P::new(
        "<input id=a value='ab\u{1F600}cd'><script>
        var a = document.getElementById('a');
        a.addEventListener('select', function () { console.log('select ' + a.selectionStart + ' ' + a.selectionEnd); });
        a.addEventListener('beforeinput', function (e) { console.log('before ' + e.inputType + ' ' + e.data + ' ' + e.cancelable); if (e.data === 'X') e.preventDefault(); });
        a.addEventListener('input', function (e) { console.log('input ' + e.inputType + ' ' + e.data + ' ' + a.value); });
        console.log(a.selectionStart, a.selectionEnd, a.selectionDirection);
        a.setSelectionRange(3, 5, 'backward');
        console.log(a.selectionStart, a.selectionEnd, a.selectionDirection);
        a.setRangeText('ZZ', 0, 1, 'select');
        console.log(a.value, a.selectionStart, a.selectionEnd);
        a.value = 'xyz';
        console.log(a.selectionStart, a.selectionEnd);
        var threw = ''; try { a.setRangeText('q', 2, 1); } catch (e) { threw = e.name; }
        var cb = document.createElement('input'); cb.type = 'checkbox';
        console.log(threw, cb.selectionStart);
        a.focus(); a.select();
        </script>",
    );
    assert!(t.log.iter().any(|l| l == "6 6 none"), "{:?}", t.log);
    assert!(t.log.iter().any(|l| l == "2 5 backward"), "{:?}", t.log);
    assert!(t.log.iter().any(|l| l == "ZZb\u{1F600}cd 0 2"), "{:?}", t.log);
    assert!(t.log.iter().any(|l| l == "3 3"), "{:?}", t.log);
    assert!(t.log.iter().any(|l| l == "IndexSizeError null"), "{:?}", t.log);
    assert!(t.log.iter().any(|l| l == "select 0 3"), "{:?}", t.log);
    t.log.clear();
    assert!(t.p.has_text_focus());
    t.typ("Q");
    t.typ("X");
    t.key(EditKey::Backspace, false, false);
    t.p.paste("P1\nP2");
    t.step();
    assert_eq!(
        t.log,
        vec![
            "before insertText Q true",
            "input insertText Q Q",
            "before insertText X true",
            "before deleteContentBackward null true",
            "input deleteContentBackward null ",
            "before insertFromPaste P1P2 true",
            "input insertFromPaste P1P2 P1P2",
        ]
    );
}

#[test]
fn what_is_copied_is_bounded_and_only_from_this_key() {
    let n = MAX_PASTE / 2 + 100;
    let mut t = P::new(&format!("<input id=a><script>document.getElementById('a').value = '\u{e9}'.repeat({n});</script>"));
    t.click_at("a", 0, 1);
    t.key(EditKey::SelectAll, true, false);
    t.key(EditKey::Copy, true, false);
    let c = t.p.take_copied().expect("copied");
    assert!(c.len() <= MAX_PASTE && c.len() > MAX_PASTE - 2 && c.chars().all(|ch| ch == '\u{e9}'), "{}", c.len());
    // a copy nobody took does not go out with a later key
    t.key(EditKey::Copy, true, false);
    t.key(EditKey::Left, false, false);
    assert_eq!(t.p.take_copied(), None);
}

#[test]
fn a_cut_a_listener_cancels_copies_nothing() {
    let mut t = P::new(
        "<input id=a value='keep me'><script>
        document.getElementById('a').addEventListener('beforeinput', function (e) { if (e.inputType === 'deleteByCut') e.preventDefault(); });
        </script>",
    );
    t.click_at("a", 0, 1);
    t.key(EditKey::SelectAll, true, false);
    t.key(EditKey::Cut, true, false);
    assert_eq!(t.p.take_copied(), None);
    assert_eq!(t.value("a"), "keep me");
    t.key(EditKey::Copy, true, false);
    assert_eq!(t.p.take_copied().as_deref(), Some("keep me"));
}

#[test]
fn script_selection_bounds_pairs_and_types() {
    let t = P::new(
        "<input id=a value='ab\u{1F600}cd'><input id=e type=email value='x@y.z'><input id=n type=number value='12'><script>
        var a = document.getElementById('a'), e = document.getElementById('e');
        var r = ''; try { a.setRangeText('x', 3, 1); } catch (err) { r = err.name; }
        a.setSelectionRange(-1, 1e9);
        console.log(r, a.selectionStart, a.selectionEnd);
        a.setRangeText('Q', 3, 3);
        console.log(a.value);
        var s = ''; try { e.setSelectionRange(0, 1); } catch (err) { s = err.name; }
        var s2 = ''; try { e.selectionStart = 1; } catch (err) { s2 = err.name; }
        console.log(e.selectionStart, e.selectionEnd, document.getElementById('n').selectionStart, s, s2);
        e.select();
        </script>",
    );
    assert!(t.log.iter().any(|l| l == "IndexSizeError 6 6"), "{:?}", t.log);
    assert!(t.log.iter().any(|l| l == "abQ\u{1F600}cd"), "an offset inside a surrogate pair goes to its start: {:?}", t.log);
    assert!(t.log.iter().any(|l| l == "null null null InvalidStateError InvalidStateError"), "{:?}", t.log);
    assert_eq!(t.sel("e"), (0, 5), "select() still works in an email field");
}

/// Not a check: how long a key takes in a long value (`cargo test -p invisium -- --ignored
/// --nocapture keystroke_cost`).
#[test]
#[ignore]
fn keystroke_cost() {
    for mib in [1usize, 10] {
        let mut t = P::new(&format!("<input id=a><script>document.getElementById('a').value = 'word '.repeat({});</script>", (mib << 20) / 5));
        t.click_at("a", 0, 1);
        t.key(EditKey::End, false, false);
        let time = |t: &mut P, f: &dyn Fn(&mut P)| {
            let start = std::time::Instant::now();
            for _ in 0..5 {
                f(t);
            }
            start.elapsed().as_secs_f64() * 1000.0 / 5.0
        };
        let mv = time(&mut t, &|t| t.key(EditKey::Left, false, false));
        let typ = time(&mut t, &|t| t.typ("x"));
        println!("{mib} MiB: caret move {mv:.1} ms, typing a character {typ:.1} ms (key, events, layout and paint)");
    }
}

#[test]
fn a_line_updated_in_place_matches_one_laid_out_afresh() {
    let mut t = P::new("<input id=a value='one two three four'>");
    let n = t.id("a");
    t.click_at("a", 4, 1);
    let check = |t: &mut P| {
        let (_, kept) = t.p.field_geometry(n).expect("laid out");
        t.p.edit.drop_line_caches();
        let (_, fresh) = t.p.field_geometry(n).expect("laid out");
        assert_eq!(kept[0].offs, fresh[0].offs);
        assert!(kept[0].xs.iter().zip(&fresh[0].xs).all(|(a, b)| (a - b).abs() < 0.01), "{:?} {:?}", kept[0].xs, fresh[0].xs);
    };
    // the first layout is kept, then each change updates it
    t.p.field_geometry(n);
    t.typ("\u{e9}\u{1F600}x");
    check(&mut t);
    t.key(EditKey::Backspace, true, false);
    check(&mut t);
    t.key(EditKey::Right, true, true);
    t.typ("W");
    check(&mut t);
    t.key(EditKey::Delete, false, false);
    check(&mut t);
    assert_eq!(t.value("a"), "one Whree four");
}
