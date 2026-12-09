//! The host's work: scripts, fetches, network results, frames and uploads.

use crate::host::{Pending, PageHost};
use crate::loader::{self, NetEvent};
use crate::msg::FromPage;
use invisium::draw::ImageId;
use invisium::page::{decode_text, Page, PageAction};
use invisium::paint::PaintImage;
use std::time::{Duration, Instant};

/// How often the memory figures of the shown page are sent along.
const MEMORY_EVERY: Duration = Duration::from_secs(2);

impl PageHost {
    /// Start any fetches the tab's pages have asked for.
    pub(crate) fn pump(&mut self) {
        let (net, sink, tab) = (&self.env.net, &self.env.sink, self.env.tab);
        let mut new = Vec::new();
        for lp in self.incoming.iter_mut().map(|(lp, _)| lp).chain(self.page.iter_mut()) {
            new.extend(loader::fetch_subresources(net, sink, tab, lp.nav, &mut lp.page, lp.served_local));
        }
        self.outstanding += new.len() as u32;
        self.handles.extend(new);
    }

    /// The page with id `page` of navigation `nav`: the tab's document or one framed in it.
    fn page_in(&mut self, nav: u64, page: u32) -> Option<&mut Page> {
        if let Some((lp, _)) = self.incoming.as_mut().filter(|(lp, _)| lp.nav == nav) {
            return lp.page.page_by_id(page);
        }
        self.page.as_mut().filter(|lp| lp.nav == nav)?.page.page_by_id(page)
    }

    /// Let the pages run the script work that is due (scripts that arrived, timers), start the
    /// fetches they asked for and pass on what they asked the browser for. A background tab
    /// runs at most once a second unless `force` is set. Returns true if anything ran.
    pub(crate) fn run_scripts(&mut self, now: f64, force: bool, active: bool) -> bool {
        if !active && !force && now - self.last_script_run < 1000.0 {
            return false;
        }
        self.last_script_run = now;
        let mut ran = false;
        let mut asks = Vec::new();
        let mut console = Vec::new();
        for lp in self.incoming.iter_mut().map(|(lp, _)| lp).chain(self.page.iter_mut()) {
            for _ in 0..4 {
                if !lp.page.pump(now) {
                    break;
                }
                ran = true;
            }
            take_actions(&mut lp.page, lp.nav, &mut asks);
            console.extend(lp.page.take_console().into_iter().map(|m| m.text));
        }
        self.console(console);
        if ran {
            self.pump();
        }
        for (a, nav, replace) in asks {
            if let Some(explicit) = replace {
                self.out.push(FromPage::NavReplace { nav, explicit });
            }
            self.ask(a, nav, false);
        }
        ran
    }

    /// Hand the pages what their workers said (their handlers then run), then start the
    /// workers they asked for and carry their messages. Never waits for a worker.
    pub(crate) fn run_workers(&mut self) {
        let mut console = Vec::new();
        let mut any = false;
        for lp in self.incoming.iter_mut().map(|(lp, _)| lp).chain(self.page.iter_mut()) {
            let d = lp.workers.deliver(&mut lp.page);
            any |= d.any;
            console.extend(d.console.into_iter().map(|m| m.text));
        }
        self.console(console);
        if any {
            let now = self.now_ms();
            self.run_scripts(now, true, true);
        }
        for lp in self.incoming.iter_mut().map(|(lp, _)| lp).chain(self.page.iter_mut()) {
            lp.workers.sync(&mut lp.page, lp.served_local);
        }
    }

    fn console(&mut self, lines: Vec<String>) {
        if lines.is_empty() {
            return;
        }
        if self.env.print_console {
            for l in &lines {
                eprintln!("[js] {l}");
            }
        }
        self.out.push(FromPage::Console(lines));
    }

