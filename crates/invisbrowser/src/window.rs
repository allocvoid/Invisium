//! The window: winit events in, frames out. Draws only when something changed.

use crate::app::Browser;
use crate::loader::{NetEvent, Sink};
use invis_chrome::{Action, Chrome, ChromeState, CursorKind, Input, Key, Mods, MouseButton, Theme};
use invisium::draw::{DrawList, Glyph, Layer, Rect, Rgba, NO_RADII};
use crate::msg::{PageKey, Pointer, ToPage};
use invisium::page::{PointerButton, PointerKind};
use invisium_gfx::{GpuOptions, Renderer};
use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton as WButton, MouseScrollDelta, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key as WKey, NamedKey};
use winit::window::{CursorIcon, Window, WindowId};

pub enum UserEvent {
    Net(NetEvent),
    /// A page thread has news (see `Browser::poll_pages`).
    PageNews,
}

use crate::edit_keys::Clip;

/// The document's own scrollbars and the sideways glide (`impl App` there).
#[path = "scroll_drag.rs"]
pub(crate) mod scroll_drag;
/// The context menu in the window (`impl App` there).
#[path = "context_menu_window.rs"]
mod context_menu_window;
#[path = "status_line.rs"]
mod status_line;
/// Key events for the page (`impl App` there).
#[path = "window_dropdown.rs"]
mod window_dropdown;
#[path = "window_keys.rs"]
mod window_keys;
/// The page area and the viewport pages see (`impl App` there).
#[path = "window_viewport.rs"]
mod window_viewport;

/// The window's own glue (scrollbars, pointer routing, keys) run without a window.
#[cfg(test)]
#[path = "window_tests.rs"]
mod window_tests;

const BACKDROP: Rgba = Rgba::hex(0x0a0f1a);

/// Shortest time between two frames while something animates. Presenting waits for the display
/// anyway; this only keeps the loop from spinning when it does not (hidden window, no vsync).
const FRAME_GAP: Duration = Duration::from_millis(8);
/// The gap after a frame that drew nothing (nothing waited for the display): about 60 a second.
const IDLE_FRAME_GAP: Duration = Duration::from_millis(16);
/// How quickly a wheel or key scroll closes in on its target (time constant).
const SCROLL_EASE_MS: f32 = 55.0;

/// Counters printed once a second when `INVIS_LOOP_DEBUG` is set: what wakes the event loop
/// and where its time goes.
#[derive(Default)]
struct LoopStats {
    on: bool,
    since: Option<Instant>,
    wakes: u32,
    timer_wakes: u32,
    ticks: u32,
    tick_us: u64,
    frames: u32,
    frame_us: u64,
    user_events: u32,
    window_events: u32,
    /// about_to_wait outcomes: frames wanted, busy, page timer, idle
    branch: [u32; 4],
    timer_ms: u64,
}

