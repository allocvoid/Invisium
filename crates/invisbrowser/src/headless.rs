//! Headless mode: load one page without a window and write a PNG.
//!
//!   invisbrowser --screenshot <url> <out.png> [--width N] [--height N] [--scale F]
//!                [--wait MS] [--full] [--scroll Y] [--dump] [--js] [--console]
//!
//! `--full` renders the whole document height (capped), `--dump` prints page statistics,
//! `--settle MS` is how long timers may keep running once the network is quiet (default 1500),
//! `--js` runs the page's scripts, `--console` prints what they log, `--eval <code>` runs
//! one more script after the page has loaded (for diagnosing a page; implies nothing else).
//! `--pointer "x,y d u d2 u w300 s400"` moves, clicks and turns the wheel, `--keys "t:text ctrl+shift+left ctrl+c"`
//! then presses keys in the focused field (see `edit_keys.rs`).

use crate::internal::{self, Info, Internal};
use crate::loader::{self, NetEvent, Sink};
use crate::settings::Settings;
use crate::workers::{WorkerPool, WorkerStops};
use invisium::draw::{DrawList, Layer, Rect, Rgba};
use invisium::page::{Page, PageConfig};
use invisium::text::FontSystem;
use invisium_gfx::{GpuOptions, Renderer};
use invisium_net::{NetService, Url};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub fn register_fonts(fonts: &mut FontSystem) {
    fonts.register_bundled("Geist", include_bytes!("../../invis-chrome/assets/fonts/geist-latin-var.woff2"));
    fonts.register_bundled("Geist Mono", include_bytes!("../../invis-chrome/assets/fonts/geist-mono-latin-var.woff2"));
}

fn arg_value<T: std::str::FromStr>(args: &[String], name: &str, default: T) -> T {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// Which navigation a network result belongs to.
fn event_nav(e: &NetEvent) -> u64 {
    match e {
        NetEvent::Document { nav, .. } | NetEvent::Sheet { nav, .. } | NetEvent::Script { nav, .. } | NetEvent::Fetch { nav, .. } | NetEvent::Image { nav, .. } | NetEvent::Font { nav, .. } | NetEvent::Frame { nav, .. } | NetEvent::Socket { nav, .. } | NetEvent::Download { nav, .. } | NetEvent::Workers { nav, .. } => *nav,
    }
}

/// May headless mode follow a navigation that the page at `from` asked for (`form`: a form
/// submission)? As the window: never to the browser's own pages, an object address or a
/// `data:` document (a `data:` document may reload its own address, not submit a form to it).
pub(crate) fn may_follow(from: &str, target: &str, form: bool) -> bool {
    !target.is_empty()
        && loader::page_may_open(from, target)
        && crate::page_target::page_may_go(from, target)
        && !loader::is_object_address(target)
        && !(loader::is_data_address(target) && (form || target != from))
}

/// What the response of a document said of it, for its page.
#[derive(Clone, Copy, Default)]
pub(crate) struct Served {
    /// `Response::served_local`.
    pub local: bool,
    /// Its `Referrer-Policy` header.
    pub policy: Option<invisium::page::ReferrerPolicy>,
}

/// Fetch the document at `url` (following internal redirects) and turn it into markup; `url`
/// is updated to where the document really came from. `Err` is the process exit code.
#[allow(clippy::too_many_arguments)]
pub(crate) fn load_document(
    net: &NetService,
    sink: &Sink,
    rx: &mpsc::Receiver<NetEvent>,
    settings: &mut Settings,
    url: &mut String,
    body: Option<loader::FormBody>,
    nav: u64,
    deadline: Instant,
    dump: bool,
    by: Option<(&str, bool)>,
) -> Result<(String, Served), i32> {
    let mut hops = 0;
    let mut body = body;
    loop {
        if url.starts_with("invis:") {
            match internal::handle(url, settings, &Info::default()) {
                Internal::Html(h) => return Ok((h, Served::default())),
                Internal::Redirect { url: u, .. } => {
                    *url = u;
                    hops += 1;
                    if hops > 5 {
                        eprintln!("internal redirect loop");
                        return Err(1);
                    }
                    continue;
                }
            }
        }
        let parsed = match Url::parse(url) {
            Ok(u) => u,
            Err(e) => {
                eprintln!("invalid address {url}: {e:?}");
                return Err(1);
            }
        };
        let _h = loader::fetch_document(net, sink, 1, nav, parsed, body.take(), by, false);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left) {
                Ok(NetEvent::Document { nav: n, result, .. }) if n == nav => match result {
                    Ok(resp) => {
                        *url = resp.url.as_str().to_string();
                        if dump {
                            eprintln!("document: {} {} ({} bytes, {:?})", resp.status, resp.mime, resp.body.len(), resp.via);
                        }
                        return Ok((loader::document_html(&resp), Served { local: resp.served_local, policy: loader::document_referrer_policy(&resp) }));
                    }
                    Err(e) => {
                        eprintln!("navigation failed: {e:?}");
                        return Ok((loader::error_html(&e, url), Served::default()));
                    }
                },
                Ok(_) => continue, // a result for a page that has been left
                Err(_) => {
                    eprintln!("timed out waiting for the document");
                    return Err(1);
                }
            }
        }
    }
}

