//! `Page` and scripts: when scripts run, what they see, and what the page redoes afterwards.
//!
//! The document is parsed completely before any script runs, so scripts execute in document
//! order once their sources are available (`async` and script-inserted scripts run when they
//! arrive). `document.write` is therefore not supported. While a script runs, the engine holds
//! the document; when it returns, `apply_effects` picks up everything the script changed.

use super::{CookieAccess, FetchResult, ModuleEntry, Page, PageAction, PendingScript, ResKind, ScriptFetch};
use crate::atom::{a, Atom};
use crate::dom::{NodeId, NO_NODE};
use crate::script::{importmap, ConsoleLevel, ConsoleMessage, Effects, EventInit, ScriptEngine, INLINE_MODULE};

/// Scripts this engine runs: classic JavaScript. Modules are skipped (and `nomodule` fallbacks
/// run), as are data blocks such as JSON or templates.
fn is_classic(ty: Option<&str>) -> bool {
    let Some(t) = ty else { return true };
    let t = t.trim().to_ascii_lowercase();
    let t = t.split(';').next().unwrap_or("").trim();
    t.is_empty()
        || matches!(
            t,
            "text/javascript" | "application/javascript" | "text/ecmascript" | "application/ecmascript" | "application/x-javascript" | "text/jscript" | "text/x-javascript"
        )
}

impl Page {
    pub(super) fn discover_script(&mut self, n: NodeId, parser: bool) {
        if self.seen_scripts.contains(&n) {
            return;
        }
        if self.doc.attr(n, a::TYPE).map_or(false, |t| t.trim().eq_ignore_ascii_case("module")) {
            if parser || !self.script.as_ref().map_or(false, |e| e.state().borrow().inert_scripts.contains(&n)) {
                self.discover_module(n);
            }
            return;
        }
        if self.doc.attr(n, a::TYPE).map_or(false, |t| t.trim().eq_ignore_ascii_case("importmap")) {
            if parser || !self.script.as_ref().map_or(false, |e| e.state().borrow().inert_scripts.contains(&n)) {
                self.register_import_map(n);
            }
            return;
        }
        // modules are supported, so fallbacks meant for browsers without them stay off
        if !is_classic(self.doc.attr(n, a::TYPE)) || self.doc.attr(n, Atom::new("nomodule")).is_some() {
            return;
        }
        if !parser && self.script.as_ref().map_or(false, |e| e.state().borrow().inert_scripts.contains(&n)) {
            return;
        }
        let pending = match self.doc.attr(n, a::SRC).map(|s| s.to_string()) {
            Some(src) => {
                let Some(abs) = self.resolve(&src).filter(|_| !src.trim().is_empty()) else { return };
                let id = self.request_for(abs.clone(), ResKind::Script, n);
                PendingScript { node: n, url: abs, source: None, req: Some(id), failed: false, seq: 0, deferred: false }
            }
            None => {
                let text = self.doc.text_content(n);
                if text.trim().is_empty() {
                    return; // may still get a `src` or text later
                }
                PendingScript { node: n, url: self.url.clone(), source: Some(text), req: None, failed: false, seq: 0, deferred: false }
            }
        };
        let mut pending = pending;
        self.seen_scripts.insert(n);
        let external = pending.req.is_some();
        let is_async = external && self.doc.attr(n, Atom::new("async")).is_some();
        if parser {
            self.script_seq += 1;
            pending.seq = self.script_seq;
        }
        if parser && !is_async {
            pending.deferred = external && self.doc.attr(n, Atom::new("defer")).is_some();
            self.scripts.push_back(pending);
        } else {
            self.loose_scripts.push(pending);
        }
    }

    /// Run the parser-found scripts that are due, in the order a browser would: scripts that
    /// block the parser in document order, `defer` scripts after all of those, and an `async`
    /// script any time after the blocking scripts that precede it in the document (its tag
    /// would not have been seen before they ran; bundler runtimes rely on it).
    fn run_due_scripts(&mut self) -> bool {
        let mut ran = false;
        for _ in 0..64 {
            let at = match self.scripts.iter().position(|s| !s.deferred) {
                Some(i) => i,
                None if !self.scripts.is_empty() => 0,
                None => break,
            };
            if !(self.scripts[at].source.is_some() || self.scripts[at].failed) {
                break;
            }
            if let Some(s) = self.scripts.remove(at) {
                self.run_pending(s);
                ran = true;
            }
        }
        let mut i = 0;
        while i < self.loose_scripts.len() {
            let s = &self.loose_scripts[i];
            let arrived = s.source.is_some() || s.failed;
            let held = s.seq != 0 && self.scripts.iter().any(|b| !b.deferred && b.seq < s.seq);
            if arrived && !held {
                let s = self.loose_scripts.remove(i);
                self.run_pending(s);
                ran = true;
            } else {
                i += 1;
            }
        }
        ran
    }