impl LoopStats {
    fn report(&mut self, extra: &str) {
        if !self.on {
            return;
        }
        let now = Instant::now();
        let since = *self.since.get_or_insert(now);
        if now.duration_since(since) < Duration::from_secs(1) {
            return;
        }
        eprintln!(
            "[loop] wakes {} (timer {}) ticks {} ({} ms) frames {} ({} ms) user-events {} window-events {} wait[frames {} busy {} timer {} idle {}] next-timer {} ms {}",
            self.wakes,
            self.timer_wakes,
            self.ticks,
            self.tick_us / 1000,
            self.frames,
            self.frame_us / 1000,
            self.user_events,
            self.window_events,
            self.branch[0],
            self.branch[1],
            self.branch[2],
            self.branch[3],
            self.timer_ms,
            extra
        );
        if invisium::draw::prof::enabled() {
            // where the main thread's time went in this second (see `INVIS_PROFILE`)
            let lines: Vec<String> = invisium::draw::prof::report().lines().take(14).map(str::to_string).collect();
            eprintln!("{}", lines.join("
"));
        }
        *self = LoopStats { on: true, since: Some(now), ..LoopStats::default() };
    }
}

struct App {
    stats: LoopStats,
    browser: Browser,
    chrome: Chrome,
    state: ChromeState,
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    chrome_list: DrawList,
    chrome_glyphs: Vec<Glyph>,
    under: DrawList,
    over: DrawList,
    clip: Clip,
    mods: Mods,
    cursor: (f32, f32),
    /// The buttons that went down on the page and are still held (see `press_bit`), and the
    /// page they went down on.
    page_press: u8,
    /// (tab, navigation)
    page_press_id: u64,
    page_press_nav: u64,
    /// Where the page is drawn, in logical pixels.
    page_rect: Rect,
    last_click: (Instant, f32, f32, u8),
    /// Debugging aid (`INVIS_TEST_INPUT`): pointer input still to be played back.
    test_input: Vec<TestStep>,
    last_tick: Instant,
    /// When the last frame was started (frames are never started less than `FRAME_GAP` apart).
    last_frame: Instant,
    /// Something asked for a redraw since the last frame (as opposed to a frame that only
    /// exists because the page is animating, which is skipped if nothing changed).
    redraw_wanted: std::cell::Cell<bool>,
    /// The last frame drew something (presenting paces the loop; without it we pace ourselves).
    presented: bool,
    /// When the animation loop last asked for a frame (it asks at most once per gap, also
    /// when the system delivers no frame, as for a minimised window).
    last_request: Instant,
    /// The window is minimised or fully covered: pages get no frames (timers still run).
    hidden: bool,
    /// The pending redraw was asked for by the animation loop only (a redraw the system asks
    /// for, after the window was covered or restored, always draws).
    auto_frame: std::cell::Cell<bool>,
    /// Where a wheel or key scroll is heading: (tab, navigation, target y in page pixels).
    scroll_goal: Option<(u64, u64, f32)>,
    caret_elapsed: u32,
    caret_on: bool,
    shown_address: String,
    shown_tab: u64,
    start_url: Option<String>,
    quit: bool,
    /// `INVIS_WINDOW_SHOT="<ms> <path.png>"`: when to write what the window shows, and where.
    shot: Option<(Instant, std::path::PathBuf)>,
    exit_code: i32,
    /// A `UserEvent::PageNews` is on its way (page threads wake the loop once per batch).
    news_flag: Arc<std::sync::atomic::AtomicBool>,
    /// `take_shot` is bringing the picture up to date (nothing is presented meanwhile).
    shooting: bool,
    /// The document's scrollbars (drag, track click) and its sideways glide.
    doc_bars: scroll_drag::DocBars,
    /// Keys the page heard go down (`window_keys.rs`).
    page_keys: window_keys::PageKeys,
}

impl App {
    fn redraw_soon(&self) {
        self.redraw_wanted.set(true);
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    /// Ask for a frame only because the page is animating.
    fn next_animation_frame(&self) {
        self.auto_frame.set(true);
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn zoom(&self) -> f32 {
        self.browser.tabs.get(self.browser.active).map_or(1.0, |t| t.zoom)
    }

    /// Rebuild what the chrome shows from the browser state.
    fn sync(&mut self) {
        self.state = self.browser.chrome_state();
        if let Some(tab) = self.browser.tabs.get(self.browser.active) {
            if tab.id != self.shown_tab || tab.address() != self.shown_address {
                self.shown_tab = tab.id;
                self.shown_address = tab.address().to_string();
                let shown = if tab.address() == "invis://newtab" { "" } else { tab.address() };
                self.chrome.set_address(shown);
            }
            if let Some(w) = &self.window {
                w.set_title(&format!("{} - InvisBrowser", tab.title));
            }
        }
        self.redraw_soon();
    }

    fn page_point(&self, x: f32, y: f32) -> Option<(f32, f32)> {
        if self.page_rect.contains(x, y) {
            let z = self.zoom();
            Some(((x - self.page_rect.x) / z, (y - self.page_rect.y) / z))
        } else {
            None
        }
    }

    fn set_cursor(&self, kind: CursorKind) {
        if let Some(w) = &self.window {
            w.set_cursor(match kind {
                CursorKind::Pointer => CursorIcon::Pointer,
                CursorKind::Text => CursorIcon::Text,
                CursorKind::Default => CursorIcon::Default,
            });
        }
    }

    /// Give the chrome first refusal on an input event. Returns true if it took it.
    fn chrome_input(&mut self, input: Input) -> bool {
        let out = self.chrome.handle(&input, &self.state, &mut *self.browser.fonts.borrow_mut(), &mut self.clip);
        if let Some(c) = out.cursor {
            self.set_cursor(c);
        }
        let had_actions = !out.actions.is_empty();
        for a in out.actions {
            self.action(a);
        }
        self.keyboard_moved();
        if had_actions {
            self.sync();
        } else if out.redraw {
            self.redraw_soon();
        }
        out.consumed
    }

    fn action(&mut self, a: Action) {
        let active = self.browser.active;
        match a {
            Action::NewTab => {
                self.browser.active = self.browser.new_tab("invis://newtab");
                self.browser.tell_active();
                self.browser.front_changed();
                // an empty address field, not the last page's address (wincheck 9)
                self.chrome.focus_empty_address();
            }
            Action::CloseTab(id) => {
                if !self.browser.close_tab(id) {
                    self.quit = true;
                }
            }
            Action::SelectTab(id) => self.browser.select_tab(id),
            Action::MoveTab { .. } => {}
            Action::Navigate(text) => self.browser.navigate(active, &text, true, None),
            Action::Back => self.browser.back(active),
            Action::Forward => self.browser.forward(active),
            Action::Reload => self.browser.reload(active),
            Action::Stop => self.browser.stop(active),
            Action::Toggle(id) => {
                self.browser.settings.toggle(&id);
                self.browser.settings.save();
                self.browser.apply_settings();
            }
            Action::OpenInternal(name) => self.browser.navigate(active, &format!("invis://{name}"), true, None),
            Action::NewIdentity => self.browser.net.new_identity(),
            Action::ZoomIn | Action::ZoomOut | Action::ZoomReset => {
                if let Some(t) = self.browser.tabs.get_mut(active) {
                    t.zoom = match a {
                        Action::ZoomIn => (t.zoom + 0.1).min(3.0),
                        Action::ZoomOut => (t.zoom - 0.1).max(0.3),
                        _ => 1.0,
                    };
                }
            }
            Action::FocusPage => {}
            Action::ToggleBookmark => self.browser.toggle_bookmark(active),
            Action::Suggest(text) => {
                // from what the browser holds in memory: nothing is sent anywhere
                let found = self.browser.suggestions(&text);
                self.chrome.set_suggestions(&text, found);
            }
            a @ (Action::FindOpen | Action::FindQuery { .. } | Action::FindStep { .. } | Action::FindClose) => crate::find::action(&mut self.browser, a),
            Action::MenuPick(id) => self.menu_pick(id),
        }
    }

    /// Send a message to the visible tab's pages.
    fn to_active(&mut self, msg: ToPage) {
        if !self.keys_may_reach_page(&msg) {
            return;
        }
        let a = self.browser.active;
        self.browser.to_page(a, msg);
    }

    /// Act on what the pages said: the pointer's cursor and link, a wheel no frame took, a file
    /// dialog, pixels for the GPU, chrome state and pictures that changed.
    fn page_news(&mut self) {
        // web font faces no page holds any more get their ids back (`app_fonts.rs`)
        let renderer = &mut self.renderer;
        self.browser.font_upkeep(&mut || {
            if let Some(r) = renderer.as_mut() {
                r.trim();
            }
        });
        if let Some((cursor, link)) = self.browser.hover.take() {
            self.set_cursor(match cursor {
                Some(PointerKind::Pointer) => CursorKind::Pointer,
                Some(PointerKind::Text) => CursorKind::Text,
                _ => CursorKind::Default,
            });
            if link != self.browser.status {
                self.browser.status = link;
                self.browser.changed = true;
            }
        }
        if let Some(dy) = self.browser.wheel_left.take() {
            self.scroll_smoothly(dy);
        }
        if let Some(dx) = self.browser.wheel_left_x.take() {
            self.scroll_sideways(dx);
        }
        if let Some(text) = self.browser.copied.take() {
            invis_chrome::Clipboard::set(&mut self.clip, &text);
        }
        if let Some((tab, control, multiple, accept)) = self.browser.pick.take() {
            if self.browser.tabs.get(self.browser.active).is_some_and(|t| t.id == tab) {
                self.pick_files(control, multiple, &accept);
            }
        }
        if self.flush_uploads() {
            self.browser.redraw = true;
        }
        if self.browser.fresh_frame && !self.wants_frames() {
            // a page thread's new picture: show it now (while the page animates, the next
            // animation frame shows it and asks for the one after: one picture per frame, as
            // on the window's thread)
            self.browser.redraw = true;
        }
        if self.not_responding_shown() && !self.browser.active_not_responding() {
            self.browser.changed = true;
        }
        if crate::find::news(&mut self.browser, &mut self.chrome) {
            self.browser.redraw = true;
        }
        if self.menu_news() {
            self.browser.redraw = true;
        }
        if std::mem::take(&mut self.browser.changed) {
            self.sync();
        }
        if std::mem::take(&mut self.browser.redraw) {
            self.redraw_soon();
        }
    }

    /// The status area shows that the visible page does not answer.
    fn not_responding_shown(&self) -> bool {
        self.state.status.as_deref() == Some(crate::app_nav::NOT_RESPONDING_LINE)
    }

    /// The user asked to stop the page that does not answer (Escape, or a click on the line).
    fn stop_unresponsive(&mut self) -> bool {
        if !self.not_responding_shown() || !self.browser.active_not_responding() {
            return false;
        }
        let a = self.browser.active;
        self.browser.tabs[a].pages.stop_script();
        self.sync();
        true
    }

    /// (x, y) in the window is on the status line (the chrome draws it at the bottom left of
    /// the page area, 24 px high, at most 60 % of its width).
    fn on_status_line(&self, x: f32, y: f32) -> bool {
        let r = self.page_rect;
        x >= r.x && x <= r.x + r.w * 0.6 && y >= r.y + r.h - 24.0 && y <= r.y + r.h
    }

    /// Put the pixels pages handed over on the GPU and tell them the ids. True if any.
    fn flush_uploads(&mut self) -> bool {
        let mut any = false;
        for _ in 0..4 {
            let ups = std::mem::take(&mut self.browser.uploads);
            if ups.is_empty() {
                break;
            }
            any = true;
            let mut by_tab: Vec<(u64, Vec<(u64, invisium::draw::ImageId)>)> = Vec::new();
            for (tab, key, w, h, rgba) in ups {
                let id = self.renderer.as_mut().map_or(0, |r| r.create_image(w, h, &rgba));
                match by_tab.iter_mut().find(|t| t.0 == tab) {
                    Some(t) => t.1.push((key, id)),
                    None => by_tab.push((tab, vec![(key, id)])),
                }
            }
            for (tab, ids) in by_tab {
                self.browser.images_uploaded(tab, ids);
            }
        }
        any
    }

    /// The page asked for files (the user activated a file control): show the system dialog,
    /// read what was chosen and hand it to the page. Only files picked here ever reach a page.
    fn pick_files(&mut self, control: invisium::dom::NodeId, multiple: bool, accept: &str) {
        let owner = self.window.as_ref().map_or(0, |w| native_handle(w));
        let paths = crate::filedialog::pick_files(owner, multiple, accept);
        if paths.is_empty() {
            return;
        }
        let mut files = Vec::new();
        let mut total: u64 = 0;
        for path in paths {
            let Ok(meta) = std::fs::metadata(&path) else { continue };
            total += meta.len();
            if total > MAX_PICKED_BYTES {
                self.browser.status = Some("That selection is too large to load (limit 1 GB)".into());
                break;
            }
            let Ok(bytes) = std::fs::read(&path) else { continue };
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0.0, |d| d.as_millis() as f64);
            files.push(invisium::page::PickedFile { mime: mime_of(&name).to_string(), name, last_modified_ms: modified, bytes });
        }
        if files.is_empty() {
            return;
        }
        self.to_active(ToPage::Files { control, files });
        self.sync();
        self.redraw_soon();
    }

    /// Play back the steps of `INVIS_TEST_INPUT` that are due, through the same code a real
    /// mouse goes through. Returns when the next one is due.
    fn play_test_input(&mut self) -> Option<Instant> {
        while let Some(step) = self.test_input.first().cloned() {
            if Instant::now() < step.at {
                return Some(step.at);
            }
            self.test_input.remove(0);
            let z = self.zoom();
            let (x, y) = (self.page_rect.x + step.x * z, self.page_rect.y + step.y * z);
            match step.what {
                'm' => self.mouse_move(x, y),
                'd' => self.mouse_down(WButton::Left),
                'w' => self.wheel(step.x),
                'e' => self.key(&WKey::Named(NamedKey::Escape), None),
                'k' => self.play_keys(&step.keys),
                // a right click (`R`: with Shift held)
                'r' | 'R' => {
                    let saved = self.mods;
                    self.mods.shift = step.what == 'R';
                    self.mouse_down(WButton::Right);
                    self.mouse_up(MouseButton::Right);
                    self.mods = saved;
                }
                'n' => {
                    self.action(Action::NewTab);
                    self.sync();
                }
                'x' => {
                    // close the first tab, and say how long that took the window
                    let t = Instant::now();
                    if let Some(id) = self.browser.tabs.first().map(|t| t.id) {
                        self.action(Action::CloseTab(id));
                    }
                    eprintln!("[test] closing the first tab took {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
                    self.sync();
                }
                _ => self.mouse_up(MouseButton::Left),
            }
            if std::env::var_os("INVIS_TEST_QUIET").is_none() {
                let title = self.browser.tabs.get(self.browser.active).map_or(String::new(), |t| t.title.clone());
                let scroll = self.browser.tabs.get(self.browser.active).map(|t| t.state.scroll);
                eprintln!("[test] {} at page {},{} (viewport {:?}, scroll {scroll:?}, title {title:?})", step.what, step.x, step.y, self.browser.viewport);
            }
        }
        None
    }

    /// Scripted keys (`INVIS_TEST_INPUT` step `k`), through the same code real keys go through.
    fn play_keys(&mut self, keys: &[crate::edit_keys::KeyStep]) {
        use crate::edit_keys::KeyStep;
        for k in keys {
            let saved = self.mods;
            match k {
                KeyStep::Press { key, ctrl, shift } => {
                    self.mods = Mods { ctrl: *ctrl, shift: *shift, ..Mods::default() };
                    self.key(key, None);
                    self.page_key_up(key, None);
                }
                KeyStep::Text(t) => {
                    self.mods = Mods::default();
                    // one key per character, as typed
                    for c in t.chars() {
                        let s = c.to_string();
                        let k = WKey::Character(s.as_str().into());
                        self.key(&k, Some(&s));
                        self.page_key_up(&k, None);
                    }
                }
            }
            self.mods = saved;
        }
    }

    /// A press on the page ends without its release: the page it went to is no longer the one
    /// in front (another tab), or the window lost the pointer (another window took over).
    fn cancel_page_press(&mut self) {
        if std::mem::take(&mut self.page_press) == 0 {
            return;
        }
        // the tab whose page the press went to (its page may have changed since: the host
        // answers for the page it shows)
        if let Some(idx) = self.browser.index_of(self.page_press_id) {
            self.browser.to_page(idx, ToPage::Pointer(Pointer::ReleaseAll));
        }
    }

    /// True while a press on the page is going on and that page is still the one in front.
    fn page_pressed(&mut self) -> bool {
        if self.page_press == 0 {
            return false;
        }
        let front = self.browser.tabs.get(self.browser.active).map(|t| (t.id, t.state.nav));
        if front != Some((self.page_press_id, self.page_press_nav)) {
            self.cancel_page_press();
        }
        self.page_press != 0
    }

    /// The pointer is over the window but not over the page.
    fn page_left(&mut self) {
        self.to_active(ToPage::Pointer(Pointer::Leave));
    }

    fn send_mods(&mut self) {
        let m = self.mods;
        self.to_active(ToPage::Mods { ctrl: m.ctrl, shift: m.shift, alt: m.alt });
    }

    fn mouse_move(&mut self, x: f32, y: f32) {
        self.cursor = (x, y);
        if self.menu_pointer(x, y) {
            return;
        }
        // a drag on one of the document's scrollbars has the pointer
        if self.doc_bars.dragging() && self.doc_bar_move(x, y) {
            return;
        }
        // while a button that went down on the page is held, the page keeps the pointer
        let dragging = self.page_pressed();
        if !dragging && self.chrome_input(Input::MouseMove { x, y }) {
            self.doc_bar_unhover();
            if self.browser.status.take().is_some() {
                self.sync();
            }
            self.page_left();
            return;
        }
        // the pointer over one of the document's scrollbars (browser UI over it came first)
        if self.doc_bar_move(x, y) {
            return;
        }
        let point = match self.page_point(x, y) {
            None if dragging => {
                let z = self.zoom();
                Some(((x - self.page_rect.x) / z, (y - self.page_rect.y) / z))
            }
            p => p,
        };
        let Some((px, py)) = point else {
            self.set_cursor(CursorKind::Default);
            self.page_left();
            return;
        };
        self.send_mods();
        // the answer (cursor, link) comes back as news
        self.to_active(ToPage::Pointer(Pointer::Move { x: px, y: py }));
    }

    fn mouse_down(&mut self, button: WButton) {
        // an open context menu takes the press: the page hears nothing (no blur either)
        if self.menu_press(button) {
            return;
        }
        let (x, y) = self.cursor;
        let b = match button {
            WButton::Left => MouseButton::Left,
            WButton::Middle => MouseButton::Middle,
            WButton::Right => MouseButton::Right,
            WButton::Back => {
                let a = self.browser.active;
                self.browser.back(a);
                self.sync();
                return;
            }
            WButton::Forward => {
                let a = self.browser.active;
                self.browser.forward(a);
                self.sync();
                return;
            }
            _ => return,
        };
        // (a press on a document scrollbar that lost its release ends here)
        self.doc_bar_pressed(b);
        let now = Instant::now();
        let (t, lx, ly, n) = self.last_click;
        let clicks = if b == MouseButton::Left && now.duration_since(t) < Duration::from_millis(450) && (x - lx).abs() < 4.0 && (y - ly).abs() < 4.0 { (n % 3) + 1 } else { 1 };
        if b == MouseButton::Left {
            self.last_click = (now, x, y, clicks);
            if self.on_status_line(x, y) && self.stop_unresponsive() {
                return;
            }
        }
        if self.chrome_input(Input::MouseDown { x, y, button: b, clicks }) {
            self.to_active(ToPage::Key(PageKey::Blur));
            return;
        }
        if b == MouseButton::Left && self.doc_bar_down(x, y) {
            return;
        }
        // the page hears the button go down now; what a click does happens when it comes up
        let Some((px, py)) = self.page_point(x, y) else { return };
        let pb = page_button(b);
        self.page_pressed();
        let Some(front) = self.browser.tabs.get(self.browser.active).filter(|t| t.state.nav != 0).map(|t| (t.id, t.state.nav)) else { return };
        self.send_mods();
        if b == MouseButton::Left {
            self.to_active(ToPage::Clicks(clicks));
        }
        self.to_active(ToPage::Pointer(Pointer::Down { x: px, y: py, button: pb }));
        self.page_press |= press_bit(pb);
        (self.page_press_id, self.page_press_nav) = front;
        self.redraw_soon();
    }

    fn mouse_up(&mut self, b: MouseButton) {
        self.doc_bar_released(b);
        if b == MouseButton::Left && self.doc_bar_up() {
            return;
        }
        let (x, y) = self.cursor;
        self.chrome_input(Input::MouseUp { x, y, button: b });
        let pb = page_button(b);
        if !self.page_pressed() || self.page_press & press_bit(pb) == 0 {
            return;
        }
        self.page_press &= !press_bit(pb);
        let point = self.page_point(x, y);
        let ctrl = self.mods.ctrl;
        self.send_mods();
        match point {
            Some((px, py)) if pb == PointerButton::Secondary => self.right_release(px, py),
            Some((px, py)) => {
                self.caret_on = true;
                self.caret_elapsed = 0;
                self.to_active(ToPage::Pointer(Pointer::Up { x: px, y: py, button: pb, new_tab: ctrl }));
            }
            None => self.to_active(ToPage::Pointer(Pointer::UpOutside { button: pb })),
        }
        self.redraw_soon();
    }

    fn wheel(&mut self, dy_px: f32) {
        let (x, y) = self.cursor;
        if self.chrome_input(Input::Wheel { x, y, dy: dy_px }) {
            return;
        }
        let z = self.zoom();
        if let Some((px, py)) = self.page_point(x, y) {
            let free = self.browser.tabs.get(self.browser.active).is_some_and(|t| crate::scroll_plan::wheel_free(&t.state));
            if free {
                // nothing in the page can take or cancel it (`PageState::wheel_free`): the
                // document glides at once, also while the page is busy, and the page's
                // listeners hear of it afterwards
                self.scroll_smoothly(dy_px / z);
                self.to_active(ToPage::WheelSeen { x: px, y: py, dy: dy_px / z });
                return;
            }
            // frames and scroll containers under the pointer take what they can first (the
            // host answers what is left with `WheelLeft` and the news glides the document)
            self.to_active(ToPage::Wheel { x: px, y: py, dy: dy_px / z });
            return;
        }
        self.scroll_smoothly(dy_px / z);
    }

    /// Scroll the page by `dy` page pixels, gliding there over the next few frames. Returns
    /// false if the page cannot scroll that way.
    fn scroll_smoothly(&mut self, dy: f32) -> bool {
        let Some(tab) = self.browser.tabs.get(self.browser.active) else { return false };
        let key = (tab.id, tab.nav);
        if tab.state.nav == 0 {
            return false;
        }
        let sy = tab.state.scroll.1;
        let max = (tab.state.content.1 - tab.state.viewport.1).max(0.0);
        // further input adds to where the page is already heading
        let from = match self.scroll_goal {
            Some((t, n, goal)) if (t, n) == key => goal,
            _ => sy,
        };
        let goal = (from + dy).clamp(0.0, max);
        if (goal - sy).abs() < 0.5 {
            self.scroll_goal = None;
            return false;
        }
        self.scroll_goal = Some((key.0, key.1, goal));
        self.redraw_soon();
        true
    }

    /// Move a gliding scroll one frame along. `dt_ms` is the time since the previous frame.
    fn step_scroll(&mut self, dt_ms: f32) {
        let Some((t, n, goal)) = self.scroll_goal else { return };
        let active = self.browser.active;
        let Some(tab) = self.browser.tabs.get_mut(active).filter(|tab| (tab.id, tab.nav) == (t, n) && tab.state.nav != 0) else {
            self.scroll_goal = None;
            return;
        };
        let (sx, sy) = tab.state.scroll;
        let left = goal - sy;
        let k = 1.0 - (-dt_ms.clamp(1.0, 100.0) / SCROLL_EASE_MS).exp();
        let mut step = left * k;
        if step.abs() < 1.0 {
            step = left.signum() * left.abs().min(1.0);
        }
        let done = (left - step).abs() < 0.5;
        // the window paints the new position at once; the page's answer confirms (or clamps) it
        let max = (tab.state.content.1 - tab.state.viewport.1).max(0.0);
        let y = (if done { goal } else { sy + step }).clamp(0.0, max);
        let moved = (y - sy).abs() > 0.01;
        tab.state.scroll.1 = y;
        self.to_active(ToPage::ScrollTo { x: sx, y });
        if done || !moved {
            self.scroll_goal = None;
        }
    }

    fn key(&mut self, key: &WKey, text: Option<&str>) {
        if matches!(key, WKey::Named(NamedKey::Escape)) && self.stop_unresponsive() {
            return;
        }
        // an open context menu takes every key; the menu key and Shift+F10 open it
        if self.menu_key(key) {
            return;
        }
        let mapped = match key {
            WKey::Named(n) => match n {
                NamedKey::Enter => Some(Key::Enter),
                NamedKey::Escape => Some(Key::Escape),
                NamedKey::Backspace => Some(Key::Backspace),
                NamedKey::Delete => Some(Key::Delete),
                NamedKey::Tab => Some(Key::Tab),
                NamedKey::ArrowLeft => Some(Key::Left),
                NamedKey::ArrowRight => Some(Key::Right),
                NamedKey::ArrowUp => Some(Key::Up),
                NamedKey::ArrowDown => Some(Key::Down),
                NamedKey::Home => Some(Key::Home),
                NamedKey::End => Some(Key::End),
                NamedKey::PageUp => Some(Key::PageUp),
                NamedKey::PageDown => Some(Key::PageDown),
                NamedKey::F5 => Some(Key::F5),
                NamedKey::F6 => Some(Key::F6),
                NamedKey::F3 => Some(Key::F3),
                NamedKey::Insert => Some(Key::Insert),
                _ => None,
            },
            // character keys reach the chrome as shortcuts only when a modifier is held;
            // plain typing arrives as text below
            WKey::Character(s) if self.mods.ctrl || self.mods.alt => s.chars().next().map(|c| Key::Char(c.to_ascii_lowercase())),
            _ => None,
        };
        if let Some(k) = mapped.clone() {
            if self.chrome_input(Input::Key { key: k, mods: self.mods }) {
                return;
            }
        }
        let typing = !self.mods.ctrl && !self.mods.alt;
        let typed = text.filter(|t| typing && !t.is_empty() && !t.chars().any(|c| c.is_control()));
        if typed.is_some_and(|t| self.chrome_input(Input::Text(t.to_string()))) {
            return;
        }
        // the page hears every key the browser's controls did not take (`window_keys.rs`)
        self.page_key_down(key, text.filter(|_| typing));
        // nothing more for the page unless it has the keyboard (and see `to_active`)
        if !self.page_has_keyboard() {
            return;
        }
        if typing {
            if let Some(t) = typed {
                let has_focus = self.browser.tabs.get(self.browser.active).is_some_and(|t| t.state.text_focus);
                if has_focus {
                    self.caret_on = true;
                    self.caret_elapsed = 0;
                    self.to_active(ToPage::Text(t.to_string()));
                    return;
                }
            }
        }
        // keys the chrome did not want go to the page
        let Some(tab) = self.browser.tabs.get(self.browser.active).filter(|t| t.state.nav != 0) else { return };
        let text_focus = tab.state.text_focus;
        let selection = tab.state.selection;
        {
            // without a field: the keys that act on the page's selection (`edit_keys.rs`)
            let edit = crate::edit_keys::page_edit_for(key, self.mods.ctrl, self.mods.shift, self.mods.alt)
                .and_then(|e| if text_focus { Some(e) } else { crate::edit_keys::selection_edit(e, selection) });
            if let Some(edit) = edit {
                self.caret_on = true;
                self.caret_elapsed = 0;
                match edit {
                    crate::edit_keys::PageEdit::Key { key, ctrl, shift } => self.to_active(ToPage::EditKey { key, ctrl, shift }),
                    crate::edit_keys::PageEdit::Paste => {
                        // the page hears the clipboard only now, from the user's own key
                        if let Some(mut t) = invis_chrome::Clipboard::get(&mut self.clip).filter(|t| !t.is_empty()) {
                            // cut at once: no more than a page may take is passed on
                            crate::edit_keys::cut_to(&mut t, invisium::page::MAX_PASTE);
                            self.to_active(ToPage::Paste(t));
                        }
                    }
                }
                return;
            }
        }
        match mapped {
            Some(Key::Backspace) if text_focus => self.to_active(ToPage::Key(PageKey::Backspace)),
            Some(Key::Enter) if text_focus => self.to_active(ToPage::Key(PageKey::Enter)),
            // with or without a field that has the keyboard: the host decides (see `host.rs`)
            Some(Key::Escape) => self.to_active(ToPage::Key(PageKey::Escape)),
            Some(k) if !text_focus => {
                use invisium::page::ScrollKey as S;
                let key = match k {
                    Key::Down => Some(S::Down),
                    Key::Up => Some(S::Up),
                    Key::PageDown => Some(S::PageDown),
                    Key::PageUp => Some(S::PageUp),
                    Key::Home => Some(S::Home),
                    Key::End => Some(S::End),
                    Key::Left => Some(S::Left),
                    Key::Right => Some(S::Right),
                    _ => None,
                };
                if let Some(key) = key {
                    self.scroll_key(key);
                }
            }
            _ => {
                // space scrolls a page that is not being typed into
                if typing && !text_focus && text == Some(" ") {
                    self.scroll_key(if self.mods.shift { invisium::page::ScrollKey::PageUp } else { invisium::page::ScrollKey::PageDown });
                }
            }
        }
    }

    /// A key that scrolls. A scroll container inside the page that keys go to
    /// (`PageState::key_inner`) takes it first: the host answers what is left with
    /// `WheelLeft`. Otherwise the window moves the document itself at once, so a page busy
    /// in a long script still scrolls.
    pub(crate) fn scroll_key(&mut self, key: invisium::page::ScrollKey) {
        use crate::scroll_plan::{key_plan, KeyPlan};
        use invisium::page::ScrollKey as S;
        let Some(tab) = self.browser.tabs.get(self.browser.active) else { return };
        if matches!(key, S::Home | S::End) {
            self.scroll_goal = None;
        }
        let view_h = self.page_rect.h / self.zoom();
        match key_plan(&tab.state, key, view_h) {
            KeyPlan::Page => self.to_active(ToPage::KeyScroll(key)),
            KeyPlan::Glide(dy) => {
                self.scroll_smoothly(dy);
            }
            KeyPlan::Jump(y) => {
                // straight to the top or the end; the window paints it at once and the page
                // follows (`ScrollTo`)
                let active = self.browser.active;
                let Some(tab) = self.browser.tabs.get_mut(active) else { return };
                let x = tab.state.scroll.0;
                tab.state.scroll.1 = y;
                self.to_active(ToPage::ScrollTo { x, y });
                self.redraw_soon();
            }
            KeyPlan::Nothing => {}
            KeyPlan::GlideX(dx) => {
                self.scroll_sideways(dx);
            }
        }
    }

    fn tick(&mut self) {
        let now = Instant::now();
        self.stats.ticks += 1;
        self.tick_inner(now);
        self.stats.tick_us += now.elapsed().as_micros() as u64;
    }

    fn tick_inner(&mut self, now: Instant) {
        let dt = now.duration_since(self.last_tick).as_millis().min(1000) as u32;
        self.last_tick = now;
        if self.chrome.tick(dt, &self.state) {
            self.redraw_soon();
        }
        self.browser.tick();
        self.doc_bar_tick(now);
        self.caret_elapsed += dt;
        // a caret nobody can see does not blink (the page is not drawn for it)
        if self.caret_elapsed >= 530 && !self.out_of_sight() {
            self.caret_elapsed = 0;
            self.caret_on = !self.caret_on;
            let on = self.caret_on;
            if self.browser.tabs.get(self.browser.active).is_some_and(|t| t.state.text_focus) {
                self.to_active(ToPage::Caret(on));
            }
        }
        self.page_news();
        // the Tor indicator changes without any input while bootstrapping, and the
        // not-responding line comes and goes while a page is busy
        if self.browser.settings.uses_tor() || self.browser.active_busy() || self.not_responding_shown() {
            let s = self.browser.chrome_state();
            if s.tor != self.state.tor || s.status != self.state.status {
                self.sync();
            }
        }
    }

    /// Nothing of the window can be seen: it is minimised (which some systems only show as a
    /// window of no size) or fully covered. Pages get no frames then and their timers run at
    /// most once a second, as in other browsers.
    fn out_of_sight(&self) -> bool {
        let Some(w) = self.window.as_ref() else { return true };
        let size = w.inner_size();
        self.hidden || w.is_minimized() == Some(true) || size.width == 0 || size.height == 0
    }

    /// True if the next frame should follow this one without waiting for input.
    fn wants_frames(&self) -> bool {
        if self.out_of_sight() {
            return false;
        }
        self.scroll_goal.is_some() || self.browser.active_wants_frame() || self.doc_bars.wants_frames()
    }

    fn animating(&mut self) -> bool {
        let loading = self.browser.tabs.iter().any(|t| t.loading());
        // a blinking caret wakes the loop only while it can be seen
        let typing = !self.out_of_sight() && (self.chrome.address_focused() || self.browser.tabs.get(self.browser.active).is_some_and(|t| t.state.text_focus));
        let tor_boot = self.browser.settings.uses_tor() && self.state.tor != invis_chrome::TorIndicator::On;
        loading || typing || tor_boot
    }

    fn frame(&mut self) {
        let Some(window) = self.window.clone() else { return };
        // timers and loading go on while the page animates (the loop only comes here then)
        let started = Instant::now();
        let dt_ms = started.duration_since(self.last_frame).as_secs_f32() * 1000.0;
        self.last_frame = started;
        self.presented = false;
        if self.wants_frames() {
            self.tick();
        }
        let size = window.inner_size();
        if size.width == 0 || size.height == 0 || self.renderer.is_none() {
            return;
        }
        // only a frame the animation loop asked for may turn out to have nothing to draw
        let auto = self.auto_frame.replace(false);
        let mut changed = self.redraw_wanted.replace(false) || !auto;
        let scale = window.scale_factor() as f32;
        let (lw, lh) = (size.width as f32 / scale, size.height as f32 / scale);
        self.fit_page_area(lw, lh, scale);

        // this frame's share of a gliding scroll, then what the page itself has queued for it:
        // a new picture if anything changed (inline SVGs and canvases go to the GPU and come
        // back as images, which takes one more round)
        changed |= self.scroll_goal.is_some();
        changed |= self.step_scroll_x(dt_ms);
        self.step_scroll(dt_ms);
        // a page thread's picture that came in since the last frame is drawn now (`fresh_frame`)
        // while the page makes the next one: it answers later, never while the window waits
        self.browser.poll_pages();
        self.browser.frame_active();
        self.browser.poll_pages();
        if self.flush_uploads() {
            self.browser.frame_active();
        }
        changed |= std::mem::take(&mut self.browser.fresh_frame);
        self.page_news();

        // release textures of pages that went away (after the page let go of them)
        if let Some(r) = self.renderer.as_mut() {
            for id in self.browser.dropped_images.drain(..) {
                r.drop_image(id);
            }
        }

        // a frame that exists only because the page is animating, and in which nothing moved
        // (an idle animation-frame loop, an animation still in its delay), draws nothing
        if !changed && !self.redraw_wanted.get() {
            return;
        }
        self.redraw_wanted.set(false);
        if self.shooting {
            // (`take_shot` draws offscreen: presenting to a covered window can block)
            return;
        }
        self.presented = true;
        if let Err(e) = self.draw(None) {
            eprintln!("render: {e}");
        }
    }

    /// Draw the chrome and the visible page's latest picture: to the window, or (`png`) into
    /// an offscreen picture of the window's size written to that file.
    fn draw(&mut self, png: Option<&std::path::Path>) -> Result<(), String> {
        let Some(window) = self.window.clone() else { return Err("no window".into()) };
        let size = window.inner_size();
        let scale = window.scale_factor() as f32;
        let zoom = self.zoom();
        let active = self.browser.active;
        let (canvas, scroll) = match self.browser.tabs.get(active) {
            Some(t) => (t.frame.as_ref().map_or(Rgba::WHITE, |f| f.canvas), t.state.scroll),
            None => (Rgba::WHITE, (0.0, 0.0)),
        };

        self.chrome_list.clear();
        self.chrome_glyphs.clear();
        self.chrome.paint(&self.state, &mut *self.browser.fonts.borrow_mut(), &mut self.chrome_list, &mut self.chrome_glyphs);

        let pr = Rect::new(self.page_rect.x * scale, self.page_rect.y * scale, self.page_rect.w * scale, self.page_rect.h * scale);
        self.under.clear();
        self.under.rect(pr, canvas);
        self.over.clear();
        // the document's overlay scrollbars (`scroll_drag.rs`)
        self.paint_doc_bars(scale);
        let _ = NO_RADII;

        let full = Rect::new(0.0, 0.0, size.width as f32, size.height as f32);
        let no_glyphs: [Glyph; 0] = [];
        // (a picture of the page the tab no longer shows is never drawn)
        let page = self.browser.tabs.get(active).and_then(|t| t.frame.as_ref().filter(|f| f.nav == t.state.nav));
        let mut layers: Vec<Layer> = Vec::with_capacity(4);
        layers.push(Layer { list: &self.under, glyphs: &no_glyphs, viewport: full, scroll: (0.0, 0.0), scale: 1.0 });
        if let Some(f) = page {
            layers.push(Layer { list: &f.list, glyphs: &f.glyphs, viewport: pr, scroll, scale: scale * zoom });
        }
        layers.push(Layer { list: &self.over, glyphs: &no_glyphs, viewport: full, scroll: (0.0, 0.0), scale: 1.0 });
        layers.push(Layer { list: &self.chrome_list, glyphs: &self.chrome_glyphs, viewport: full, scroll: (0.0, 0.0), scale });
        let Some(r) = self.renderer.as_mut() else { return Err("no renderer".into()) };
        match png {
            Some(path) => r.render_to_png(&layers, &*self.browser.fonts.borrow(), BACKDROP, path),
            None => r.render(&layers, &*self.browser.fonts.borrow(), BACKDROP),
        }
    }

    /// `INVIS_WINDOW_SHOT`: bring the picture up to date, write what the window shows as a
    /// PNG, and end the program.
    fn take_shot(&mut self, el: &ActiveEventLoop) {
        let Some((_, path)) = self.shot.take() else { return };
        self.redraw_wanted.set(true);
        self.shooting = true;
        self.frame();
        self.exit_code = match self.draw(Some(&path)) {
            Ok(()) => {
                eprintln!("[shot] wrote {}", path.display());
                0
            }
            Err(e) => {
                eprintln!("[shot] failed: {e}");
                1
            }
        };
        el.exit();
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let (width, height) = start_size();
        let attrs = Window::default_attributes()
            .with_title("InvisBrowser")
            .with_inner_size(LogicalSize::new(width, height))
            .with_min_inner_size(LogicalSize::new(420.0, 320.0))
            .with_theme(Some(winit::window::Theme::Dark));
        let window = match el.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                eprintln!("could not create a window: {e}");
                el.exit();
                return;
            }
        };
        let size = window.inner_size();
        let opts = GpuOptions { low_power: self.browser.settings.low_power_gpu, vsync: true, max_atlas_size: 4096 };
        match pollster::block_on(Renderer::new(window.clone(), size.width.max(1), size.height.max(1), opts)) {
            Ok(r) => {
                self.browser.gpu_info = r.stats().adapter;
                // pages that run scripts draw their WebGL canvases with the renderer's device
                let dev = r.gl_device();
                for tab in &mut self.browser.tabs {
                    tab.pages.set_gl_device(dev.clone());
                }
                self.browser.gl_device = Some(dev);
                self.renderer = Some(r);
            }
            Err(e) => {
                eprintln!("could not start the GPU renderer: {e}");
                el.exit();
                return;
            }
        }
        // the first document starts with the real page area (`window_viewport.rs`)
        let scale = window.scale_factor() as f32;
        self.fit_page_area(size.width.max(1) as f32 / scale, size.height.max(1) as f32 / scale, scale);
        self.window = Some(window);
        self.shot = window_shot();
        // an address from outside never runs an internal page's action (`internal_guard.rs`)
        let start = self.start_url.take().map_or_else(|| "invis://newtab".into(), |u| crate::internal_guard::from_outside(&u));
        self.browser.active = self.browser.new_tab(&start);
        self.browser.tell_active();
        if start == "invis://newtab" {
            self.chrome.focus_address(true);
        }
        self.sync();
    }

    fn user_event(&mut self, _el: &ActiveEventLoop, event: UserEvent) {
        self.stats.user_events += 1;
        match event {
            UserEvent::Net(ev) => {
                self.browser.on_net(ev);
                // a result can unblock scripts or complete the load: let them run now, not at
                // the next timer
                self.browser.tick();
            }
            UserEvent::PageNews => {
                self.news_flag.store(false, std::sync::atomic::Ordering::SeqCst);
                self.browser.poll_pages();
            }
        }
        self.page_news();
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        self.stats.window_events += 1;
        let redraw_event = matches!(event, WindowEvent::RedrawRequested);
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized(size) => {
                if let Some(r) = self.renderer.as_mut() {
                    r.resize(size.width.max(1), size.height.max(1));
                }
                self.redraw_soon();
            }
            WindowEvent::ScaleFactorChanged { .. } => self.redraw_soon(),
            WindowEvent::RedrawRequested => {
                let t = Instant::now();
                self.frame();
                self.stats.frames += 1;
                self.stats.frame_us += t.elapsed().as_micros() as u64;
            }
            WindowEvent::Focused(f) => {
                if !f {
                    // another window took over: a press on the page ends here
                    self.cancel_page_press();
                    self.doc_bar_focus_lost();
                }
                self.chrome_input(Input::WindowFocus(f));
                self.redraw_soon();
            }
            WindowEvent::Occluded(covered) => {
                self.hidden = covered;
                if !covered {
                    self.redraw_soon();
                }
            }
            WindowEvent::ModifiersChanged(m) => {
                let s = m.state();
                self.mods = Mods { ctrl: s.control_key(), shift: s.shift_key(), alt: s.alt_key() };
                self.send_mods();
            }
            WindowEvent::CursorMoved { position, .. } => {
                let scale = self.window.as_ref().map_or(1.0, |w| w.scale_factor() as f32);
                self.mouse_move(position.x as f32 / scale, position.y as f32 / scale);
            }
            WindowEvent::CursorLeft { .. } => {
                self.chrome_input(Input::MouseLeave);
                self.doc_bar_left();
                // a page that holds the pointer for a press keeps it beyond the window's edge
                if !self.page_pressed() {
                    self.page_left();
                }
                if self.browser.status.take().is_some() {
                    self.sync();
                }
            }
            WindowEvent::MouseInput { state, button, .. } => match state {
                ElementState::Pressed => self.mouse_down(button),
                ElementState::Released => {
                    let b = match button {
                        WButton::Left => Some(MouseButton::Left),
                        WButton::Middle => Some(MouseButton::Middle),
                        WButton::Right => Some(MouseButton::Right),
                        _ => None,
                    };
                    if let Some(b) = b {
                        self.mouse_up(b);
                    }
                }
            },
            WindowEvent::MouseWheel { delta, .. } => {
                let scale = self.window.as_ref().map_or(1.0, |w| w.scale_factor() as f32);
                let (dx, dy) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (-x * 60.0, -y * 60.0),
                    MouseScrollDelta::PixelDelta(p) => (-(p.x as f32) / scale, -(p.y as f32) / scale),
                };
                // Shift turns a wheel that only goes up and down sideways
                let (dx, dy) = if self.mods.shift && dx == 0.0 { (dy, 0.0) } else { (dx, dy) };
                if !self.dropdown_wheel(dy) && !self.menu_wheel() {
                    self.wheel_xy(dx, dy);
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state == ElementState::Pressed {
                    let text = event.text.as_ref().map(|t| t.to_string());
                    self.page_keys.now = Some(window_keys::key_in(&event));
                    self.key(&event.logical_key, text.as_deref());
                    self.page_keys.now = None;
                } else {
                    self.page_key_up(&event.logical_key, Some(window_keys::key_in(&event)));
                }
            }
            _ => {}
        }
        if !redraw_event {
            self.page_news();
        }
        if self.quit {
            el.exit();
        }
    }

    fn new_events(&mut self, _el: &ActiveEventLoop, cause: StartCause) {
        self.stats.wakes += 1;
        if matches!(cause, StartCause::ResumeTimeReached { .. }) {
            self.stats.timer_wakes += 1;
            self.tick();
            if self.wants_frames() {
                self.next_animation_frame();
            }
        }
    }

    fn exiting(&mut self, _el: &ActiveEventLoop) {
        // never waits for a script: they are stopped, and a thread that does not end soon is
        // left to end alone
        self.browser.shutdown_pages(Duration::from_millis(500));
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        // a minimised or covered window's front tab is throttled like a background tab
        let visible = self.window.is_some() && !self.out_of_sight();
        if visible != self.browser.window_visible {
            self.browser.window_visible = visible;
            self.browser.tell_active();
        }
        self.wait(el);
        // a window picture that is due wakes the loop in any case, and so does a busy page (its
        // not-responding line has to come up even though the page says nothing)
        let busy = (self.browser.active_busy() || self.not_responding_shown()).then(|| Instant::now() + Duration::from_millis(250));
        // WebGL work left over from this turn's budget is served in the next one, soon
        let gl = self.browser.gl_backlog().then(|| Instant::now() + Duration::from_millis(2));
        // a Shift+right-click's menu when the page does not answer in time (`context_menu.rs`)
        let menu = self.menu_due();
        // a notice whose time is up goes, a tooltip shows, even when nothing else happens
        // (`status_line.rs`)
        let notice = self.status_due();
        if let Some(due) = self.shot.as_ref().map(|s| s.0).into_iter().chain(busy).chain(gl).chain(menu).chain(notice).min() {
            match el.control_flow() {
                ControlFlow::WaitUntil(t) if t <= due => {}
                _ => el.set_control_flow(ControlFlow::WaitUntil(due)),
            }
        }
    }
}

impl App {
    fn wait(&mut self, el: &ActiveEventLoop) {
        // Sleep until input arrives unless something on screen is still changing.
        // A page timer also wakes the loop, but never more often than every 4 ms (once a
        // second while the window cannot be seen).
        let floor = if self.out_of_sight() { 1000 } else { 4 };
        let timer = self.browser.next_script_wake().map(|ms| ms.max(floor));
        if self.stats.on {
            self.stats.timer_ms = timer.unwrap_or(0);
            let branch = if self.wants_frames() {
                0
            } else if self.animating() {
                1
            } else if timer.is_some() {
                2
            } else {
                3
            };
            self.stats.branch[branch] += 1;
            let extra = format!("out-of-sight {} page-wants-frame {}", self.out_of_sight(), self.browser.active_wants_frame());
            self.stats.report(&extra);
        }
        if let Some(due) = self.shot.as_ref().map(|s| s.0) {
            if Instant::now() >= due {
                self.take_shot(el);
                return;
            }
        }
        if let Some(due) = self.play_test_input() {
            // a step of the test input is waiting: come back for it even if nothing else happens
            el.set_control_flow(ControlFlow::WaitUntil(due.min(Instant::now() + Duration::from_millis(50))));
            if !self.wants_frames() {
                return;
            }
        }
        if self.wants_frames() {
            // something on the page is moving: the next frame follows as soon as the gap allows
            // (a frame that drew waited for the display; one that did not is paced here)
            let gap = if self.presented { FRAME_GAP } else { IDLE_FRAME_GAP };
            let now = Instant::now();
            let next = self.last_frame.max(self.last_request) + gap;
            if now >= next {
                self.last_request = now;
                self.next_animation_frame();
                el.set_control_flow(ControlFlow::WaitUntil(now + gap));
            } else {
                el.set_control_flow(ControlFlow::WaitUntil(next));
            }
            return;
        }
        if self.animating() {
            let ms = timer.map_or(120, |t| t.min(120));
            el.set_control_flow(ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(ms)));
        } else if let Some(ms) = timer {
            el.set_control_flow(ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(ms)));
        } else {
            self.last_tick = Instant::now();
            el.set_control_flow(ControlFlow::Wait);
        }
    }
}

