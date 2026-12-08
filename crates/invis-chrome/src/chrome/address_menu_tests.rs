//! The address field's right-click menu.

use super::address_item::*;
use crate::draw::{FontId, FontMetrics, Glyph, TextShaper};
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

/// A clipboard that counts its reads (the real one is never touched).
#[derive(Default)]
struct Clip(Option<String>, u32);
impl Clipboard for Clip {
    fn get(&mut self) -> Option<String> {
        self.1 += 1;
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
        c.set_address("https://example.com/");
        let tab = TabInfo { id: 1, title: "t".into(), url: "https://example.com/".into(), loading: false, security: Security::Secure, blocked: 0 };
        Rig { c, cb: Clip::default(), st: ChromeState { tabs: vec![tab], ..Default::default() } }
    }
    fn send(&mut self, i: Input) -> Outcome {
        self.c.handle(&i, &self.st, &mut MockShaper, &mut self.cb)
    }
    /// A point on the address text, `dx` from its left edge.
    fn field_at(&self, dx: f32) -> (f32, f32) {
        let g = self.c.geo();
        (g.text.x + dx, g.text.y + g.text.h / 2.0)
    }
    fn right_click(&mut self, x: f32, y: f32) -> Outcome {
        let mut o = self.send(Input::MouseDown { x, y, button: MouseButton::Right, clicks: 1 });
        let u = self.send(Input::MouseUp { x, y, button: MouseButton::Right });
        o.actions.extend(u.actions);
        o.consumed &= u.consumed;
        o
    }
    fn state_of(&self, id: u32) -> Option<bool> {
        self.c.menu_entries().iter().find_map(|e| match e {
            MenuEntry::Item { id: i, enabled, .. } if *i == id => Some(*enabled),
            _ => None,
        })
    }
    /// Click the row of item `id`.
    fn pick(&mut self, id: u32) -> Outcome {
        let at = self.c.menu_entries().iter().position(|e| matches!(e, MenuEntry::Item { id: i, .. } if *i == id)).expect("item shown");
        let (_, r) = self.c.menu_rows().into_iter().find(|(i, _)| *i == at).expect("row shown");
        let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let mut o = self.send(Input::MouseDown { x, y, button: MouseButton::Left, clicks: 1 });
        o.actions.extend(self.send(Input::MouseUp { x, y, button: MouseButton::Left }).actions);
        o
    }
}

fn no_pick_escapes(o: &Outcome) {
    assert!(!o.actions.iter().any(|a| matches!(a, Action::MenuPick(_))), "{:?}", o.actions);
}

#[test]
fn a_right_click_on_the_field_focuses_it_and_opens_its_menu() {
    let mut r = Rig::new();
    let (x, y) = r.field_at(10.0);
    let o = r.right_click(x, y);
    assert!(o.consumed);
    assert!(r.c.address_focused());
    assert!(r.c.address_menu_open());
    let labels: Vec<String> = r.c.menu_entries().iter().filter_map(|e| if let MenuEntry::Item { label, .. } = e { Some(label.clone()) } else { None }).collect();
    assert_eq!(labels, ["Cut", "Copy", "Paste", "Paste and go", "Select all"]);
    // everything is selected; the clipboard is empty
    assert_eq!(r.state_of(CUT), Some(true));
    assert_eq!(r.state_of(COPY), Some(true));
    assert_eq!(r.state_of(PASTE), Some(false));
    assert_eq!(r.state_of(PASTE_AND_GO), Some(false));
    assert_eq!(r.state_of(SELECT_ALL), Some(false));
}

#[test]
fn a_right_click_elsewhere_or_a_press_without_release_opens_nothing() {
    let mut r = Rig::new();
    // a right click on the page area
    r.right_click(500.0, 600.0);
    assert!(!r.c.menu_is_open());
    // a release over the field after a press somewhere else
    let (x, y) = r.field_at(10.0);
    r.send(Input::MouseUp { x, y, button: MouseButton::Right });
    assert!(!r.c.menu_is_open());
    // (fix round) a right press on the field released outside the window (never heard), then
    // a press on the page released over the field: nothing opens
    r.send(Input::MouseDown { x, y, button: MouseButton::Right, clicks: 1 });
    r.send(Input::MouseDown { x: 500.0, y: 600.0, button: MouseButton::Right, clicks: 1 });
    r.send(Input::MouseUp { x, y, button: MouseButton::Right });
    assert!(!r.c.menu_is_open());
}