    fn discover_module(&mut self, n: NodeId) {
        match self.doc.attr(n, a::SRC).map(|s| s.to_string()) {
            Some(src) => {
                let Some(abs) = self.resolve(&src).filter(|_| !src.trim().is_empty()) else { return };
                self.want_module(abs.clone());
                self.module_queue.push_back(ModuleEntry { key: abs, inline: None });
            }
            None => {
                let text = self.doc.text_content(n);
                if text.trim().is_empty() {
                    return;
                }
                self.module_seq += 1;
                let key = format!("{INLINE_MODULE}{}", self.module_seq);
                self.module_queue.push_back(ModuleEntry { key, inline: Some(text) });
            }
        }
        self.seen_scripts.insert(n);
    }

    /// A `<script type="importmap">`: its rules join the page's import map. The page is parsed
    /// before any script runs, so every map in the markup is in place before the first module
    /// specifier resolves; a map inserted later is merged as the current standard says (rules
    /// that would change a resolution already made are ignored, with a warning). An external
    /// map (`src`) is not allowed: the element gets an `error` event.
    fn register_import_map(&mut self, n: NodeId) {
        if self.doc.attr(n, a::SRC).is_some() {
            self.seen_scripts.insert(n);
            self.loose_scripts.push(PendingScript { node: n, url: self.url.clone(), source: None, req: None, failed: true, seq: 0, deferred: false });
            return;
        }
        let text = self.doc.text_content(n);
        if text.trim().is_empty() {
            return; // may still get its text
        }
        self.seen_scripts.insert(n);
        // a script could insert maps without end: past the cap they are refused unread
        self.import_map.maps = self.import_map.maps.saturating_add(1);
        if self.import_map.maps > importmap::MAX_MAPS {
            if self.import_map.maps == importmap::MAX_MAPS + 1 {
                let text = format!("Uncaught TypeError: Import map ignored: a document may have at most {} import maps", importmap::MAX_MAPS);
                self.console.push(ConsoleMessage { level: ConsoleLevel::Error, text });
            }
            return;
        }
        let join = self.join.clone();
        let outcome = importmap::parse(&text, &self.base_url, &*join).and_then(|p| {
            let mut warnings = p.warnings;
            warnings.extend(self.import_map.merge(p.map)?);
            Ok(warnings)
        });
        match outcome {
            Ok(warnings) => {
                for text in warnings.into_iter().take(100) {
                    self.console.push(ConsoleMessage { level: ConsoleLevel::Warn, text });
                }
            }
            Err(e) => self.console.push(ConsoleMessage { level: ConsoleLevel::Error, text: format!("Uncaught TypeError: {e}") }),
        }
    }

    /// The module resolver: `spec` imported by the module or script at `referrer` (an inline
    /// module, an inline script and `eval` code resolve against the document's base URL).
    pub(crate) fn resolve_module(&mut self, spec: &str, referrer: &str) -> Option<String> {
        let own = referrer.is_empty() || referrer.starts_with(INLINE_MODULE) || referrer == self.url || !referrer.contains(':');
        let base = if own { self.base_url.clone() } else { referrer.to_string() };
        let join = self.join.clone();
        let url = self.import_map.resolve(spec, &base, &*join).ok()?;
        // Where a module may come from, checked on the final address (a map may name any
        // scheme): the web schemes, plus the document's own scheme for local (`file:`) and the
        // browser's own (`invis:`) pages, which is what resolving relative to them gave before
        // import maps. Everything else (`javascript:`, another local scheme) fails to resolve.
        let scheme = |u: &str| u.split(':').next().unwrap_or("").to_ascii_lowercase();
        let (to, doc) = (scheme(&url), scheme(&self.url));
        let allowed = matches!(to.as_str(), "http" | "https" | "blob" | "data") || (to == doc && matches!(doc.as_str(), "file" | "invis"));
        allowed.then_some(url)
    }