/// One step of scripted pointer input: at a time, move to a point of the page (`m`), or press
/// (`d`) or release (`u`) the primary button there, or keys (`k`, see `edit_keys.rs`), or a
/// right click there (`r`; `R` with Shift held).
#[derive(Clone)]
struct TestStep {
    at: Instant,
    what: char,
    x: f32,
    y: f32,
    keys: Vec<crate::edit_keys::KeyStep>,
}

/// Debugging aid: `INVIS_TEST_INPUT="2000 m 100 40; 2100 d; 2200 u; 3000 w 600"` plays pointer input back
/// through the window's own handlers, each step that many milliseconds after start (`k <keys>`
/// presses keys and types text, see `edit_keys.rs`; the clipboard is then in memory). Lets the
/// path from the mouse to the page be checked without a hand on the mouse.
fn test_steps(start: Instant) -> Vec<TestStep> {
    let Ok(text) = std::env::var("INVIS_TEST_INPUT") else { return Vec::new() };
    let mut out = Vec::new();
    let (mut x, mut y) = (0.0, 0.0);
    for step in text.split(';') {
        let mut parts = step.split_whitespace();
        let (Some(ms), Some(what)) = (parts.next().and_then(|v| v.parse::<u64>().ok()), parts.next().and_then(|v| v.chars().next())) else { continue };
        let at = start + Duration::from_millis(ms);
        if what == 'w' {
            // the wheel: scroll by that many pixels
            let dy = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0.0);
            out.push(TestStep { at, what, x: dy, y: 0.0, keys: Vec::new() });
            continue;
        }
        if what == 'k' {
            // keys: "3000 k ctrl+a t:new~text shift+left ctrl+c"
            let rest: Vec<&str> = parts.collect();
            out.push(TestStep { at, what, x, y, keys: crate::edit_keys::parse_keys(&rest.join(" ")) });
            continue;
        }
        if what == 'm' {
            x = parts.next().and_then(|v| v.parse().ok()).unwrap_or(x);
            y = parts.next().and_then(|v| v.parse().ok()).unwrap_or(y);
        }
        out.push(TestStep { at, what, x, y, keys: Vec::new() });
    }
    out
}

