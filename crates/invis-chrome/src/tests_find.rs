//! The find bar: opening, typing (search as you type), its keys and buttons, and painting.

use crate::draw::{DrawList, FontId, FontMetrics, Glyph, Item, TextShaper};
use crate::*;
use crate::chrome::findbar::FIND_MAX_CHARS;

struct MockShaper;
impl TextShaper for MockShaper {
    fn font(&mut self, _family: &str, _weight: u16, _italic: bool) -> FontId {
        0
    }
    fn metrics(&mut self, _font: FontId, size: f32) -> FontMetrics {
        FontMetrics { ascent: size * 0.8, descent: size * 0.2, line_gap: 0.0, x_height: size * 0.5 }
    }
    fn shape(&mut self, _font: FontId, _size: f32, text: &str, out: &mut Vec<Glyph>) -> f32 {
        for c in text.chars() {
            out.push(Glyph { face: 0, id: (c as u32 as u16).max(1), adv: 7.0 });
        }
        text.chars().count() as f32 * 7.0
    }
}

#[derive(Default)]
struct Clip(Option<String>);
impl Clipboard for Clip {
    fn get(&mut self) -> Option<String> {
        self.0.clone()
    }
    fn set(&mut self, text: &str) {
        self.0 = Some(text.to_string());
    }
}

struct Rig {
    c: Chrome,
    cb: Clip,
    st: ChromeState,
}

impl Rig {
    fn new() -> Rig {
        let mut c = Chrome::new(Theme::invis());
        c.layout(1000.0, 700.0);
        let tab = TabInfo { id: 1, title: "t".into(), url: "https://example.com/".into(), loading: false, security: Security::Secure, blocked: 0 };
        Rig { c, cb: Clip::default(), st: ChromeState { tabs: vec![tab], ..Default::default() } }
    }
    fn send(&mut self, i: Input) -> Outcome {
        self.c.handle(&i, &self.st, &mut MockShaper, &mut self.cb)
    }
    fn key(&mut self, key: Key, ctrl: bool, shift: bool) -> Outcome {
        self.send(Input::Key { key, mods: Mods { ctrl, shift, alt: false } })
    }
    fn click(&mut self, x: f32, y: f32) -> Outcome {
        let o = self.send(Input::MouseDown { x, y, button: MouseButton::Left, clicks: 1 });
        self.send(Input::MouseUp { x, y, button: MouseButton::Left });
        o
    }
}

fn query(text: &str, case: bool) -> Action {
    Action::FindQuery { text: text.into(), case }
}

#[test]
fn ctrl_f_opens_the_bar_and_typing_searches_as_you_type() {
    let mut r = Rig::new();
    assert!(!r.c.find_is_open());
    let o = r.key(Key::Char('f'), true, false);
    assert!(o.consumed && o.actions == vec![Action::FindOpen]);
    assert!(r.c.find_is_open() && r.c.find_focused());
    assert_eq!(r.send(Input::Text("c".into())).actions, vec![query("c", false)]);
    assert_eq!(r.send(Input::Text("at".into())).actions, vec![query("cat", false)]);
    assert_eq!(r.key(Key::Backspace, false, false).actions, vec![query("ca", false)]);
    assert!(r.key(Key::Left, false, false).actions.is_empty(), "moving the caret searches nothing");
    // Ctrl+A then typing replaces; Ctrl+C copies from the bar
    r.key(Key::Char('a'), true, false);
    r.key(Key::Char('c'), true, false);
    assert_eq!(r.cb.0.as_deref(), Some("ca"));
    assert_eq!(r.send(Input::Text("dog".into())).actions, vec![query("dog", false)]);
    assert_eq!(r.c.find_text(), "dog");
}

