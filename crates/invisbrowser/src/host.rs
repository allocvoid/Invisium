//! A tab's pages behind `ToPage` / `FromPage` (design: `docs/agents/progress-S1.md`). The
//! browser never touches a `Page`: it sends messages to the tab's `PageHost` and reads what
//! the host answers. Every message is handled inside `catch_unwind`, so an engine panic ends
//! only this tab's page.

use crate::loader::{self, Sink};
use crate::msg::{Ask, FrameData, FromPage, LoadDoc, PageState, ToPage};
use crate::workers::{WorkerPool, WorkerStops};
use invisium::dom::NodeId;
use invisium::page::{LocalBody, Page, PageAction, PageConfig};
use invisium::text::FontSystem;
use invisium::StopHandle;
use invisium_net::{NetService, RequestHandle};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub type GlDev = Rc<RefCell<dyn invisium::draw::gl::GlDevice>>;

/// What a host needs from its surroundings. Everything here can be made on the thread the
/// host runs on (the network service is shared, the rest is the thread's own).
pub struct HostEnv {
    pub tab: u64,
    pub net: Arc<NetService>,
    /// Where this tab's network results go (they come back as `ToPage::Net`).
    pub sink: Sink,
    pub fonts: Rc<RefCell<FontSystem>>,
    pub gl: Option<GlDev>,
    /// The browser's clock: `Tick` times and timers are milliseconds since then.
    pub epoch: Instant,
    pub print_console: bool,
    /// The stop handles of the tab's workers (shared with the window: stopping or closing the
    /// tab raises them without waiting for this host).
    pub workers: WorkerStops,
}

pub(crate) struct Live {
    pub page: Page,
    pub nav: u64,
    pub internal: bool,
    pub served_local: bool,
    /// The page's workers (they stop when it goes).
    pub workers: WorkerPool,
}

pub(crate) fn origin(lp: &Live) -> String {
    if lp.internal {
        "invis://internal".to_string()
    } else {
        lp.page.url.clone()
    }
}

/// An upload on its way to the GPU, and what its id becomes.
pub(crate) enum Pending {
    /// A decoded image of page `page`; `own`: pixels the page made itself, which it keeps.
    Image { nav: u64, page: u32, url: String, size: (u32, u32), own: Option<(u32, u32, Vec<u8>)> },
    /// The picture of an inline SVG or a 2D canvas element.
    Node { nav: u64, page: u32, node: NodeId, size: (f32, f32) },
}

/// Page bodies of downloads at most held while the browser decides.
const MAX_BODIES: usize = 16;

pub struct PageHost {
    pub(crate) env: HostEnv,
    pub(crate) stop: StopHandle,
    pub(crate) busy: Arc<crate::watchdog::Busy>,
    pub(crate) page: Option<Live>,
    pub(crate) incoming: Option<(Live, Instant)>,
    pub(crate) handles: Vec<RequestHandle>,
    pub(crate) outstanding: u32,
    pub(crate) viewport: (f32, f32),
    pub(crate) raster_scale: f32,
    pub(crate) mods: (bool, bool, bool),
    pub(crate) out: Vec<FromPage>,
    pub(crate) next_key: u64,
    pub(crate) pending: HashMap<u64, Pending>,
    /// (page, element) with a picture on its way: not drawn again meanwhile.
    pub(crate) pending_nodes: HashSet<(u32, NodeId)>,
    pub(crate) bodies: HashMap<u64, LocalBody>,
    pub(crate) state: PageState,
    pub(crate) last_script_run: f64,
    pub(crate) memory_at: Option<Instant>,
    /// Navigation of the last frame sent (a newly shown page always gets one).
    pub(crate) frame_nav: u64,
    pub(crate) told_stopped: bool,
    /// The window's last find command (`find.rs`).
    pub(crate) find_seq: u64,
    /// Whether the page let the last key down act (`host_keys.rs`), until its action comes.
    pub(crate) key_gate: Option<bool>,
    /// The last Back / Forward within the shown document: its document and `seq`
    /// (`host_history.rs`).
    pub(crate) traversal: (u64, u64),
}

