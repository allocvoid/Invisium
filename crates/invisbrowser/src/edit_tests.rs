//! Editing keys and the clipboard between the window and a page, on local data only. The
//! clipboard here is always the in-memory one: tests never touch the user's real clipboard.

use crate::app::Browser;
use crate::edit_keys::{page_edit_for, parse_keys, Clip, KeyStep, PageEdit};
use crate::loader::Sink;
use crate::msg::{bounded, FromPage, ToPage};
use crate::settings::Settings;
use invis_chrome::Clipboard;
use invisium::page::{EditKey, MAX_PASTE};
use std::sync::{Arc, Mutex};
use winit::keyboard::{Key as WKey, NamedKey};

fn browser() -> Browser {
    let (tx, _rx) = std::sync::mpsc::channel();
    let tx = Mutex::new(tx);
    let sink: Sink = Arc::new(move |ev| {
        let _ = tx.lock().unwrap().send(ev);
    });
    let mut b = Browser::with_settings(sink, Settings::default());
    b.settings.javascript = true;
    b.viewport = (400.0, 300.0);
    b
}

/// A tab with a focused text field `a` (and a password field `p`), laid out.
fn tab(b: &mut Browser, focus: &str) -> usize {
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    let nav = b.next_nav;
    b.next_nav += 1;
    b.tabs[idx].nav = nav;
    let html = format!(
        "<input id=a value='hello world'><input id=p type=password value=secret><script>document.getElementById('{focus}').focus();</script>"
    );
    b.install(idx, nav, "https://example.test/page".into(), html, false, false);
    b.frame_active();
    idx
}

/// The value of field `id` in the tab's page.
fn value(b: &mut Browser, idx: usize, id: &str) -> String {
    let host = b.tabs[idx].pages.host().expect("a host on this thread");
    let page = &mut host.page.as_mut().expect("a page").page;
    page.eval(&format!("document.title = '[' + document.getElementById('{id}').value + ']';"));
    page.title.trim_start_matches('[').trim_end_matches(']').to_string()
}

fn key(b: &mut Browser, idx: usize, key: EditKey, ctrl: bool, shift: bool) {
    b.to_page(idx, ToPage::EditKey { key, ctrl, shift });
}

#[test]
fn keys_map_to_editing_as_on_windows() {
    let ch = |c: &str| WKey::Character(c.into());
    let named = WKey::Named;
    let k = |key, ctrl, shift| Some(PageEdit::Key { key, ctrl, shift });
    assert_eq!(page_edit_for(&ch("c"), true, false, false), k(EditKey::Copy, false, false));
    assert_eq!(page_edit_for(&ch("X"), true, false, false), k(EditKey::Cut, false, false));
    assert_eq!(page_edit_for(&ch("v"), true, false, false), Some(PageEdit::Paste));
    assert_eq!(page_edit_for(&ch("z"), true, true, false), k(EditKey::Redo, false, false));
    assert_eq!(page_edit_for(&ch("y"), true, false, false), k(EditKey::Redo, false, false));
    assert_eq!(page_edit_for(&ch("a"), true, false, false), k(EditKey::SelectAll, false, false));
    assert_eq!(page_edit_for(&ch("a"), false, false, false), None, "plain letters are typing");
    assert_eq!(page_edit_for(&named(NamedKey::Insert), true, false, false), k(EditKey::Copy, false, false));
    assert_eq!(page_edit_for(&named(NamedKey::Insert), false, true, false), Some(PageEdit::Paste));
    assert_eq!(page_edit_for(&named(NamedKey::Delete), false, true, false), k(EditKey::Cut, false, false));
    assert_eq!(page_edit_for(&named(NamedKey::ArrowLeft), true, true, false), k(EditKey::Left, true, true));
    assert_eq!(page_edit_for(&named(NamedKey::Backspace), true, false, false), k(EditKey::Backspace, true, false));
    assert_eq!(page_edit_for(&named(NamedKey::ArrowLeft), false, false, true), None, "alt+left is Back");
}

