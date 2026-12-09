//! The browser's own right-click menu, the browser's side. A right click on the page is sent
//! as before (the page fires `contextmenu` on the release), followed by `ToPage::Context`;
//! the page thread answers with what was under the point (`invisium::page::ContextInfo`) and
//! a sequence number. The window never waits: the menu opens when the answer arrives, and only
//! if it belongs to the last question, is younger than `MAX_ANSWER_AGE`, no press or key came
//! since, the tab is still the visible one and the document is the one that was asked. A page
//! that cancelled its `contextmenu` gets no menu, except with Shift held: then the page hears
//! no `contextmenu` (it does hear the press), and ONE menu opens: with the answer if it comes
//! within `SHIFT_WAIT`, else from what the window knows (back, forward, reload, ...), after
//! which a late answer is dropped. An open menu's rows never change.
//!
//! An answer is the page's word: addresses are bounded; opening goes through the page's rule
//! for a click (`Browser::navigate_from_page`) and only for web addresses; saving goes through
//! `download_from_page`, only for an image that loaded; copying uses the answer as it came, not
//! a later state of the page; field edits name the field and the page refuses them when it no
//! longer has the keyboard. Opening the menu sends nothing; what an item sends to the page is
//! only the edit it names (field items, Select all), never which item was picked otherwise.

use crate::app::Browser;
use crate::host::PageHost;
use crate::msg::{FromPage, ToPage};
use invis_chrome::{Clipboard, MenuEntry};
use invisium::page::context::MAX_CONTEXT_URL;
use invisium::page::{ContextInfo, EditKey, MAX_PASTE};
use std::time::{Duration, Instant};

#[cfg(test)]
#[path = "context_menu_tests.rs"]
mod tests;

/// The menu's items.
pub mod item {
    pub const OPEN_LINK: u32 = 1;
    pub const COPY_LINK: u32 = 2;
    pub const OPEN_IMAGE: u32 = 3;
    pub const COPY_IMAGE: u32 = 4;
    pub const SAVE_IMAGE: u32 = 5;
    pub const COPY: u32 = 6;
    pub const SEARCH: u32 = 7;
    pub const CUT_FIELD: u32 = 8;
    pub const COPY_FIELD: u32 = 9;
    pub const PASTE: u32 = 10;
    pub const SELECT_ALL_FIELD: u32 = 11;
    pub const BACK: u32 = 12;
    pub const FORWARD: u32 = 13;
    pub const RELOAD: u32 = 14;
    pub const BOOKMARK: u32 = 15;
    pub const FIND: u32 = 16;
    pub const SELECT_ALL: u32 = 17;
}

/// Characters of the selection the "Search for" label shows.
pub const SEARCH_LABEL_CHARS: usize = 30;
/// Characters of the selection a search sends at most.
pub const MAX_QUERY_CHARS: usize = 1000;

// ───────────── the page thread's side ─────────────

/// What is under the point (`ToPage::Context`).
pub(crate) fn host_context(h: &mut PageHost, seq: u64, x: f32, y: f32, fire: bool, now: f64) {
    let (c, s, a) = h.mods;
    let Some(lp) = h.page.as_mut() else { return };
    lp.page.set_modifiers(c, s, a);
    let info = lp.page.context_at(x, y, fire);
    let nav = lp.nav;
    h.out.push(FromPage::Context { seq, nav, info: Box::new(info) });
    // (a field may have taken the keyboard; the menu key's event ran the page's handlers)
    h.out.push(FromPage::Redraw);
    if fire {
        h.run_scripts(now, true, true);
    }
}