    /// Make sure the source of the module at `url` is on its way (once).
    fn want_module(&mut self, url: String) {
        if self.module_fetching.contains(&url) || self.module_failed.contains(&url) || self.script.as_ref().map_or(false, |e| e.has_module(&url)) {
            return;
        }
        let id = self.request(url.clone(), ResKind::Script);
        self.module_reqs.insert(id, url.clone());
        self.module_fetching.insert(url);
    }

    /// Register module sources that arrived, ask for what they import, and run the module
    /// scripts and dynamic imports whose whole graph is here. Returns true if anything ran.
    fn process_modules(&mut self) -> bool {
        let idle = self.module_queue.is_empty() && self.module_arrived.is_empty() && self.imports.is_empty();
        if idle && self.script.is_none() {
            return false;
        }
        let mut ran = false;
        for _ in 0..10_000 {
            let Some((url, source)) = self.module_arrived.pop() else { break };
            self.module_fetching.remove(&url);
            match source {
                Some(text) => {
                    for dep in self.script(|e| e.add_module(&url, &text)).unwrap_or_default() {
                        self.want_module(dep);
                    }
                }
                None => {
                    self.module_failed.insert(url);
                }
            }
        }
        for i in 0..self.module_queue.len() {
            if let Some(text) = self.module_queue[i].inline.take() {
                let key = self.module_queue[i].key.clone();
                let base = self.base_url.clone();
                let deps = self.script(|e| {
                    let deps = e.add_module(&key, &text);
                    e.set_module_meta_url(&key, &base);
                    deps
                });
                for dep in deps.unwrap_or_default() {
                    self.want_module(dep);
                }
            }
        }
        if self.script.is_some() {
            for (id, url) in self.script(|e| e.take_import_requests()).unwrap_or_default() {
                self.want_module(url.clone());
                self.imports.push((id, url));
            }
        }
        // a graph is complete when no module source is still on its way
        if !self.module_fetching.is_empty() {
            return ran;
        }
        if self.scripts.is_empty() {
            while let Some(entry) = self.module_queue.pop_front() {
                self.script(|e| e.run_module(&entry.key));
                ran = true;
                if !self.module_fetching.is_empty() {
                    break; // it asked for more (a dynamic import): later entries wait their turn
                }
            }
        }
        for (id, url) in std::mem::take(&mut self.imports) {
            let present = self.script.as_ref().map_or(false, |e| e.has_module(&url));
            let result = if present { Ok(()) } else { Err(format!("Failed to fetch dynamically imported module: {url}")) };
            self.script(|e| e.finish_import(id, result));
            ran = true;
        }
        ran
    }

    /// An external script (or module source) arrived.
    pub fn script_loaded(&mut self, id: u32, source: &str) {
        if let Some(url) = self.module_reqs.remove(&id) {
            self.module_arrived.push((url, Some(source.to_string())));
            return;
        }
        for s in self.scripts.iter_mut().chain(self.loose_scripts.iter_mut()) {
            if s.req == Some(id) {
                s.source = Some(source.to_string());
            }
        }
    }

    pub(super) fn script_failed(&mut self, id: u32) {
        if let Some(url) = self.module_reqs.remove(&id) {
            self.module_arrived.push((url, None));
            return;
        }
        for s in self.scripts.iter_mut().chain(self.loose_scripts.iter_mut()) {
            if s.req == Some(id) {
                s.failed = true;
            }
        }
    }

    /// Scripts that have been found but have not run yet.
    pub fn pending_scripts(&self) -> usize {
        self.scripts.len() + self.loose_scripts.len() + self.module_queue.len()
    }

    /// True once a script has run on this page (events are only dispatched to script then).
    pub fn has_script(&self) -> bool {
        self.script.is_some()
    }

