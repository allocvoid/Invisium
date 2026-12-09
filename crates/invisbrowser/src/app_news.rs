//! What the browser does with what pages say (`FromPage`), and the one way it talks to them.

use crate::app::{short_title, Browser, NOTICE_STAYS};
use crate::loader;
use crate::msg::{Ask, FromPage, ToPage};
use invisium::draw::ImageId;
use invisium_net::Url;
use std::time::Instant;

impl Browser {
    /// Send a message to tab `idx`'s pages and act on everything they answer. Messages sent
    /// while acting on an answer wait until the answers before them are dealt with, so what
    /// a page says is always taken in the order it said it.
    pub fn to_page(&mut self, idx: usize, msg: ToPage) {
        let Some(id) = self.tabs.get(idx).map(|t| t.id) else { return };
        use crate::msg::Pointer as P;
        // a key press is a gesture unless it is a modifier alone (`app_history.rs`)
        // (focus news is never one: `PageKey::Blur` tells the page the browser took the keyboard)
        let key_gesture = matches!(&msg, ToPage::KeyDown { key, .. } if !crate::app_history::is_modifier(&key.key));
        let key = matches!(&msg, ToPage::Key(k) if !matches!(k, crate::msg::PageKey::Blur));
        if key_gesture || key || matches!(msg, ToPage::Pointer(P::Down { .. } | P::Up { .. } | P::UpOutside { .. }) | ToPage::Text(_) | ToPage::EditKey { .. } | ToPage::Paste(_) | ToPage::ContextEdit { .. } | ToPage::DropdownPick { index: Some(_), .. }) {
            self.tabs[idx].gesture = Some(Instant::now());
        }
        self.history_credit(idx, &msg);
        self.outbox.push_back((id, msg));
        if self.sending {
            return;
        }
        self.sending = true;
        while let Some((id, msg)) = self.outbox.pop_front() {
            let Some(idx) = self.index_of(id) else { continue };
            self.tabs[idx].pages.send(msg);
            // (a page thread's answers come later: see `poll_pages`)
            if !self.tabs[idx].pages.is_thread() {
                let out = self.tabs[idx].pages.take_output();
                self.take_news(id, out);
            }
        }
        self.sending = false;
    }

    fn take_news(&mut self, id: u64, out: Vec<FromPage>) {
        for m in out {
            // (acting on an answer can open a tab, but never closes one)
            match self.index_of(id) {
                Some(i) => self.from_page(i, m),
                None => break,
            }
        }
    }

    /// Act on what page threads said since the last call. True if any said anything.
    pub fn poll_pages(&mut self) -> bool {
        let ids: Vec<u64> = self.tabs.iter().filter(|t| t.pages.is_thread()).map(|t| t.id).collect();
        let mut any = false;
        for id in ids {
            let Some(idx) = self.index_of(id) else { continue };
            let out = self.tabs[idx].pages.take_output();
            any |= !out.is_empty();
            self.take_news(id, out);
        }
        self.serve_gl();
        any
    }

    /// Run the WebGL work page threads queued, all tabs from one budget a turn
    /// (`glproxy::serve_turn`), starting with a different tab each time; a picture held back
    /// for a tab is shown once its work ran. True if work is still waiting.
    pub fn serve_gl(&mut self) -> bool {
        let n = self.tabs.len();
        if n == 0 || !self.tabs.iter().any(|t| t.pages.gl_backlog()) {
            return false;
        }
        self.gl_turn = (self.gl_turn + 1) % n;
        let dev = self.gl_device.clone();
        let (tabs, active) = (&mut self.tabs, self.active);
        let (mut left, mut fresh) = (false, false);
        crate::glproxy::serve_turn(n, self.gl_turn, &mut |idx, budget| {
            let tab = &mut tabs[idx];
            if !tab.pages.gl_backlog() {
                return;
            }
            tab.pages.serve_gl(dev.as_ref(), budget);
            if tab.pages.gl_backlog() {
                left = true;
            } else if let Some(f) = tab.held_frame.take() {
                tab.frame = Some(f);
                fresh |= idx == active;
            }
        });
        self.fresh_frame |= fresh;
        left
    }

    /// WebGL work of some tab waits for the window.
    pub fn gl_backlog(&self) -> bool {
        self.tabs.iter().any(|t| t.pages.gl_backlog())
    }

