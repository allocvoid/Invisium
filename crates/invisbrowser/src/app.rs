//! Browser state that does not depend on the window: tabs, navigation, history, downloads.
//! A tab's pages live in its `PageHost`; the browser reaches them only with `ToPage` messages
//! and learns about them only from `FromPage` (see `app_news.rs`).

use crate::host::{GlDev, HostEnv};
use crate::pages::Pages;
use crate::pagethread::Wake;
use crate::internal::{self, Internal};
use crate::loader::{self, Sink};
use crate::msg::{FrameData, LoadDoc, PageState, ToPage};
use crate::settings::Settings;
use invisium::dom::NodeId;
use invisium::draw::ImageId;
use invisium::page::{PageMemory, PointerKind};
use invisium::text::FontSystem;
use invisium_net::{NetService, RequestHandle, Url};
use std::time::Instant;

pub struct Tab {
    pub id: u64,
    pub title: String,
    pub url: String,
    /// Latest navigation generation; results from older ones are ignored.
    pub nav: u64,
    pub history: crate::tab_history::TabHistory,
    pub pos: usize,
    pub blocked: u32,
    pub zoom: f32,
    /// The tab's pages, behind messages (on their own thread, or on the window's).
    pub pages: Pages,
    /// The host's latest word about the page it shows, and that page's latest picture.
    pub state: PageState,
    pub frame: Option<Box<FrameData>>,
    /// A picture that came after WebGL work still queued for the window: shown once that work
    /// ran (it may show what the work draws).
    pub(crate) held_frame: Option<Box<FrameData>>,
    pub memory: Option<PageMemory>,
    /// Address of the document the tab shows.
    pub shown_url: String,
    /// The fetch of the document this tab is navigating to, until its answer is in.
    pub(crate) doc_handle: Option<RequestHandle>,
    /// That navigation added an entry to `history` (a reload, back or forward does not).
    pub(crate) nav_pushed: bool,
    pub(crate) doc_pending: bool,
    /// GPU images uploaded for this tab's pages and not dropped by them yet.
    pub(crate) images: std::collections::HashSet<ImageId>,
    /// The documents the browser handed this tab lately: (navigation, who asks for it:
    /// its address, or `invis://internal`). What a page says it is counts for nothing.
    pub(crate) docs: std::collections::VecDeque<(u64, String, bool)>,
    /// When the window last sent the tab a press, release, key or text (a user gesture).
    pub(crate) gesture: Option<Instant>,
    /// Since when the tab is in the background (`None`: it is in front).
    pub(crate) background_since: Option<Instant>,
    /// The downloads list is made again for a change in it: the scroll position it had, and
    /// whether the new list was shown yet; its `Shown` keeps the notice, and once it is laid
    /// out it returns there (`downloads_view.rs`).
    pub(crate) keep_view: Option<((f32, f32), bool)>,
    /// Which history entries belong to which document (`app_history.rs`).
    pub(crate) same_doc: crate::app_history::SameDocLog,
    /// The navigation under way and the way back from it (`app_pending.rs`).
    pub(crate) pending: crate::app_pending::Pending,
}

/// How long after the window sent input a page's request counts as the user's.
pub(crate) const GESTURE_FOR: std::time::Duration = std::time::Duration::from_secs(1);
/// Longest title, address and notice a page can put in the chrome.
pub(crate) const MAX_TITLE: usize = 512;
pub(crate) const MAX_ADDRESS: usize = 8 << 10;
pub(crate) const MAX_NOTICE: usize = 300;

/// `s` cut to at most `max` characters.
pub(crate) fn cut(mut s: String, max: usize) -> String {
    if let Some((i, _)) = s.char_indices().nth(max) {
        s.truncate(i);
    }
    s
}

impl Tab {
    /// Who asks when document `nav` of this tab asks for something (`None`: not a document
    /// this tab was given lately).
    pub(crate) fn asker(&self, nav: u64) -> Option<&str> {
        self.docs.iter().rev().find(|d| d.0 == nav).map(|d| d.1.as_str())
    }