    /// Run `f` with the script engine. For the duration the whole page lives in the script
    /// host (natives work on it directly and can redo its layout); `self` is a hollow stand-in
    /// that nothing touches. `None` if scripting is off or the engine could not start.
    pub(super) fn script<R>(&mut self, f: impl FnOnce(&mut ScriptEngine) -> R) -> Option<R> {
        if !self.cfg.scripting {
            return None;
        }
        let mut eng = match self.script.take() {
            Some(e) => e,
            None => {
                let mut e = Box::new(ScriptEngine::new(self.join.clone(), self.script_stack));
                if let Some(h) = &self.stop {
                    e.attach_stop(h);
                }
                e
            }
        };
        {
            let mut st = eng.state().borrow_mut();
            st.set_now(self.clock_ms);
            st.live_fetches = self.live_fetches.len();
            st.box_index = None;
            if st.cookie_access.is_none() {
                st.cookie_access.clone_from(&self.cookie_access);
            }
            std::mem::swap(self, &mut st.page);
        }
        eng.boot();
        let r = {
            let _t = crate::draw::prof::span("script (all of it)");
            if eng.usable() { Some(f(&mut eng)) } else { None }
        };
        let fx = {
            let mut st = eng.state().borrow_mut();
            std::mem::swap(self, &mut st.page);
            st.box_index = None;
            if self.console.len() < 5000 {
                self.console.append(&mut st.console);
            } else {
                st.console.clear();
            }
            std::mem::take(&mut st.fx)
        };
        self.script = Some(eng);
        self.apply_effects(fx);
        r
    }

    /// Dispatch an input event to script. Returns false if a listener cancelled it. Does nothing
    /// (and returns true) on pages where no script has run.
    pub(super) fn fire(&mut self, target: NodeId, kind: &str, init: EventInit) -> bool {
        if self.script.is_none() {
            return true;
        }
        let init = EventInit { mods: self.pointer.mods, ..init };
        self.script(|e| e.event(target, kind, init)).unwrap_or(true)
    }

    pub(super) fn resource_event(&mut self, node: NodeId, ok: bool) {
        self.script(|e| e.resource_done(node, ok));
    }

    /// The element an event at `node` targets (text nodes report their parent).
    pub(super) fn element_of(&self, node: NodeId) -> NodeId {
        if node != NO_NODE && !self.doc.is_element(node) {
            self.doc.parent(node)
        } else {
            node
        }
    }

