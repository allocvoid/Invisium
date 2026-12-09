//! A page's drop-down `<select>`: the page asks for its list (`FromPage::Dropdown`), the
//! window draws it (`window_dropdown.rs`, the chrome's menu as a list) and answers with the
//! option's number (`ToPage::DropdownPick`), which the page checks again (`page_dropdown.rs`).
//!
//! The options are the page's: text only, cut and bounded here again, never acted on. A list
//! opens only for the document in front, in the tab in front, right after the user's input.

use crate::app::Browser;
use crate::msg::ToPage;
use invis_chrome::MenuEntry;
use invisium::page::{DropdownAsk, MAX_OPTIONS, MAX_OPTION_LABEL};

/// Menu ids of a list's entries: `PICK_BASE` + the option's number.
pub const PICK_BASE: u32 = 1 << 20;

#[derive(Default)]
pub struct DropUi {
    /// A question for the window to open a list with.
    pub ready: Option<DropShown>,
    /// The question the open list answers.
    pub shown: Option<DropShown>,
}

#[derive(Clone, Debug)]
pub struct DropShown {
    pub tab: u64,
    /// The document asked (`PageState::nav`) and the tab's navigation then.
    pub nav: u64,
    pub tab_nav: u64,
    pub token: u64,
    /// The select, in page viewport coordinates (x, y, w, h).
    pub rect: (f32, f32, f32, f32),
    pub options: Vec<(String, bool)>,
    pub selected: Option<usize>,
    pub keyboard: bool,
}

impl Browser {
    /// Document `nav` of tab `idx` asks for a drop-down list.
    pub(crate) fn dropdown_ask(&mut self, idx: usize, nav: u64, ask: DropdownAsk) {
        let tab = &self.tabs[idx];
        if idx != self.active || nav == 0 || nav != tab.state.nav || !tab.recent_gesture() {
            return;
        }
        let options: Vec<(String, bool)> = ask.options.into_iter().take(MAX_OPTIONS).map(|(l, e)| (l.chars().take(MAX_OPTION_LABEL).collect(), e)).collect();
        let selected = ask.selected.filter(|&i| i < options.len());
        let fin = |v: f32| if v.is_finite() { v } else { 0.0 };
        let rect = (fin(ask.rect.0), fin(ask.rect.1), fin(ask.rect.2), fin(ask.rect.3));
        self.ctx.dropdown.ready = Some(DropShown { tab: tab.id, nav, tab_nav: tab.nav, token: ask.token, rect, options, selected, keyboard: ask.keyboard });
    }

    /// The list still belongs to the document in front.
    pub fn dropdown_current(&self, s: &DropShown) -> bool {
        self.tabs.get(self.active).is_some_and(|t| t.id == s.tab && t.state.nav == s.nav && t.nav == s.tab_nav)
    }

    pub fn dropdown_entries(&self, s: &DropShown) -> Vec<MenuEntry> {
        s.options.iter().enumerate().map(|(i, (label, enabled))| MenuEntry::Item { id: PICK_BASE + i as u32, label: label.clone(), enabled: *enabled }).collect()
    }

    /// Tell the page what became of its list: option `index`, or closed without a pick.
    pub fn dropdown_answer(&mut self, s: &DropShown, index: Option<usize>) {
        if let Some(idx) = self.index_of(s.tab) {
            self.to_page(idx, ToPage::DropdownPick { nav: s.nav, token: s.token, index: index.map(|i| i as u32) });
        }
    }
}
