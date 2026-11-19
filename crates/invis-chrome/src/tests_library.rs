//! The bookmark star, the history and bookmark keys, and the address bar's suggestions.

use crate::draw::{DrawList, FontId, FontMetrics, Glyph, Rect, TextShaper};
use crate::*;

struct Shaper;
impl TextShaper for Shaper {
    fn font(&mut self, _f: &str, _w: u16, _i: bool) -> FontId {
        0
    }
    fn metrics(&mut self, _f: FontId, size: f32) -> FontMetrics {
        FontMetrics { ascent: size * 0.8, descent: size * 0.2, line_gap: 0.0, x_height: size * 0.5 }
    }
    fn shape(&mut self, _f: FontId, _s: f32, text: &str, out: &mut Vec<Glyph>) -> f32 {
        for c in text.chars() {
            out.push(Glyph { face: 0, id: (c as u32 as u16).max(1), adv: 7.0 });
        }
        7.0 * text.chars().count() as f32
    }
}

struct Clip;
impl Clipboard for Clip {
    fn get(&mut self) -> Option<String> {
        None
    }
    fn set(&mut self, _t: &str) {}
}

struct Rig {
    c: Chrome,
    st: ChromeState,
}

impl Rig {
    fn new() -> Rig {
        let mut c = Chrome::new(Theme::invis());
        c.layout(1280.0, 800.0);
        let tab = TabInfo { id: 1, title: "T".into(), url: "https://a.test/".into(), loading: false, security: Security::Secure, blocked: 0 };
        c.set_address("https://a.test/");
        Rig { c, st: ChromeState { tabs: vec![tab], bookmarked: Some(false), ..Default::default() } }
    }
    fn send(&mut self, i: Input) -> Outcome {
        self.c.handle(&i, &self.st, &mut Shaper, &mut Clip)
    }
    fn key(&mut self, key: Key, mods: Mods) -> Outcome {
        self.send(Input::Key { key, mods })
    }
    fn click(&mut self, x: f32, y: f32) -> Outcome {
        let o = self.send(Input::MouseDown { x, y, button: MouseButton::Left, clicks: 1 });
        self.send(Input::MouseUp { x, y, button: MouseButton::Left });
        o
    }
    /// Focus the address bar, empty it, and type `text` one character at a time; returns
    /// every action that came out.
    fn type_text(&mut self, text: &str) -> Vec<Action> {
        self.c.focus_address(true);
        let mut all = self.key(Key::Backspace, Mods::default()).actions;
        for ch in text.chars() {
            all.extend(self.send(Input::Text(ch.to_string())).actions);
        }
        all
    }
    fn paint(&mut self) -> Vec<Glyph> {
        let mut l = DrawList::new();
        let mut g = Vec::new();
        self.c.paint(&self.st, &mut Shaper, &mut l, &mut g);
        g
    }
}

fn centre(r: Rect) -> (f32, f32) {
    (r.x + r.w / 2.0, r.y + r.h / 2.0)
}

fn sugg(n: usize) -> Vec<Suggestion> {
    (0..n).map(|i| Suggestion { title: format!("Page {i}"), url: format!("https://s{i}.test/"), bookmark: i == 0 }).collect()
}

const CTRL: Mods = Mods { ctrl: true, shift: false, alt: false };

#[test]
fn keys_for_bookmarks_and_history() {
    let mut r = Rig::new();
    assert_eq!(r.key(Key::Char('d'), CTRL).actions, vec![Action::ToggleBookmark]);
    assert_eq!(r.key(Key::Char('h'), CTRL).actions, vec![Action::OpenInternal("history")]);
    assert_eq!(r.key(Key::Char('o'), Mods { shift: true, ..CTRL }).actions, vec![Action::OpenInternal("bookmarks")]);
    assert_eq!(r.key(Key::Char('O'), Mods { shift: true, ..CTRL }).actions, vec![Action::OpenInternal("bookmarks")]);
    // the shortcuts that were there before still work
    assert_eq!(r.key(Key::Char('t'), CTRL).actions, vec![Action::NewTab]);
}

#[test]
fn the_star_shows_and_toggles_the_bookmark() {
    let mut r = Rig::new();
    let star = r.c.geo().star;
    assert!(star.w > 0.0 && star.right() <= r.c.geo().shield.x && r.c.geo().text.right() <= star.x);
    let (x, y) = centre(star);
    assert_eq!(r.click(x, y).actions, vec![Action::ToggleBookmark]);
    let empty = r.paint();
    assert!(empty.iter().any(|g| g.id == 0xE734) && !empty.iter().any(|g| g.id == 0xE735));
    r.st.bookmarked = Some(true);
    let filled = r.paint();
    assert!(filled.iter().any(|g| g.id == 0xE735), "a bookmarked page shows a filled star");
    // a page that cannot be bookmarked: no star, and clicking there does nothing
    r.st.bookmarked = None;
    let none = r.paint();
    assert!(!none.iter().any(|g| g.id == 0xE734 || g.id == 0xE735));
    assert!(r.click(x, y).actions.is_empty());
}