    fn apply_effects(&mut self, fx: Effects) {
        self.dirty_style |= fx.dirty_style;
        self.dirty_layout |= fx.dirty_layout;
        self.dirty_paint |= fx.dirty_paint;
        let mut sheets = fx.sheets_changed;
        let mut title = false;
        // a root inside the subtree of one walked already was walked with it (the tree is the
        // same for all of them now): one walk each, not one per insertion (a script that nests
        // N elements one inside the other would cost N^2 here)
        let mut walked: std::collections::HashSet<NodeId> = std::collections::HashSet::new();
        for root in fx.inserted {
            if walked.contains(&root) {
                if !self.images.is_empty() {
                    self.svg_changed(root);
                }
                continue;
            }
            if !self.doc.is_connected(root) {
                continue;
            }
            if !self.images.is_empty() {
                self.svg_changed(root);
            }
            let nodes: Vec<NodeId> = std::iter::once(root).chain(self.doc.descendants(root)).collect();
            walked.extend(nodes.iter().copied());
            for n in nodes {
                match self.doc.tag(n) {
                    a::STYLE | a::LINK => sheets = true,
                    a::TITLE => title = true,
                    _ => {}
                }
                self.discover_node(n, false);
            }
        }
        for (n, name) in fx.attr_changed {
            if !self.images.is_empty() {
                self.svg_changed(n);
            }
            match (self.doc.tag(n), name) {
                (a::IMG, a::SRC | a::SRCSET) | (a::INPUT, a::SRC) => {
                    // what it showed goes; an address decoded before comes back at once
                    self.images.remove(&n);
                    self.image_sizes.remove(&n);
                    self.relayout_node(n);
                    self.discover_node(n, false);
                }
                (a::SCRIPT, a::SRC) => self.discover_node(n, false),
                // a frame given another address (or inline document) loads it
                (a::IFRAME, _) if name == a::SRC || name.as_str() == "srcdoc" => self.discover_node(n, false),
                // a referrer `<meta>` given another `content` (or made one) is read again
                (a::META, a::NAME | a::CONTENT) => self.discover_meta(n),
                (a::BASE, _) => {
                    if let Some(abs) = self.doc.attr(n, a::HREF).and_then(|h| (self.join)(&self.url, h)) {
                        self.base_url = abs;
                    }
                }
                _ => {}
            }
        }
        for n in fx.text_changed {
            if !self.images.is_empty() {
                self.svg_changed(n);
            }
            match self.doc.tag(n) {
                a::STYLE => sheets = true,
                a::TITLE => title = true,
                a::SCRIPT => self.discover_node(n, false),
                _ => {}
            }
        }
        if sheets {
            self.sync_sheets();
        }
        if title {
            self.retitle();
        }
        if let Some(url) = fx.url_changed {
            if self.base_url == self.url {
                self.base_url.clone_from(&url);
            }
            self.url = url;
        }
        if let Some(pos) = fx.scroll_to {
            if self.scroll != pos {
                let before = self.scroll;
                self.scroll = pos;
                self.clamp_scroll();
                if self.scroll != before {
                    self.after_scroll();
                }
                self.script_redraw = true;
            }
        }
        // `location.hash` from script: its target now (`page_history.rs`)
        if std::mem::take(&mut self.hist.frag_due) {
            self.go_to_fragment();
            self.script_redraw = true;
        }
        if let Some(n) = fx.focus {
            // the script-side focus() already told listeners
            if self.focus != n {
                self.focus = n;
                self.caret_on = true;
                self.dirty_paint = true;
                self.focus_value = if n != NO_NODE && self.is_text_control(n) { Some(self.current_value(n)) } else { None };
                if self.stylist.has_dynamic_rules() {
                    self.dirty_style = true;
                }
            }
        }
        for f in fx.fetches {
            self.live_fetches.insert(f.id);
            // the page answers `blob:` addresses itself, on its next `pump`, with what the
            // address named when script asked
            if super::blobs::is_blob(&f.url) {
                let found = self.blob.resolved.remove(&f.id).flatten();
                self.blob.fetches.push_back((f, found));
            } else {
                self.fetches.push(f);
            }
        }
        self.blob.resolved.clear();
        self.blob.pins.clear();
        for id in fx.fetch_aborts {
            if self.live_fetches.remove(&id) {
                self.fetches.retain(|f| f.id != id);
                self.blob.fetches.retain(|f| f.0.id != id);
                self.fetch_aborts.push(id);
            }
        }
        self.pending_downloads.extend(fx.downloads);
        // (which of these replace the document's entry: `HistState::replace_url`)
        let loading = !self.hist.load_over;
        if let Some(nav) = fx.navigate {
            self.hist.replace_url = (nav.replace || loading).then(|| (nav.url.clone(), nav.replace));
            self.pending_action = Some(PageAction::Navigate { url: nav.url, new_tab: false });
        }
        if fx.reload {
            self.hist.replace_url = Some((self.url.clone(), true));
            self.pending_action = Some(PageAction::Navigate { url: self.url.clone(), new_tab: false });
        }
        if let Some((form, submitter)) = fx.submit {
            let action = self.submit_now(form, submitter);
            if let PageAction::Submit { url, .. } = &action {
                self.hist.replace_url = loading.then(|| (url.clone(), false));
            }
            if action != PageAction::None {
                self.pending_action = Some(action);
            }
        }
        if let Some(control) = fx.pick_files {
            if self.doc.is_valid(control) {
                self.pending_action = Some(self.pick_action(control));
            }
        }
    }

    fn run_pending(&mut self, s: PendingScript) {
        if s.failed {
            // an `onerror` attribute is script too: it gets its event even if nothing ran yet
            if self.script.is_some() || self.doc.attr(s.node, Atom::new("onerror")).is_some() {
                self.resource_event(s.node, false);
            }
            return;
        }
        let Some(src) = s.source else { return };
        let external = s.req.is_some();
        self.script(|e| {
            e.run_script(&src, &s.url, s.node);
            if external {
                e.resource_done(s.node, true);
            }
        });
    }