    /// The window sent the tab a user gesture within `GESTURE_FOR`.
    pub(crate) fn recent_gesture(&self) -> bool {
        self.gesture.is_some_and(|t| t.elapsed() < GESTURE_FOR)
    }
}

impl Tab {
    pub fn loading(&self) -> bool {
        self.doc_pending || self.state.loading
    }

    /// The address to show for the tab: a navigation page content asked shows nothing of its
    /// target until its document is shown; the address is the document's still on screen.
    pub fn address(&self) -> &str {
        match self.pending.base() {
            Some(s) if self.pending.by_page => &s.url,
            _ => &self.url,
        }
    }
}

/// A file being saved, or one that was.
pub struct Download {
    pub id: u64,
    pub name: String,
    pub path: std::path::PathBuf,
    pub received: u64,
    /// The size the server announced, if it did.
    pub total: Option<u64>,
    pub state: DownloadState,
    /// The request, while it runs. It is taken out of the tab that started it, so nothing
    /// the tab does next cancels the transfer; nothing cancels it from here yet either.
    #[allow(dead_code)]
    pub(crate) handle: Option<RequestHandle>,
    /// When it started (seconds since 1970, UTC).
    pub started: u64,
}

/// How long the word that a download finished stays in the status line.
pub(crate) const NOTICE_STAYS: std::time::Duration = std::time::Duration::from_secs(8);

pub enum DownloadState {
    Running,
    Done,
    Failed(String),
}

fn megabytes(n: u64) -> String {
    if n < 1024 * 1024 {
        format!("{} KB", n.div_ceil(1024))
    } else {
        format!("{:.1} MB", n as f64 / (1024.0 * 1024.0))
    }
}

impl Download {
    /// "3.2 MB of 10.0 MB", or just what has arrived when the size is not known.
    pub(crate) fn progress(&self) -> String {
        match self.total.filter(|t| *t >= self.received) {
            Some(t) => format!("{} of {}", megabytes(self.received), megabytes(t)),
            None => megabytes(self.received),
        }
    }

    pub(crate) fn describe(&self) -> String {
        match &self.state {
            DownloadState::Running => format!("downloading: {}", self.progress()),
            DownloadState::Done => format!("saved ({}) as {}", megabytes(self.received), self.path.display()),
            DownloadState::Failed(why) => format!("failed: {why}"),
        }
    }
}

/// A download of bytes a page made, allowed and waiting for the bytes to arrive from the
/// page: (tab id, body key, name, address, type, size).
pub(crate) type WaitingBody = (u64, u64, String, String, String, u64);