/// An edit of the field `field` names (`ToPage::ContextEdit`): refused unless that very
/// field has the keyboard now (script may have moved it since the menu opened).
pub(crate) fn host_context_edit(h: &mut PageHost, field: u64, edit: FieldEdit, now: f64) {
    let alt = h.mods.2;
    let Some(lp) = h.page.as_mut() else { return };
    if field == 0 || lp.page.focused_field() != field {
        return;
    }
    let nav = lp.nav;
    let a = match edit {
        FieldEdit::Key(key) => {
            lp.page.set_modifiers(false, false, alt);
            let a = lp.page.edit_key(key, false, false);
            if let Some(text) = lp.page.take_copied() {
                h.out.push(FromPage::Copy(text));
            }
            a
        }
        FieldEdit::Paste(text) => lp.page.paste(&text),
    };
    h.ask(a, nav, true);
    h.out.push(FromPage::Redraw);
    h.run_scripts(now, true, true);
}

// ───────────── the window's side ─────────────

/// A question to the page, or the answer a menu acts on.
#[derive(Clone, Debug, Default)]
pub struct Shown {
    pub seq: u64,
    pub tab: u64,
    /// The document asked (`PageState::nav`) and the tab's navigation then (`Tab::nav`).
    pub nav: u64,
    pub tab_nav: u64,
    /// Who asks when an item acts for the page: its address, or `invis://internal`.
    pub from: String,
    pub info: ContextInfo,
    /// Where the menu opens (window coordinates).
    pub at: (f32, f32),
    /// Opened with a key (the first item is highlighted).
    pub keyboard: bool,
}

#[derive(Default)]
pub struct CtxUi {
    pub seq: u64,
    /// The last question, until its answer (later answers to older ones are dropped).
    pub asked: Option<Shown>,
    /// The last question was a Shift+right-click.
    pub bypass: bool,
    /// An answer for the window to open a menu with.
    pub ready: Option<Shown>,
    /// The answer the open menu acts on.
    pub shown: Option<Shown>,
    /// When the last question was asked.
    pub asked_at: Option<Instant>,
    /// Answers that arrived, kept or dropped (for tests: an answer's arrival is certain).
    pub answers: u64,
    /// A page's drop-down list (`app_dropdown.rs`).
    pub dropdown: crate::app_dropdown::DropUi,
}

/// How long a Shift+right-click waits for the page's answer before the window's own menu
/// opens (the window does not wait: it comes back for it).
pub const SHIFT_WAIT: Duration = Duration::from_millis(250);
/// An answer older than this opens nothing.
pub const MAX_ANSWER_AGE: Duration = Duration::from_secs(1);

/// An edit of the text field the menu was opened on (`ToPage::ContextEdit`).
#[derive(Clone, Debug, PartialEq)]
pub enum FieldEdit {
    Key(EditKey),
    Paste(String),
}

/// An address the menu may open in a new tab: only web addresses (a click could not open
/// anything else in a tab either; `invis:` is refused again by `navigate_from_page`).
pub fn is_web(url: &str) -> bool {
    let t = url.trim_start().as_bytes();
    t.get(..7).is_some_and(|p| p.eq_ignore_ascii_case(b"http://")) || t.get(..8).is_some_and(|p| p.eq_ignore_ascii_case(b"https://"))
}

fn is_data(url: &str) -> bool {
    url.trim_start().as_bytes().get(..5).is_some_and(|p| p.eq_ignore_ascii_case(b"data:"))
}

/// One line of the selection, without control or formatting characters, at most `max`
/// characters (whitespace runs become one space).
pub fn one_line(text: &str, max: usize) -> String {
    let bidi = |c: char| matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    let mut out = String::new();
    let mut n = 0;
    for w in text.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()) {
        let space = !out.is_empty();
        for c in std::iter::once(' ').filter(|_| space).chain(w.chars().filter(|&c| !bidi(c))) {
            if n == max {
                return out;
            }
            out.push(c);
            n += 1;
        }
    }
    out
}