    /// The window put a tab's pixels on the GPU.
    pub fn images_uploaded(&mut self, tab: u64, ids: Vec<(u64, ImageId)>) {
        match self.index_of(tab) {
            Some(idx) => {
                self.tabs[idx].images.extend(ids.iter().map(|i| i.1));
                self.to_page(idx, ToPage::ImageIds(ids))
            }
            None => self.dropped_images.extend(ids.into_iter().map(|i| i.1)),
        }
    }

    /// The visible tab's page has been busy for `NOT_RESPONDING`.
    pub fn active_not_responding(&self) -> bool {
        self.tabs.get(self.active).is_some_and(|t| t.pages.not_responding())
    }

    /// The visible tab's page is on a message right now.
    pub fn active_busy(&self) -> bool {
        self.tabs.get(self.active).is_some_and(|t| t.pages.is_thread() && t.pages.busy())
    }

    /// A page thread that ended is replaced by a new one (the crash page is shown in it).
    fn revive(&mut self, idx: usize) {
        if !self.tabs[idx].pages.is_gone() {
            return;
        }
        let id = self.tabs[idx].id;
        let fresh = self.make_pages(id);
        let old = std::mem::replace(&mut self.tabs[idx].pages, fresh);
        // (the new thread never heard the font round under way)
        if let Some(r) = self.font_round.as_mut() {
            r.waiting.remove(&id);
        }
        let images: Vec<ImageId> = self.tabs[idx].images.drain().collect();
        self.dropped_images.extend(images);
        old.close(self.gl_device.as_ref());
    }