pub fn run(args: &[String]) -> i32 {
    let (Some(url_arg), Some(out)) = (args.first(), args.get(1)) else {
        eprintln!("usage: invisbrowser --screenshot <url> <out.png> [--width N] [--height N] [--scale F] [--wait MS] [--full] [--scroll Y] [--dump] [--js] [--console]");
        return 2;
    };
    // headless mode never searches: what the address bar would send to the search engine
    // (a file path, words) is refused before anything touches the network
    let Some(address) = loader::address_of(url_arg) else {
        eprintln!("invisbrowser --screenshot: {url_arg:?} is not an address (give a URL such as https://example.com/ or a host such as example.com; nothing was searched)");
        return 2;
    };
    let width: u32 = arg_value(args, "--width", 1280);
    let height: u32 = arg_value(args, "--height", 800);
    let scale: f32 = arg_value(args, "--scale", 1.0);
    let wait_ms: u64 = arg_value(args, "--wait", 15_000);
    let scroll_y: f32 = arg_value(args, "--scroll", 0.0);
    let full = args.iter().any(|a| a == "--full");
    let dump = args.iter().any(|a| a == "--dump");
    let scripting = args.iter().any(|a| a == "--js");
    let show_console = args.iter().any(|a| a == "--console");
    let eval: Option<String> = args.iter().position(|a| a == "--eval").and_then(|i| args.get(i + 1)).cloned();
    // --patch-script FIND REPLACE: edit the page's scripts as they arrive (to add logging to
    // code that cannot be reached from outside)
    let patch: Option<(String, String)> = args
        .iter()
        .position(|a| a == "--patch-script")
        .and_then(|i| Some((args.get(i + 1)?.clone(), args.get(i + 2)?.clone())));
    // like --eval, but run before any --scroll (to set up logging for what scrolling causes)
    let pre: Option<String> = args.iter().position(|a| a == "--pre").and_then(|i| args.get(i + 1)).cloned();

    let mut settings = Settings::default();
    settings.letterbox = false;
    // for test pages served from this machine (`python -m http.server`): allow plain HTTP
    if args.iter().any(|a| a == "--http") {
        settings.https_only = false;
    }
    let net = Arc::new(NetService::new(settings.net_config()));
    let (tx, rx) = mpsc::channel::<NetEvent>();
    let sink: Sink = Arc::new(move |e| {
        let _ = tx.send(e);
    });
    // shared with the page: scripts can force layout
    let fonts = std::rc::Rc::new(std::cell::RefCell::new(FontSystem::new()));
    register_fonts(&mut fonts.borrow_mut());

    let started = Instant::now();
    let deadline = started + Duration::from_millis(wait_ms);
    let viewport = (width as f32, height as f32);
    let cfg = PageConfig { dark: false, load_images: settings.load_images, scripting };

    // ── the document ──
    let mut url = address;
    let mut nav: u64 = 1;
    let (html, served) = match load_document(&net, &sink, &rx, &mut settings, &mut url, None, nav, deadline, dump, None) {
        Ok(h) => h,
        Err(code) => return code,
    };
    let mut served_local = served.local;

    let mut page = Page::new(&url, &html, loader::url_join(), viewport, cfg.clone());
    page.set_header_referrer_policy(served.policy);
    page.set_fonts(fonts.clone());
    if scripting {
        page.set_cookie_access(loader::cookie_access(net.clone(), &url));
        page.set_script_stack(loader::SCRIPT_STACK);
    }
    let mut renderer = match pollster::block_on(Renderer::new_headless(
        (width as f32 * scale) as u32,
        (height as f32 * scale) as u32,
        GpuOptions { low_power: true, vsync: false, max_atlas_size: 4096 },
    )) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("no GPU renderer: {e}");
            return 1;
        }
    };
    if scripting {
        // WebGL canvases draw with the renderer's device
        page.set_gl_device(renderer.gl_device());
    }
    // the page's workers, on threads of their own; what they say wakes this loop
    let new_pool = |nav: u64| WorkerPool::new(net.clone(), crate::workers::sink_wake(&sink, 1, nav), WorkerStops::default());
    let mut workers = new_pool(nav);

    // ── subresources and scripts ──
    let mut handles = Vec::new();
    let mut counts = Counts::default();
    let mut console: Vec<invisium::script::ConsoleMessage> = Vec::new();
    // how long to keep running timers once the network is quiet (pages with intervals never settle)
    let mut settle_left = Duration::from_millis(arg_value(args, "--settle", 1500));
    let mut script_hops = 0;
    let now_ms = |t: Instant| t.duration_since(started).as_secs_f64() * 1000.0;
    loop {
        if scripting {
            let d = workers.deliver(&mut page);
            console.extend(d.console);
            for _ in 0..16 {
                if !page.pump(now_ms(Instant::now())) {
                    break;
                }
            }
            if page.wants_frame() {
                page.frame(now_ms(Instant::now()));
            }
            console.extend(page.take_console());
            workers.sync(&mut page, served_local);
            if let Some(action) = page.take_action() {
                let (target, body, form) = match action {
                    invisium::page::PageAction::Navigate { url, .. } => (url, None, false),
                    invisium::page::PageAction::Submit { url, body, content_type } => (url, body.map(|b| (b, content_type)), true),
                    invisium::page::PageAction::Download { url, .. } => {
                        // headless mode never writes downloads
                        eprintln!("page asked to download {url}; not saved in headless mode");
                        continue;
                    }
                    _ => (String::new(), None, false),
                };
                if script_hops >= 4 || !may_follow(&page.url, &target, form) {
                    eprintln!("script asked to navigate to {target}; not followed");
                } else {
                    // leave this page: results still in flight for it are ignored from here on
                    script_hops += 1;
                    nav += 1;
                    if dump {
                        eprintln!("script navigated to {target}");
                    }
                    url = target;
                    // (asked for by the page: sent as its navigation, see `loader::page_navigation`)
                    let by = Some((page.url.as_str(), served_local));
                    let (html, served) = match load_document(&net, &sink, &rx, &mut settings, &mut url, body, nav, deadline, dump, by) {
                        Ok(h) => h,
                        Err(code) => return code,
                    };
                    served_local = served.local;
                    // (the old page's workers stop with their pool)
                    workers = new_pool(nav);
                    handles.clear();
                    counts.outstanding = 0;
                    page = Page::new(&url, &html, loader::url_join(), viewport, cfg.clone());
                    page.set_header_referrer_policy(served.policy);
                    page.set_cookie_access(loader::cookie_access(net.clone(), &url));
                    page.set_fonts(fonts.clone());
                    page.set_script_stack(loader::SCRIPT_STACK);
                    page.set_gl_device(renderer.gl_device());
                    continue;
                }
            }
        }
        let new = loader::fetch_subresources(&net, &sink, 1, nav, &mut page, served_local);
        counts.outstanding += new.len();
        handles.extend(new);
        let mut wait = deadline.saturating_duration_since(Instant::now());
        if counts.outstanding == 0 {
            // layout may reveal more (background images); stop when it asks for nothing new
            page.update(&mut fonts.borrow_mut());
            let more = loader::fetch_subresources(&net, &sink, 1, nav, &mut page, served_local);
            // (images of the page's own bytes being decoded are no request, but still loading)
            if more.is_empty() && page.frames_loading() == 0 {
                // the network is quiet: give timers that are due soon a chance, then stop
                // a page that animates gets a frame every 16 ms, as it would on screen
                let frame_due = if page.wants_frame() { Some(now_ms(Instant::now()) + 16.0) } else { None };
                let next = match (page.next_timer_ms(), frame_due) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                };
                let due = next.map(|t| Duration::from_secs_f64((t - now_ms(Instant::now())).max(0.0) / 1000.0));
                match due {
                    Some(d) if d <= settle_left && d < wait => {
                        settle_left -= d;
                        std::thread::sleep(d);
                        continue;
                    }
                    // an open socket may still bring news: listen for it while settle time is left
                    // and so may a worker that is still running
                    _ if (page.sockets() > 0 || workers.live() > 0) && !settle_left.is_zero() && !wait.is_zero() => {
                        let step = settle_left.min(Duration::from_millis(50)).min(wait);
                        settle_left -= step;
                        wait = step;
                    }
                    _ => break,
                }
            }
            counts.outstanding += more.len();
            handles.extend(more);
        }
        if wait.is_zero() {
            eprintln!("timed out with {} resources still loading", counts.outstanding);
            break;
        }
        // wake for the next timer even if no network result arrives
        if let Some(t) = page.next_timer_ms() {
            let until = Duration::from_secs_f64((t - now_ms(Instant::now())).max(1.0) / 1000.0);
            wait = wait.min(until);
        }
        // and for the next frame, if the page is animating or has frame callbacks queued
        if scripting && page.wants_frame() {
            wait = wait.min(Duration::from_millis(16));
        }
        match rx.recv_timeout(wait) {
            Ok(ev) if event_nav(&ev) != nav => {} // belongs to a page that has been left
            Ok(ev) => counts.take(ev, &mut page, &mut |w, h, px| renderer.create_image(w, h, px), &fonts, &patch),
            Err(mpsc::RecvTimeoutError::Timeout) => {} // a timer is due, or the deadline passed (checked above)
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    // What follows (`--scroll`, `--pointer`) acts on the loaded page the way a user would. The
    // page keeps running meanwhile as it would on screen: its workers keep running and hear what
    // it posts, and what it fetches arrives (so the answer to a click can come back).
    let mut live = Live { workers, handles, counts, served_local, nav };
    let env = Env { net: &net, sink: &sink, rx: &rx, fonts: &fonts, patch: &patch, scripting, started };
    if let (true, Some(code)) = (scripting, pre.as_ref()) {
        page.update(&mut fonts.borrow_mut());
        page.eval(code);
        console.extend(page.take_console());
    }
    page.update(&mut fonts.borrow_mut());
    let (_, doc_h) = page.content_size();
    let mut out_h = height as f32;
    if full {
        out_h = doc_h.clamp(height as f32, 12_000.0);
        renderer.resize((width as f32 * scale) as u32, (out_h * scale) as u32);
        page.set_viewport(width as f32, out_h);
        page.update(&mut fonts.borrow_mut());
    } else if scroll_y > 0.0 {
        // look at another part of the page at the real viewport height (`--full` grows the
        // viewport, which inflates everything sized in viewport units)
        page.scroll_to(0.0, scroll_y);
        page.update(&mut fonts.borrow_mut());
        if scripting {
            // scroll listeners and the animations they start get a second to run
            let pause = Duration::from_millis(arg_value(args, "--after", 1000));
            live.run_for(pause, &mut page, &env, &mut |w, h, px| renderer.create_image(w, h, px), &mut console);
            page.update(&mut fonts.borrow_mut());
        }
    }
    if full || scroll_y > 0.0 {
        // `loading=lazy` images that came into view are asked for now: wait for them
        let limit = deadline.saturating_duration_since(Instant::now()).max(Duration::from_secs(3));
        live.settle_images(limit, &mut page, &env, &mut |w, h, px| renderer.create_image(w, h, px), &mut console);
    }
    // `--pointer "x,y x,y d x,y u w300"`: move the pointer along these points of the viewport,
    // with `d`/`u` for the primary button going down and up, `wN` for a pause of N ms, `sN`
    // for the wheel turning N pixels at the pointer and `hN` for it turning sideways (a drag on
    // a scroll box's bar: `x,y d x,y u`).
    // Frames run for 50 ms after every step, as they would while a user moves the mouse.
    if let Some(path) = args.iter().position(|a| a == "--pointer").and_then(|i| args.get(i + 1)) {
        let mut at = (0.0f32, 0.0f32);
        for step in path.split_whitespace() {
            let mut pause = 50;
            if step == "d" {
                page.press(at.0, at.1, invisium::page::PointerButton::Primary);
            } else if let Some(n) = step.strip_prefix('d').and_then(|n| n.parse::<u8>().ok()) {
                // `d2`, `d3`: the second or third press of a double or triple click
                page.set_click_count(n);
                page.press(at.0, at.1, invisium::page::PointerButton::Primary);
            } else if step == "u" {
                page.release(at.0, at.1, invisium::page::PointerButton::Primary, false);
            } else if let Some(ms) = step.strip_prefix('w').and_then(|n| n.parse::<u64>().ok()) {
                pause = ms;
            } else if let Some(dy) = step.strip_prefix('s').and_then(|n| n.parse::<f32>().ok()) {
                // `sN`: the wheel turns N pixels at the pointer (negative: up); the scroll
                // containers under it take what they can and the document the rest
                let (_, left) = page.wheel_at(at.0, at.1, 0.0, dy);
                if left != 0.0 {
                    page.scroll_by(0.0, left);
                }
                pause = 400;
            } else if let Some(dx) = step.strip_prefix('h').and_then(|n| n.parse::<f32>().ok()) {
                // `hN`: the wheel sideways (Shift+wheel, a touchpad) N pixels (negative: left)
                let (left, _) = page.wheel_at(at.0, at.1, dx, 0.0);
                if left != 0.0 {
                    page.scroll_by(left, 0.0);
                }
                pause = 400;
            } else if let Some((x, y)) = step.split_once(',') {
                at = (x.parse().unwrap_or(0.0), y.parse().unwrap_or(0.0));
                page.mouse_move(at.0, at.1);
            }
            live.run_for(Duration::from_millis(pause), &mut page, &env, &mut |w, h, px| renderer.create_image(w, h, px), &mut console);
        }
        page.update(&mut fonts.borrow_mut());
    }
    // `--keys "<keys>"` (the language of `edit_keys.rs`): keys and text for the field that has
    // the keyboard, after any --pointer steps; the clipboard is one in memory.
    if let Some(spec) = args.iter().position(|a| a == "--keys").and_then(|i| args.get(i + 1)) {
        let mut clip: Option<String> = None;
        crate::edit_keys::play_on_page(&mut page, spec, &mut clip, &mut |page| {
            live.run_for(Duration::from_millis(50), page, &env, &mut |w, h, px| renderer.create_image(w, h, px), &mut console);
        });
        console.extend(page.take_console());
        page.update(&mut fonts.borrow_mut());
        if let Some(c) = &clip {
            eprintln!("headless clipboard: {c:?}");
        }
    }
    // `--find "text"` (`find.rs`): the count and the current match, highlighted in the picture
    crate::find::headless(&mut page, args, &mut fonts.borrow_mut());
    // the workers stop now; their threads get a moment to end before the process does
    let counts = live.finish();
    // the diagnostic script sees the page as it will be drawn (after any scrolling)
    if let (true, Some(code)) = (scripting, eval.as_ref()) {
        page.update(&mut fonts.borrow_mut());
        page.eval(code);
        console.extend(page.take_console());
        page.update(&mut fonts.borrow_mut());
    }
    {
        let mut upload = |w: u32, h: u32, px: &[u8]| renderer.create_image(w, h, px);
        if loader::rasterize_inline_svgs(&mut page, scale, &mut upload) {
            page.update(&mut fonts.borrow_mut());
        }
        if loader::upload_canvases(&mut page, &mut upload) {
            page.update(&mut fonts.borrow_mut());
        }
    }
    let empty = DrawList::new();
    let _ = &empty;
    let layer = Layer {
        list: page.display_list(),
        glyphs: page.glyphs(),
        viewport: Rect::new(0.0, 0.0, width as f32 * scale, out_h * scale),
        scroll: page.scroll(),
        scale,
    };
    let canvas: Rgba = page.canvas_color();
    if let Err(e) = renderer.render(&[layer], &*fonts.borrow(), canvas) {
        eprintln!("render failed: {e}");
        return 1;
    }
    if let Err(e) = renderer.save_png(std::path::Path::new(out)) {
        eprintln!("could not write {out}: {e}");
        return 1;
    }
    if invisium::draw::prof::enabled() {
        eprintln!("profile (main thread, whole run):
{}", invisium::draw::prof::report());
        let rows = page.take_script_profile();
        let total: f64 = rows.iter().map(|r| r.1).sum();
        eprintln!("script functions by their own time ({total:.0} ms sampled):");
        for (what, ms) in rows.iter().take(60) {
            eprintln!("  {ms:>8.1} ms  {what}");
        }
    }
    if dump {
        let m = page.memory();
        let g = renderer.stats();
        let n = net.stats();
        let c = &counts;
        eprintln!("title: {}", page.title);
        eprintln!("url: {url}");
        eprintln!("loaded in {} ms: {} stylesheets, {} images, {} scripts, {} script requests, {} blocked, {} failed", started.elapsed().as_millis(), c.sheets, c.images, c.scripts, c.fetches, c.blocked, c.failed);
        eprintln!("{}", image_line(&mut page));
        if let Some(why) = c.why.summary() {
            // (counts only; the addresses are listed with --console)
            eprintln!("failed or blocked: {why}");
        }
        eprintln!("document: {} nodes, {} boxes, {} unique styles, height {:.0}px", m.nodes, m.boxes, m.unique_styles, doc_h);
        eprintln!(
            "memory: dom {} KB, styles {} KB, layout {} KB, display list {} KB ({} items)",
            m.dom / 1024,
            m.styles / 1024,
            m.layout / 1024,
            m.display_list / 1024,
            page.display_list().items.len()
        );
        eprintln!(
            "gpu: {} | atlas {} KB ({} glyphs), images {} KB, {} instances in {} draw calls",
            g.adapter,
            g.atlas_bytes / 1024,
            g.atlas_glyphs,
            g.image_bytes / 1024,
            g.last_frame_instances,
            g.last_frame_draw_calls
        );
        eprintln!("network: {} requests, {} blocked, {} KB received", n.requests, n.blocked, n.bytes_received / 1024);
        eprintln!("web fonts: {} loaded, {} KB", c.web_fonts, fonts.borrow().web_font_bytes() / 1024);
        // (the text of same-origin linked sheets, kept so that `cssRules` can be read)
        let mut sheet_text = 0usize;
        page.for_each_page(&mut |p| sheet_text += p.script_sheet_text_bytes());
        eprintln!("sheet text kept for scripts: {} KB", sheet_text / 1024);
        let fs = FontSystem::face_stats();
        eprintln!(
            "font faces: {} in the process ({} web, {} dropped), web {} KB, files mapped {} KB",
            fs.faces,
            fs.web_faces,
            fs.dropped,
            fs.web_bytes / 1024,
            fs.mapped_bytes / 1024
        );
        // canvases with a context, in every document of the page, and what WebGL holds on the GPU
        let (mut canvases, mut canvas_bytes) = (0usize, 0usize);
        page.for_each_page(&mut |p| {
            let (n, b) = p.canvas_stats();
            canvases += n;
            canvas_bytes += b;
        });
        if canvases > 0 {
            let gl = renderer.gl_device().borrow().stats();
            eprintln!(
                "canvas: {canvases} with a context, {} KB on the CPU | WebGL: {} contexts, buffers {} KB, textures {} KB, {} programs, {} pipelines",
                canvas_bytes / 1024,
                gl.contexts,
                gl.buffer_bytes / 1024,
                gl.texture_bytes / 1024,
                gl.programs,
                gl.pipelines
            );
        }
        let (full, inc, full_ms, inc_ms) = invisium::style::pass_stats();
        eprintln!(
            "style passes: {full} full ({:.2} ms each), {inc} incremental ({:.3} ms each){}",
            full_ms / full.max(1) as f64,
            inc_ms / inc.max(1) as f64,
            if invisium::style::check_enabled() { ", each compared with a full pass (INVIS_STYLE_CHECK)" } else { "" }
        );
        let w = invisium::style::full_pass_reasons();
        eprintln!(
            "full style passes because: {} new or changed stylesheets / media, {} other document state, {} too many changes, {} unfollowable selector, {} change reaching everything, {} root font size",
            w[0], w[1], w[2], w[3], w[4], w[5]
        );
        if w[3] > 0 {
            eprintln!("unfollowable selector: {}", invisium::style::unfollowable_selector());
        }
        let (run, kept, run_ms) = invisium::layout::reuse::layout_stats();
        eprintln!(
            "layouts: {run} run ({:.2} ms each), {kept} skipped (nothing layout reads changed){}",
            run_ms / run.max(1) as f64,
            if invisium::layout::reuse::check_enabled() { ", each skip compared with a full layout (INVIS_LAYOUT_CHECK)" } else { "" }
        );
        {
            use invisium::layout::relayout::{full_reasons, partial_stats};
            let (part, part_ms, boxes, reused) = partial_stats();
            eprintln!(
                "layouts run: {} full, {part} partial ({:.2} ms each, {:.1}% of their boxes reused){}",
                run.saturating_sub(part),
                part_ms / part.max(1) as f64,
                reused as f64 * 100.0 / boxes.max(1) as f64,
                if invisium::layout::reuse::check_enabled() { ", each partial compared with a full layout" } else { "" }
            );
            let why: Vec<String> = full_reasons().iter().map(|(w, n)| format!("{n} {w}")).collect();
            eprintln!("full layouts because: {}", if why.is_empty() { "-".to_string() } else { why.join(", ") });
        }
        let r = invisium::layout::reuse::layout_reasons();
        eprintln!(
            "layouts because: {} first layout, {} viewport size, {} explicit request (image, font, canvas, script text, layout property animated), {} tree or text, {} attribute, {} style property, {} generated content / slots / shown or hidden{}",
            r[0],
            r[1],
            r[2],
            r[3],
            r[4],
            r[5],
            r[6],
            match invisium::layout::reuse::last_layout_cause() {
                "" => String::new(),
                c => format!(" (last property or attribute: {c})"),
            }
        );
        // what one fully invalidated frame costs
        let mut best = [f32::MAX; 3];
        for _ in 0..5 {
            page.invalidate();
            page.update(&mut fonts.borrow_mut());
            let t = page.pass_times();
            for i in 0..3 {
                best[i] = best[i].min(t[i]);
            }
        }
        eprintln!("frame cost: style {:.2} ms, layout {:.2} ms, paint {:.2} ms (best of 5 full passes)", best[0], best[1], best[2]);
        if scripting {
            let errors = console.iter().filter(|m| m.level == invisium::script::ConsoleLevel::Error).count();
            eprintln!(
                "script: heap {} KB, {} console messages ({errors} errors), {} scripts not run, {} forced layouts",
                m.script / 1024,
                console.len(),
                page.pending_scripts(),
                page.forced_layouts()
            );
        }
    }
    if show_console {
        for u in counts.why.urls() {
            eprintln!("[failed] {u}");
        }
        for m in &console {
            eprintln!("[js {:?}] {}", m.level, m.text);
        }
    }
    println!("wrote {out}");
    0
}

/// What the network brought, for the `--dump` statistics.
#[derive(Default)]
struct Counts {
    /// Requests asked for whose result has not come in.
    outstanding: usize,
    sheets: u32,
    images: u32,
    scripts: u32,
    fetches: u32,
    blocked: u32,
    failed: u32,
    web_fonts: u32,
    /// why requests failed (`--dump`; addresses with `--console`)
    why: crate::failures::Failures,
}

impl Counts {
    fn failed_status(&mut self, kind: &'static str, resp: &invisium_net::Response) {
        self.why.add(kind, format!("HTTP {}", resp.status), Some(resp.url.as_str()));
    }

    fn failure_of(&mut self, kind: &'static str, e: &invisium_net::NetError, url: Option<&str>) {
        self.why.add(kind, crate::failures::class_of(e), url);
        self.failure(e);
    }

    fn failure(&mut self, e: &invisium_net::NetError) {
        if loader::is_blocked(e) {
            self.blocked += 1;
        } else {
            self.failed += 1;
        }
    }

    /// Hand one network result of the current navigation to the document that asked for it.
    fn take(&mut self, ev: NetEvent, page: &mut Page, upload: &mut Upload, fonts: &FontsCell, patch: &Option<(String, String)>) {
        match ev {
            NetEvent::Sheet { page: pid, req, result, .. } => {
                let Some(page) = page.page_by_id(pid) else { return };
                self.outstanding = self.outstanding.saturating_sub(1);
                match result {
                    Ok(resp) if resp.status < 400 => {
                        self.sheets += 1;
                        // (the address it came from after redirects decides whether scripts may read it)
                        page.stylesheet_loaded_at(req, &invisium::page::decode_text(&resp.body, resp.charset.as_deref()), Some(resp.url.as_str()));
                    }
                    Ok(resp) => {
                        self.failed += 1;
                        self.failed_status("stylesheet", &resp);
                        page.resource_failed(req);
                    }
                    Err(e) => {
                        self.failure_of("stylesheet", &e, None);
                        page.resource_failed(req);
                    }
                }
            }
            NetEvent::Script { page: pid, req, result, .. } => {
                let Some(page) = page.page_by_id(pid) else { return };
                self.outstanding = self.outstanding.saturating_sub(1);
                match result {
                    Ok(resp) if resp.status < 400 => {
                        self.scripts += 1;
                        let mut source = invisium::page::decode_text(&resp.body, resp.charset.as_deref());
                        if let Some((find, with)) = patch {
                            if source.contains(find.as_str()) {
                                eprintln!("patched a script ({} bytes)", source.len());
                                source = source.replace(find.as_str(), with);
                            }
                        }
                        page.script_loaded(req, &source);
                    }
                    Ok(resp) => {
                        self.failed += 1;
                        self.failed_status("script", &resp);
                        page.resource_failed(req);
                    }
                    Err(e) => {
                        self.failure_of("script", &e, None);
                        page.resource_failed(req);
                    }
                }
            }
            NetEvent::Fetch { page: pid, id, mut result, .. } => {
                let Some(page) = page.page_by_id(pid) else { return };
                // --patch-script also reaches script text a page fetches and runs itself
                if let (Some((find, with)), Ok(resp)) = (patch, result.as_mut()) {
                    if let Ok(text) = std::str::from_utf8(&resp.body) {
                        if text.contains(find.as_str()) {
                            eprintln!("patched a fetched text ({} bytes)", resp.body.len());
                            resp.body = text.replace(find.as_str(), with).into_bytes();
                        }
                    }
                }
                self.outstanding = self.outstanding.saturating_sub(1);
                if let Err(e) = &result {
                    self.failure_of("script request", e, None);
                } else {
                    self.fetches += 1;
                }
                page.fetch_done(id, loader::fetch_result(result));
            }
            NetEvent::Socket { page: pid, id, event, .. } => {
                let Some(page) = page.page_by_id(pid) else { return };
                page.socket_event(id, loader::socket_event(event));
            }
            NetEvent::Image { page: pid, url, result, .. } => {
                let Some(page) = page.page_by_id(pid) else { return };
                // a page's own image (`blob:`) was only decoded: no request was counted for it
                if !loader::is_object_address(&url) {
                    self.outstanding = self.outstanding.saturating_sub(1);
                }
                match result {
                    Ok(img) => {
                        self.images += 1;
                        let id = upload(img.width, img.height, &img.rgba);
                        loader::image_arrived(page, &url, img, id);
                    }
                    Err(e) => {
                        self.failure_of("image", &e, Some(&url));
                        page.image_failed(&url);
                    }
                }
            }
            NetEvent::Font { page: pid, req, result, .. } => {
                let Some(page) = page.page_by_id(pid) else { return };
                self.outstanding = self.outstanding.saturating_sub(1);
                match result {
                    Ok(resp) if resp.status < 400 => {
                        if page.font_loaded(req, &resp.body, &mut fonts.borrow_mut()) {
                            self.web_fonts += 1;
                        }
                    }
                    Ok(resp) => {
                        self.failed += 1;
                        self.failed_status("font", &resp);
                        page.resource_failed(req);
                    }
                    Err(e) => {
                        self.failure_of("font", &e, None);
                        page.resource_failed(req);
                    }
                }
            }
            NetEvent::Frame { page: pid, node, result, .. } => {
                self.outstanding = self.outstanding.saturating_sub(1);
                let Some(owner) = page.page_by_id(pid) else { return };
                match result {
                    Ok(resp) => {
                        let html = loader::document_html(&resp);
                        owner.frame_loaded_as(node, resp.url.as_str(), &html, resp.served_local, loader::document_referrer_policy(&resp));
                    }
                    Err(e) => {
                        self.failure_of("frame", &e, None);
                        owner.frame_failed(node);
                    }
                }
            }
            // not asked for here (see `load_document`): nothing is ever saved in screenshot mode
            NetEvent::Document { .. } | NetEvent::Download { .. } => {}
            // what the workers said is handed over by `WorkerPool::deliver`
            NetEvent::Workers { .. } => {}
        }
    }
}

/// The `--dump` line on images: how many loaded, how many still wait to come near the
/// viewport (`loading=lazy`), in the page and the documents framed in it.
fn image_line(page: &mut Page) -> String {
    let (mut loaded, mut waiting) = (0usize, 0usize);
    page.for_each_page(&mut |p| {
        let (l, w) = p.image_counts();
        loaded += l;
        waiting += w;
    });
    format!("images: {loaded} loaded, {waiting} deferred (loading=lazy, not near the viewport yet)")
}

type FontsCell = std::rc::Rc<std::cell::RefCell<FontSystem>>;
/// Puts an image's pixels on the GPU: (width, height, RGBA) -> its id.
type Upload<'a> = dyn FnMut(u32, u32, &[u8]) -> invisium::draw::ImageId + 'a;

/// What the page's event loop needs from the run and does not change.
struct Env<'a> {
    net: &'a NetService,
    sink: &'a Sink,
    rx: &'a mpsc::Receiver<NetEvent>,
    fonts: &'a FontsCell,
    patch: &'a Option<(String, String)>,
    scripting: bool,
    started: Instant,
}

