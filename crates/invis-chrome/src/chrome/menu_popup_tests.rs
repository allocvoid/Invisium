//! The context menu popup: entries, placement, keys, pointer, painting.

use crate::draw::{DrawList, FontId, FontMetrics, Glyph, Item, TextShaper};
use crate::*;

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
    fn new(w: f32, h: f32) -> Rig {
        let mut c = Chrome::new(Theme::invis());
        c.layout(w, h);
        let tab = TabInfo { id: 1, title: "t".into(), url: "https://example.com/".into(), loading: false, security: Security::Secure, blocked: 0 };
        Rig { c, cb: Clip::default(), st: ChromeState { tabs: vec![tab], can_back: true, ..Default::default() } }
    }
    fn send(&mut self, i: Input) -> Outcome {
        self.c.handle(&i, &self.st, &mut MockShaper, &mut self.cb)
    }
    fn key(&mut self, key: Key) -> Outcome {
        self.send(Input::Key { key, mods: Mods::default() })
    }
    fn open(&mut self, x: f32, y: f32, entries: Vec<MenuEntry>, keyboard: bool) {
        self.c.open_menu(x, y, entries, keyboard, &mut MockShaper);
    }
    fn click(&mut self, x: f32, y: f32) -> Outcome {
        let mut o = self.send(Input::MouseDown { x, y, button: MouseButton::Left, clicks: 1 });
        let u = self.send(Input::MouseUp { x, y, button: MouseButton::Left });
        o.actions.extend(u.actions);
        o.consumed &= u.consumed;
        o
    }
}

fn item(id: u32, label: &str) -> MenuEntry {
    MenuEntry::Item { id, label: label.into(), enabled: true }
}

fn off(id: u32, label: &str) -> MenuEntry {
    MenuEntry::Item { id, label: label.into(), enabled: false }
}

/// Copy / (disabled) Paste / separator / Select all.
fn sample() -> Vec<MenuEntry> {
    vec![item(1, "Copy"), off(2, "Paste"), MenuEntry::Separator, item(3, "Select all")]
}

/// The centre of row `i` (28 px rows, 9 px separators, 4 px padding).
fn row_y(r: &Rig, i: usize) -> f32 {
    let m = r.c.menu_rect().expect("open");
    let mut y = m.y + 4.0;
    for e in &r.c.menu_entries()[..i] {
        y += if matches!(e, MenuEntry::Separator) { 9.0 } else { 28.0 };
    }
    y + 14.0
}

