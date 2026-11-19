//! Find in page, the browser's side: the find bar's query goes to the visible tab's page
//! thread (`ToPage::Find`), which searches its rendered text (`invisium::page::find`) and
//! answers with the count and the current match (`FromPage::Found`). The window never waits:
//! until a busy page answers, the bar shows what it showed. A page that changes while the
//! bar is open searches again by itself (at most once per frame) and says so.

use crate::app::Browser;
use crate::host::PageHost;
use crate::msg::{FromPage, ToPage};
use invisium::page::find::{FindReport, MAX_QUERY};
use invisium::page::Page;

/// What the window asks of the page about finding.
#[derive(Clone, Debug, PartialEq)]
pub enum FindCmd {
    /// Search for `text` (`case`: match case) and bring the current match into view.
    Query { seq: u64, text: String, case: bool },
    /// The next (`back`: previous) match.
    Step { seq: u64, back: bool },
    /// The bar closed: highlights off.
    Close,
    /// Ctrl+F with text selected on the page: the selected text, to start from.
    Seed { seq: u64 },
}

/// The page's answer: for the window's command `seq` (or the last one, after the page
/// searched again by itself), and the selected text for a `Seed`.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub seq: u64,
    pub report: FindReport,
    pub seed: Option<String>,
}

/// `text` cut to `MAX_QUERY` characters, control characters gone (the window trusts no
/// page's text, and a query is one line).
pub fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(MAX_QUERY).collect()
}

// ───────────── the page thread's side ─────────────

/// Do what the window asked (`ToPage::Find`).
pub(crate) fn host_find(h: &mut PageHost, cmd: FindCmd) {
    let Some(lp) = h.page.as_mut() else { return };
    let page = &mut lp.page;
    let (seq, report, seed) = match cmd {
        FindCmd::Query { seq, text, case } => (seq, page.find_query(&clean(&text), case), None),
        FindCmd::Step { seq, back } => (seq, page.find_step(back), None),
        FindCmd::Close => {
            page.find_close();
            h.out.push(FromPage::Redraw);
            return;
        }
        FindCmd::Seed { seq } => (seq, FindReport::default(), page.find_seed()),
    };
    h.find_seq = seq;
    h.out.push(FromPage::Found(Found { seq, report, seed }));
    h.out.push(FromPage::Redraw);
}

/// After every message: what the page found when it searched again by itself.
pub(crate) fn host_after(h: &mut PageHost) {
    let Some(lp) = h.page.as_mut() else { return };
    if let Some(report) = lp.page.find_take_report() {
        h.out.push(FromPage::Found(Found { seq: h.find_seq, report, seed: None }));
    }
}

// ───────────── the window's side ─────────────

/// The find bar's state as the browser keeps it.
#[derive(Clone, Debug, Default)]
pub struct FindUi {
    pub open: bool,
    pub text: String,
    pub case: bool,
    /// The last command's number (answers to older ones are stale).
    pub seq: u64,
    /// The tab (id, shown navigation) the query went to.
    pub at: Option<(u64, u64)>,
    /// The latest answer to `seq`.
    pub report: Option<FindReport>,
    /// The number of a `Seed` asked for, and the text it brought (for the bar to take).
    seed_seq: Option<u64>,
    pub seed: Option<String>,
    /// The answer changed: the bar shows it anew.
    pub changed: bool,
}

impl Browser {
    fn find_tab(&self) -> Option<(usize, u64, u64)> {
        let t = self.tabs.get(self.active)?;
        Some((self.active, t.id, t.state.nav))
    }

    /// The bar opened (Ctrl+F). `selection`: the page has text selected and the bar has none.
    pub fn find_open(&mut self, selection: bool) {
        self.find.open = true;
        if selection && self.find.text.is_empty() {
            if let Some((idx, _, _)) = self.find_tab() {
                self.find.seq += 1;
                self.find.seed_seq = Some(self.find.seq);
                let seq = self.find.seq;
                self.to_page(idx, ToPage::Find(FindCmd::Seed { seq }));
            }
        }
    }

    /// The bar's text or "match case" changed: search the visible tab for it.
    pub fn find_query(&mut self, text: &str, case: bool) {
        let text = clean(text);
        self.find.open = true;
        self.find.case = case;
        self.find.seed_seq = None;
        if text.trim().is_empty() {
            self.find.text.clear();
            self.find_close_page();
            self.find.report = None;
            self.find.changed = true;
            return;
        }
        self.find.text = text.clone();
        let Some((idx, id, nav)) = self.find_tab() else { return };
        if self.find.at.is_some_and(|(t, _)| t != id) {
            self.find_close_page();
        }
        self.find.seq += 1;
        self.find.at = Some((id, nav));
        let seq = self.find.seq;
        self.to_page(idx, ToPage::Find(FindCmd::Query { seq, text, case }));
    }

    /// Enter / F3 (`back`: with Shift).
    pub fn find_step(&mut self, back: bool) {
        if self.find.text.is_empty() {
            return;
        }
        let Some((idx, id, nav)) = self.find_tab() else { return };
        if self.find.at != Some((id, nav)) {
            // another tab or document is in front now: search it first
            let (text, case) = (self.find.text.clone(), self.find.case);
            self.find_query(&text, case);
            return;
        }
        self.find.seq += 1;
        let seq = self.find.seq;
        self.to_page(idx, ToPage::Find(FindCmd::Step { seq, back }));
    }