pub struct Browser {
    pub settings: Settings,
    pub net: std::sync::Arc<NetService>,
    pub sink: Sink,
    /// The window's fonts (also the pages' while they share its thread).
    pub fonts: std::rc::Rc<std::cell::RefCell<FontSystem>>,
    /// The renderer's WebGL device, once there is a renderer. Pages that run scripts get it.
    pub gl_device: Option<GlDev>,
    pub tabs: Vec<Tab>,
    pub active: usize,
    /// Page viewport in CSS pixels, and device pixels per CSS pixel (set by the window).
    pub viewport: (f32, f32),
    pub raster_scale: f32,
    /// GPU images no longer referenced by any page; the window releases them.
    pub dropped_images: Vec<ImageId>,
    /// Pixels pages want on the GPU: (tab id, key, width, height, pixels). The window uploads
    /// them and answers with `images_uploaded`.
    pub uploads: Vec<(u64, u64, u32, u32, Vec<u8>)>,
    pub gpu_info: String,
    pub status: Option<String>,
    /// The latest word on a download, shown where the status is when nothing is hovered,
    /// and until when (`None`: until there is other news).
    pub notice: Option<(String, Option<Instant>)>,
    /// The files downloaded since the browser started.
    pub downloads: Vec<Download>,
    /// News from the visible page for the window: what is under the pointer, a wheel no
    /// frame took, a file dialog to show, something to draw, chrome state that changed.
    pub hover: Option<(Option<PointerKind>, Option<String>)>,
    pub wheel_left: Option<f32>,
    /// Text the user copied or cut in the page, for the window's clipboard.
    pub copied: Option<String>,
    pub pick: Option<(u64, NodeId, bool, String)>,
    pub redraw: bool,
    pub changed: bool,
    /// A new picture of the visible page arrived.
    pub fresh_frame: bool,
    /// Requests of downloads pages started (`<a download>`), by download id, until they start.
    pub(crate) page_downloads: Vec<(u64, RequestHandle)>,
    /// Downloads of bytes a page made, until they finish or fail: (download id, tab id, size).
    pub(crate) page_made: Vec<(u64, u64, u64)>,
    pub(crate) waiting_bodies: Vec<WaitingBody>,
    next_tab: u64,
    pub(crate) next_nav: u64,
    pub(crate) started: Instant,
    /// Print page console output to stderr (`INVIS_JS_CONSOLE=1`).
    pub(crate) js_console: bool,
    /// Messages to pages not yet sent (see `to_page`), and whether `to_page` is sending.
    pub(crate) outbox: std::collections::VecDeque<(u64, ToPage)>,
    pub(crate) sending: bool,
    /// Set by the window: tabs get a page thread each, which calls this when it has news.
    /// `None` (tests, `INVIS_PAGE_THREAD=0`): pages run on the window's thread.
    pub page_wake: Option<Wake>,
    /// Reclaiming retired font faces (`app_fonts.rs`): the round under way, when the last
    /// one began, and how many there were.
    pub(crate) font_round: Option<crate::app_fonts::FontRound>,
    pub(crate) font_tried: Option<Instant>,
    pub(crate) font_rounds: u64,
    /// The hand-shake state of every page thread, by tab id.
    pub(crate) font_threads: std::collections::HashMap<u64, crate::app_fonts::FontThread>,
    /// The tab whose WebGL work is served first next time (`serve_gl`).
    pub(crate) gl_turn: usize,
    /// Something of the window can be seen (set by the window). While it cannot, the front
    /// tab is throttled like a background tab.
    pub window_visible: bool,
    /// History and bookmarks (`library.rs`).
    pub library: crate::library::Library,
    /// The find bar's query and the visible page's answer (`find.rs`).
    pub find: crate::find::FindUi,
    /// This run's token for the internal pages' actions (`internal_guard.rs`).
    pub(crate) action_token: String,
    /// News from the visible page: what its scroll containers left of a sideways wheel turn.
    pub wheel_left_x: Option<f32>,
    /// The context menu's question to the visible page and the answer it acts on
    /// (`context_menu.rs`).
    pub ctx: crate::context_menu::CtxUi,
    /// The `title` under the pointer in the visible page, since when, and whether it was
    /// handed to the chrome already (`status_line.rs`).
    pub(crate) tooltip: Option<(String, Instant, bool)>,
    /// Tests: documents are never fetched (they stay pending until the test answers).
    #[cfg(test)]
    pub(crate) no_network: bool,
}

/// A background tab that has not been looked at for this long hibernates deeply: its page
/// thread ends, and it loads its document again when it is selected.
pub(crate) const DEEP_HIBERNATE: std::time::Duration = std::time::Duration::from_secs(600);

pub(crate) fn short_title(url: &str) -> String {
    if let Some(rest) = url.strip_prefix("invis://") {
        let name = rest.split(['?', '/']).next().unwrap_or("");
        return match name {
            "" | "newtab" => "New tab".into(),
            "settings" => "Settings".into(),
            "about" => "About InvisBrowser".into(),
            other => other.to_string(),
        };
    }
    match Url::parse(url) {
        Ok(u) if !u.host().is_empty() => u.host().to_string(),
        _ => url.chars().take(60).collect(),
    }
}

impl Browser {
    pub fn new(sink: Sink) -> Browser {
        let mut b = Browser::with_settings(sink, Settings::load());
        // (tests use `with_settings`: their library is in memory, never the user's folder)
        // (the history file is deleted only when the setting was read and is off)
        b.library = crate::library::Library::open(crate::settings::config_dir(), crate::settings::keep_history_saved());
        if let Some(text) = b.library.take_notice() {
            b.say(&text);
        }
        b
    }