    pub(crate) fn from_page(&mut self, idx: usize, m: FromPage) {
        let active = idx == self.active;
        match m {
            FromPage::Frame(f) => {
                if self.tabs[idx].pages.gl_backlog() {
                    self.tabs[idx].held_frame = Some(f);
                } else {
                    self.tabs[idx].held_frame = None;
                    self.tabs[idx].frame = Some(f);
                    if active {
                        self.fresh_frame = true;
                    }
                }
            }
            FromPage::FrameDone => {}
            FromPage::Gl(calls) => self.tabs[idx].pages.queue_gl(calls),
            FromPage::State(mut s) => {
                s.title = crate::app::cut(s.title, crate::app::MAX_TITLE);
                s.origin = crate::app::cut(s.origin, crate::app::MAX_ADDRESS);
                let tab = &mut self.tabs[idx];
                if !s.title.is_empty() && s.title != tab.title && s.nav == tab.state.nav {
                    tab.title = s.title.clone();
                    self.changed = true;
                    self.library.retitle(tab.id, &tab.url, &s.title);
                }
                if s.loading != tab.state.loading || s.incoming != tab.state.incoming {
                    self.changed = true;
                }
                tab.state = s;
                if let Some((x, y)) = self.list_laid_out(idx) {
                    self.to_page(idx, ToPage::ScrollTo { x, y });
                }
            }
            FromPage::Hover { cursor, link } => {
                if active {
                    // (an internal page's action address, with its token, is never shown)
                    self.hover = Some((cursor, link.and_then(|l| crate::internal_guard::shown_address(&l)).map(|l| crate::app::cut(l, crate::app::MAX_ADDRESS))));
                }
            }
            FromPage::Redraw => self.redraw |= active,
            FromPage::Shown { title, url } => {
                // (the downloads list made again for a change in it: no new document to the user)
                if !self.list_shown_again(idx) && active {
                    // a new document: the old hover address and notice go (`status_line.rs`)
                    self.front_changed();
                }
                let (title, url) = (crate::app::cut(title, crate::app::MAX_TITLE), crate::app::cut(url, crate::app::MAX_ADDRESS));
                let tab = &mut self.tabs[idx];
                // (history keeps the page's own title, against the browser's own address)
                self.library.retitle(tab.id, &tab.url, &title);
                tab.title = if title.is_empty() { short_title(&tab.url) } else { title };
                tab.shown_url = url;
                tab.frame = None;
                tab.held_frame = None;
                self.changed = true;
                self.redraw |= active;
            }
            FromPage::Upload { key, width, height, rgba } => {
                let tab = self.tabs[idx].id;
                self.uploads.push((tab, key, width, height, rgba));
                self.redraw |= active;
            }
            FromPage::DropImages(ids) => {
                for id in &ids {
                    self.tabs[idx].images.remove(id);
                }
                self.dropped_images.extend(ids)
            }
            FromPage::Action { nav, ask, user } => {
                let replace = self.tabs[idx].same_doc.take_replace(nav);
                let facts = self.tabs[idx].same_doc.ask_facts.take().filter(|f| f.0 == nav).map(|f| f.1);
                if self.stopped_doc(idx, nav) {
                    return;
                }
                // who asks and whether it was the user are the window's to say: the document
                // this tab was given as `nav`, and input the window sent it just now
                let tab = &self.tabs[idx];
                let user = user && tab.recent_gesture();
                // a document the tab no longer shows (a timer of the old one) asks nothing
                let current = nav == tab.nav || (user && nav == tab.state.nav);
                let Some(from) = tab.asker(nav).filter(|_| current).map(str::to_string) else { return };
                let ask = match ask {
                    Ask::Notice(text) => Ask::Notice(crate::app::cut(text, crate::app::MAX_NOTICE)),
                    other => other,
                };
                // a framed document's new tab that is not the user's would navigate this tab:
                // frames never do (`nav_by.rs`)
                if matches!(&ask, Ask::Navigate { url, new_tab: true } if !user && facts.as_ref().is_some_and(|f| f.url == *url && f.opener.is_some())) {
                    self.say("Blocked: a frame tried to navigate the tab");
                    return;
                }
                // what it does to the tab's history (`app_history.rs`)
                if !self.page_nav_ask(idx, nav, &ask, user, replace) {
                    return;
                }
                self.page_asked(idx, ask, &from, user, facts.as_ref());
                self.tabs[idx].same_doc.page_nav = None;
                self.tabs[idx].same_doc.restart = false;
            }
            FromPage::WheelLeft { dy } => {
                if active {
                    self.wheel_left = Some(self.wheel_left.unwrap_or(0.0) + dy);
                }
            }
            FromPage::Blocked(n) => {
                self.tabs[idx].blocked += n;
                self.changed = true;
            }
            FromPage::Console(lines) => {
                if self.js_console {
                    for l in lines {
                        eprintln!("[js] {l}");
                    }
                }
            }
            FromPage::Memory(m) => self.tabs[idx].memory = Some(m),
            FromPage::Body { key, bytes } => self.body_arrived(idx, key, bytes),
            FromPage::Crashed { nav } => {
                // the contexts of the pages that crashed go (and their queued work)
                let dev = self.gl_device.clone();
                self.tabs[idx].pages.release_gl(dev.as_ref());
                self.tabs[idx].held_frame = None;
                self.revive(idx);
                // every page of the tab is gone, and with them their images
                let images: Vec<ImageId> = self.tabs[idx].images.drain().collect();
                self.dropped_images.extend(images);
                // (Stop was pressed on the document the host held: the tab is the shown one's
                // again, and so is the crash page, `app_pending.rs`)
                let held = self.tabs[idx].nav;
                if self.stopped_doc(idx, held) {
                    self.hand_back(idx);
                }
                let tab = &mut self.tabs[idx];
                if nav < tab.nav && tab.doc_pending {
                    // the tab is already on its way to another document: that one shows next
                    tab.frame = None;
                    tab.state = Default::default();
                    self.say("The page crashed");
                    return;
                }
                tab.frame = None;
                tab.state = Default::default();
                let url = tab.url.clone();
                let html = invis_chrome::pages::error(
                    "This page crashed",
                    "Something in the page made InvisBrowser's engine fail. The other tabs are fine; reloading may work.",
                    &url,
                    Some(&url),
                );
                let nav = self.next_nav;
                self.next_nav += 1;
                self.tabs[idx].nav = nav;
                self.install(idx, nav, url, html, true, false);
                self.changed = true;
            }
            FromPage::Stopped => self.say("A script on this page was stopped"),
            FromPage::NetOverflow => self.say(crate::pagethread::NET_OVERFLOW_NOTICE),
            // only the page in front, right after the user's own key (see `window.rs`)
            FromPage::Copy(mut text) => {
                if active && self.tabs[idx].recent_gesture() {
                    // bounded here too: the window does not trust the page's word
                    crate::edit_keys::cut_to(&mut text, invisium::page::MAX_PASTE);
                    self.copied = Some(text);
                }
            }
            FromPage::FontSync(round) => {
                let tab = self.tabs[idx].id;
                self.font_synced(tab, round);
            }
            FromPage::Found(f) => self.find_found(idx, f),
            FromPage::WheelLeftX { dx } => {
                if active {
                    self.wheel_left_x = Some(self.wheel_left_x.unwrap_or(0.0) + dx);
                }
            }
            FromPage::Context { seq, nav, info } => self.context_answer(idx, seq, nav, *info),
            FromPage::Tooltip(text) => self.tooltip_news(active, text),
            FromPage::SameDoc { nav, nav_to, user, traversal } => {
                // (the document Stop was pressed on asks for nothing, `app_pending.rs`)
                if !self.stopped_doc(idx, nav) {
                    self.same_doc(idx, nav, nav_to, user, traversal)
                }
            }
            FromPage::HistoryGo { nav, delta } => {
                if !self.stopped_doc(idx, nav) {
                    self.history_go(idx, nav, delta)
                }
            }
            FromPage::NavReplace { nav, explicit } => {
                if !self.stopped_doc(idx, nav) {
                    self.tabs[idx].same_doc.replace_next = Some((nav, explicit))
                }
            }
            FromPage::Committed { nav } => self.nav_committed(idx, nav),
            FromPage::Dropped { nav } => self.nav_dropped(idx, nav),
            FromPage::Dropdown { nav, ask } => self.dropdown_ask(idx, nav, *ask),
            FromPage::AskFacts { nav, facts } => self.tabs[idx].same_doc.ask_facts = Some((nav, *facts)),
        }
    }