impl PageHost {
    pub fn new(env: HostEnv) -> PageHost {
        let stop = StopHandle::new();
        let busy = crate::watchdog::watch(&stop);
        PageHost::with_handles(env, stop, busy)
    }

    /// A host whose stop handle and busy mark were made by its owner (on another thread).
    pub fn with_handles(env: HostEnv, stop: StopHandle, busy: Arc<crate::watchdog::Busy>) -> PageHost {
        PageHost {
            env,
            stop,
            busy,
            page: None,
            incoming: None,
            handles: Vec::new(),
            outstanding: 0,
            viewport: (1200.0, 700.0),
            raster_scale: 1.0,
            mods: (false, false, false),
            out: Vec::new(),
            next_key: 1,
            pending: HashMap::new(),
            pending_nodes: HashSet::new(),
            bodies: HashMap::new(),
            state: PageState::default(),
            last_script_run: 0.0,
            memory_at: None,
            frame_nav: 0,
            told_stopped: false,
            find_seq: 0,
            key_gate: None,
            traversal: (0, 0),
        }
    }

    /// The tab's stop handle: `stop()` from any thread ends the script that runs.
    pub fn stop_handle(&self) -> StopHandle {
        self.stop.clone()
    }

    /// The stop handles of the tab's workers.
    pub fn worker_stops(&self) -> WorkerStops {
        self.env.workers.clone()
    }

    /// When the message being handled started, if one is (for "not responding").
    pub fn busy(&self) -> Arc<crate::watchdog::Busy> {
        self.busy.clone()
    }

    /// The WebGL device pages get from now on (and the ones there are, with their frames).
    pub fn set_gl_device(&mut self, dev: GlDev) {
        for lp in self.incoming.iter_mut().map(|(lp, _)| lp).chain(self.page.iter_mut()) {
            if !lp.internal {
                lp.page.for_each_page(&mut |p| p.set_gl_device(dev.clone()));
            }
        }
        self.env.gl = Some(dev);
    }

    /// Handle one message. Never panics: a panic in the engine ends the page (`Crashed`).
    pub fn send(&mut self, msg: ToPage) {
        self.busy.enter();
        let r = catch_unwind(AssertUnwindSafe(|| {
            let shown = self.shown_marks();
            // (only a click, a pick or a key press is the user's: `app_history::is_activation`)
            let input = crate::app_history::is_activation(&msg);
            self.handle(msg);
            crate::find::host_after(self);
            // (a frame made while handling it leaves the document clean again)
            let mid = self.shown_marks();
            // what the workers said, and what the pages asked of them
            self.run_workers();
            self.redraw_if_changed(shown, mid);
            self.same_doc_news(input);
            self.dropdown_news();
            self.state()
        }));
        self.busy.leave();
        let state = match r {
            Ok(s) => s,
            Err(_) => {
                self.crashed();
                PageState::default()
            }
        };
        if self.stop.is_stopped() && !self.told_stopped {
            self.told_stopped = true;
            self.out.push(FromPage::Stopped);
        }
        if state != self.state {
            self.state = state.clone();
            self.out.push(FromPage::State(state));
        }
    }

    /// What the host has said since the last call, in order.
    pub fn take_output(&mut self) -> Vec<FromPage> {
        std::mem::take(&mut self.out)
    }

    pub fn now_ms(&self) -> f64 {
        self.env.epoch.elapsed().as_secs_f64() * 1000.0
    }

    pub(crate) fn key(&mut self) -> u64 {
        self.next_key += 1;
        self.next_key
    }