/// The loaded page's connections to the outside, kept open while the run acts on the page.
struct Live {
    workers: WorkerPool,
    /// Requests in flight (dropping one cancels it).
    handles: Vec<invisium_net::RequestHandle>,
    counts: Counts,
    served_local: bool,
    nav: u64,
}

impl Live {
    /// Let the page run for `pause` as it would on screen: what its workers said, timers, a frame
    /// every 16 ms, its posts to workers, its new requests and the network results that are in.
    fn run_for(&mut self, pause: Duration, page: &mut Page, env: &Env, upload: &mut Upload, console: &mut Vec<invisium::script::ConsoleMessage>) {
        let until = Instant::now() + pause;
        let now_ms = |t: Instant| t.duration_since(env.started).as_secs_f64() * 1000.0;
        loop {
            if env.scripting {
                let d = self.workers.deliver(page);
                console.extend(d.console);
                for _ in 0..16 {
                    if !page.pump(now_ms(Instant::now())) {
                        break;
                    }
                }
                page.frame(now_ms(Instant::now()));
                console.extend(page.take_console());
                self.workers.sync(page, self.served_local);
                // the page is not left while the run acts on it
                if page.take_action().is_some() {
                    eprintln!("page asked to navigate or download; not followed while acting on it");
                }
            }
            let new = loader::fetch_subresources(env.net, env.sink, 1, self.nav, page, self.served_local);
            self.counts.outstanding += new.len();
            self.handles.extend(new);
            page.update(&mut env.fonts.borrow_mut());
            let left = until.saturating_duration_since(Instant::now());
            // wait for news for up to a frame, then take everything that is in
            let mut wait = left.min(Duration::from_millis(16));
            loop {
                match env.rx.recv_timeout(wait) {
                    Ok(ev) if event_nav(&ev) != self.nav => {}
                    Ok(ev) => self.counts.take(ev, page, upload, env.fonts, env.patch),
                    Err(_) => break,
                }
                wait = Duration::ZERO;
            }
            if left.is_zero() {
                break;
            }
        }
        console.extend(page.take_console());
    }