    /// Follow what a page asked for: a navigation, a form submission, a download, a notice, a
    /// file dialog. `user`: it came straight from input (only then may a link open a new tab
    /// or a file dialog be shown).
    /// `facts`: what the page said of a navigation it asks for (`nav_by.rs`).
    fn page_asked(&mut self, idx: usize, ask: Ask, from: &str, user: bool, facts: Option<&crate::nav_by::AskFacts>) {
        // a web document's navigation its page said nothing of is asked as the least trusted
        // document (`AskFacts::untrusted`), never as the tab's
        let untrusted;
        let facts = match &ask {
            Ask::Navigate { url, .. } | Ask::Submit { url, .. } if !facts.is_some_and(|f| f.url == *url) && !loader::is_internal(from) => {
                untrusted = crate::nav_by::AskFacts::untrusted(url);
                Some(&untrusted)
            }
            _ => facts,
        };
        match ask {
            Ask::Navigate { url, new_tab } => {
                self.page_navigation_as(idx, from, &url, None, new_tab && user, false, facts);
            }
            Ask::Submit { url, body, content_type } => {
                self.page_navigation_as(idx, from, &url, body.map(|b| (b, content_type)), false, true, facts);
            }
            Ask::Download { url, name, mime, body, by, by_local, foreign } => self.download_from_page_by(idx, from, Some((&by, by_local, foreign)), &url, &name, body, &mime),
            Ask::Notice(text) => {
                self.notice = Some((text, Some(Instant::now() + NOTICE_STAYS)));
                self.changed = true;
            }
            Ask::PickFiles { control, multiple, accept } => {
                if user && idx == self.active {
                    self.pick = Some((self.tabs[idx].id, control, multiple, accept));
                }
            }
        }
    }

    /// A page asked to save something as a file (`Ask::Download`; the engine already applied
    /// the activation and rate rules). The bytes of a `blob:` address (`body`: held by the
    /// page's host) are written as they are; a `data:` or same-origin address is fetched into
    /// the file. Either way it goes into the Downloads folder under a unique, safe name and
    /// shows up like any download.
    ///
    /// Bytes a page made (`blob:`, `data:`) are bounded: each tab has at most one such file
    /// being saved at a time, and all of them together at most `MAX_PAGE_FILES_PENDING`
    /// bytes; beyond that the download is refused with a notice. The page's bytes are copied
    /// only once the download is allowed (the host hands them over then).
    pub fn download_from_page(&mut self, idx: usize, from: &str, url: &str, name: &str, body: Option<(u64, u64)>, mime: &str) {
        self.download_from_page_by(idx, from, None, url, name, body, mime);
    }