    fn handle(&mut self, msg: ToPage) {
        use crate::msg::{PageKey as K, Pointer as P};
        let now = self.now_ms();
        match msg {
            ToPage::Load(d) => self.load(*d),
            ToPage::Net(ev) => self.net(ev),
            ToPage::ImageIds(ids) => self.image_ids(ids),
            ToPage::Viewport { w, h, raster_scale } => {
                self.viewport = (w, h);
                self.raster_scale = raster_scale;
            }
            ToPage::Dark(dark) => {
                if let Some(lp) = self.page.as_mut() {
                    lp.page.set_dark(dark);
                }
            }
            ToPage::Hibernate => {
                if let Some(lp) = self.page.as_mut() {
                    lp.page.hibernate();
                }
            }
            ToPage::Tick { now_ms, frame, active, force } => {
                // (the page's workers run their animation frames only while it is shown)
                for lp in self.incoming.iter().map(|(lp, _)| lp).chain(self.page.iter()) {
                    lp.workers.set_shown(active);
                }
                if self.promote(false) {
                    self.out.push(FromPage::Redraw);
                }
                self.run_scripts(now_ms, force, active);
                if frame {
                    self.frame(now_ms);
                    self.out.push(FromPage::FrameDone);
                }
            }
            ToPage::Mods { ctrl, shift, alt } => self.mods = (ctrl, shift, alt),
            ToPage::Pointer(p) => {
                let (c, s, a) = self.mods;
                let Some(lp) = self.page.as_mut() else { return };
                lp.page.set_modifiers(c, s, a);
                let redraw = match p {
                    P::Move { x, y } => {
                        let h = lp.page.mouse_move(x, y);
                        self.out.push(FromPage::Hover { cursor: h.pointer, link: h.link });
                        self.out.push(FromPage::Tooltip(lp.page.title_at(x, y)));
                        h.changed
                    }
                    P::Down { x, y, button } => {
                        lp.page.press(x, y, button);
                        true
                    }
                    P::Up { x, y, button, new_tab } => {
                        let a = lp.page.release(x, y, button, new_tab);
                        self.user_action(a);
                        true
                    }
                    P::UpOutside { button } => lp.page.release_outside(button),
                    P::ReleaseAll => lp.page.release_all(),
                    P::Leave => lp.page.mouse_leave(),
                };
                if redraw {
                    self.out.push(FromPage::Redraw);
                }
                if !matches!(p, P::Move { .. }) {
                    // what the page's handlers asked for and logged goes out now
                    self.run_scripts(now, true, true);
                }
            }
            ToPage::Wheel { x, y, dy } => {
                let Some(lp) = self.page.as_mut() else { return };
                // frames and scroll containers under the pointer take what they can, innermost
                // first; the rest glides the document
                let (_, left) = lp.page.wheel_at(x, y, 0.0, dy);
                if left != dy {
                    self.out.push(FromPage::Redraw);
                }
                if left != 0.0 {
                    self.out.push(FromPage::WheelLeft { dy: left });
                }
            }
            ToPage::WheelSeen { x, y, dy } => {
                let Some(lp) = self.page.as_mut() else { return };
                lp.page.wheel_event(x, y, dy, false);
                self.run_scripts(now, true, true);
            }
            ToPage::KeyScroll(key) => {
                if !self.key_allowed() {
                    return;
                }
                let Some(lp) = self.page.as_mut() else { return };
                match lp.page.key_scroll(key) {
                    Ok((0.0, 0.0)) => self.out.push(FromPage::Redraw),
                    Ok((dx, dy)) => self.leftover(dx, dy),
                    // Home / End that no container took: the document's top or end
                    Err(top) => {
                        if lp.page.scroll_to(0.0, if top { 0.0 } else { f32::MAX }) {
                            self.out.push(FromPage::Redraw);
                        }
                    }
                }
            }
            ToPage::ScrollTo { x, y } => {
                if self.page.as_mut().is_some_and(|lp| lp.page.scroll_to(x, y)) {
                    self.out.push(FromPage::Redraw);
                }
                // the window moved its picture already: it always hears where the page is
                self.state.scroll = (f32::NAN, f32::NAN);
            }
            ToPage::Text(t) => {
                if !self.key_allowed() {
                    return;
                }
                let Some(lp) = self.page.as_mut() else { return };
                if lp.page.has_text_focus() {
                    let a = lp.page.text_input(&t);
                    self.user_action(a);
                    self.run_scripts(now, true, true);
                }
            }
            ToPage::Key(k) => {
                if !matches!(k, K::Blur) && !self.key_allowed() {
                    return;
                }
                let Some(lp) = self.page.as_mut() else { return };
                let focus = lp.page.has_text_focus();
                let a = match k {
                    K::Backspace if focus => lp.page.backspace(),
                    K::Enter if focus => lp.page.enter(),
                    // Escape: an open modal dialog takes it first (a cancelable `cancel`, then
                    // it closes); otherwise a field that has the keyboard lets the keyboard go
                    K::Escape => match lp.page.escape() {
                        PageAction::None if focus => {
                            lp.page.blur();
                            PageAction::Redraw
                        }
                        // and otherwise the page's selection goes
                        PageAction::None if lp.page.clear_selection() => PageAction::Redraw,
                        a => a,
                    },
                    K::Blur => {
                        lp.page.blur();
                        PageAction::Redraw
                    }
                    _ => PageAction::None,
                };
                self.user_action(a);
                self.run_scripts(now, true, true);
            }
            ToPage::EditKey { key, ctrl, shift } => {
                if !self.key_allowed() {
                    return;
                }
                let Some(lp) = self.page.as_mut() else { return };
                lp.page.set_modifiers(ctrl, shift, self.mods.2);
                let a = lp.page.edit_key(key, ctrl, shift);
                if let Some(text) = lp.page.take_copied() {
                    self.out.push(FromPage::Copy(text));
                }
                self.user_action(a);
                self.out.push(FromPage::Redraw);
                self.run_scripts(now, true, true);
            }
            ToPage::Paste(text) => {
                if !self.key_allowed() {
                    return;
                }
                let Some(lp) = self.page.as_mut() else { return };
                let a = lp.page.paste(&text);
                self.user_action(a);
                self.out.push(FromPage::Redraw);
                self.run_scripts(now, true, true);
            }
            ToPage::Clicks(n) => {
                if let Some(lp) = self.page.as_mut() {
                    lp.page.set_click_count(n);
                }
            }
            ToPage::Caret(on) => {
                if let Some(lp) = self.page.as_mut().filter(|lp| lp.page.has_text_focus()) {
                    lp.page.set_caret(on);
                    self.out.push(FromPage::Redraw);
                }
            }
            ToPage::Files { control, files } => {
                if let Some(lp) = self.page.as_mut() {
                    lp.page.files_chosen(control, files);
                }
                self.run_scripts(now, true, true);
            }
            ToPage::TakeBody { key, allowed } => {
                if let Some(b) = self.bodies.remove(&key) {
                    if allowed {
                        let bytes = b.to_vec();
                        drop(b);
                        self.out.push(FromPage::Body { key, bytes });
                    }
                }
            }
            ToPage::CancelLoads => self.cancel_loads(),
            ToPage::FontSync(round) => self.out.push(FromPage::FontSync(round)),
            ToPage::Shutdown => {
                self.stop.stop();
                self.cancel_loads();
                if let Some(lp) = self.page.take() {
                    self.drop_page(lp);
                }
            }
            #[cfg(test)]
            ToPage::Panic => panic!("a test asked the page to panic"),
            ToPage::Find(cmd) => crate::find::host_find(self, cmd),
            ToPage::WheelXY { x, y, dx, dy, seen } => self.wheel_xy(x, y, dx, dy, seen, now),
            ToPage::Context { seq, x, y, fire } => crate::context_menu::host_context(self, seq, x, y, fire, now),
            ToPage::ContextEdit { field, edit } => crate::context_menu::host_context_edit(self, field, edit, now),
            ToPage::SaveImage { url } => crate::save_image::host_save_image(self, url),
            ToPage::KeyDown { key, text } => self.key_down(key, text, now),
            ToPage::KeyUp(key) => self.key_up(key, now),
            ToPage::Traverse { nav, sid, url, seq } => self.traverse(nav, sid, url, seq, now),
            ToPage::DropdownPick { nav, token, index } => self.dropdown_pick(nav, token, index, now),
        }
    }