#[test]
fn typing_asks_for_suggestions_and_nothing_else() {
    let mut r = Rig::new();
    let actions = r.type_text("exa");
    assert_eq!(actions, vec![Action::Suggest("e".into()), Action::Suggest("ex".into()), Action::Suggest("exa".into())]);
    // moving the caret asks nothing more
    assert!(r.key(Key::Left, Mods::default()).actions.is_empty());
    assert!(r.key(Key::Right, Mods::default()).actions.is_empty());
    // a late answer for older text is dropped; at most six are shown
    r.c.set_suggestions("ex", sugg(3));
    assert!(r.c.suggestions().is_empty());
    r.c.set_suggestions("exa", sugg(9));
    assert_eq!(r.c.suggestions().len(), MAX_SUGGESTIONS);
    let glyphs = r.paint();
    let drawn: String = glyphs.iter().filter_map(|g| char::from_u32(g.id as u32)).collect();
    assert!(drawn.contains("Page 0") && drawn.contains("https://s5.test/") && !drawn.contains("s6.test"));
    // another key: the old list goes until the new answer comes
    assert_eq!(r.send(Input::Text("m".into())).actions, vec![Action::Suggest("exam".into())]);
    assert!(r.c.suggestions().is_empty());
}

#[test]
fn down_up_enter_and_escape_pick_or_dismiss() {
    let mut r = Rig::new();
    r.type_text("s");
    r.c.set_suggestions("s", sugg(3));
    let none = Mods::default();
    assert!(r.key(Key::Down, none).consumed);
    assert_eq!(r.c.selected_suggestion(), Some(0));
    r.key(Key::Down, none);
    r.key(Key::Down, none);
    assert_eq!(r.c.selected_suggestion(), Some(2));
    r.key(Key::Down, none);
    assert_eq!(r.c.selected_suggestion(), None, "past the last: back to what was typed");
    r.key(Key::Up, none);
    assert_eq!(r.c.selected_suggestion(), Some(2));
    r.key(Key::Up, none);
    assert_eq!(r.key(Key::Enter, none).actions, vec![Action::Navigate("https://s1.test/".into()), Action::FocusPage]);
    assert!(!r.c.address_focused() && r.c.suggestions().is_empty());
    // Escape: the list goes first, the address bar keeps the keyboard; Enter then goes to
    // what was typed
    r.type_text("s");
    r.c.set_suggestions("s", sugg(2));
    let o = r.key(Key::Escape, none);
    assert!(o.consumed && o.actions.is_empty() && r.c.suggestions().is_empty() && r.c.address_focused());
    assert_eq!(r.key(Key::Enter, none).actions, vec![Action::Navigate("s".into()), Action::FocusPage]);
}

#[test]
fn a_click_on_a_suggestion_goes_there() {
    let mut r = Rig::new();
    r.type_text("s");
    r.c.set_suggestions("s", sugg(4));
    let (popup, rows) = r.c.suggest_rects();
    assert!(popup.y >= r.c.geo().address.bottom() && rows.len() == 4);
    let (x, y) = centre(rows[3]);
    let o = r.send(Input::MouseMove { x, y });
    assert!(o.consumed && o.cursor == Some(CursorKind::Pointer));
    assert_eq!(r.click(x, y).actions, vec![Action::Navigate("https://s3.test/".into()), Action::FocusPage]);
    assert!(r.c.suggestions().is_empty());
}

#[test]
fn every_action_of_the_library_pages_carries_the_token() {
    use crate::pages::library::{bookmarks, history, BookmarkRow, HistoryRow};
    let rows = [HistoryRow { url: "https://a.test/".into(), title: "A".into(), day: "d".into(), time: "t".into(), visits: 1 }];
    let marks = [BookmarkRow { url: "https://a.test/".into(), title: "A".into() }, BookmarkRow { url: "https://b.test/".into(), title: "B".into() }];
    for html in [history(&rows, "a", 1, false, "0123abcd"), bookmarks(&marks, "0123abcd")] {
        let actions: Vec<&str> = html.split("href=\"").skip(1).map(|s| s.split('"').next().unwrap()).filter(|h| h.starts_with("invis://") && h.contains('?')).collect();
        assert!(!actions.is_empty());
        for a in actions {
            assert!(a.ends_with("&amp;t=0123abcd"), "{a}");
        }
    }
    assert!(bookmarks(&marks, "0123abcd").contains("<input type=\"hidden\" name=\"t\" value=\"0123abcd\">"));
    // a token is markup-safe whatever it holds
    let odd = bookmarks(&marks, "\"><script>");
    assert!(!odd.contains("\"><script>") && odd.contains("t=%22%3E%3Cscript%3E"));
}