    pub(crate) fn with_settings(sink: Sink, settings: Settings) -> Browser {
        let net = std::sync::Arc::new(NetService::new(settings.net_config()));
        let mut fonts = FontSystem::new();
        crate::headless::register_fonts(&mut fonts);
        Browser {
            settings,
            net,
            sink,
            fonts: std::rc::Rc::new(std::cell::RefCell::new(fonts)),
            tabs: Vec::new(),
            active: 0,
            viewport: (1200.0, 700.0),
            raster_scale: 1.0,
            dropped_images: Vec::new(),
            uploads: Vec::new(),
            gl_device: None,
            gpu_info: String::new(),
            status: None,
            notice: None,
            downloads: Vec::new(),
            hover: None,
            wheel_left: None,
            copied: None,
            pick: None,
            redraw: false,
            changed: false,
            fresh_frame: false,
            page_downloads: Vec::new(),
            page_made: Vec::new(),
            waiting_bodies: Vec::new(),
            next_tab: crate::doc_facts::tab_ids(),
            next_nav: 1,
            started: Instant::now(),
            js_console: std::env::var_os("INVIS_JS_CONSOLE").is_some(),
            outbox: std::collections::VecDeque::new(),
            sending: false,
            page_wake: None,
            font_round: None,
            font_tried: None,
            font_rounds: 0,
            font_threads: std::collections::HashMap::new(),
            gl_turn: 0,
            window_visible: true,
            library: crate::library::Library::in_memory(),
            find: crate::find::FindUi::default(),
            action_token: crate::internal_guard::new_token(),
            wheel_left_x: None,
            ctx: Default::default(),
            tooltip: None,
            #[cfg(test)]
            no_network: false,
        }
    }

    /// New pages for tab `id`: a thread of their own when the window asked for that (its
    /// font hand-shake starts from the faces retired before it started: `app_fonts.rs`).
    pub(crate) fn make_pages(&mut self, id: u64) -> Pages {
        let fonts = crate::app_fonts::FontThread::new();
        let pages = self.spawn_pages(id);
        if pages.is_thread() {
            self.font_threads.insert(id, fonts);
        } else {
            self.font_threads.remove(&id);
        }
        pages
    }

    fn spawn_pages(&self, id: u64) -> Pages {
        let env = || HostEnv {
            tab: id,
            net: self.net.clone(),
            sink: self.sink.clone(),
            fonts: self.fonts.clone(),
            gl: self.gl_device.clone(),
            epoch: self.started,
            // the browser prints what comes back as `FromPage::Console`
            print_console: false,
            workers: Default::default(),
        };
        match &self.page_wake {
            Some(wake) => Pages::thread(id, self.net.clone(), self.started, wake.clone(), env),
            None => Pages::here(env()),
        }
    }

    pub(crate) fn now_ms(&self) -> f64 {
        self.started.elapsed().as_secs_f64() * 1000.0
    }