    fn load(&mut self, d: LoadDoc) {
        self.cancel_loads();
        // a new document goes on: a script stopped in the old one stays stopped with it
        self.stop.clear();
        self.told_stopped = false;
        let scripting = d.scripting && !d.internal;
        let cfg = PageConfig { dark: d.dark, load_images: d.load_images, scripting };
        let mut page = Page::new(&d.url, &d.html, loader::url_join(), self.viewport, cfg);
        // (its response's policy: a meta of its own replaces it)
        page.set_header_referrer_policy(d.referrer_policy);
        // every page knows the font system: the fonts it loads are freed with it
        page.set_fonts(self.env.fonts.clone());
        page.set_stop_handle(self.stop.clone());
        if scripting {
            page.set_cookie_access(loader::cookie_access(self.env.net.clone(), &d.url));
            page.set_script_stack(loader::SCRIPT_STACK);
            if let Some(dev) = &self.env.gl {
                page.set_gl_device(dev.clone());
            }
        }
        let wake = crate::workers::sink_wake(&self.env.sink, self.env.tab, d.nav);
        let workers = WorkerPool::new(self.env.net.clone(), wake, self.env.workers.clone());
        self.incoming = Some((Live { page, nav: d.nav, internal: d.internal, served_local: d.served_local, workers }, Instant::now()));
        self.pump();
        // inline scripts run before the first paint
        let now = self.now_ms();
        self.run_scripts(now, true, true);
        self.promote(d.show_now);
    }