/// The window's size when it opens: 1280 x 820, or what `INVIS_WINDOW_SIZE="<width> <height>"`
/// says (a debugging aid, for checking a page at a size without a hand on the window's edge).
fn start_size() -> (f64, f64) {
    let asked = std::env::var("INVIS_WINDOW_SIZE").ok().and_then(|text| {
        let mut parts = text.split_whitespace().map(|v| v.parse::<f64>().ok());
        Some((parts.next()??, parts.next()??))
    });
    match asked {
        Some((w, h)) if (420.0..=8192.0).contains(&w) && (320.0..=8192.0).contains(&h) => (w, h),
        _ => (1280.0, 820.0),
    }
}

/// `INVIS_WINDOW_SHOT="<milliseconds> <path.png>"`: that long after the window opened, write
/// what it shows (chrome and page, at the window's size) as a PNG and exit with code 0.
fn window_shot() -> Option<(Instant, std::path::PathBuf)> {
    let text = std::env::var("INVIS_WINDOW_SHOT").ok()?;
    let (ms, path) = text.trim().split_once(char::is_whitespace)?;
    let ms: u64 = ms.trim().parse().ok()?;
    let path = path.trim();
    (!path.is_empty()).then(|| (Instant::now() + Duration::from_millis(ms), std::path::PathBuf::from(path)))
}