    /// Fetch what the page asks for now (`loading=lazy` images that came into view) and wait
    /// until nothing is in flight any more, at most `limit`.
    fn settle_images(&mut self, limit: Duration, page: &mut Page, env: &Env, upload: &mut Upload, console: &mut Vec<invisium::script::ConsoleMessage>) {
        let until = Instant::now() + limit;
        loop {
            page.update(&mut env.fonts.borrow_mut());
            let new = loader::fetch_subresources(env.net, env.sink, 1, self.nav, page, self.served_local);
            self.counts.outstanding += new.len();
            self.handles.extend(new);
            if self.counts.outstanding == 0 || Instant::now() >= until {
                break;
            }
            self.run_for(Duration::from_millis(50), page, env, upload, console);
        }
        page.update(&mut env.fonts.borrow_mut());
    }

    /// Stop the workers; their threads get a moment to end before the process does.
    fn finish(self) -> Counts {
        drop(self.handles);
        if self.workers.live() > 0 {
            eprintln!("{} worker(s) were still running when the run ended and were stopped (--settle <ms> waits longer)", self.workers.live());
        }
        drop(self.workers);
        let until = Instant::now() + Duration::from_millis(500);
        while crate::workers::LIVE_THREADS.load(std::sync::atomic::Ordering::SeqCst) > 0 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
        }
        self.counts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_no_address_is_refused_and_never_searched() {
        // refused before a network service exists: nothing can be sent anywhere
        for arg in [r"C:\My Pages\page one.html", "two words", "hello"] {
            assert_eq!(run(&[arg.to_string(), "out-never-written.png".to_string()]), 2, "{arg:?}");
        }
        assert!(!std::path::Path::new("out-never-written.png").exists());
    }

