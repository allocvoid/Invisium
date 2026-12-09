//! Same-document history on the page thread (`app_history.rs` is the browser's side): what
//! the tab's top-level documents did to their address goes out after every message; Back /
//! Forward within the shown document arrives as `ToPage::Traverse`.

use crate::host::PageHost;
use crate::msg::FromPage;

impl PageHost {
    /// Pass on the documents' same-document navigations. `user`: the message was input.
    pub(crate) fn same_doc_news(&mut self, user: bool) {
        for lp in self.incoming.iter_mut().map(|(lp, _)| lp).chain(self.page.iter_mut()) {
            let traversal = if self.traversal.0 == lp.nav { self.traversal.1 } else { 0 };
            for nav_to in lp.page.take_same_doc() {
                self.out.push(FromPage::SameDoc { nav: lp.nav, nav_to, user, traversal });
            }
        }
        // `history.go` from the shown document (the others' are dropped)
        for lp in self.incoming.iter_mut().map(|(lp, _)| lp) {
            let _ = lp.page.take_history_go();
        }
        if let Some(lp) = self.page.as_mut() {
            if let Some(delta) = lp.page.take_history_go() {
                self.out.push(FromPage::HistoryGo { nav: lp.nav, delta });
            }
        }
    }

    /// Pass on a drop-down list the shown document asks for (`app_dropdown.rs`).
    pub(crate) fn dropdown_news(&mut self) {
        if let Some(lp) = self.page.as_mut() {
            if let Some(ask) = lp.page.take_dropdown() {
                self.out.push(FromPage::Dropdown { nav: lp.nav, ask: Box::new(ask) });
            }
        }
    }

    pub(crate) fn dropdown_pick(&mut self, nav: u64, token: u64, index: Option<u32>, now: f64) {
        let Some(lp) = self.page.as_mut().filter(|lp| lp.nav == nav) else { return };
        let a = lp.page.dropdown_pick(token, index.map(|i| i as usize));
        self.user_action(a);
        self.run_scripts(now, true, true);
    }

    pub(crate) fn traverse(&mut self, nav: u64, sid: u32, url: String, seq: u64, now: f64) {
        let Some(lp) = self.page.as_mut().filter(|lp| lp.nav == nav) else { return };
        self.traversal = (nav, seq);
        let a = lp.page.traverse_to(sid, &url);
        self.user_action(a);
        self.run_scripts(now, true, true);
    }
}
