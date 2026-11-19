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
    /// The tab whose own query `text`, `case`, `at` and `report` are (the one in front).
    pub shown: Option<u64>,
    /// The number of the last command `at`'s page heard (its answers carry it).
    last: u64,
    /// The other tabs' own last queries and their pages' answers, kept while they are behind.
    kept: Vec<Kept>,
    /// Another tab came to the front: the bar's field shows its own query now.
    pub field_changed: bool,
}

/// A tab's own find state while another tab is in front (its page keeps its highlights).
#[derive(Clone, Debug, Default)]
struct Kept {
    tab: u64,
    text: String,
    case: bool,
    at: Option<(u64, u64)>,
    last: u64,
    report: Option<FindReport>,
}

/// A page's answer, kept within what the bar can say.
fn bounded(mut r: FindReport) -> FindReport {
    r.count = r.count.min(invisium::page::find::MAX_MATCHES as u32);
    r.current = r.current.filter(|&c| c < r.count);
    r
}

impl Browser {
    fn find_tab(&self) -> Option<(usize, u64, u64)> {
        let t = self.tabs.get(self.active)?;
        Some((self.active, t.id, t.state.nav))
    }

    /// The bar opened (Ctrl+F). `selection`: the page has text selected and the bar has none.
    pub fn find_open(&mut self, selection: bool) {
        self.find_follow();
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
    /// Nothing is sent when another tab came to the front and the bar has not shown its own
    /// query yet (`news`): what the field holds was typed for the tab before.
    pub fn find_query(&mut self, text: &str, case: bool) {
        if self.find_follow() || self.find.field_changed {
            return;
        }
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
        self.find.last = seq;
        self.to_page(idx, ToPage::Find(FindCmd::Query { seq, text, case }));
    }

    /// Enter / F3 (`back`: with Shift): the tab in front's own query, never another's.
    pub fn find_step(&mut self, back: bool) {
        if self.find_follow() || self.find.field_changed || self.find.text.is_empty() {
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
        self.find.last = seq;
        self.to_page(idx, ToPage::Find(FindCmd::Step { seq, back }));
    }

    /// Escape or the close button: highlights off in every tab, the bar gone, every tab's
    /// query forgotten.
    pub fn find_close(&mut self) {
        self.find_close_page();
        for k in std::mem::take(&mut self.find.kept) {
            if let Some(idx) = k.at.and_then(|(id, _)| self.index_of(id)) {
                self.to_page(idx, ToPage::Find(FindCmd::Close));
            }
        }
        self.find = FindUi { seq: self.find.seq + 1, changed: true, ..FindUi::default() };
    }

    fn find_close_page(&mut self) {
        if let Some((id, _)) = self.find.at.take() {
            if let Some(idx) = self.index_of(id) {
                self.to_page(idx, ToPage::Find(FindCmd::Close));
            }
        }
    }

    /// Each turn of the window, and before anything the bar sends. The find state is per
    /// tab: each tab keeps ITS OWN last query (text, match case), its page's highlights and
    /// the count. When another tab comes to the front, the one before keeps its state (its
    /// page, now hidden, keeps its highlights: nothing is sent to it) and the bar shows the
    /// new tab's own query and count again, or nothing for a tab never searched. Nothing is
    /// sent to the new tab either: a page hears a query only when the user acts in the bar
    /// while it is in front, and only the query the bar shows for it, so text typed while one
    /// site was shown never reaches another site's page. Another document in the same tab
    /// (a link, reload, back) loses the highlights and the count, keeps the text, and is not
    /// searched until the user acts. Returns true if another tab came to the front (what
    /// the bar was about to send was typed for the tab before: dropped).
    pub fn find_follow(&mut self) -> bool {
        let Some((_, id, nav)) = self.find_tab() else { return false };
        let shown = *self.find.shown.get_or_insert(id);
        if shown == id {
            if self.find.at.is_some_and(|(t, n)| t == id && n != nav) {
                self.find_close_page();
                // (answers still on their way are stale: they were for the document before)
                self.find.seq += 1;
                self.find.seed_seq = None;
                self.find.report = None;
                self.find.changed = true;
            }
            return false;
        }
        // keep the tab before's own state (if it is still there and had one)
        let f = &mut self.find;
        let before = Kept { tab: shown, text: std::mem::take(&mut f.text), case: f.case, at: f.at.take(), last: f.last, report: f.report.take() };
        f.kept.retain(|k| k.tab != shown);
        if !before.text.is_empty() || before.at.is_some() {
            f.kept.push(before);
        }
        // bring this one's back
        let mine = f.kept.iter().position(|k| k.tab == id).map(|i| f.kept.remove(i)).unwrap_or_default();
        f.text = mine.text;
        f.case = mine.case;
        // (a new document in it since: no highlights, no count)
        let same_doc = mine.at == Some((id, nav));
        f.at = if same_doc { mine.at } else { None };
        f.report = if same_doc { mine.report } else { None };
        f.last = if same_doc { mine.last } else { 0 };
        f.shown = Some(id);
        // a selection asked for in the tab before is not this tab's
        f.seed_seq = None;
        f.seed = None;
        f.changed = true;
        f.field_changed = true;
        // (tabs closed since are forgotten: at most one entry per open tab)
        let tabs = &self.tabs;
        self.find.kept.retain(|k| tabs.iter().any(|t| t.id == k.tab));
        true
    }

    /// A page's answer (`FromPage::Found`): for the tab in front, or for a tab behind (its
    /// page searched again by itself), kept with that tab's state.
    pub(crate) fn find_found(&mut self, idx: usize, f: Found) {
        let Some(tab) = self.tabs.get(idx) else { return };
        let id = tab.id;
        if self.find.seed_seq == Some(f.seq) {
            self.find.seed_seq = None;
            if idx == self.active && self.find.open && self.find.text.is_empty() {
                self.find.seed = f.seed.map(|s| clean(&s)).filter(|s| !s.trim().is_empty());
            }
            return;
        }
        if self.find.shown == Some(id) {
            if self.find.at.map(|a| a.0) != Some(id) || f.seq != self.find.last {
                return;
            }
            let r = bounded(f.report);
            if self.find.report.as_ref() != Some(&r) {
                self.find.report = Some(r);
                self.find.changed = true;
            }
            return;
        }
        if let Some(k) = self.find.kept.iter_mut().find(|k| k.tab == id && k.at.is_some() && k.last == f.seq) {
            k.report = Some(bounded(f.report));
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

/// Each turn of the window: another tab in front brings its own query into the bar (never
/// sending anything), another document drops the highlights and the count, a selection to
/// start from goes into the bar, and the bar says what the page answered. True if the bar
/// changed.
pub(crate) fn news(b: &mut Browser, chrome: &mut invis_chrome::Chrome) -> bool {
    if !chrome.find_is_open() {
        // (a closed bar holds no text: nothing to bring up to date)
        b.find.field_changed = false;
        return false;
    }
    b.find_follow();
    if std::mem::take(&mut b.find.field_changed) {
        chrome.set_find_text(&b.find.text);
        chrome.set_find_case(b.find.case);
        b.find.changed = true;
    }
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