    /// Show the incoming page once its stylesheets are in (or it has waited long enough).
    pub(crate) fn promote(&mut self, force: bool) -> bool {
        let ready = match &self.incoming {
            Some((lp, since)) => force || lp.page.pending_stylesheets() == 0 || since.elapsed() > Duration::from_millis(1200),
            None => false,
        };
        if !ready {
            return false;
        }
        let Some((lp, _)) = self.incoming.take() else { return false };
        if let Some(old) = self.page.take() {
            self.drop_page(old);
        }
        self.out.push(FromPage::Shown { title: lp.page.title.clone(), url: lp.page.url.clone() });
        self.out.push(FromPage::Committed { nav: lp.nav });
        self.page = Some(lp);
        self.memory_at = None;
        true
    }

    pub(crate) fn drop_page(&mut self, lp: Live) {
        let ids = lp.page.image_ids();
        if !ids.is_empty() {
            self.out.push(FromPage::DropImages(ids));
        }
        drop(lp);
    }

    /// Network results for the tab were dropped (the page did not take them in fast enough):
    /// its requests and sockets end, and the user hears why.
    pub(crate) fn net_overflow(&mut self) {
        for h in self.handles.drain(..) {
            h.cancel();
        }
        self.outstanding = 0;
        for lp in self.page.iter_mut().chain(self.incoming.iter_mut().map(|(lp, _)| lp)) {
            lp.page.close_all_sockets();
        }
        // (said of the tab: there may be no page yet to ask through)
        self.out.push(FromPage::NetOverflow);
    }

    pub(crate) fn cancel_loads(&mut self) {
        for h in self.handles.drain(..) {
            h.cancel();
        }
        self.outstanding = 0;
        if let Some((lp, _)) = self.incoming.take() {
            self.out.push(FromPage::Dropped { nav: lp.nav });
            self.drop_page(lp);
        }
    }

    /// The engine panicked: the pages are gone (left to leak: a page that panicked may not
    /// even drop cleanly), and the browser hears which navigation it was.
    fn crashed(&mut self) {
        let nav = self.page.as_ref().map(|l| l.nav).or(self.incoming.as_ref().map(|i| i.0.nav)).unwrap_or(0);
        // the pages are leaked below: their workers are stopped here
        self.env.workers.stop_all();
        for h in self.handles.drain(..) {
            h.cancel();
        }
        self.outstanding = 0;
        // their web fonts go anyway: the faces are retired and the bytes given back (the
        // scopes are read inside `catch_unwind`: a broken page may panic again)
        let mut scopes = Vec::new();
        for lp in self.page.iter_mut().chain(self.incoming.iter_mut().map(|(lp, _)| lp)) {
            let _ = catch_unwind(AssertUnwindSafe(|| lp.page.for_each_page(&mut |p| scopes.push(p.font_scope()))));
        }
        std::mem::forget(self.page.take());
        std::mem::forget(self.incoming.take());
        if let Ok(mut fonts) = self.env.fonts.try_borrow_mut() {
            for s in scopes {
                fonts.drop_scope(s);
            }
        }
        self.pending.clear();
        self.pending_nodes.clear();
        self.bodies.clear();
        self.out.push(FromPage::Crashed { nav });
    }