    /// The window wants a picture: run the shown page's animation frame, lay it out, paint it,
    /// and send the frame if it changed (or the window has none of this page yet).
    pub(crate) fn frame(&mut self, now: f64) {
        let viewport = self.viewport;
        let Some(lp) = self.page.as_mut() else { return };
        let (mut asks, mut console) = (Vec::new(), Vec::new());
        if lp.page.wants_frame() {
            lp.page.frame(now);
            take_actions(&mut lp.page, lp.nav, &mut asks);
            console.extend(lp.page.take_console().into_iter().map(|m| m.text));
        }
        lp.page.set_viewport(viewport.0, viewport.1);
        let mut changed = lp.page.update(&mut self.env.fonts.borrow_mut());
        changed |= self.uploads();
        if let Some(lp) = self.page.as_mut() {
            let stale = lp.page.take_stale_images();
            if !stale.is_empty() {
                self.out.push(FromPage::DropImages(stale));
            }
        }
        if changed || self.page.as_ref().is_some_and(|lp| lp.nav != self.frame_nav) {
            self.send_frame();
        }
        if self.memory_at.map_or(true, |t| t.elapsed() >= MEMORY_EVERY) {
            self.memory_at = Some(Instant::now());
            if let Some(lp) = self.page.as_ref() {
                self.out.push(FromPage::Memory(lp.page.memory()));
            }
        }
        self.console(console);
        // layout can reveal more resources (background images)
        self.pump();
        for (a, nav, replace) in asks {
            if let Some(explicit) = replace {
                self.out.push(FromPage::NavReplace { nav, explicit });
            }
            self.ask(a, nav, false);
        }
    }

    /// Hand the pictures of inline SVGs and changed 2D canvases to the window. Returns true if
    /// the page changed (an SVG that could not be drawn was given up).
    fn uploads(&mut self) -> bool {
        let scale = self.raster_scale;
        let Some(lp) = self.page.as_mut() else { return false };
        let nav = lp.nav;
        let mut ups: Vec<(u32, u32, f32, f32, u32, u32, Vec<u8>)> = Vec::new();
        let mut skipped = false;
        let pending = &self.pending_nodes;
        lp.page.for_each_page(&mut |p| {
            let pid = p.id();
            for (node, w, h) in p.svg_elements() {
                if pending.contains(&(pid, node)) {
                    continue;
                }
                let pw = ((w * scale).round() as u32).clamp(1, 2048);
                let ph = ((h * scale).round() as u32).clamp(1, 2048);
                match loader::rasterize_svg(&p.outer_html(node), pw, ph, p.color_of(node)) {
                    Some(rgba) => ups.push((pid, node, w, h, pw, ph, rgba)),
                    None => {
                        p.skip_svg(node);
                        skipped = true;
                    }
                }
            }
            for (node, w, h, px) in p.take_canvas_uploads() {
                ups.push((pid, node, w as f32, h as f32, w, h, px));
            }
        });
        for (page, node, w, h, pw, ph, rgba) in ups {
            let key = self.key();
            self.pending_nodes.insert((page, node));
            self.pending.insert(key, Pending::Node { nav, page, node, size: (w, h) });
            self.out.push(FromPage::Upload { key, width: pw, height: ph, rgba });
        }
        skipped
    }

    /// Uploads are on the GPU: give each image to the element or page that waits for it.
    pub(crate) fn image_ids(&mut self, ids: Vec<(u64, ImageId)>) {
        let mut unused = Vec::new();
        let mut images = false;
        for (key, id) in ids {
            match self.pending.remove(&key) {
                Some(Pending::Image { nav, page, url, size, own }) => match self.page_in(nav, page) {
                    Some(p) => {
                        if let Some((w, h, px)) = own {
                            p.image_pixels(&url, w, h, px);
                        }
                        p.image_ready(&url, PaintImage { id, width: size.0 as f32, height: size.1 as f32 });
                        images = true;
                    }
                    None => unused.push(id),
                },
                Some(Pending::Node { nav, page, node, size }) => {
                    self.pending_nodes.remove(&(page, node));
                    match self.page_in(nav, page) {
                        Some(p) => p.set_node_image(node, PaintImage { id, width: size.0, height: size.1 }),
                        None => unused.push(id),
                    }
                }
                None => unused.push(id),
            }
        }
        if !unused.is_empty() {
            self.out.push(FromPage::DropImages(unused));
        }
        if images {
            // their elements hear `load`
            let now = self.now_ms();
            self.run_scripts(now, true, true);
        }
        self.out.push(FromPage::Redraw);
    }

    fn done_one(&mut self) {
        self.outstanding = self.outstanding.saturating_sub(1);
    }