    /// `download_from_page` asked for by the document of origin `by` (its address space, and
    /// whether a document above it is foreign) in the tab whose document is the one at `from`;
    /// `None`: by the page at `from` itself (the browser's menu on a link or picture of it; one
    /// in a frame, whose origin the menu does not know, as a document of no origin).
    #[allow(clippy::too_many_arguments)]
    pub fn download_from_page_by(&mut self, idx: usize, from: &str, by: Option<(&str, bool, bool)>, url: &str, name: &str, body: Option<(u64, u64)>, mime: &str) {
        let tab = self.tabs.get(idx).map_or(0, |t| t.id);
        let refuse = |b: &mut Browser, text: &str| {
            b.say(text);
            if let Some((key, _)) = body {
                b.to_page(idx, ToPage::TakeBody { key, allowed: false });
            }
        };
        if !loader::page_may_open(from, url) {
            self.status = Some("Blocked: a web page tried to open an internal browser page".into());
            refuse(self, "Download refused");
            return;
        }
        // an object address comes with its bytes; it is never fetched
        if body.is_none() && loader::is_object_address(url) {
            refuse(self, "Download refused: the object address names nothing");
            return;
        }
        let data = loader::is_data_address(url);
        let page_made = body.is_some() || data;
        let size = body.map_or(if data { url.len() as u64 } else { 0 }, |b| b.1);
        if page_made {
            if size > loader::MAX_PAGE_FILE {
                refuse(self, "Download refused: a file a page makes may be at most 512 MiB");
                return;
            }
            if self.page_made.iter().any(|d| d.1 == tab) || self.waiting_bodies.iter().any(|w| w.0 == tab) {
                refuse(self, "Download refused: this tab is still saving another file the page made");
                return;
            }
            let pending: u64 = self.page_made.iter().map(|d| d.2).sum::<u64>() + self.waiting_bodies.iter().map(|w| w.5).sum::<u64>();
            if pending + size > loader::MAX_PAGE_FILES_PENDING {
                refuse(self, "Download refused: too many files pages made are waiting to be saved");
                return;
            }
        }
        if let Some((key, _)) = body {
            // allowed: the host hands the bytes over (`FromPage::Body`)
            self.waiting_bodies.push((tab, key, name.to_string(), url.to_string(), mime.to_string(), size));
            self.to_page(idx, ToPage::TakeBody { key, allowed: true });
            return;
        }
        // a data: address is decoded and named here (`save_image.rs`)
        if data {
            self.save_data_address(tab, url, name, size);
            return;
        }
        // without a usable suggestion the network stack's name for the response is used
        let id = match Url::parse(url) {
            Ok(u) => {
                // who asks: as for every other request of the page (the tab's document is the top):
                // the document that asked (`from`, as the tab was given it; the menu on a frame
                // names none: the shown one), not the tab's latest (a pending target, or one
                // that came after)
                let doc = self.tabs.get(idx).and_then(|t| t.docs.iter().rev().find(|d| d.1 == from).or_else(|| t.docs.iter().rev().find(|d| d.0 == t.state.nav)));
                let (tab_doc, tab_local) = doc.map_or((String::new(), false), |d| (d.1.clone(), d.2));
                let doc = doc.map(|d| (tab, d.0));
                let from_origin = Url::parse(from).ok().filter(|f| f.is_http()).map_or_else(|| "null".to_string(), |f| f.origin());
                let (by, by_local, foreign) = by.unwrap_or((from_origin.as_str(), from == tab_doc && tab_local, false));
                let asker = loader::download_asker(doc, &tab_doc, tab_local, by, by_local, foreign);
                if asker.is_none() && !loader::is_internal(&tab_doc) {
                    refuse(self, "Download refused");
                    return;
                }
                loader::fetch_download(&self.net, &self.sink, u, asker.as_ref(), loader::safe_file_name(name), page_made).map(|d| {
                    if self.page_downloads.len() >= 64 {
                        self.page_downloads.remove(0);
                    }
                    let id = d.0;
                    self.page_downloads.push(d);
                    id
                })
            }
            Err(_) => {
                self.say("Download refused: the page gave an address that is not valid");
                return;
            }
        };
        match id {
            Some(id) if page_made => self.page_made.push((id, tab, size)),
            Some(_) => {}
            None => self.say("There is no Downloads folder to save the file in"),
        }
    }

    /// The bytes of an allowed download arrived from the page: write them.
    fn body_arrived(&mut self, idx: usize, key: u64, bytes: Vec<u8>) {
        let tab = self.tabs[idx].id;
        let Some(i) = self.waiting_bodies.iter().position(|w| w.0 == tab && w.1 == key) else { return };
        let (_, _, name, _url, _mime, size) = self.waiting_bodies.swap_remove(i);
        // the page made these bytes: the window names the file (`save_image.rs`)
        let file = crate::save_image::page_file_name(&name, &bytes);
        match loader::save_download(&self.sink, file, bytes) {
            Some(id) => self.page_made.push((id, tab, size)),
            None => self.say("There is no Downloads folder to save the file in"),
        }
    }
}