    /// Escape or the close button: highlights off, the bar gone.
    pub fn find_close(&mut self) {
        self.find_close_page();
        self.find = FindUi { seq: self.find.seq + 1, changed: true, ..FindUi::default() };
    }

    fn find_close_page(&mut self) {
        if let Some((id, _)) = self.find.at.take() {
            if let Some(idx) = self.index_of(id) {
                self.to_page(idx, ToPage::Find(FindCmd::Close));
            }
        }
    }

    /// Each turn of the window: when another tab or another document is in front than the
    /// one the query went to, the highlights leave that one (if it is still there), the
    /// position and count are forgotten and the bar says nothing. The query is NOT sent to
    /// what is in front now: a page hears a query only when the user acts in the bar while
    /// it is the visible one (`find_query`, `find_step`), so a page never learns what was
    /// typed while another was shown. (Per-tab find state, kept across switching back, is a
    /// later step.)
    pub fn find_follow(&mut self) {
        let Some(at) = self.find.at else { return };
        let front = self.find_tab().map(|(_, id, nav)| (id, nav));
        if front == Some(at) {
            return;
        }
        self.find_close_page();
        // (answers still on their way are stale: they were for the page before)
        self.find.seq += 1;
        self.find.seed_seq = None;
        self.find.report = None;
        self.find.changed = true;
    }

    /// A page's answer (`FromPage::Found`).
    pub(crate) fn find_found(&mut self, idx: usize, f: Found) {
        let Some(tab) = self.tabs.get(idx) else { return };
        if self.find.seed_seq == Some(f.seq) {
            self.find.seed_seq = None;
            if idx == self.active && self.find.open && self.find.text.is_empty() {
                self.find.seed = f.seed.map(|s| clean(&s)).filter(|s| !s.trim().is_empty());
            }
            return;
        }
        if self.find.at.map(|a| a.0) != Some(tab.id) || f.seq != self.find.seq {
            return;
        }
        let mut r = f.report;
        // (the page's word: kept within what the bar can say)
        r.count = r.count.min(invisium::page::find::MAX_MATCHES as u32);
        r.current = r.current.filter(|&c| c < r.count);
        if self.find.report.as_ref() != Some(&r) {
            self.find.report = Some(r);
            self.find.changed = true;
        }
    }
}

/// A chrome action about finding (from `window.rs`).
pub(crate) fn action(b: &mut Browser, a: invis_chrome::Action) {
    use invis_chrome::Action as A;
    match a {
        A::FindOpen => {
            let selection = b.tabs.get(b.active).is_some_and(|t| t.state.selection);
            b.find_open(selection);
        }
        A::FindQuery { text, case } => b.find_query(&text, case),
        A::FindStep { back } => b.find_step(back),
        A::FindClose => b.find_close(),
        _ => {}
    }
}

/// Each turn of the window: another tab or document in front drops the highlights and the
/// count (never sending it the query), a selection to start from goes into the bar, and the
/// bar says what the page answered. True if the bar changed.
pub(crate) fn news(b: &mut Browser, chrome: &mut invis_chrome::Chrome) -> bool {
    if !chrome.find_is_open() {
        return false;
    }
    b.find_follow();
    if let Some(seed) = b.find.seed.take() {
        if chrome.find_text().is_empty() {
            chrome.set_find_text(&seed);
            b.find_query(&seed, chrome.find_case());
        }
    }
    if std::mem::take(&mut b.find.changed) {
        chrome.set_find_status(status_text(b.find.report.as_ref()));
        return true;
    }
    false
}

/// What the bar says: "3 of 17", "10,000+", "no matches" (`None`: nothing searched yet).
pub fn status_text(r: Option<&FindReport>) -> Option<String> {
    let r = r?;
    if r.count == 0 {
        return Some("no matches".into());
    }
    let total = if r.capped { format!("{}+", group(r.count)) } else { group(r.count) };
    Some(match r.current {
        Some(c) => format!("{} of {total}", group(c + 1)),
        None => total,
    })
}

/// 10000 -> "10,000".
fn group(n: u32) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// `--find "text"` (headless): search the page, print the count and the current match's
/// rectangle; the screenshot then shows the highlights.
pub(crate) fn headless(page: &mut Page, args: &[String], fonts: &mut invisium::text::FontSystem) {
    let Some(q) = args.iter().position(|a| a == "--find").and_then(|i| args.get(i + 1)) else { return };
    let case = args.iter().any(|a| a == "--find-case");
    let mut r = page.find_query(&clean(q), case);
    let ms = page.find_ms();
    let steps: u32 = args.iter().position(|a| a == "--find-next").and_then(|i| args.get(i + 1)).and_then(|n| n.parse().ok()).unwrap_or(0);
    for _ in 0..steps.min(100_000) {
        r = page.find_step(false);
    }
    page.update(fonts);
    let rect = r.rect.map_or("none".to_string(), |[x, y, w, h]| format!("{x:.1},{y:.1} {w:.1}x{h:.1}"));
    eprintln!("headless find: {} (search {ms:.2} ms), current {:?}, rect {rect}, scroll {:?}", status_text(Some(&r)).unwrap_or_default(), r.current, page.scroll());
}