    /// Apply one network result to the page that asked for it (nothing if it is gone).
    pub(crate) fn net(&mut self, ev: NetEvent) {
        let now = self.now_ms();
        let mut blocked = false;
        match ev {
            // documents and downloads are the browser's
            NetEvent::Document { .. } | NetEvent::Download { .. } => return,
            // only a wake-up: what the workers said is handed over after every message
            NetEvent::Workers { .. } => return,
            NetEvent::Sheet { nav, page, req, result, .. } => {
                self.done_one();
                if let Some(p) = self.page_in(nav, page) {
                    match result {
                        Ok(resp) if resp.status < 400 => p.stylesheet_loaded_at(req, &decode_text(&resp.body, resp.charset.as_deref()), Some(resp.url.as_str())),
                        Ok(_) => p.resource_failed(req),
                        Err(e) => {
                            blocked = loader::is_blocked(&e);
                            p.resource_failed(req);
                        }
                    }
                }
                self.pump();
                if self.promote(false) {
                    self.out.push(FromPage::Redraw);
                }
            }
            NetEvent::Script { nav, page, req, result, .. } => {
                self.done_one();
                if let Some(p) = self.page_in(nav, page) {
                    match result {
                        Ok(resp) if resp.status < 400 => p.script_loaded(req, &decode_text(&resp.body, resp.charset.as_deref())),
                        Ok(_) => p.resource_failed(req),
                        Err(e) => {
                            blocked = loader::is_blocked(&e);
                            p.resource_failed(req);
                        }
                    }
                }
                self.run_scripts(now, true, true);
                self.promote(false);
            }
            NetEvent::Fetch { nav, page, id, result, .. } => {
                self.done_one();
                if let Some(p) = self.page_in(nav, page) {
                    p.fetch_done(id, loader::fetch_result(result));
                }
                self.run_scripts(now, true, true);
            }
            NetEvent::Socket { nav, page, id, event, .. } => {
                if let Some(p) = self.page_in(nav, page) {
                    p.socket_event(id, loader::socket_event(event));
                }
                self.run_scripts(now, true, true);
                // a handler may have opened another socket (a reconnect): start it now
                self.pump();
            }
            NetEvent::Font { nav, page, req, result, .. } => {
                self.done_one();
                let fonts = self.env.fonts.clone();
                if let Some(p) = self.page_in(nav, page) {
                    match result {
                        Ok(resp) if resp.status < 400 => {
                            p.font_loaded(req, &resp.body, &mut fonts.borrow_mut());
                        }
                        _ => p.resource_failed(req),
                    }
                }
            }
            NetEvent::Frame { nav, page, node, result, .. } => {
                self.done_one();
                if let Some(p) = self.page_in(nav, page) {
                    match result {
                        Ok(resp) => {
                            let html = loader::document_html(&resp);
                            // what the network stack said about this very response, nothing else
                            p.frame_loaded_as(node, resp.url.as_str(), &html, resp.served_local, loader::document_referrer_policy(&resp));
                        }
                        Err(e) => {
                            blocked = loader::is_blocked(&e);
                            p.frame_failed(node);
                        }
                    }
                }
                self.run_scripts(now, true, true);
                self.promote(false);
            }
            NetEvent::Image { nav, page, url, result, .. } => {
                // a page's own image (`blob:`) was only decoded: no request was counted for it
                if !loader::is_object_address(&url) {
                    self.done_one();
                }
                match result {
                    Ok(img) => {
                        if let Some(p) = self.page_in(nav, page) {
                            // the page keeps a copy of the pixels (how they were had decides
                            // whether its scripts may read them)
                            loader::keep_pixels(p, &url, &img);
                            let own = None;
                            let key = self.key();
                            self.pending.insert(key, Pending::Image { nav, page, url, size: (img.orig_w, img.orig_h), own });
                            self.out.push(FromPage::Upload { key, width: img.width, height: img.height, rgba: img.rgba });
                        }
                    }
                    Err(e) => {
                        blocked = loader::is_blocked(&e);
                        // its elements hear `error` (and a `blob:` image frees its slot)
                        if let Some(p) = self.page_in(nav, page) {
                            p.image_failed(&url);
                        }
                        self.run_scripts(now, true, true);
                    }
                }
            }
        }
        if blocked {
            self.out.push(FromPage::Blocked(1));
        }
    }
}

/// Take what a page asked for: the downloads it started (all of them, in order, a bounded
/// number) and then its latest other request, each with the navigation of the document that
/// asks (the window knows that document's address).
/// (With: whether the navigation replaces the document's entry, `Page::take_nav_replace`.)
fn take_actions(page: &mut Page, nav: u64, out: &mut Vec<(PageAction, u64, Option<bool>)>) {
    let mut last = None;
    for _ in 0..64 {
        let Some(a) = page.take_action() else { break };
        if matches!(a, PageAction::Download { .. }) {
            out.push((a, nav, None));
        } else {
            let replace = match &a {
                PageAction::Navigate { url, new_tab: false } | PageAction::Submit { url, .. } => page.take_nav_replace(url),
                _ => None,
            };
            last = Some((a, nav, replace));
        }
    }
    out.extend(last);
}