#[test]
fn enter_f3_and_their_shift_step_escape_closes() {
    let mut r = Rig::new();
    r.key(Key::Char('f'), true, false);
    r.send(Input::Text("x".into()));
    assert_eq!(r.key(Key::Enter, false, false).actions, vec![Action::FindStep { back: false }]);
    assert_eq!(r.key(Key::Enter, false, true).actions, vec![Action::FindStep { back: true }]);
    assert_eq!(r.key(Key::F3, false, false).actions, vec![Action::FindStep { back: false }]);
    assert_eq!(r.key(Key::F3, false, true).actions, vec![Action::FindStep { back: true }]);
    // the browser's own shortcuts still work while the bar has the keyboard
    assert_eq!(r.key(Key::Char('t'), true, false).actions, vec![Action::NewTab]);
    let o = r.key(Key::Escape, false, false);
    assert_eq!(o.actions, vec![Action::FindClose, Action::FocusPage]);
    assert!(!r.c.find_is_open());
    // F3 with the bar closed opens it
    assert_eq!(r.key(Key::F3, false, false).actions, vec![Action::FindOpen]);
    assert!(r.c.find_is_open());
}

#[test]
fn the_buttons_and_the_page_taking_the_keyboard() {
    let mut r = Rig::new();
    r.key(Key::Char('f'), true, false);
    r.send(Input::Text("Cat".into()));
    let g = r.c.find_geo();
    let mid = |x: crate::draw::Rect| (x.x + x.w / 2.0, x.y + x.h / 2.0);
    let (x, y) = mid(g.case);
    assert_eq!(r.click(x, y).actions, vec![query("Cat", true)]);
    assert!(r.c.find_case());
    let (x, y) = mid(g.prev);
    assert_eq!(r.click(x, y).actions, vec![Action::FindStep { back: true }]);
    let (x, y) = mid(g.next);
    assert_eq!(r.click(x, y).actions, vec![Action::FindStep { back: false }]);
    // a click on the page: the bar stays open but lets the keyboard go
    let o = r.click(100.0, 500.0);
    assert!(!o.consumed);
    assert!(r.c.find_is_open() && !r.c.find_focused());
    assert!(!r.send(Input::Text("z".into())).consumed, "typing goes to the page now");
    assert!(!r.key(Key::Escape, false, false).consumed, "Escape goes to the page now");
    // a click in the field takes the keyboard back
    let (x, y) = mid(g.field);
    r.click(x, y);
    assert!(r.c.find_focused());
    // Ctrl+L: the address bar takes the keyboard from the bar
    r.key(Key::Char('l'), true, false);
    assert!(r.c.address_focused());
    assert!(!r.send(Input::Text("q".into())).actions.iter().any(|a| matches!(a, Action::FindQuery { .. })));
    // Ctrl+F from the address bar: the bar has the keyboard, the address bar not
    r.key(Key::Char('f'), true, false);
    assert!(r.c.find_focused() && !r.c.address_focused());
    let (x, y) = mid(g.close);
    assert_eq!(r.click(x, y).actions, vec![Action::FindClose, Action::FocusPage]);
    assert!(!r.c.find_is_open());
}

#[test]
fn keys_aimed_at_the_bar_never_reach_the_page() {
    let mut r = Rig::new();
    r.key(Key::Char('f'), true, false);
    r.send(Input::Text("abc".into()));
    // keys the bar has little or no use for are still taken: none falls through to the page
    // (which would edit a page field that had the keyboard before Ctrl+F)
    for (key, ctrl, shift) in [
        (Key::Up, false, false),
        (Key::Down, false, false),
        (Key::PageUp, false, false),
        (Key::PageDown, false, false),
        (Key::Tab, false, false),
        (Key::Tab, false, true),
        (Key::Char('z'), true, false),
        (Key::Char('y'), true, false),
        (Key::Char('b'), true, false),
        (Key::Backspace, true, false),
        (Key::Delete, false, false),
    ] {
        let o = r.key(key.clone(), ctrl, shift);
        assert!(o.consumed, "{key:?} ctrl {ctrl} shift {shift}");
        assert!(r.c.find_focused(), "{key:?}: the bar keeps the keyboard");
    }
    // Up / PageUp go to the start of the field, Down / PageDown to its end (as in the address bar)
    r.send(Input::Text("xyz".into()));
    r.key(Key::Up, false, false);
    assert_eq!(r.send(Input::Text("1".into())).actions, vec![query("1xyz", false)]);
    r.key(Key::PageDown, false, false);
    assert_eq!(r.send(Input::Text("2".into())).actions, vec![query("1xyz2", false)]);
    // the browser's shortcuts still work (Ctrl+Tab: the next tab)
    let o = r.key(Key::Tab, true, false);
    assert!(o.consumed && o.actions == vec![Action::SelectTab(1)], "{:?}", o.actions);
}

