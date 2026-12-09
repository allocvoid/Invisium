//! The browser's side of navigation, network results, downloads and the chrome's state.

use crate::app::{Browser, Download, DownloadState, NOTICE_STAYS};
use crate::internal::Info;
use crate::loader::{self, NetEvent};
use crate::msg::ToPage;
use invis_chrome::{ChromeState, Security, TabInfo, TorIndicator};
use invisium_net::{TorStatus, Url};
use std::time::Instant;

/// Shown in the status area while the visible page does not answer.
pub const NOT_RESPONDING_LINE: &str = "This page is not responding - stop it? (click here or press Esc)";

impl Browser {
    /// A navigation asked for by page content (a link, a form, a script) of the page at `from`.
    /// Returns the tab the navigation went to, or `None` if it was refused.
    pub fn navigate_from_page(&mut self, idx: usize, from: &str, url: &str, body: Option<loader::FormBody>, new_tab: bool) -> Option<usize> {
        self.page_navigation(idx, from, url, body, new_tab, false)
    }

    /// `navigate_from_page`; `form`: a form submission (never to a `data:` address, not even
    /// the document's own).
    pub(crate) fn page_navigation(&mut self, idx: usize, from: &str, url: &str, body: Option<loader::FormBody>, new_tab: bool, form: bool) -> Option<usize> {
        self.page_navigation_as(idx, from, url, body, new_tab, form, None)
    }