#[test]
fn the_key_language_parses() {
    let steps = parse_keys("t:hi~there ctrl+shift+left shift+ins ctrl+c bogus-word del");
    assert_eq!(
        steps,
        vec![
            KeyStep::Text("hi there".into()),
            KeyStep::Press { key: WKey::Named(NamedKey::ArrowLeft), ctrl: true, shift: true },
            KeyStep::Press { key: WKey::Named(NamedKey::Insert), ctrl: false, shift: true },
            KeyStep::Press { key: WKey::Character("c".into()), ctrl: true, shift: false },
            KeyStep::Press { key: WKey::Named(NamedKey::Delete), ctrl: false, shift: false },
        ]
    );
}

#[test]
fn the_test_clipboard_is_in_memory() {
    let mut c = Clip::memory();
    assert_eq!(c.get(), None);
    c.set("x");
    assert_eq!(c.get().as_deref(), Some("x"));
}

#[test]
fn copy_reaches_the_window_and_paste_reaches_the_page() {
    let mut b = browser();
    let idx = tab(&mut b, "a");
    assert!(b.tabs[idx].state.text_focus);
    key(&mut b, idx, EditKey::Left, true, false);
    key(&mut b, idx, EditKey::Home, false, true);
    key(&mut b, idx, EditKey::Copy, true, false);
    assert_eq!(b.copied.take().as_deref(), Some("hello "));
    key(&mut b, idx, EditKey::Cut, true, false);
    assert_eq!(b.copied.take().as_deref(), Some("hello "));
    assert_eq!(value(&mut b, idx, "a"), "world");
    b.to_page(idx, ToPage::Paste("big ".into()));
    assert_eq!(value(&mut b, idx, "a"), "big world");
    key(&mut b, idx, EditKey::Undo, true, false);
    assert_eq!(value(&mut b, idx, "a"), "world");
    // a copy the window did not ask for (no input of its own just now) is not taken
    b.tabs[idx].gesture = None;
    b.from_page(idx, FromPage::Copy("made up".into()));
    assert_eq!(b.copied, None);
}

#[test]
fn a_password_field_gives_nothing_to_the_clipboard() {
    let mut b = browser();
    let idx = tab(&mut b, "p");
    key(&mut b, idx, EditKey::SelectAll, true, false);
    key(&mut b, idx, EditKey::Copy, true, false);
    key(&mut b, idx, EditKey::Cut, true, false);
    assert_eq!(b.copied, None);
    assert_eq!(value(&mut b, idx, "p"), "secret");
}

#[test]
fn pasted_text_is_bounded_on_the_way() {
    let big = "\u{e9}".repeat(MAX_PASTE);
    match bounded(ToPage::Paste(big)) {
        Some(ToPage::Paste(t)) => assert!(t.len() <= MAX_PASTE && t.chars().all(|c| c == '\u{e9}')),
        _ => panic!("a paste stays a paste"),
    }
}

#[test]
fn a_copy_from_a_background_tab_is_dropped() {
    let mut b = browser();
    let back = tab(&mut b, "a");
    let front = tab(&mut b, "a");
    assert_eq!(b.active, front);
    // even right after input the window sent it
    b.to_page(back, ToPage::Clicks(1));
    b.tabs[back].gesture = Some(std::time::Instant::now());
    b.from_page(back, FromPage::Copy("from behind".into()));
    assert_eq!(b.copied, None);
    b.tabs[front].gesture = Some(std::time::Instant::now());
    b.from_page(front, FromPage::Copy("from the front".into()));
    assert_eq!(b.copied.as_deref(), Some("from the front"));
}

#[test]
fn the_window_bounds_what_a_page_copies() {
    let mut b = browser();
    let idx = tab(&mut b, "a");
    b.tabs[idx].gesture = Some(std::time::Instant::now());
    b.from_page(idx, FromPage::Copy("\u{e9}".repeat(MAX_PASTE)));
    let c = b.copied.take().expect("taken");
    assert!(c.len() <= MAX_PASTE && c.chars().all(|ch| ch == '\u{e9}'), "{}", c.len());
    let mut s = "ab\u{1F600}".to_string();
    crate::edit_keys::cut_to(&mut s, 4);
    assert_eq!(s, "ab");
}