#[test]
fn the_field_holds_at_most_what_is_searched() {
    let mut r = Rig::new();
    r.key(Key::Char('f'), true, false);
    r.cb.0 = Some("p".repeat(5000));
    r.key(Key::Char('v'), true, false);
    assert_eq!(r.c.find_text().chars().count(), FIND_MAX_CHARS);
    let o = r.send(Input::Text("more".into()));
    assert_eq!(r.c.find_text().chars().count(), FIND_MAX_CHARS, "full: typing adds nothing");
    assert!(o.consumed && o.actions.is_empty(), "nothing changed, nothing searched");
    r.key(Key::Backspace, false, false);
    r.send(Input::Text("ab".into()));
    assert_eq!(r.c.find_text().chars().count(), FIND_MAX_CHARS);
    assert!(r.c.find_text().ends_with('a'));
    r.c.set_find_text(&"s".repeat(3000));
    assert_eq!(r.c.find_text().chars().count(), FIND_MAX_CHARS);
}

#[test]
fn the_bar_paints_its_text_count_and_buttons() {
    let mut r = Rig::new();
    let paint = |r: &mut Rig| {
        let (mut list, mut glyphs) = (DrawList::new(), Vec::new());
        r.c.paint(&r.st, &mut MockShaper, &mut list, &mut glyphs);
        let text: String = glyphs.iter().map(|g| char::from_u32(g.id as u32).unwrap_or('?')).collect();
        (list, text)
    };
    let (_, closed) = paint(&mut r);
    assert!(!closed.contains("Find in page"));
    r.key(Key::Char('f'), true, false);
    let (_, empty) = paint(&mut r);
    assert!(empty.contains("Find in page"), "the placeholder");
    r.send(Input::Text("needle".into()));
    r.c.set_find_status(Some("3 of 17".into()));
    let (list, text) = paint(&mut r);
    assert!(text.contains("needle") && text.contains("3 of 17") && text.contains("Aa"), "{text}");
    let bar = r.c.find_geo().bar;
    assert!(list.items.iter().any(|i| matches!(i, Item::Rect { rect, .. } if *rect == bar)), "the bar's box");
    r.c.close_find();
    assert!(!r.c.find_is_open());
}

#[test]
fn another_tabs_query_put_in_the_bar_searches_nothing_by_itself() {
    // (the browser puts the tab in front's own query into the bar when tabs change)
    let mut r = Rig::new();
    r.key(Key::Char('f'), true, false);
    r.send(Input::Text("typed for one site".into()));
    r.c.set_find_text("other");
    r.c.set_find_case(true);
    assert_eq!((r.c.find_text(), r.c.find_case()), ("other", true));
    // the next keystroke edits that query (all of it selected: typing replaces it), with
    // its own match case
    assert_eq!(r.send(Input::Text("x".into())).actions, vec![query("x", true)]);
    r.c.set_find_text("");
    r.c.set_find_case(false);
    assert!(r.key(Key::Enter, false, false).actions == vec![Action::FindStep { back: false }]);
    assert_eq!(r.c.find_text(), "");
}