    pub fn index_of(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    pub fn new_tab(&mut self, url: &str) -> usize {
        self.new_tab_by(url, None)
    }

    /// `new_tab` for page content (`by`: see `navigate_by`).
    pub(crate) fn new_tab_by(&mut self, url: &str, by: Option<crate::nav_by::NavBy>) -> usize {
        let id = self.next_tab;
        self.next_tab += 1;
        let pages = self.make_pages(id);
        self.tabs.push(Tab {
            id,
            title: "New tab".into(),
            url: String::new(),
            nav: 0,
            history: Default::default(),
            pos: 0,
            blocked: 0,
            zoom: 1.0,
            pages,
            state: PageState::default(),
            frame: None,
            held_frame: None,
            memory: None,
            shown_url: String::new(),
            doc_handle: None,
            nav_pushed: false,
            doc_pending: false,
            images: Default::default(),
            docs: Default::default(),
            gesture: None,
            background_since: Some(Instant::now()),
            keep_view: None,
            same_doc: Default::default(),
            pending: Default::default(),
        });
        let idx = self.tabs.len() - 1;
        self.navigate_by(idx, url, true, None, by);
        idx
    }

    /// The browser quits: stop every page's script at once, then give the page threads together
    /// at most `within` to end (a thread killed in the middle of its work by the process ending
    /// can leave a lock of the system's heap taken, and the exit then waits forever). Threads
    /// that do not end in time are left alone.
    pub fn shutdown_pages(&mut self, within: std::time::Duration) {
        self.library.flush();
        for t in &mut self.tabs {
            // (workers too, on page threads and on this one)
            t.pages.stop_script();
        }
        let until = Instant::now() + within;
        let dev = self.gl_device.clone();
        let mut left_alone = 0;
        for t in self.tabs.drain(..) {
            if !t.pages.close_within(dev.as_ref(), until.saturating_duration_since(Instant::now())) {
                left_alone += 1;
            }
        }
        if left_alone > 0 {
            eprintln!("{left_alone} page thread(s) did not end in time");
        }
        // worker threads end by themselves once stopped: within the same time, never longer
        let workers = &crate::workers::LIVE_THREADS;
        while workers.load(std::sync::atomic::Ordering::SeqCst) > 0 && Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// Tell page threads which tab is in front (a background tab's timers run at most once a
    /// second). Pages on the window's thread hear it with every tick.
    pub(crate) fn tell_active(&mut self) {
        let now = self.now_ms();
        for idx in 0..self.tabs.len() {
            if self.tabs[idx].pages.is_thread() {
                let active = idx == self.active && self.window_visible;
                self.to_page(idx, ToPage::Tick { now_ms: now, frame: false, active, force: false });
            }
        }
    }

    /// Close a tab. Returns false when it was the last one.
    pub fn close_tab(&mut self, id: u64) -> bool {
        let Some(idx) = self.index_of(id) else { return true };
        if let Some(h) = self.tabs[idx].doc_handle.take() {
            h.cancel();
        }
        if !self.tabs[idx].pages.is_thread() {
            // (pages on this thread answer at once: what they free is handled here)
            self.to_page(idx, ToPage::Shutdown);
        }
        let Some(idx) = self.index_of(id) else { return !self.tabs.is_empty() };
        let tab = self.tabs.remove(idx);
        // images the tab's pages still had on the GPU go with it
        self.dropped_images.extend(tab.images.iter().copied());
        tab.pages.close(self.gl_device.as_ref());
        self.waiting_bodies.retain(|w| w.0 != id);
        self.library.tab_closed(id);
        if self.tabs.is_empty() {
            return false;
        }
        if self.active > idx || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1).min(self.tabs.len() - 1);
        }
        self.tell_active();
        self.changed = true;
        true
    }

    pub fn select_tab(&mut self, id: u64) {
        let Some(idx) = self.index_of(id) else { return };
        if idx == self.active {
            return;
        }
        // the tab we are leaving gives back everything that can be rebuilt
        let old = self.active;
        if self.settings.hibernate_tabs {
            self.to_page(old, ToPage::Hibernate);
        }
        if let Some(t) = self.tabs.get_mut(old) {
            t.background_since = Some(Instant::now());
        }
        self.active = idx;
        self.tabs[idx].background_since = None;
        // the status line and its notice are the tab's (`status_line.rs`)
        self.front_changed();
        self.redraw = true;
        if self.tabs[idx].pages.is_asleep() {
            // it wakes up: new pages, and its document again
            self.tabs[idx].pages = self.make_pages(id);
            self.reload(idx);
        }
        self.tell_active();
    }

    /// Background tabs nobody has looked at for `DEEP_HIBERNATE` end their page thread (the
    /// setting "Hibernate background tabs"; not while they load, or save a file their page
    /// made).
    pub(crate) fn hibernate_idle(&mut self) {
        if !self.settings.hibernate_tabs {
            return;
        }
        for idx in 0..self.tabs.len() {
            let t = &self.tabs[idx];
            let idle = t.background_since.is_some_and(|s| s.elapsed() >= DEEP_HIBERNATE);
            let saving = self.waiting_bodies.iter().any(|w| w.0 == t.id) || self.page_made.iter().any(|d| d.1 == t.id);
            if idx == self.active || !idle || t.pages.is_asleep() || t.loading() || saving {
                continue;
            }
            self.put_to_sleep(idx);
        }
    }