    /// Advance script work: run scripts whose sources have arrived, timers that are due, and
    /// the document lifecycle events. `now_ms` is a monotonic clock in milliseconds. Returns
    /// true if anything ran (the page may then need `update`, and `take_action` may have work).
    pub fn pump(&mut self, now_ms: f64) -> bool {
        self.clock_ms = now_ms;
        // loads of `blob:` addresses asked for earlier complete now, as network loads would
        let served = self.serve_blobs();
        if !self.cfg.scripting {
            return served;
        }
        let mut ran = std::mem::take(&mut self.script_redraw) | served;
        // images that loaded or failed since: their `load` / `error`, as tasks
        ran |= self.dispatch_image_events();
        ran |= self.run_due_scripts();
        ran |= self.process_modules();
        ran |= self.pump_frames(now_ms);
        ran |= self.route_ports();
        if !self.boot_for_handler_attrs() {
            return ran;
        }
        if self.lifecycle == 0 && self.scripts.is_empty() && self.module_queue.is_empty() {
            self.lifecycle = 1;
            self.script(|e| e.ready("interactive"));
            ran = true;
        }
        if self.lifecycle == 1 && self.scripts.is_empty() && self.pending_stylesheets() == 0 {
            self.lifecycle = 2;
            self.script(|e| e.ready("complete"));
            self.hist.load_over = true;
            ran = true;
        }
        let due = self.script.as_ref().and_then(|e| e.next_timer()).map_or(false, |d| d <= now_ms);
        if due {
            ran |= self.script(|e| e.run_timers(now_ms)).unwrap_or(0) > 0;
        }
        if ran {
            ran |= self.present_canvases();
        }
        ran | std::mem::take(&mut self.script_redraw)
    }

    /// Requests started by script since the last call. Each must be answered with `fetch_done`.
    pub fn take_fetches(&mut self) -> Vec<ScriptFetch> {
        std::mem::take(&mut self.fetches)
    }

    /// Requests that script gave up on since the last call (the embedder may cancel them).
    pub fn take_fetch_aborts(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.fetch_aborts)
    }

    /// Script requests still waiting for `fetch_done`.
    pub fn pending_fetches(&self) -> usize {
        self.live_fetches.len()
    }

    /// The outcome of a script request. `None` means it failed for any reason: blocked by the
    /// cross-origin rules, by a protection, or by the network. Script cannot tell which.
    pub fn fetch_done(&mut self, id: u32, result: Option<FetchResult>) {
        if !self.live_fetches.remove(&id) {
            return; // aborted, or not ours
        }
        self.script(|e| e.fetch_done(id, result.as_ref()));
    }

    /// Give `document.cookie` access to the embedder's cookie jar. Without this, scripts see
    /// a jar that lives only in the page.
    pub fn set_cookie_access(&mut self, access: CookieAccess) {
        // the frames that exist already get them too (whether a document may use them is its
        // own origin's question: `n_cookie`)
        for f in self.frames.values_mut() {
            f.page.set_cookie_access(access.clone());
        }
        self.cookie_access = Some(access);
    }

    /// Run `source` as if the page had contained it. For diagnostics (`--eval` in screenshot
    /// mode): whatever it logs shows up in `take_console`.
    pub fn eval(&mut self, source: &str) {
        self.script(|e| e.run_script(source, "eval", NO_NODE));
    }

    /// When the next timer is due, on the clock passed to `pump`.
    pub fn next_timer_ms(&self) -> Option<f64> {
        let mut own = self.script.as_ref().and_then(|e| e.next_timer());
        // queued `blob:` loads are answered by the next `pump`: ask for one now
        if self.blob.work_pending() {
            own = Some(own.map_or(self.clock_ms, |t| t.min(self.clock_ms)));
        }
        // image outcomes to tell, now or once a held-back error is due
        if let Some(due) = self.image_events_due() {
            own = Some(own.map_or(due, |t| t.min(due)));
        }
        match (own, self.frames_next_timer()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Console output since the last call.
    pub fn take_console(&mut self) -> Vec<ConsoleMessage> {
        let mut out = std::mem::take(&mut self.console);
        for f in self.frames.values_mut() {
            out.extend(f.page.take_console());
        }
        out
    }

    /// A navigation or form submission that a script asked for.
    /// Downloads come first and in order, each its own call: call this until it returns
    /// `None` (a later navigation never drops a download the page started before it).
    pub fn take_action(&mut self) -> Option<PageAction> {
        self.take_pending()
    }

    pub(crate) fn take_pending(&mut self) -> Option<PageAction> {
        if !self.pending_downloads.is_empty() {
            return Some(self.pending_downloads.remove(0));
        }
        let a = self.pending_action.take()?;
        Some(self.outgoing(a))
    }
}