    /// `page_navigation` with what the asking page said of it (`nav_by.rs`): its referrer
    /// choice, and the framed document that asked for a new tab.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn page_navigation_as(&mut self, idx: usize, from: &str, url: &str, body: Option<loader::FormBody>, new_tab: bool, form: bool, facts: Option<&crate::nav_by::AskFacts>) -> Option<usize> {
        // what it does to the history, if the page asked for it (`app_history.rs`)
        let mode = self.tabs.get_mut(idx).and_then(|t| t.same_doc.page_nav.take());
        // an error page's "Try again" replays the entry that failed (`nav_by.rs`)
        if loader::is_internal(from) && self.retry_entry(idx, url) {
            return Some(idx);
        }
        // a framed document asked: it is judged as itself
        let opener = facts.filter(|f| f.url == url).and_then(|f| f.opener.as_ref());
        let frame_from = opener.map(|o| if o.origin == "null" || o.address.is_empty() { "null".to_string() } else { o.address.clone() });
        let from = frame_from.as_deref().unwrap_or(from);
        if !loader::page_may_open(from, url) {
            self.status = Some("Blocked: a web page tried to open an internal browser page".into());
            self.changed = true;
            return None;
        }
        // never the address bar's fix-up or its search: not an address a tab goes to, nothing
        // happens (`page_target.rs`)
        if !crate::page_target::page_may_go(from, url) {
            return None;
        }
        // (the engine refuses it already, with a console line: a page never opens a `data:`
        // document in a tab, in this one or a new one; a `data:` document the user opened may
        // reload its own address)
        if loader::is_data_address(url) && (new_tab || form || url != from) {
            self.status = Some("Blocked: a web page tried to open a data: address".into());
            self.changed = true;
            return None;
        }
        // who asks: the asking document as the tab knows it (its address space too); the
        // browser's own pages navigate as the user
        let t = &self.tabs[idx];
        let asker = t.docs.iter().rev().find(|d| d.1 == from);
        let (local, doc) = (asker.is_some_and(|d| d.2), asker.map(|d| (t.id, d.0)));
        let by = (opener.is_some() || !loader::is_internal(from)).then(|| crate::nav_by::NavBy::asked(from, local, url, facts, doc));
        if new_tab {
            Some(self.new_tab_by(url, by))
        } else {
            self.page_nav_go(idx, url, body, by, mode);
            Some(idx)
        }
    }

    /// Put `text` in the status line for a while.
    pub(crate) fn say(&mut self, text: &str) {
        self.notice = Some((text.to_string(), Some(Instant::now() + NOTICE_STAYS)));
        self.changed = true;
    }

    pub fn back(&mut self, idx: usize) {
        // past entries a page added by itself; within the document shown: no load
        // (`app_history.rs`)
        let Some(to) = self.back_target(idx) else { return };
        self.user_moved(idx, -1);
        if self.traverse_same_doc(idx, to) {
            return;
        }
        self.go_to_entry(idx, to);
    }

    pub fn forward(&mut self, idx: usize) {
        let Some(to) = self.forward_target(idx) else { return };
        self.user_moved(idx, 1);
        if self.traverse_same_doc(idx, to) {
            return;
        }
        self.go_to_entry(idx, to);
    }

    pub fn reload(&mut self, idx: usize) {
        // the entry again, as whoever asked for it (`nav_by.rs`)
        self.replay(idx);
    }

    pub fn stop(&mut self, idx: usize) {
        // the shown document stays: so does the tab as it was, now if the document was not
        // handed to the host yet, else when the host says it dropped it (`app_pending.rs`)
        let now = self.nav_stopped(idx);
        self.cancel_loads(idx);
        if now {
            self.hand_back(idx);
        }
        // a script that will not finish is stopped too
        if self.tabs[idx].pages.busy() {
            self.tabs[idx].pages.stop_script();
        }
    }

    /// News about a download (see `loader::fetch_document`).
    fn on_download(&mut self, tab: u64, nav: u64, id: u64, update: loader::DownloadUpdate) {
        use loader::DownloadUpdate as U;
        self.changed = true;
        // the list shown on `invis://downloads` follows (`downloads_view.rs`)
        let listed = !matches!(update, U::Progress(_));
        match update {
            U::Started { name, path, total } => {
                // The navigation ends here: the tab stays on the page it shows, and the
                // transfer goes on by itself, whatever the tab does next.
                let mut handle = None;
                if let Some(idx) = self.index_of(tab).filter(|&i| self.tabs[i].nav == nav) {
                    handle = self.tabs[idx].doc_handle.take();
                    // the address of the file is not a page of this tab's history: the history
                    // is as it was before (`app_history.rs`)
                    self.hand_back(idx);
                    if self.tabs[idx].state.nav == 0 {
                        // a tab opened just for this file shows the list instead of nothing
                        self.navigate(idx, "invis://downloads", false, None);
                    }
                }
                if handle.is_none() {
                    if let Some(i) = self.page_downloads.iter().position(|d| d.0 == id) {
                        handle = Some(self.page_downloads.swap_remove(i).1);
                    }
                }
                self.notice = Some((format!("Downloading {name}"), None));
                self.downloads.push(Download { id, name, path, received: 0, total, state: DownloadState::Running, handle, started: crate::history::now() });
            }
            U::Progress(n) => {
                if let Some(d) = self.downloads.iter_mut().find(|d| d.id == id) {
                    d.received = n;
                    self.notice = Some((format!("Downloading {} - {}", d.name, d.progress()), None));
                }
            }
            U::Finished(result) => {
                self.page_made.retain(|d| d.0 != id);
                if let Some(d) = self.downloads.iter_mut().find(|d| d.id == id) {
                    d.handle = None;
                    match result {
                        Ok(()) => {
                            d.state = DownloadState::Done;
                            // (the code that completed the file already marked it as from
                            // the internet: `loader::mark_from_internet`)
                            let folder = d.path.parent().map_or_else(String::new, |p| p.display().to_string());
                            let defused = if d.name.ends_with(".download") {
                                " (a program the page made: renamed so that opening it does not run it)"
                            } else {
                                ""
                            };
                            self.notice = Some((format!("Downloaded {} to {folder}{defused}", d.name), Some(Instant::now() + NOTICE_STAYS)));
                        }
                        Err(e) => {
                            self.notice = Some((format!("Download of {} failed", d.name), Some(Instant::now() + NOTICE_STAYS)));
                            d.state = DownloadState::Failed(format!("{e:?}"));
                        }
                    }
                }
            }
            U::Refused(text) => {
                self.page_downloads.retain(|d| d.0 != id);
                self.page_made.retain(|d| d.0 != id);
                self.notice = Some((text, Some(Instant::now() + NOTICE_STAYS)));
            }
        }
        if listed {
            self.downloads_changed();
        }
    }

    /// Apply one network result: documents and downloads here, the rest to the tab's host.
    pub fn on_net(&mut self, ev: NetEvent) {
        match ev {
            NetEvent::Document { tab, nav, result } => {
                let Some(idx) = self.index_of(tab) else { return };
                if self.tabs[idx].nav != nav {
                    return;
                }
                self.tabs[idx].doc_pending = false;
                self.tabs[idx].doc_handle = None;
                match result {
                    // no content: the shown document stays, and the tab as it was
                    // (`app_pending.rs`)
                    Ok(resp) if matches!(resp.status, 204 | 205) && self.tabs[idx].state.nav != 0 => self.hand_back(idx),
                    Ok(resp) => {
                        let url = resp.url.as_str().to_string();
                        let html = loader::document_html(&resp);
                        let policy = loader::document_referrer_policy(&resp);
                        self.install_doc(idx, nav, url.clone(), url, html, false, resp.served_local, policy);
                    }
                    Err(e) => self.doc_failed(idx, nav, e),
                }
            }
            NetEvent::Download { tab, nav, id, update } => self.on_download(tab, nav, id, update),
            other => {
                let tab = match &other {
                    NetEvent::Sheet { tab, .. }
                    | NetEvent::Script { tab, .. }
                    | NetEvent::Fetch { tab, .. }
                    | NetEvent::Image { tab, .. }
                    | NetEvent::Font { tab, .. }
                    | NetEvent::Frame { tab, .. }
                    | NetEvent::Socket { tab, .. }
                    | NetEvent::Workers { tab, .. } => *tab,
                    NetEvent::Document { tab, .. } | NetEvent::Download { tab, .. } => *tab,
                };
                if let Some(idx) = self.index_of(tab) {
                    self.to_page(idx, ToPage::Net(other));
                }
            }
        }
    }

    /// Periodic work for every tab: stylesheets that arrived, timers that are due.
    pub fn tick(&mut self) {
        self.poll_pages();
        self.hibernate_idle();
        self.library.flush_if_due();
        let now = self.now_ms();
        for idx in 0..self.tabs.len() {
            // (a page thread runs its own timers)
            if self.tabs[idx].pages.is_thread() {
                continue;
            }
            let active = idx == self.active && self.window_visible;
            self.to_page(idx, ToPage::Tick { now_ms: now, frame: false, active, force: false });
        }
    }

    /// The visible page is about to be drawn: run what its scripts queued for this frame, move
    /// its animations along, lay it out and paint it.
    pub fn frame_active(&mut self) {
        let now = self.now_ms();
        let idx = self.active;
        if idx < self.tabs.len() {
            let (w, h) = self.viewport;
            self.to_page(idx, ToPage::Viewport { w, h, raster_scale: self.raster_scale });
            let active = self.window_visible;
            self.to_page(idx, ToPage::Tick { now_ms: now, frame: true, active, force: false });
        }
    }

    /// True if the visible page changes by itself (animations, animation-frame callbacks).
    pub fn active_wants_frame(&self) -> bool {
        self.tabs.get(self.active).map_or(false, |t| t.state.wants_frame)
    }

    /// Milliseconds until the visible page's next script timer, if it has one.
    pub fn next_script_wake(&self) -> Option<u64> {
        let now = self.now_ms();
        let tab = self.tabs.get(self.active)?;
        if tab.pages.is_thread() {
            // its thread wakes for its timers itself, and the window when it has news
            return None;
        }
        let due = tab.state.next_timer_ms?;
        Some((due - now).max(0.0).ceil() as u64)
    }

    pub fn apply_settings(&mut self) {
        self.net.set_config(self.settings.net_config());
        self.library.set_keep_history(self.settings.keep_history);
        if let Some(text) = self.library.take_notice() {
            self.say(&text);
        }
        let dark = !self.settings.light_scheme_only;
        for idx in 0..self.tabs.len() {
            self.to_page(idx, ToPage::Dark(dark));
        }
    }

    fn security(&self, url: &str) -> Security {
        if url.starts_with("invis:") || url.is_empty() {
            return Security::Internal;
        }
        match Url::parse(url) {
            Ok(u) if u.host().ends_with(".onion") => Security::Onion,
            Ok(_) if self.settings.uses_tor() => Security::Tor,
            Ok(u) if u.is_secure() => Security::Secure,
            _ => Security::Insecure,
        }
    }

    pub fn chrome_state(&self) -> ChromeState {
        let tor = if self.settings.uses_tor() {
            match self.net.tor_status() {
                TorStatus::Ready => TorIndicator::On,
                TorStatus::Bootstrapping { percent, .. } => TorIndicator::Connecting(percent),
                TorStatus::Failed(_) => TorIndicator::Failed,
                TorStatus::Off => TorIndicator::Connecting(0),
            }
        } else {
            TorIndicator::Off
        };
        let active = self.tabs.get(self.active);
        ChromeState {
            tabs: self
                .tabs
                .iter()
                .map(|t| TabInfo { id: t.id, title: t.title.clone(), url: t.address().to_string(), loading: t.loading(), security: self.security(t.address()), blocked: t.blocked })
                .collect(),
            active: self.active,
            can_back: active.is_some() && self.back_target(self.active).is_some(),
            can_forward: active.is_some() && self.forward_target(self.active).is_some(),
            tor,
            toggles: self.settings.toggles(),
            status: if self.active_not_responding() { Some(NOT_RESPONDING_LINE.to_string()) } else { None }.or_else(|| self.status.clone()).or_else(|| self.notice.as_ref().filter(|n| n.1.map_or(true, |until| Instant::now() < until)).map(|n| n.0.clone())),
            progress: active.filter(|t| t.loading()).map(|t| if t.doc_pending { 0.2 } else if t.state.incoming { 0.6 } else { 0.85 }),
            zoom_percent: active.map_or(100, |t| (t.zoom * 100.0).round() as u32),
            bookmarked: self.bookmarked(),
        }
    }

    /// Facts for the about and new-tab pages.
    pub fn info(&self) -> Info {
        let n = self.net.stats();
        let (faces, mapped) = self.fonts.borrow().stats();
        let mut rows = vec![
            ("Browser".to_string(), format!("InvisBrowser {}", env!("CARGO_PKG_VERSION"))),
            ("Engine".to_string(), "Invisium (HTML, CSS, layout, paint, networking: written from scratch)".to_string()),
            ("Graphics".to_string(), if self.gpu_info.is_empty() { "not started".to_string() } else { self.gpu_info.clone() }),
            ("Open tabs".to_string(), self.tabs.len().to_string()),
            ("Requests this session".to_string(), format!("{} sent, {} blocked", n.requests, n.blocked)),
            ("Data received".to_string(), format!("{} KB", n.bytes_received / 1024)),
            ("Memory cache".to_string(), format!("{} KB", n.cache_bytes / 1024)),
            ("Cookies held (memory only)".to_string(), n.cookies.to_string()),
            ("Fonts".to_string(), format!("{} faces, {} KB memory-mapped", faces, mapped / 1024)),
        ];
        if let Some(m) = self.tabs.get(self.active).and_then(|t| t.memory) {
            rows.push((
                "This tab".to_string(),
                format!(
                    "{} nodes, {} boxes, {} shared styles; DOM {} KB, styles {} KB, layout {} KB, display list {} KB",
                    m.nodes,
                    m.boxes,
                    m.unique_styles,
                    m.dom / 1024,
                    m.styles / 1024,
                    m.layout / 1024,
                    m.display_list / 1024
                ),
            ));
        }
        let stats = vec![
            ("Trackers blocked".to_string(), n.blocked.to_string()),
            ("Requests sent".to_string(), n.requests.to_string()),
            ("Open tabs".to_string(), self.tabs.len().to_string()),
        ];
        let downloads = crate::downloads_view::rows(&self.downloads);
        Info { rows, stats, downloads, token: self.action_token.clone() }
    }
}