    /// End tab `idx`'s pages (and their thread) and free what they hold; it keeps its title,
    /// address and history.
    pub(crate) fn put_to_sleep(&mut self, idx: usize) {
        if !self.tabs[idx].pages.is_thread() {
            // (pages on this thread answer at once: what they free is handled here)
            self.to_page(idx, ToPage::Shutdown);
        }
        self.nav_asleep(idx);
        let id = self.tabs[idx].id;
        let pages = std::mem::replace(&mut self.tabs[idx].pages, Pages::Asleep);
        let tab = &mut self.tabs[idx];
        self.dropped_images.extend(tab.images.drain());
        tab.frame = None;
        tab.held_frame = None;
        tab.state = PageState::default();
        tab.memory = None;
        if let Some(r) = self.font_round.as_mut() {
            r.waiting.remove(&id);
        }
        pages.close(self.gl_device.as_ref());
    }

    pub(crate) fn cancel_loads(&mut self, idx: usize) {
        let tab = &mut self.tabs[idx];
        if let Some(h) = tab.doc_handle.take() {
            h.cancel();
        }
        tab.doc_pending = false;
        self.to_page(idx, ToPage::CancelLoads);
    }

    /// Go to `input` (an address, search terms, or an `invis://` page).
    pub fn navigate(&mut self, idx: usize, input: &str, push: bool, body: Option<loader::FormBody>) {
        self.navigate_by(idx, input, push, body, None)
    }

    /// `navigate` for page content: `by` is the document that asked (`nav_by.rs`). Every
    /// navigation the user makes goes through `navigate` with nobody named. The entry it makes
    /// (or the one it replaces) keeps `by`: Back / Forward / Reload / waking the tab send that
    /// entry again as the same document asked (`replay`), never as the user's.
    pub(crate) fn navigate_by(&mut self, idx: usize, input: &str, push: bool, body: Option<loader::FormBody>, by: Option<crate::nav_by::NavBy>) {
        // the engine refuses these itself; this is the browser's own guard (a typed address,
        // a new tab, anything that got past it)
        if loader::is_object_address(input) {
            self.notice = Some(("Cannot open an object address yet".into(), Some(Instant::now() + NOTICE_STAYS)));
            return;
        }
        // a page's (a replay of its entry too) is never the address bar's fix-up or search
        if by.as_ref().is_some_and(|b| !crate::page_target::page_may_go(&b.from, input)) {
            return;
        }
        let mut url = loader::fix_url(input, &self.settings.search);
        // what to go back to if it ends without a document (`app_pending.rs`)
        self.nav_begins(idx);
        self.cancel_loads(idx);
        let nav = self.next_nav;
        self.next_nav += 1;
        self.tabs[idx].nav = nav;
        self.tabs[idx].blocked = 0;
        self.changed = true;

        // internal pages resolve immediately (possibly redirecting to a real address)
        let mut hops = 0;
        let mut settings_changed = false;
        let mut library_acted = false;
        let internal_html = loop {
            if !url.starts_with("invis:") {
                break None;
            }
            // history and bookmarks first (`library_pages.rs`), then the other internal pages
            let page = match crate::library_pages::handle(&url, &mut self.library, &self.action_token) {
                Some((page, acted)) => {
                    library_acted |= acted;
                    page
                }
                None => {
                    let info = self.info();
                    internal::handle(&url, &mut self.settings, &info)
                }
            };
            match page {
                Internal::Html(h) => break Some(h),
                Internal::Redirect { url: u, settings_changed: c } => {
                    settings_changed |= c;
                    url = u;
                    hops += 1;
                    if hops > 5 {
                        break Some(invis_chrome::pages::error("Redirect loop", "An internal page kept redirecting.", &url, None));
                    }
                }
            }
        };
        if settings_changed {
            self.apply_settings();
        }

        let tab = &mut self.tabs[idx];
        tab.nav_pushed = false;
        if push {
            // settings actions replace the current entry instead of piling up history
            let replace = (settings_changed || library_acted) && tab.history.get(tab.pos).map_or(false, |h| h == &url);
            if !replace {
                tab.nav_pushed = true;
                tab.history.truncate(tab.pos + if tab.history.is_empty() { 0 } else { 1 });
                tab.history.push_by(url.clone(), by.clone());
                tab.pos = tab.history.len() - 1;
                tab.history.cap(&mut tab.pos);
            }
        }
        // (an entry it does not add is made again by it once its document is put there: `install`)
        tab.pending.asked = Some((nav, by.clone()));
        tab.pending.by_page = by.is_some();
        tab.url = url.clone();
        if let Some(html) = internal_html {
            self.install(idx, nav, url, html, true, false);
            return;
        }
        match Url::parse(&url) {
            Ok(parsed) => {
                #[cfg(test)]
                if self.no_network {
                    self.tabs[idx].doc_pending = true;
                    return;
                }
                let h = loader::fetch_document_by(&self.net, &self.sink, self.tabs[idx].id, nav, parsed, body, by.as_ref(), true);
                let tab = &mut self.tabs[idx];
                tab.doc_handle = Some(h);
                tab.doc_pending = true;
            }
            Err(e) => {
                let html = loader::error_html(&invisium_net::NetError::InvalidUrl(format!("{e:?}")), &url);
                self.install(idx, nav, url, html, true, false);
            }
        }
    }