#[test]
fn labels_are_one_clean_line_and_separators_are_tidied() {
    let mut r = Rig::new(1000.0, 700.0);
    let evil = format!("Search for \u{202E}gnp.exe\u{202C} \"a\nb\tc\u{2066}x\u{200F}\" {}", "z".repeat(200));
    r.open(10.0, 100.0, vec![MenuEntry::Separator, item(1, &evil), MenuEntry::Separator, MenuEntry::Separator, item(2, "Back"), MenuEntry::Separator], false);
    let e = r.c.menu_entries();
    assert_eq!(e.len(), 3, "{e:?}");
    let MenuEntry::Item { label, .. } = &e[0] else { panic!("{e:?}") };
    assert!(label.chars().all(|c| !c.is_control() && !matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}')), "{label:?}");
    assert!(label.starts_with("Search for gnp.exe \"a b c") && label.chars().count() <= MAX_LABEL, "{label:?}");
    assert_eq!(clean_label(" \u{202E}x\r\n "), "x");
    // a menu with nothing to pick does not open
    r.open(10.0, 100.0, vec![off(1, "Paste"), MenuEntry::Separator], false);
    assert!(!r.c.menu_is_open());
    // nor does an unbounded one keep everything
    r.open(10.0, 100.0, (0..1000).map(|i| item(i, "x")).collect(), false);
    assert_eq!(r.c.menu_entries().len(), MAX_MENU_ENTRIES);
}

#[test]
fn the_menu_stays_inside_the_window_flipping_at_the_right_and_bottom_edges() {
    let mut r = Rig::new(800.0, 600.0);
    r.open(100.0, 200.0, sample(), false);
    let m = r.c.menu_rect().unwrap();
    assert_eq!((m.x, m.y), (100.0, 200.0));
    let (w, h) = (m.w, m.h);
    // near the right edge: to the left of the point; near the bottom: above it
    r.open(790.0, 590.0, sample(), false);
    let m = r.c.menu_rect().unwrap();
    assert_eq!((m.x, m.y), (790.0 - w, 590.0 - h));
    // a point outside the window (or not a number) still gives a menu inside it
    for (x, y) in [(-50.0, -50.0), (5000.0, 5000.0), (f32::NAN, f32::INFINITY)] {
        r.open(x, y, sample(), false);
        let m = r.c.menu_rect().unwrap();
        assert!(m.x >= 0.0 && m.y >= 0.0 && m.right() <= 800.0 && m.bottom() <= 600.0, "{m:?} for {x},{y}");
    }
    // taller than the window: clipped to it, and rows that do not fit cannot be picked
    let mut small = Rig::new(400.0, 120.0);
    small.open(10.0, 10.0, (1..=20).map(|i| item(i, "row")).collect(), true);
    let m = small.c.menu_rect().unwrap();
    assert!(m.y >= 0.0 && m.bottom() <= 120.0, "{m:?}");
    small.key(Key::End);
    let last = small.c.menu_selected().unwrap();
    assert!(last < 4, "the last row that is shown, not row 20: {last}");
}

#[test]
fn keys_move_over_enabled_items_and_enter_picks() {
    let mut r = Rig::new(1000.0, 700.0);
    r.open(10.0, 100.0, sample(), true);
    assert_eq!(r.c.menu_selected(), Some(0), "opened with a key: the first item");
    let o = r.key(Key::Down);
    assert!(o.consumed && o.actions.is_empty());
    assert_eq!(r.c.menu_selected(), Some(3), "past the disabled item and the separator");
    r.key(Key::Down);
    assert_eq!(r.c.menu_selected(), Some(0), "round to the top");
    r.key(Key::Up);
    assert_eq!(r.c.menu_selected(), Some(3));
    r.key(Key::Home);
    assert_eq!(r.c.menu_selected(), Some(0));
    r.key(Key::End);
    let o = r.key(Key::Enter);
    assert_eq!(o.actions, vec![Action::MenuPick(3)]);
    assert!(!r.c.menu_is_open());
    // Escape closes without picking
    r.open(10.0, 100.0, sample(), false);
    assert_eq!(r.c.menu_selected(), None, "opened with the pointer: nothing highlighted");
    assert!(r.key(Key::Enter).actions.is_empty() && r.c.menu_is_open());
    let o = r.key(Key::Escape);
    assert!(o.consumed && o.actions.is_empty() && !r.c.menu_is_open());
}

#[test]
fn while_open_no_key_or_pointer_event_gets_past_the_menu() {
    let mut r = Rig::new(1000.0, 700.0);
    r.open(300.0, 300.0, sample(), false);
    for i in [
        Input::Key { key: Key::Char('t'), mods: Mods { ctrl: true, ..Mods::default() } },
        Input::Key { key: Key::F5, mods: Mods::default() },
        Input::Key { key: Key::Left, mods: Mods { alt: true, ..Mods::default() } },
        Input::Text("hello".into()),
        Input::MouseMove { x: 900.0, y: 650.0 },
        Input::Wheel { x: 900.0, y: 650.0, dy: 100.0 },
        Input::MouseUp { x: 900.0, y: 650.0, button: MouseButton::Right },
    ] {
        let o = r.send(i.clone());
        assert!(o.consumed && o.actions.is_empty(), "{i:?}: {o:?}");
        assert!(r.c.menu_is_open(), "{i:?}");
    }
    // a click outside (here on the Back button) closes it and does nothing else
    let o = r.send(Input::MouseDown { x: 20.0, y: 58.0, button: MouseButton::Left, clicks: 1 });
    assert!(o.consumed && o.actions.is_empty() && !r.c.menu_is_open(), "{o:?}");
    // the same click again, without the menu, is the Back button's
    assert_eq!(r.click(20.0, 58.0).actions, vec![Action::Back]);
    // losing the window closes it
    r.open(300.0, 300.0, sample(), false);
    r.send(Input::WindowFocus(false));
    assert!(!r.c.menu_is_open());
}

#[test]
fn a_click_on_an_item_picks_it_and_a_disabled_item_does_nothing() {
    let mut r = Rig::new(1000.0, 700.0);
    r.open(300.0, 300.0, sample(), false);
    let x = r.c.menu_rect().unwrap().x + 20.0;
    // hovering highlights the row
    r.send(Input::MouseMove { x, y: row_y(&r, 3) });
    assert_eq!(r.c.menu_selected(), Some(3));
    let y1 = row_y(&r, 1);
    let o = r.click(x, y1);
    assert!(o.consumed && o.actions.is_empty() && r.c.menu_is_open(), "disabled: {o:?}");
    let y0 = row_y(&r, 0);
    assert_eq!(r.click(x, y0).actions, vec![Action::MenuPick(1)]);
    assert!(!r.c.menu_is_open());
    // a release over an item without a press in the menu picks nothing
    r.open(300.0, 300.0, sample(), false);
    let y0 = row_y(&r, 0);
    assert!(r.send(Input::MouseUp { x, y: y0, button: MouseButton::Right }).actions.is_empty());
    assert!(r.c.menu_is_open());
}

#[test]
fn the_menu_is_painted_last_inside_the_window_with_disabled_items_dimmed() {
    let mut r = Rig::new(1000.0, 700.0);
    let t = Theme::invis();
    r.open(300.0, 300.0, sample(), true);
    let mut list = DrawList::default();
    let mut glyphs = Vec::new();
    r.c.paint(&r.st, &mut MockShaper, &mut list, &mut glyphs);
    let m = r.c.menu_rect().unwrap();
    let bg = list.items.iter().rposition(|i| matches!(i, Item::Rect { rect, color, .. } if *rect == m && *color == t.bg_card)).expect("the menu's background");
    // nothing but the menu's own rows and labels after it
    for i in &list.items[bg..] {
        if let Item::Glyphs { x, baseline: y, .. } | Item::Rect { rect: crate::draw::Rect { x, y, .. }, .. } = i {
            assert!(m.contains(*x, *y), "{i:?} outside the menu {m:?}");
        }
    }
    let colors: Vec<_> = list.items[bg..].iter().filter_map(|i| if let Item::Glyphs { color, .. } = i { Some(*color) } else { None }).collect();
    assert_eq!(colors, vec![t.text_primary, t.text_disabled, t.text_primary]);
    assert!(list.items[bg..].iter().any(|i| matches!(i, Item::Rect { color, .. } if *color == t.blue_700)), "the highlighted row");
}