fn page_button(b: MouseButton) -> PointerButton {
    match b {
        MouseButton::Left => PointerButton::Primary,
        MouseButton::Middle => PointerButton::Middle,
        MouseButton::Right => PointerButton::Secondary,
    }
}

/// The bit of a button in `App::page_press`.
fn press_bit(b: PointerButton) -> u8 {
    match b {
        PointerButton::Primary => 1,
        PointerButton::Middle => 2,
        PointerButton::Secondary => 4,
    }
}

pub fn run(start_url: Option<String>) -> i32 {
    let event_loop = match EventLoop::<UserEvent>::with_user_event().build() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("could not start the event loop: {e}");
            return 1;
        }
    };
    let proxy = event_loop.create_proxy();
    let sink: Sink = Arc::new(move |ev| {
        let _ = proxy.send_event(UserEvent::Net(ev));
    });
    let now = Instant::now();
    let mut browser = Browser::new(sink);
    // every tab's pages on a thread of their own, unless INVIS_PAGE_THREAD=0 (same-thread mode,
    // for comparison and as a fallback)
    let news_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    if std::env::var("INVIS_PAGE_THREAD").map_or(true, |v| v.trim() != "0") {
        let proxy = event_loop.create_proxy();
        let flag = news_flag.clone();
        browser.page_wake = Some(Arc::new(move || {
            if !flag.swap(true, std::sync::atomic::Ordering::SeqCst) {
                let _ = proxy.send_event(UserEvent::PageNews);
            }
        }));
    }
    let mut app = App {
        stats: LoopStats { on: std::env::var_os("INVIS_LOOP_DEBUG").is_some(), ..LoopStats::default() },
        browser,
        chrome: Chrome::new(Theme::invis()),
        state: ChromeState::default(),
        window: None,
        renderer: None,
        chrome_list: DrawList::new(),
        chrome_glyphs: Vec::new(),
        under: DrawList::new(),
        over: DrawList::new(),
        clip: Clip::for_window(),
        mods: Mods::default(),
        cursor: (0.0, 0.0),
        page_press: 0,
        page_press_id: 0,
        page_press_nav: 0,
        page_rect: Rect::ZERO,
        last_click: (now, 0.0, 0.0, 0),
        test_input: test_steps(now),
        last_tick: now,
        last_frame: now,
        redraw_wanted: std::cell::Cell::new(true),
        presented: false,
        auto_frame: std::cell::Cell::new(false),
        last_request: now,
        hidden: false,
        scroll_goal: None,
        caret_elapsed: 0,
        caret_on: true,
        shown_address: String::new(),
        shown_tab: 0,
        start_url,
        quit: false,
        shot: None,
        exit_code: 0,
        news_flag,
        shooting: false,
        doc_bars: scroll_drag::DocBars::default(),
        page_keys: window_keys::PageKeys::default(),
    };
    match event_loop.run_app(&mut app) {
        Ok(()) => app.exit_code,
        Err(e) => {
            eprintln!("event loop error: {e}");
            1
        }
    }
}

/// Most bytes one file selection may load into memory.
const MAX_PICKED_BYTES: u64 = 1 << 30;

/// The window's native handle for system dialogs (an HWND on Windows); 0 where there is none.
fn native_handle(w: &Window) -> isize {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match w.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

/// MIME type of a picked file, from its extension ("" if unknown, as browsers report it).
fn mime_of(name: &str) -> &'static str {
    let ext = name.rsplit_once('.').map(|p| p.1.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "avif" => "image/avif",
        "txt" | "log" => "text/plain",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "json" => "application/json",
        "xml" => "application/xml",
        "md" => "text/markdown",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "gz" => "application/gzip",
        "7z" => "application/x-7z-compressed",
        "rar" => "application/vnd.rar",
        "tar" => "application/x-tar",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "flac" => "audio/flac",
        "m4a" => "audio/mp4",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mov" => "video/quicktime",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "exe" => "application/x-msdownload",
        "wasm" => "application/wasm",
        _ => "",
    }
}