    /// Hand a document to the tab's host. The browser's own pages are shown at once and never
    /// run script.
    pub(crate) fn install(&mut self, idx: usize, nav: u64, url: String, html: String, internal: bool, served_local: bool) {
        self.install_doc(idx, nav, url.clone(), url, html, internal, served_local, None);
    }

    /// `install`, with the history entry's address (`entry`) apart from the address the tab
    /// shows and the document has (`url`: `nav_by.rs`), and the policy its response named
    /// (`referrer_policy`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn install_doc(&mut self, idx: usize, nav: u64, entry: String, url: String, html: String, internal: bool, served_local: bool, referrer_policy: Option<invisium::page::ReferrerPolicy>) {
        let tab = &mut self.tabs[idx];
        tab.url = url.clone();
        if let Some(h) = tab.history.get_mut(tab.pos) {
            *h = entry;
        }
        // the entry's address is this navigation's now, and so is who asked for it
        if let Some((_, by)) = tab.pending.asked.take_if(|a| a.0 == nav) {
            let pos = tab.pos;
            tab.history.set_by(pos, by);
        }
        // a new document in the entry: no mark of the one before stays (`tab_history.rs`)
        tab.history.fresh(tab.pos);
        if tab.docs.len() >= 8 {
            // (never the shown document's: it still asks, `app_news.rs`)
            let shown = tab.state.nav;
            let i = tab.docs.iter().position(|d| d.0 != shown).unwrap_or(0);
            tab.docs.remove(i);
        }
        tab.docs.push_back((nav, if internal { "invis://internal".to_string() } else { url.clone() }, served_local));
        // what the loader knows of the documents this one replaces goes (`doc_facts.rs`)
        crate::doc_facts::keep(tab.id, &[tab.state.nav, nav]);
        self.nav_installed(idx, nav);
        // (the history library hears of it when it is shown: `app_pending.rs`)
        let doc = LoadDoc {
            nav,
            url,
            html,
            internal,
            served_local,
            scripting: self.settings.javascript && !internal,
            dark: !self.settings.light_scheme_only,
            load_images: self.settings.load_images,
            show_now: internal,
            referrer_policy,
        };
        let (w, h) = self.viewport;
        self.to_page(idx, ToPage::Viewport { w, h, raster_scale: self.raster_scale });
        self.to_page(idx, ToPage::Load(Box::new(doc)));
    }
}