/// "Search for "<first 30 characters>"".
pub fn search_label(selection: &str) -> String {
    let short = one_line(selection, SEARCH_LABEL_CHARS);
    let more = one_line(selection, SEARCH_LABEL_CHARS + 1).chars().count() > SEARCH_LABEL_CHARS;
    format!("Search for \u{201C}{short}{}\u{201D}", if more { "\u{2026}" } else { "" })
}

/// The page's answer within the window's bounds.
fn bounded(mut info: ContextInfo) -> ContextInfo {
    let url = |u: Option<String>| u.filter(|u| !u.is_empty() && u.len() <= MAX_CONTEXT_URL);
    info.link = url(info.link.take());
    info.image = url(info.image.take());
    if let Some(t) = info.selection.as_mut() {
        crate::edit_keys::cut_to(t, MAX_PASTE);
    }
    info.in_selection &= info.selection.as_ref().is_some_and(|t| !t.is_empty());
    info
}

/// Who asks for "Save image" (its address is the download's referrer): the page, or nobody for
/// an image in a frame (the framed document's address is not the window's to know, and the
/// top document's is not the one that showed the image).
pub(crate) fn save_asker(s: &Shown) -> &str {
    if s.info.in_frame {
        ""
    } else {
        &s.from
    }
}

/// What `context_pick` leaves to the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Picked {
    Nothing,
    OpenFind,
}

impl Browser {
    /// Ask the visible page what is under page point (x, y); the menu opens at window point
    /// `at` when it answers. `bypass`: Shift+right-click (the page heard no `contextmenu`; if
    /// it does not answer within `SHIFT_WAIT`, the menu opens from what the window knows:
    /// `context_due`). `keyboard`: the menu key (the page's `contextmenu` fires now).
    pub fn context_ask(&mut self, x: f32, y: f32, at: (f32, f32), bypass: bool, keyboard: bool) {
        self.context_forget();
        let idx = self.active;
        let Some(tab) = self.tabs.get(idx).filter(|t| t.state.nav != 0) else { return };
        self.ctx.seq += 1;
        let seq = self.ctx.seq;
        let from = tab.asker(tab.state.nav).unwrap_or_default().to_string();
        let s = Shown { seq, tab: tab.id, nav: tab.state.nav, tab_nav: tab.nav, from, info: ContextInfo::default(), at, keyboard };
        self.ctx.asked = Some(s);
        self.ctx.asked_at = Some(Instant::now());
        self.ctx.bypass = bypass;
        self.to_page(idx, ToPage::Context { seq, x, y, fire: keyboard && !bypass });
    }

    /// Later input (a press, a key): a question still on its way, or an answer not shown yet,
    /// opens nothing any more.
    pub fn context_forget(&mut self) {
        self.ctx.asked = None;
        self.ctx.asked_at = None;
        self.ctx.ready = None;
    }

    /// A Shift+right-click whose answer has not come within `SHIFT_WAIT`: the window's own menu
    /// is ready now (and the late answer will be dropped). Otherwise when to look again.
    pub fn context_due(&mut self) -> Option<Instant> {
        let since = self.ctx.asked_at?;
        if !self.ctx.bypass || self.ctx.asked.is_none() {
            return None;
        }
        if since.elapsed() < SHIFT_WAIT {
            return Some(since + SHIFT_WAIT);
        }
        let asked = self.ctx.asked.take()?;
        self.ctx.asked_at = None;
        if self.context_current(&asked) {
            self.ctx.ready = Some(asked);
        }
        None
    }

    /// `s` is still about the tab in front and the document it shows.
    pub fn context_current(&self, s: &Shown) -> bool {
        self.tabs.get(self.active).is_some_and(|t| t.id == s.tab && t.state.nav == s.nav && t.nav == s.tab_nav)
    }