    // A page whose worker answers what a click posts, the way a game's engine answers a move.
    const PAGE: &str = r#"<!doctype html><title>start</title><body style="margin:0">
<div id="b" style="width:100px;height:100px"></div>
<script>
var src = 'onmessage = function (e) { postMessage("reply to " + e.data); };';
var w = new Worker(URL.createObjectURL(new Blob([src], { type: 'text/javascript' })));
w.onmessage = function (e) { document.title = e.data; };
document.getElementById('b').addEventListener('click', function () { document.title = 'posted'; w.postMessage('move'); });
</script></body>"#;

    #[test]
    fn a_click_after_loading_reaches_the_worker_and_its_answer_comes_back() {
        let net = Arc::new(NetService::new(Settings::default().net_config()));
        let (tx, rx) = mpsc::channel::<NetEvent>();
        let tx = std::sync::Mutex::new(tx);
        let sink: Sink = Arc::new(move |e| {
            let _ = tx.lock().unwrap_or_else(|e| e.into_inner()).send(e);
        });
        let fonts: FontsCell = std::rc::Rc::new(std::cell::RefCell::new(FontSystem::new()));
        let cfg = PageConfig { dark: false, load_images: false, scripting: true };
        let mut page = Page::new("https://example.test/", PAGE, loader::url_join(), (400.0, 300.0), cfg);
        page.set_fonts(fonts.clone());
        let workers = WorkerPool::new(net.clone(), crate::workers::sink_wake(&sink, 1, 1), WorkerStops::default());
        let mut live = Live { workers, handles: Vec::new(), counts: Counts::default(), served_local: false, nav: 1 };
        let patch = None;
        let env = Env { net: &net, sink: &sink, rx: &rx, fonts: &fonts, patch: &patch, scripting: true, started: Instant::now() };
        let mut upload = |_: u32, _: u32, _: &[u8]| 0;
        let mut console = Vec::new();
        // the page loads and starts its worker
        live.run_for(Duration::from_millis(200), &mut page, &env, &mut upload, &mut console);
        assert_eq!(page.title, "start", "console: {console:?}");
        // then the user clicks, and the run goes on as a user would wait
        page.mouse_move(50.0, 50.0);
        page.press(50.0, 50.0, invisium::page::PointerButton::Primary);
        page.release(50.0, 50.0, invisium::page::PointerButton::Primary, false);
        let until = Instant::now() + Duration::from_secs(10);
        while page.title != "reply to move" && Instant::now() < until {
            live.run_for(Duration::from_millis(20), &mut page, &env, &mut upload, &mut console);
        }
        assert_eq!(page.title, "reply to move", "console: {console:?}");
        live.finish();
    }

