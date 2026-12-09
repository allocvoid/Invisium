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

#[test]
fn a_list_opens_under_its_control_scrolls_and_jumps_by_letter() {
    let mut r = Rig::new(1000.0, 700.0);
    let mut entries: Vec<MenuEntry> = (0..40).map(|i| item(100 + i, &format!("Item {i:02}"))).collect();
    entries[3] = off(103, "Banana");
    entries[20] = item(120, "Zebra");
    let anchor = crate::draw::Rect::new(100.0, 200.0, 300.0, 30.0);
    r.c.open_list(anchor, r.c.content_rect(), entries, Some(30), &mut MockShaper);
    let m = r.c.menu_rect().expect("open");
    assert_eq!((m.x, m.y, m.w), (100.0, 230.0, 300.0), "under the control, as wide");
    assert_eq!(m.h, crate::LIST_ROWS as f32 * 28.0 + 8.0);
    assert_eq!(r.c.menu_selected(), Some(30));
    // the highlighted entry is in sight: Enter picks it
    r.key(Key::Down);
    r.key(Key::Down);
    let o = r.key(Key::Enter);
    assert_eq!(o.actions, vec![Action::MenuPick(132)]);
    // a letter, Home, a disabled entry skipped, the wheel
    r.c.open_list(anchor, r.c.content_rect(), (0..40).map(|i| if i == 20 { item(120, "Zebra") } else if i == 1 { off(101, "Banana") } else { item(100 + i, &format!("Item {i:02}")) }).collect(), Some(0), &mut MockShaper);
    r.send(Input::Text("z".into()));
    assert_eq!(r.c.menu_selected(), Some(20));
    r.key(Key::Home);
    r.key(Key::Down);
    assert_eq!(r.c.menu_selected(), Some(2), "the disabled entry is skipped");
    r.send(Input::Wheel { x: 150.0, y: 300.0, dy: 28.0 * 100.0 });
    let y = r.c.menu_rect().unwrap().y + 4.0 + 11.0 * 28.0 + 14.0;
    let o = r.click(150.0, y);
    assert_eq!(o.actions, vec![Action::MenuPick(139)], "scrolled to the end, the last row is there");
}

#[test]
fn a_list_stays_inside_the_page_area_whatever_the_page_says() {
    let mut r = Rig::new(1000.0, 700.0);
    let page = r.c.content_rect();
    let one = || vec![item(100, "https://bank.example/ (secure)")];
    let inside = |m: crate::draw::Rect| m.x >= page.x && m.y >= page.y && m.right() <= page.right() && m.bottom() <= page.bottom() - 24.0 + 0.01;
    // a control filling the whole page area: the list goes over it, never above the page
    r.c.open_list(page, page, one(), None, &mut MockShaper);
    let m = r.c.menu_rect().expect("open over the control");
    assert!(inside(m), "{m:?} in {page:?}");
    // a control at the very top with a long list: below it, shorter, scrolling
    let many: Vec<MenuEntry> = (0..100).map(|i| item(100 + i, "x")).collect();
    r.c.open_list(crate::draw::Rect::new(10.0, page.bottom() - 60.0, 100.0, 30.0), page, many.clone(), None, &mut MockShaper);
    let m = r.c.menu_rect().unwrap();
    assert!(inside(m) && m.bottom() <= page.bottom() - 60.0 + 0.01, "above the control when there is more room there: {m:?}");
    // rectangles a page could make up
    for a in [crate::draw::Rect::new(-5000.0, -5000.0, 10.0, 10.0), crate::draw::Rect::new(0.0, f32::NAN, 10.0, 10.0), crate::draw::Rect::new(0.0, -1.0e9, 1.0e9, 2.0e9)] {
        r.c.open_list(a, page, many.clone(), None, &mut MockShaper);
        assert!(r.c.menu_rect().map_or(true, inside), "{a:?} -> {:?}", r.c.menu_rect());
    }
    // the find bar is open: the list stays under it
    r.c.open_find();
    r.c.open_list(crate::draw::Rect::new(700.0, page.y + 30.0, 200.0, 60.0), page, many, None, &mut MockShaper);
    let m = r.c.menu_rect().unwrap();
    assert!(m.y >= page.y + 8.0 + 40.0, "below the find bar: {m:?}");
}

#[test]
fn a_list_keeps_off_the_page_areas_edges_its_shadow_stays_inside_and_a_resize_closes_it() {
    let mut r = Rig::new(1000.0, 700.0);
    let page = r.c.content_rect();
    let one = || vec![item(100, "a")];
    // a control as wide as the page area: the list is no wider than MAX_W, a gap from the sides
    r.c.open_list(crate::draw::Rect::new(page.x, page.y + 10.0, page.w, 30.0), page, one(), None, &mut MockShaper);
    let m = r.c.menu_rect().expect("open");
    assert!(m.w <= 360.0, "{m:?}");
    assert!(m.x >= page.x + 4.0 && m.right() <= page.right() - 4.0, "{m:?} in {page:?}");
    // a control filling the page area: a gap at the top as well
    r.c.open_list(page, page, one(), None, &mut MockShaper);
    let m = r.c.menu_rect().expect("open over the control");
    assert!(m.y >= page.y + 4.0 && m.x >= page.x + 4.0, "{m:?} in {page:?}");
    // its shadow is drawn inside a clip no larger than the page area
    let mut list = DrawList::default();
    let mut glyphs = Vec::new();
    r.c.paint(&r.st, &mut MockShaper, &mut list, &mut glyphs);
    let shadow = list.items.iter().rposition(|i| matches!(i, Item::Shadow { rect, .. } if *rect == m)).expect("the list's shadow");
    let clip = list.items[..shadow].iter().rev().find_map(|i| if let Item::PushClip { rect, .. } = i { Some(*rect) } else { None }).expect("a clip");
    // (the area the list itself is kept in: the page area less the gap at every edge)
    let g = crate::LIST_GAP;
    assert!(clip.x >= page.x + g && clip.y >= page.y + g && clip.right() <= page.right() - g && clip.bottom() <= page.bottom() - g, "{clip:?} in {page:?}");
    // the window changes size: the list closes
    r.c.layout(900.0, 700.0);
    assert!(!r.c.menu_is_open());
    // (a layout at the same size leaves an open list alone)
    let page = r.c.content_rect();
    r.c.open_list(page, page, one(), None, &mut MockShaper);
    r.c.layout(900.0, 700.0);
    assert!(r.c.menu_is_list());
}