    /// A page's answer (`FromPage::Context`): kept for the window only if it answers the last
    /// question, from the document asked, in the tab still in front.
    pub(crate) fn context_answer(&mut self, idx: usize, seq: u64, nav: u64, info: ContextInfo) {
        self.ctx.answers += 1;
        let Some(asked) = self.ctx.asked.as_ref() else { return };
        let tab = &self.tabs[idx];
        if seq != asked.seq || tab.id != asked.tab || nav != asked.nav || idx != self.active || !self.context_current(asked) {
            return;
        }
        let fresh = self.ctx.asked_at.is_some_and(|t| t.elapsed() <= MAX_ANSWER_AGE);
        let Some(asked) = self.ctx.asked.take() else { return };
        self.ctx.asked_at = None;
        if !fresh {
            return;
        }
        if info.cancelled && !self.ctx.bypass {
            // the page shows a menu of its own
            return;
        }
        self.ctx.ready = Some(Shown { info: bounded(info), ..asked });
        self.redraw = true;
    }

    /// The menu for an answer: the groups that apply (link, image, editing, selection), or the
    /// page's own when none does.
    pub fn context_entries(&self, s: &Shown) -> Vec<MenuEntry> {
        use item::*;
        let i = &s.info;
        let it = |id: u32, label: &str, enabled: bool| MenuEntry::Item { id, label: label.to_string(), enabled };
        let mut out = Vec::new();
        if let Some(l) = &i.link {
            out.extend([it(OPEN_LINK, "Open link in new tab", is_web(l)), it(COPY_LINK, "Copy link address", crate::internal_guard::shown_address(l).is_some()), MenuEntry::Separator]);
        }
        if let Some(m) = &i.image {
            out.extend([
                it(OPEN_IMAGE, "Open image in new tab", is_web(m)),
                it(COPY_IMAGE, "Copy image address", true),
                // (a `blob:` picture's bytes are asked of the top document only: in a frame the
                // address may name another origin's store, so the item is off there)
                it(SAVE_IMAGE, "Save image", i.image_loaded && (is_web(m) || is_data(m) || (crate::loader::is_object_address(m) && !i.in_frame))),
                MenuEntry::Separator,
            ]);
        }
        if i.editable {
            let (sel, pw, ro) = (i.field_selection, i.password, i.read_only);
            out.extend([
                it(CUT_FIELD, "Cut", sel && !pw && !ro),
                it(COPY_FIELD, "Copy", sel && !pw),
                it(PASTE, "Paste", !ro),
                it(SELECT_ALL_FIELD, "Select all", true),
                MenuEntry::Separator,
            ]);
        } else if let Some(t) = i.selection.as_ref().filter(|_| i.in_selection) {
            out.extend([it(COPY, "Copy", true), it(SEARCH, &search_label(t), !one_line(t, 1).is_empty()), MenuEntry::Separator]);
        }
        if out.is_empty() {
            let tab = self.index_of(s.tab).map(|x| &self.tabs[x]);
            let back = tab.is_some_and(|t| t.pos > 0);
            let forward = tab.is_some_and(|t| t.pos + 1 < t.history.len());
            let marked = self.bookmarked();
            out.extend([
                it(BACK, "Back", back),
                it(FORWARD, "Forward", forward),
                it(RELOAD, "Reload", true),
                MenuEntry::Separator,
                it(BOOKMARK, if marked == Some(true) { "Remove bookmark" } else { "Bookmark this page" }, marked.is_some()),
                it(FIND, "Find in page", true),
                it(SELECT_ALL, "Select all", true),
            ]);
        }
        out
    }