#[test]
fn copy_and_cut_go_to_the_clipboard_and_never_reach_the_window() {
    let mut r = Rig::new();
    let (x, y) = r.field_at(10.0);
    r.right_click(x, y);
    let o = r.pick(COPY);
    no_pick_escapes(&o);
    assert_eq!(r.cb.0.as_deref(), Some("https://example.com/"));
    assert!(!r.c.menu_is_open());
    r.cb.0 = None;
    r.right_click(x, y);
    let o = r.pick(CUT);
    no_pick_escapes(&o);
    assert_eq!(r.cb.0.as_deref(), Some("https://example.com/"));
    assert_eq!(r.c.field.text, "");
    assert!(r.c.address_focused());
}

#[test]
fn paste_and_go_navigates_to_the_clipboard_as_one_line() {
    let mut r = Rig::new();
    r.cb.0 = Some("  example.org/a\nb  ".into());
    let (x, y) = r.field_at(10.0);
    r.right_click(x, y);
    assert_eq!(r.state_of(PASTE), Some(true));
    assert_eq!(r.state_of(PASTE_AND_GO), Some(true));
    let reads = r.cb.1;
    let o = r.pick(PASTE_AND_GO);
    no_pick_escapes(&o);
    // read again at the pick
    assert_eq!(r.cb.1, reads + 1);
    assert_eq!(o.actions, vec![Action::Navigate("example.org/a b".into()), Action::FocusPage]);
    assert!(!r.c.address_focused());
}

#[test]
fn a_blank_clipboard_cannot_be_pasted() {
    let mut r = Rig::new();
    r.cb.0 = Some(" \n\t".into());
    let (x, y) = r.field_at(10.0);
    r.right_click(x, y);
    assert_eq!(r.state_of(PASTE), Some(false));
    assert_eq!(r.state_of(PASTE_AND_GO), Some(false));
    // (fix round) blank by the time Paste and go is picked: the field is left as it was
    r.c.close_menu();
    r.cb.0 = Some("example.org".into());
    r.right_click(x, y);
    let before = r.c.field.text.clone();
    r.cb.0 = Some(" 
 ".into());
    let o = r.pick(PASTE_AND_GO);
    assert_eq!(r.c.field.text, before);
    assert!(o.actions.is_empty(), "{:?}", o.actions);
}

#[test]
fn paste_replaces_the_selection_and_select_all_selects() {
    let mut r = Rig::new();
    r.cb.0 = Some("abc".into());
    let (x, y) = r.field_at(10.0);
    r.right_click(x, y);
    let o = r.pick(PASTE);
    no_pick_escapes(&o);
    assert_eq!(r.c.field.text, "abc");
    assert!(r.c.address_focused());
    // focused, no selection: a right click moves the caret, Select all is offered and works
    r.right_click(x, y);
    assert_eq!(r.state_of(CUT), Some(false));
    assert_eq!(r.state_of(SELECT_ALL), Some(true));
    r.pick(SELECT_ALL);
    assert_eq!(r.c.field.selection(), Some((0, 3)));
}

#[test]
fn the_keyboard_drives_it_like_the_page_menu() {
    let mut r = Rig::new();
    let (x, y) = r.c.address_menu_point();
    // not focused: nothing opens
    r.c.open_address_menu(x, y, true, &mut MockShaper, &mut r.cb);
    assert!(!r.c.menu_is_open());
    r.c.focus_address(true);
    r.c.open_address_menu(x, y, true, &mut MockShaper, &mut r.cb);
    assert!(r.c.address_menu_open());
    // the first enabled item is highlighted; Escape closes and the field keeps the keyboard
    assert_eq!(r.c.menu_selected(), Some(0));
    r.send(Input::Key { key: Key::Escape, mods: Mods::default() });
    assert!(!r.c.menu_is_open());
    assert!(r.c.address_focused());
    r.c.open_address_menu(x, y, true, &mut MockShaper, &mut r.cb);
    r.send(Input::Key { key: Key::Down, mods: Mods::default() });
    let o = r.send(Input::Key { key: Key::Enter, mods: Mods::default() });
    no_pick_escapes(&o);
    assert_eq!(r.cb.0.as_deref(), Some("https://example.com/"));
}

#[test]
fn a_page_menu_still_reports_its_pick() {
    let mut r = Rig::new();
    r.c.open_menu(100.0, 200.0, vec![MenuEntry::Item { id: CUT, label: "x".into(), enabled: true }], true, &mut MockShaper);
    assert!(!r.c.address_menu_open());
    let o = r.send(Input::Key { key: Key::Enter, mods: Mods::default() });
    assert_eq!(o.actions, vec![Action::MenuPick(CUT)]);
}