    /// What the window may know about the shown page without asking it.
    fn state(&self) -> PageState {
        let mut s = PageState { loading: self.incoming.is_some() || self.outstanding > 0, incoming: self.incoming.is_some(), ..PageState::default() };
        if let Some(lp) = &self.page {
            s.nav = lp.nav;
            s.origin = origin(lp);
            s.title = lp.page.title.clone();
            s.scroll = lp.page.scroll();
            s.content = lp.page.content_size();
            s.viewport = lp.page.viewport();
            s.text_focus = lp.page.has_text_focus();
            s.selection = lp.page.has_selection();
            // (a key listener that may cancel hears scrolling keys first: `host_keys.rs`)
            s.key_inner = lp.page.keys_go_inside() || lp.page.keys_may_cancel();
            s.wheel_free = !lp.page.wheel_needs_page();
            s.wants_frame = lp.page.wants_frame();
            s.next_timer_ms = lp.page.next_timer_ms();
            (s.doc_x, s.doc_bar) = (lp.page.user_scroll().0, lp.page.viewport_bar_style());
        }
        s
    }

    /// The input's answer: follow what it asks for with the shown page as the asker.
    pub(crate) fn user_action(&mut self, a: PageAction) {
        let nav = self.page.as_ref().map_or(0, |lp| lp.nav);
        self.ask(a, nav, true);
    }

    pub(crate) fn ask(&mut self, a: PageAction, nav: u64, user: bool) {
        // what the asking document says of a navigation it asks for (`nav_by.rs`)
        let asks = match &a {
            PageAction::Navigate { url, new_tab } => Some((url.clone(), *new_tab)),
            PageAction::Submit { url, .. } => Some((url.clone(), false)),
            _ => None,
        };
        if let Some((url, new_tab)) = asks {
            if let Some(facts) = self.ask_facts(nav, &url, new_tab) {
                self.out.push(FromPage::AskFacts { nav, facts: Box::new(facts) });
            }
        }
        let ask = match a {
            PageAction::None => return,
            PageAction::Redraw => {
                self.out.push(FromPage::Redraw);
                return;
            }
            PageAction::Navigate { url, new_tab } => Ask::Navigate { url, new_tab },
            PageAction::Submit { url, body, content_type } => Ask::Submit { url, body, content_type },
            PageAction::PickFiles { control, multiple, accept } => Ask::PickFiles { control, multiple, accept },
            PageAction::Notice(t) => Ask::Notice(t),
            PageAction::Download { url, name, bytes, mime, by, by_local, above } => {
                let body = match bytes {
                    Some(b) if self.bodies.len() < MAX_BODIES => {
                        let key = self.key();
                        let len = b.len() as u64;
                        self.bodies.insert(key, b);
                        Some((key, len))
                    }
                    Some(_) => {
                        self.out.push(FromPage::Action { nav, ask: Ask::Notice("Download refused: too many files waiting to be saved".into()), user });
                        return;
                    }
                    None => None,
                };
                let foreign = crate::doc_facts::foreign_above(&by, &above);
                Ask::Download { url, name, mime, body, by, by_local, foreign }
            }
        };
        self.out.push(FromPage::Action { nav, ask, user });
    }

    /// What document `nav` says of the navigation to `url` it asks for: its link's or form's
    /// referrer choice and, for a new tab, the framed document that asked if one did.
    fn ask_facts(&mut self, nav: u64, url: &str, new_tab: bool) -> Option<crate::nav_by::AskFacts> {
        let lp = self.page.iter_mut().chain(self.incoming.iter_mut().map(|(lp, _)| lp)).find(|lp| lp.nav == nav)?;
        let opener = if new_tab { lp.page.take_frame_opener(url) } else { None };
        let choice = lp.page.take_nav_referrer(url);
        Some(crate::nav_by::AskFacts { url: url.to_string(), choice, opener })
    }

    /// Frame data for the window: a copy of what the page paints.
    pub(crate) fn send_frame(&mut self) {
        let Some(lp) = self.page.as_ref() else { return };
        let _t = invisium::draw::prof::span("host: copy the frame");
        self.frame_nav = lp.nav;
        let f = FrameData { nav: lp.nav, list: lp.page.display_list().clone(), glyphs: lp.page.glyphs().to_vec(), canvas: lp.page.canvas_color() };
        self.out.push(FromPage::Frame(Box::new(f)));
    }
}