    #[test]
    fn lazy_images_are_counted_and_what_scrolling_brings_into_view_is_waited_for() {
        const PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
        let imgs: String = (0..40).map(|_| format!("<img loading=lazy src='{PNG}' style='display:block;width:100px;height:100px'>")).collect();
        let html = format!("<!doctype html><body style='margin:0'>{imgs}</body>");
        let net = Arc::new(NetService::new(Settings::default().net_config()));
        let (tx, rx) = mpsc::channel::<NetEvent>();
        let tx = std::sync::Mutex::new(tx);
        let sink: Sink = Arc::new(move |e| {
            let _ = tx.lock().unwrap_or_else(|e| e.into_inner()).send(e);
        });
        let fonts: FontsCell = std::rc::Rc::new(std::cell::RefCell::new(FontSystem::new()));
        let cfg = PageConfig { dark: false, load_images: true, scripting: true };
        let mut page = Page::new("https://example.test/", &html, loader::url_join(), (400.0, 300.0), cfg);
        page.set_fonts(fonts.clone());
        let workers = WorkerPool::new(net.clone(), crate::workers::sink_wake(&sink, 1, 1), WorkerStops::default());
        let mut live = Live { workers, handles: Vec::new(), counts: Counts::default(), served_local: false, nav: 1 };
        let patch = None;
        let env = Env { net: &net, sink: &sink, rx: &rx, fonts: &fonts, patch: &patch, scripting: true, started: Instant::now() };
        let mut upload = |_: u32, _: u32, _: &[u8]| 0;
        let mut console = Vec::new();
        live.settle_images(Duration::from_secs(10), &mut page, &env, &mut upload, &mut console);
        // a 300 px viewport and its margin (450 px): tops up to 750
        assert_eq!(image_line(&mut page), "images: 8 loaded, 32 deferred (loading=lazy, not near the viewport yet)");
        // `--scroll 2000`: 1550..2750 comes near, and is waited for before the picture
        page.scroll_to(0.0, 2000.0);
        live.settle_images(Duration::from_secs(10), &mut page, &env, &mut upload, &mut console);
        assert_eq!(image_line(&mut page), "images: 21 loaded, 19 deferred (loading=lazy, not near the viewport yet)");
        live.finish();
    }
}