    /// The user picked item `id` of the open menu: act on the answer the menu was opened with.
    pub fn context_pick(&mut self, id: u32, clip: &mut dyn Clipboard) -> Picked {
        use item::*;
        let Some(s) = self.ctx.shown.take() else { return Picked::Nothing };
        let Some(idx) = self.index_of(s.tab).filter(|&i| i == self.active && self.context_current(&s)) else { return Picked::Nothing };
        // only what the menu offered, enabled, can be picked
        if !self.context_entries(&s).iter().any(|e| matches!(e, MenuEntry::Item { id: i, enabled: true, .. } if *i == id)) {
            return Picked::Nothing;
        }
        let i = &s.info;
        // field items name the field: the page refuses them once another has the keyboard
        let field = |b: &mut Browser, edit: FieldEdit| b.to_page(idx, ToPage::ContextEdit { field: i.field, edit });
        match id {
            OPEN_LINK | OPEN_IMAGE => {
                if let Some(url) = if id == OPEN_LINK { i.link.as_deref() } else { i.image.as_deref() } {
                    if i.in_frame {
                        self.context_open_framed(idx, &s.from, url);
                    } else {
                        self.context_open(idx, &s.from, url);
                    }
                }
            }
            // (an internal action address is copied as its plain page: never the token)
            // (an action link's address is never copied: the item is off for it)
            COPY_LINK => {
                if let Some(a) = i.link.as_deref().and_then(crate::internal_guard::shown_address) {
                    clip.set(&a);
                }
            }
            COPY_IMAGE => clip.set(i.image.as_deref().unwrap_or_default()),
            SAVE_IMAGE => {
                if let Some(url) = i.image.as_deref() {
                    if crate::loader::is_object_address(url) {
                        // the page that owns the picture hands its bytes over (`save_image.rs`)
                        self.to_page(idx, ToPage::SaveImage { url: url.to_string() });
                    } else if i.in_frame {
                        // (a framed document the menu does not know: as one of no origin below another)
                        self.download_from_page_by(idx, save_asker(&s), Some(("null", false, true)), url, "", None, "");
                    } else {
                        self.download_from_page(idx, save_asker(&s), url, "", None, "");
                    }
                }
            }
            COPY => clip.set(i.selection.as_deref().unwrap_or_default()),
            SEARCH => {
                let q = one_line(i.selection.as_deref().unwrap_or_default(), MAX_QUERY_CHARS);
                let url = crate::internal::search_url(&self.settings, &q);
                self.new_tab(&url);
            }
            CUT_FIELD => field(self, FieldEdit::Key(EditKey::Cut)),
            COPY_FIELD => field(self, FieldEdit::Key(EditKey::Copy)),
            SELECT_ALL_FIELD => field(self, FieldEdit::Key(EditKey::SelectAll)),
            PASTE => {
                // the clipboard is read now, at the user's click on the item, and only then
                if let Some(mut t) = clip.get().filter(|t| !t.is_empty()) {
                    crate::edit_keys::cut_to(&mut t, MAX_PASTE);
                    field(self, FieldEdit::Paste(t));
                }
            }
            SELECT_ALL => self.to_page(idx, ToPage::EditKey { key: EditKey::SelectAll, ctrl: false, shift: false }),
            BACK => self.back(idx),
            FORWARD => self.forward(idx),
            RELOAD => self.reload(idx),
            BOOKMARK => self.toggle_bookmark(idx),
            FIND => return Picked::OpenFind,
            _ => {}
        }
        self.changed = true;
        Picked::Nothing
    }

    /// "Open link / image in new tab": the page's rule for a click first (`navigate_from_page`
    /// with the page as the asker refuses what that page may not open, and says so), then the
    /// menu's own: web addresses only.
    pub(crate) fn context_open(&mut self, idx: usize, from: &str, url: &str) {
        if is_web(url) || !crate::loader::page_may_open(from, url) {
            self.navigate_from_page(idx, from, url, None, true);
        }
    }

    /// `context_open` for a link or picture inside a frame. The menu does not know the framed
    /// document: it asks as the least trusted one, of no origin below another (no referrer,
    /// cross-site, not local), never as the tab's document at `from`.
    pub(crate) fn context_open_framed(&mut self, idx: usize, from: &str, url: &str) {
        let facts = crate::nav_by::AskFacts::untrusted(url);
        self.page_navigation_as(idx, from, url, None, true, false, Some(&facts));
    }
}
