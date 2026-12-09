//! Glue between the network stack and pages: turning address-bar text into URLs, starting
//! fetches, and turning responses (or failures) into documents.

use invis_chrome::pages;
use invisium::page::{decode_text, CookieAccess, FetchResult, Page, PageSocket, ResKind, SocketEvent, UrlJoin};
use invisium_net::{BlockReason, BodyTarget, Credentials, FetchMode, Method, NetError, NetService, Request, RequestHandle, ResourceKind, Response, ResponseHead, Url, WsEvent, WsHandle, WsRequest};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::rc::Rc;
use std::sync::Arc;

/// Native stack page scripts may use. The main thread is linked with 32 MiB (see `build.rs`);
/// half of it is left for layout and painting, which recurse with the depth of the document.
pub const SCRIPT_STACK: usize = 16 << 20;

pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// Intrinsic size (before any downscaling).
    pub orig_w: u32,
    pub orig_h: u32,
    /// Where the response came from after redirects, if that is not the address asked for.
    pub final_url: Option<String>,
    /// It was asked for as a CORS request (`<img crossorigin>`) and the network stack let it
    /// through: the server allowed the page to read it.
    pub cors: bool,
}

pub enum NetEvent {
    Document { tab: u64, nav: u64, result: Result<Response, NetError> },
    // `page` in the events below is `Page::id` of the document that asked: the tab's own
    // or one framed in it.
    Sheet { tab: u64, nav: u64, page: u32, req: u32, result: Result<Response, NetError> },
    Script { tab: u64, nav: u64, page: u32, req: u32, result: Result<Response, NetError> },
    /// The answer to a request made by page script (`fetch`, `XMLHttpRequest`).
    Fetch { tab: u64, nav: u64, page: u32, id: u32, result: Result<Response, NetError> },
    Image { tab: u64, nav: u64, page: u32, url: String, result: Result<DecodedImage, NetError> },
    /// A web font file (`@font-face`).
    Font { tab: u64, nav: u64, page: u32, req: u32, result: Result<Response, NetError> },
    /// The document of the `<iframe>` element `node` of page `page`.
    Frame { tab: u64, nav: u64, page: u32, node: u32, result: Result<Response, NetError> },
    /// Something happened on WebSocket `id` of page `page`.
    Socket { tab: u64, nav: u64, page: u32, id: u32, event: WsEvent },
    /// The navigation `nav` of a tab turned out to be a file to keep: download `id`.
    Download { tab: u64, nav: u64, id: u64, update: DownloadUpdate },
    /// The workers of the tab's pages have said something (it waits in their pool: see
    /// `workers.rs`); only a wake-up.
    Workers { tab: u64, nav: u64 },
}

/// News about a download.
pub enum DownloadUpdate {
    /// The response is being written to `path`; `total` is its size if the server said.
    Started { name: String, path: PathBuf, total: Option<u64> },
    /// Bytes written so far.
    Progress(u64),
    /// The file is complete, or the transfer failed (the partial file is gone then).
    Finished(Result<(), NetError>),
    /// A download a page asked for never started (no file was created): why, for the user.
    Refused(String),
}

/// Where downloads go: the user's Downloads folder, if there is one. `INVIS_DOWNLOADS` names
/// another folder (for trying things out without touching the real one).
pub fn downloads_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("INVIS_DOWNLOADS").map(PathBuf::from) {
        return dir.is_dir().then_some(dir);
    }
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    let dir = PathBuf::from(home).join("Downloads");
    dir.is_dir().then_some(dir)
}

/// A path in `dir` for a file called `name` that does not exist yet: `name`, else
/// `stem (1).ext`, `stem (2).ext`, ... A name handed out once is not handed out again by this
/// process, so two downloads that start together do not pick the same one before either file
/// exists. (The network stack never overwrites; a name another program takes in the meantime
/// fails the download instead.)
fn unique_path(dir: &Path, name: &str) -> PathBuf {
    static GIVEN: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());
    let mut given = GIVEN.lock().unwrap_or_else(|e| e.into_inner());
    let free = |p: &PathBuf| !given.contains(p) && !p.exists();
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    let first = dir.join(name);
    let path = if free(&first) { first } else { (1..1000).map(|n| dir.join(format!("{stem} ({n}){ext}"))).find(|p| free(p)).unwrap_or(first) };
    given.push(path.clone());
    path
}

static NEXT_DOWNLOAD: AtomicU64 = AtomicU64::new(1);

/// The file name a page's download is saved under: the page's suggestion (`<a download>`)
/// made safe, else the last part of a network address, else "download" with an extension
/// that fits the type.
pub fn download_name(suggested: &str, url: &str, mime: &str) -> String {
    let own = safe_file_name(suggested);
    if !own.is_empty() {
        return own;
    }
    let low = url.trim_start().to_ascii_lowercase();
    if low.starts_with("http://") || low.starts_with("https://") {
        if let Ok(u) = Url::parse(url) {
            let last = u.path().rsplit('/').next().unwrap_or("");
            let name = safe_file_name(&String::from_utf8_lossy(&invisium_net::percent_decode(last)));
            if !name.is_empty() {
                return name;
            }
        }
    }
    let mime = mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let ext = match mime.as_str() {
        "text/plain" => ".txt",
        "text/html" => ".html",
        "text/css" => ".css",
        "text/csv" => ".csv",
        "text/javascript" | "application/javascript" => ".js",
        "application/json" => ".json",
        "application/pdf" => ".pdf",
        "application/zip" => ".zip",
        "image/png" => ".png",
        "image/jpeg" => ".jpg",
        "image/gif" => ".gif",
        "image/webp" => ".webp",
        "image/svg+xml" => ".svg",
        _ => "",
    };
    format!("download{ext}")
}

/// A single file name that is safe to create: no directory parts, no characters Windows
/// refuses, no invisible formatting characters, no device names, bounded length; "" if
/// nothing usable is left. The rules are the network stack's, the same ones it applies to
/// the names servers send.
pub fn safe_file_name(raw: &str) -> String {
    let last = raw.rsplit(['/', '\\']).next().unwrap_or("");
    invisium_net::sanitize_file_name(last)
}

/// The largest file a page may hand over from bytes it made itself.
pub const MAX_PAGE_FILE: u64 = 512 << 20;
/// Bytes of page-made files that may wait in memory to be written, all tabs together (each
/// tab has at most one in flight).
pub const MAX_PAGE_FILES_PENDING: u64 = 1 << 30;
/// The largest image of a page's own bytes (`blob:`) given to the decoder.
const MAX_LOCAL_IMAGE: usize = 64 << 20;

/// Extensions Windows runs (or opens as a program) when a file is opened.
const PROGRAM_EXTENSIONS: &[&str] = &[
    "exe", "scr", "com", "pif", "msi", "msp", "bat", "cmd", "ps1", "vbs", "vbe", "js", "jse", "wsf", "wsh", "hta", "lnk", "url", "cpl", "dll", "jar", "reg", "scf", "inf", "appx", "msix", "application",
    "gadget", "chm", "msc", "wsc", "sct", "vb", "ws", "shs", "ps1xml", "psm1", "psc1", "py", "pyw", "xll", "iso", "img", "vhd", "vhdx", "diagcab", "appinstaller", "appxbundle", "msixbundle",
    "mht", "library-ms", "search-ms", "settingcontent-ms", "docm", "xlsm", "pptm",
];

/// Is `name` a program or script by its extension (also with trailing dots or spaces)?
pub fn is_program_name(name: &str) -> bool {
    let t = name.trim_end_matches(['.', ' ']);
    t.rsplit_once('.').is_some_and(|(_, ext)| PROGRAM_EXTENSIONS.iter().any(|p| ext.eq_ignore_ascii_case(p)))
}

/// The name a file whose bytes a page made (`blob:` or `data:`) is saved under: a program or
/// script gets `.download` appended so that opening it does not run it. True if renamed.
pub fn defuse_page_file(name: String) -> (String, bool) {
    if is_program_name(&name) {
        (format!("{}.download", name.trim_end_matches(['.', ' '])), true)
    } else {
        (name, false)
    }
}

/// Mark a finished download as coming from the internet, as Windows expects of a browser:
/// opening it then warns or applies the internet's rules. Nothing else (no address) is
/// written, so no browsing history lands on disk. Errors are ignored (a disk without
/// alternate streams, for one). Called once per download, by the code that completed the
/// file, right after it did; a file that is no longer there is left alone (writing the
/// stream would make an empty one).
pub fn mark_from_internet(path: &Path) {
    #[cfg(windows)]
    {
        if !path.is_file() {
            return;
        }
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        let _ = std::fs::write(PathBuf::from(stream), b"[ZoneTransfer]\r\nZoneId=3\r\n");
    }
    #[cfg(not(windows))]
    let _ = path;
}

/// Write a page's download (`<a download>` of a `blob:` address) into `dir` under `name`, or
/// `name (1)` and so on if that is taken, and mark it as from the internet. Never overwrites
/// a file.
pub fn write_download(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    use std::io::Write;
    let path = unique_path(dir, name);
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&path)?;
    if let Err(e) = f.write_all(bytes).and_then(|_| f.flush()) {
        drop(f);
        let _ = std::fs::remove_file(&path);
        return Err(e);
    }
    drop(f);
    mark_from_internet(&path);
    Ok(path)
}

/// Save bytes a page handed over as a download, off the UI thread; the news arrives as
/// `NetEvent::Download` (tab 0: no tab's navigation ends because of it): `Started`,
/// `Progress`, `Finished` once the file exists, or `Refused` if it could not be written.
/// Returns the download's id, or `None` if there is no Downloads folder.
pub fn save_download(sink: &Sink, name: String, bytes: Vec<u8>) -> Option<u64> {
    save_download_made(sink, move || Ok((name, bytes)))
}

/// `save_download` for bytes that cost time to make (a `data:` address to decode): `make`
/// runs on the writing thread, never the window's; its `Err` is the refusal shown.
pub fn save_download_made(sink: &Sink, make: impl FnOnce() -> Result<(String, Vec<u8>), String> + Send + 'static) -> Option<u64> {
    let dir = downloads_dir()?;
    let sink = sink.clone();
    let id = NEXT_DOWNLOAD.fetch_add(1, Ordering::SeqCst);
    std::thread::spawn(move || {
        let (name, bytes) = match make() {
            Ok(made) => made,
            Err(why) => return sink(NetEvent::Download { tab: 0, nav: 0, id, update: DownloadUpdate::Refused(why) }),
        };
        let total = bytes.len() as u64;
        match write_download(&dir, &name, &bytes) {
            Ok(path) => {
                let name = path.file_name().map_or_else(|| name.clone(), |n| n.to_string_lossy().into_owned());
                sink(NetEvent::Download { tab: 0, nav: 0, id, update: DownloadUpdate::Started { name, path, total: Some(total) } });
                sink(NetEvent::Download { tab: 0, nav: 0, id, update: DownloadUpdate::Progress(total) });
                sink(NetEvent::Download { tab: 0, nav: 0, id, update: DownloadUpdate::Finished(Ok(())) });
            }
            Err(e) => sink(NetEvent::Download { tab: 0, nav: 0, id, update: DownloadUpdate::Refused(format!("Download of {name} failed: could not write the file ({e})")) }),
        }
    });
    Some(id)
}

/// The file a network download is written to, once the response says where; when the
/// transfer completes it is marked as from the internet there and then (`mark_from_internet`).
type FilePath = Arc<std::sync::Mutex<Option<PathBuf>>>;

fn mark_finished(file: &FilePath, ok: bool) {
    if ok {
        if let Some(p) = file.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            mark_from_internet(p);
        }
    }
}

/// Fetch `url` (a `data:` address, or one of the asking page's own origin) straight into a
/// file in the Downloads folder, whatever the response says it is, named `name` (already
/// safe; "" = the network stack's suggestion). `page_made`: the page wrote the bytes itself
/// (a `data:` address), so a program's name is defused and the size is bounded. Returns
/// the download's id and the request, or `None` if there is no Downloads folder. A failed or
/// refused request is no download: it is reported as `Refused`.
///
/// `asker` (`download_asker`): who asked, as for every other request of a page; `None` only
/// for the browser's own pages.
pub fn fetch_download(net: &NetService, sink: &Sink, url: Url, asker: Option<&Asker>, name: String, page_made: bool) -> Option<(u64, RequestHandle)> {
    let dir = downloads_dir()?;
    let id = NEXT_DOWNLOAD.fetch_add(1, Ordering::SeqCst);
    let req = download_request(url, asker);
    let started = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let status = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let file: FilePath = Arc::default();
    let (on_start, on_progress, on_done, began, seen, file_done) = (sink.clone(), sink.clone(), sink.clone(), started.clone(), status.clone(), file.clone());
    let handle = net.fetch_with(
        req,
        move |head: &ResponseHead| {
            seen.store(head.status as u32, Ordering::SeqCst);
            let too_big = page_made && head.length.is_some_and(|n| n > MAX_PAGE_FILE);
            if !(200..300).contains(&head.status) || too_big {
                return BodyTarget::Memory;
            }
            let base = safe_file_name(if name.is_empty() { &head.filename } else { &name });
            let base = if base.is_empty() { "download".to_string() } else { base };
            let base = if page_made { defuse_page_file(base).0 } else { base };
            let path = unique_path(&dir, &base);
            let shown = path.file_name().map_or_else(|| base.clone(), |n| n.to_string_lossy().into_owned());
            began.store(true, Ordering::SeqCst);
            *file.lock().unwrap_or_else(|e| e.into_inner()) = Some(path.clone());
            on_start(NetEvent::Download { tab: 0, nav: 0, id, update: DownloadUpdate::Started { name: shown, path: path.clone(), total: head.length } });
            BodyTarget::File { path, progress: Box::new(move |n| on_progress(NetEvent::Download { tab: 0, nav: 0, id, update: DownloadUpdate::Progress(n) })) }
        },
        move |result| {
            let update = if started.load(Ordering::SeqCst) {
                mark_finished(&file_done, result.is_ok());
                DownloadUpdate::Finished(result.map(|_| ()))
            } else {
                match (result, status.load(Ordering::SeqCst)) {
                    (Ok(_), s) if (200..300).contains(&s) => DownloadUpdate::Refused("Download failed: the file is larger than a page may make (512 MiB)".into()),
                    (Ok(_), s) => DownloadUpdate::Refused(format!("Download failed: the server answered {s}")),
                    (Err(_), _) => DownloadUpdate::Refused("Download failed: the file could not be fetched".into()),
                }
            };
            on_done(NetEvent::Download { tab: 0, nav: 0, id, update });
        },
    );
    Some((id, handle))
}

/// Types a tab shows itself (see `document_html`); anything else is a file to keep.
fn shown_in_tab(mime: &str) -> bool {
    mime.is_empty()
        || mime == "text/html"
        || mime == "application/xhtml+xml"
        || mime.starts_with("image/")
        || mime.starts_with("text/")
        || mime.ends_with("json")
        || mime.ends_with("xml")
        || mime.ends_with("javascript")
}

/// A page's end of a WebSocket: the network stack's handle.
struct Wire(WsHandle);

impl PageSocket for Wire {
    fn send_text(&self, text: String) {
        self.0.send_text(text);
    }
    fn send_binary(&self, data: Vec<u8>) {
        self.0.send_binary(data);
    }
    fn close(&self, code: Option<u16>, reason: &str) {
        self.0.close(code, reason);
    }
    fn buffered(&self) -> u64 {
        self.0.buffered()
    }
}

/// What a page hears about a WebSocket event of the network stack.
pub fn socket_event(event: WsEvent) -> SocketEvent {
    match event {
        WsEvent::Open { protocol } => SocketEvent::Open { protocol },
        WsEvent::Text(t) => SocketEvent::Text(t),
        WsEvent::Binary(b) => SocketEvent::Binary(b),
        WsEvent::Closed { code, reason, clean } => SocketEvent::Closed { code, reason, clean },
    }
}

/// Where network results are delivered (the UI thread's event queue, or a channel when headless).
pub type Sink = Arc<dyn Fn(NetEvent) + Send + Sync>;

pub fn url_join() -> UrlJoin {
    Rc::new(|base: &str, reference: &str| {
        if reference.starts_with("invis:") {
            return Some(reference.to_string());
        }
        match Url::parse(base) {
            Ok(b) => b.join(reference).ok().map(|u| u.as_str().to_string()),
            Err(_) => Url::parse(reference).ok().map(|u| u.as_str().to_string()),
        }
    })
}

fn has_scheme(s: &str) -> bool {
    match s.find("://") {
        Some(p) if p > 0 => s[..p].bytes().enumerate().all(|(i, c)| c.is_ascii_alphabetic() || (i > 0 && (c.is_ascii_digit() || matches!(c, b'+' | b'-' | b'.')))),
        _ => false,
    }
}

pub fn encode_query(q: &str) -> String {
    let enc = invisium_net::form_urlencode(&[("q".to_string(), q.to_string())]);
    enc.strip_prefix("q=").unwrap_or(&enc).to_string()
}

/// Turn what the user typed into a URL: an address if it looks like one, otherwise a search.
pub fn fix_url(input: &str, search_prefix: &str) -> String {
    address_of(input).unwrap_or_else(|| format!("{}{}", search_prefix, encode_query(input.trim())))
}

/// What the user typed as an address, or `None` when `fix_url` would make it a search (the
/// one decision, shared by the address bar and headless mode, which never searches).
pub fn address_of(input: &str) -> Option<String> {
    let t = input.trim();
    if t.is_empty() || t == "about:blank" {
        return Some("invis://newtab".into());
    }
    if t.starts_with("invis:") || t.starts_with("data:") || has_scheme(t) {
        return Some(t.to_string());
    }
    let host_part = t.split(['/', '?', '#']).next().unwrap_or("");
    let looks_like_host = !t.contains(' ')
        && (host_part.contains('.') || host_part.starts_with("localhost") || host_part.starts_with('['))
        && !host_part.ends_with('.');
    // plain-HTTP for local development hosts; everything else starts secure
    let local = host_part.starts_with("localhost") || host_part.starts_with("127.") || host_part.starts_with("[::1]");
    looks_like_host.then(|| format!("{}://{}", if local { "http" } else { "https" }, t))
}

/// May content of the page at `from` navigate to `to`? The browser's own `invis://` pages carry
/// actions (changing settings, choosing a proxy), so only those pages themselves may link to
/// them; a web page asking for one is refused. Typed addresses do not pass through here.
pub fn page_may_open(from: &str, to: &str) -> bool {
    !is_internal(to) || is_internal(from)
}

/// Is `scheme` the scheme of this address as the URL parser reads it (`invisium_net::scheme_of`:
/// spaces and control characters around it, tabs and newlines inside it, do not count)?
fn scheme_is(url: &str, scheme: &str) -> bool {
    invisium_net::scheme_of(url).is_some_and(|s| s == scheme)
}

/// Is this a `blob:` address? Those name bytes inside a page, never anything on the network;
/// the engine answers them itself and refuses to navigate to them, and the browser refuses
/// them too, wherever an address would otherwise be fetched.
pub fn is_object_address(url: &str) -> bool {
    scheme_is(url, "blob")
}

/// Value of a query parameter, form-decoded.
pub fn query_param(url: &str, key: &str) -> Option<String> {
    let query = url.split_once('?')?.1.split('#').next()?;
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if k == key {
            let bytes = invisium_net::percent_decode(&v.replace('+', " "));
            return Some(String::from_utf8_lossy(&bytes).into_owned());
        }
    }
    None
}

/// A form submission's body with its content type (`None` = `application/x-www-form-urlencoded`).
pub type FormBody = (Vec<u8>, Option<String>);

/// Fetch the document of a navigation. With `downloads` on, a response that is not something
/// a tab shows (an attachment, an archive, a PDF, ...) is written to the Downloads folder
/// instead and reported as `NetEvent::Download`; the tab then never gets a `Document`.
/// `by`: the document that started the navigation (its address, and whether it was served
/// from a local address), for a navigation page content asked for; `None` for the user's own
/// (see `page_navigation`).
#[allow(clippy::too_many_arguments)]
pub fn fetch_document(net: &NetService, sink: &Sink, tab: u64, nav: u64, url: Url, body: Option<FormBody>, by: Option<(&str, bool)>, downloads: bool) -> RequestHandle {
    // (the asking document's policy as its page last told the loader: `nav_by.rs`)
    let by = by.map(|(from, local)| crate::nav_by::NavBy::document(from, local, None, None));
    fetch_document_by(net, sink, tab, nav, url, body, by.as_ref(), downloads)
}

/// `fetch_document` asked for by `by` as the tab knows it (`nav_by.rs`: also its referrer
/// choice and whether a document above it is foreign); `None`: the user's own.
#[allow(clippy::too_many_arguments)]
pub(crate) fn fetch_document_by(net: &NetService, sink: &Sink, tab: u64, nav: u64, url: Url, body: Option<FormBody>, by: Option<&crate::nav_by::NavBy>, downloads: bool) -> RequestHandle {
    // `Browser::navigate` refuses object addresses before this, and the network stack's
    // policy blocks any scheme but http(s) and data
    let mut req = Request::get(url, ResourceKind::Document);
    if let Some((b, content_type)) = body {
        req.method = Method::Post;
        req.headers.push(("Content-Type".to_string(), content_type.unwrap_or_else(|| "application/x-www-form-urlencoded".to_string())));
        req.body = Some(b);
    }
    if let Some(by) = by {
        by.stamp(&mut req);
    }
    // a data: address's own text is no file name: the window names it (`save_image.rs`)
    let data = req.url.scheme().eq_ignore_ascii_case("data");
    // 0 until the response has become a download, then that download's id
    let became = Arc::new(AtomicU64::new(0));
    let file: FilePath = Arc::default();
    let (on_start, on_progress, on_done, became_done, file_done) = (sink.clone(), sink.clone(), sink.clone(), became.clone(), file.clone());
    net.fetch_with(
        req,
        move |head: &ResponseHead| {
            let keep = downloads && (200..300).contains(&head.status) && (head.attachment || !shown_in_tab(&head.mime));
            let Some(dir) = downloads_dir().filter(|_| keep) else { return BodyTarget::Memory };
            let base = if data { crate::save_image::data_document_name(&head.mime) } else { head.filename.clone() };
            let path = unique_path(&dir, &base);
            let name = path.file_name().map_or_else(|| base.clone(), |n| n.to_string_lossy().into_owned());
            let id = NEXT_DOWNLOAD.fetch_add(1, Ordering::SeqCst);
            became.store(id, Ordering::SeqCst);
            *file.lock().unwrap_or_else(|e| e.into_inner()) = Some(path.clone());
            on_start(NetEvent::Download { tab, nav, id, update: DownloadUpdate::Started { name, path: path.clone(), total: head.length } });
            BodyTarget::File { path, progress: Box::new(move |n| on_progress(NetEvent::Download { tab, nav, id, update: DownloadUpdate::Progress(n) })) }
        },
        move |result| match became_done.load(Ordering::SeqCst) {
            0 => on_done(NetEvent::Document { tab, nav, result }),
            id => {
                mark_finished(&file_done, result.is_ok());
                on_done(NetEvent::Download { tab, nav, id, update: DownloadUpdate::Finished(result.map(|_| ())) })
            }
        },
    )
}

/// A tab navigation that page content started (a link, a form, a script, a new-tab link, a
/// download that goes through navigation) names the document that started it: the network
/// stack then decides SameSite cookies and `Sec-Fetch-Site` by it, keeps a public one from
/// sending the tab to a local address, and sends a referrer as the referrer policy allows. A
/// document without a web address is of no origin (cross-site to everything, no referrer).
/// The user's own navigations (`by` is `None`: typed, a bookmark, history, Back / Forward /
/// Reload, the browser's own pages) carry none of it. `policy`: the asking document's (or its
/// link's) referrer policy, applied by the network stack at every hop.
pub(crate) fn page_navigation(req: &mut Request, by: Option<(&str, bool)>, policy: Option<invisium_net::RefPolicy>) {
    let Some((from, local)) = by else { return };
    let from = Url::parse(from).ok().filter(Url::is_http);
    req.referrer = from.clone();
    req.referrer_policy = policy;
    req.navigated_by = Some(from.map_or(invisium_net::NavInitiator::Opaque, invisium_net::NavInitiator::Origin));
    req.initiator_local = local;
}

/// A decoded image is on the GPU as `id`: tell the page (its elements then hear `load`). Its
/// pixels stay with the page too (see `keep_pixels`).
pub fn image_arrived(page: &mut Page, url: &str, img: DecodedImage, id: invisium::draw::ImageId) {
    let paint = invisium::paint::PaintImage { id, width: img.orig_w as f32, height: img.orig_h as f32 };
    keep_pixels(page, url, &img);
    page.image_ready(url, paint);
}

/// Give the page a copy of a decoded image's pixels with how they were fetched, for
/// `drawImage`, patterns, textures and bitmaps: the page decides whether its scripts may read
/// them (its own bytes, its own origin, or a CORS answer) or only draw them (tainting).
pub fn keep_pixels(page: &mut Page, url: &str, img: &DecodedImage) {
    if page.wants_image_pixels() {
        page.image_pixels_from(url, img.final_url.as_deref(), img.cors, img.width, img.height, img.rgba.clone());
    }
}

/// The pixels of an inline SVG element's markup at `pw` x `ph`, or `None` if it cannot be drawn.
#[cfg(feature = "images")]
pub fn rasterize_svg(src: &str, pw: u32, ph: u32, color: invisium::draw::Rgba) -> Option<Vec<u8>> {
    invisium_gfx::svg::rasterize(src, pw, ph, color)
}

#[cfg(not(feature = "images"))]
pub fn rasterize_svg(_src: &str, _pw: u32, _ph: u32, _color: invisium::draw::Rgba) -> Option<Vec<u8>> {
    None
}

fn decode_image(resp: &Response) -> Result<DecodedImage, NetError> {
    decode_image_bytes(&resp.body, &resp.mime)
}

#[cfg(feature = "images")]
pub fn decode_image_bytes(body: &[u8], mime: &str) -> Result<DecodedImage, NetError> {
    use invisium_gfx::{draw::Rgba, images, svg};
    let is_svg = mime == "image/svg+xml" || body.iter().take(256).collect::<Vec<_>>().windows(4).any(|w| w == [&b'<', &b's', &b'v', &b'g']);
    if is_svg {
        let src = String::from_utf8_lossy(body);
        let (w, h) = svg::intrinsic_size(&src).unwrap_or((300.0, 150.0));
        let k = (1024.0 / w.max(h)).min(2.0).max(0.01);
        let (pw, ph) = ((w * k).round().max(1.0) as u32, (h * k).round().max(1.0) as u32);
        let rgba = svg::rasterize(&src, pw, ph, Rgba::BLACK).ok_or_else(|| crate::failures::decode_error(body, "unsupported SVG"))?;
        return Ok(DecodedImage { width: pw, height: ph, rgba, orig_w: w.round().max(1.0) as u32, orig_h: h.round().max(1.0) as u32, final_url: None, cors: false });
    }
    let d = images::decode(body, 2048, 2048, 40_000_000).map_err(|e| crate::failures::decode_error(body, &e))?;
    Ok(DecodedImage { width: d.width, height: d.height, rgba: d.rgba, orig_w: d.orig_width, orig_h: d.orig_height, final_url: None, cors: false })
}

#[cfg(not(feature = "images"))]
pub fn decode_image_bytes(_body: &[u8], _mime: &str) -> Result<DecodedImage, NetError> {
    Err(NetError::Protocol("image support is not built in".into()))
}

/// Rasterise the page's inline `<svg>` elements at their laid-out size. Returns true if any
/// image was attached (the page then needs another `update`).
#[cfg(feature = "images")]
pub fn rasterize_inline_svgs(page: &mut Page, scale: f32, upload: &mut dyn FnMut(u32, u32, &[u8]) -> invisium::draw::ImageId) -> bool {
    let mut any = false;
    page.for_each_page(&mut |p| any |= rasterize_svgs_of(p, scale, upload));
    any
}

#[cfg(feature = "images")]
fn rasterize_svgs_of(page: &mut Page, scale: f32, upload: &mut dyn FnMut(u32, u32, &[u8]) -> invisium::draw::ImageId) -> bool {
    let mut any = false;
    for (node, w, h) in page.svg_elements() {
        let src = page.outer_html(node);
        let pw = ((w * scale).round() as u32).clamp(1, 2048);
        let ph = ((h * scale).round() as u32).clamp(1, 2048);
        match invisium_gfx::svg::rasterize(&src, pw, ph, page.color_of(node)) {
            Some(rgba) => {
                let id = upload(pw, ph, &rgba);
                page.set_node_image(node, invisium::paint::PaintImage { id, width: w, height: h });
                any = true;
            }
            None => page.skip_svg(node),
        }
    }
    any
}

#[cfg(not(feature = "images"))]
pub fn rasterize_inline_svgs(_page: &mut Page, _scale: f32, _upload: &mut dyn FnMut(u32, u32, &[u8]) -> invisium::draw::ImageId) -> bool {
    false
}

/// Start every fetch the page has asked for since the last call.
/// Upload the 2D canvases whose bitmap changed and attach the new images. Returns true if any
/// was attached (the page then needs another `update`).
pub fn upload_canvases(page: &mut Page, upload: &mut dyn FnMut(u32, u32, &[u8]) -> invisium::draw::ImageId) -> bool {
    let mut any = false;
    page.for_each_page(&mut |p| {
        for (node, w, h, px) in p.take_canvas_uploads() {
            let id = upload(w, h, &px);
            p.set_node_image(node, invisium::paint::PaintImage { id, width: w as f32, height: h as f32 });
            any = true;
        }
    });
    any
}

/// Start every fetch the page and the pages framed in it have asked for since the last call.
/// `top_local`: the tab's own document was served from a local address (`Response::served_local`
/// of its navigation), so it may reach local targets. Never set it from anything else.
pub fn fetch_subresources(net: &NetService, sink: &Sink, tab: u64, nav: u64, page: &mut Page, top_local: bool) -> Vec<RequestHandle> {
    let mut handles = Vec::new();
    let top = tab_top(&page.url);
    // the tab's document is where the embedder says it came from; frames of no response with it
    page.set_served_local(top_local && top.as_ref().is_some_and(Url::is_http));
    page.for_each_page(&mut |p| fetch_for(net, sink, tab, nav, p, top.as_ref(), top_local, &mut handles));
    handles
}

/// The fetches of one document: the tab's own, or one framed in it.
#[allow(clippy::too_many_arguments)]
fn fetch_for(net: &NetService, sink: &Sink, tab: u64, nav: u64, page: &mut Page, top: Option<&Url>, top_local: bool, handles: &mut Vec<RequestHandle>) {
    let pid = page.id();
    let framed = page.is_frame();
    // Who asks: the tab's document decides partitioning and what counts as third party; a
    // framed document is named as the initiator (by its effective origin), so origin checks
    // are made against it. See `doc_asker`.
    let mut asker = doc_asker(&page.origin(), &page.url, page.served_local, framed, top, top_local);
    // the document's referrer policy for everything it asks for (an element may choose its own)
    let doc_policy = page.referrer_policy().map(crate::nav_referrer::net_policy);
    // and whether a document above it is of another site (what it asks for is then cross-site)
    let foreign = crate::doc_facts::foreign_above(&page.origin(), page.above_origins());
    if let Some(a) = asker.as_mut() {
        a.referrer_policy = doc_policy;
        a.foreign_ancestor = foreign;
    }
    if let Some(t) = top {
        crate::doc_facts::note((tab, nav), t.as_str(), &page.origin(), framed, doc_policy, foreign);
    }
    let internal = !framed && is_internal(&page.url);
    let stamp = |req: &mut Request| -> bool { may_send(asker.as_ref(), internal, req) };
    for r in page.take_requests() {
        // an image the page resolved itself (a `blob:` address): only decoded, never fetched,
        // and off the UI thread like any other image. The page hands out only a few at a
        // time; the bytes are copied for the decoder only now that it starts.
        if let Some(local) = r.local {
            // (the engine already holds larger ones back; checked before anything is copied)
            if local.bytes().len() > MAX_LOCAL_IMAGE {
                drop(local);
                page.image_failed(&r.url);
                continue;
            }
            let (bytes, mime) = (local.bytes().to_vec(), local.mime().to_string());
            drop(local);
            let sink = sink.clone();
            let u = r.url;
            std::thread::spawn(move || sink(NetEvent::Image { tab, nav, page: pid, url: u, result: decode_image_bytes(&bytes, &mime) }));
            continue;
        }
        let Ok(url) = Url::parse(&r.url) else {
            page.resource_failed(r.id);
            continue;
        };
        let kind = match r.kind {
            ResKind::Stylesheet => ResourceKind::Stylesheet,
            ResKind::Image => ResourceKind::Image,
            ResKind::Script => ResourceKind::Script,
            ResKind::Font => ResourceKind::Font,
        };
        let mut req = Request::get(url, kind);
        if !stamp(&mut req) {
            // not sent: it fails as a refused load would
            page.resource_failed(r.id);
            continue;
        }
        if let Some(p) = r.referrer_policy {
            req.referrer_policy = Some(crate::nav_referrer::net_policy(p));
        }
        // `<img crossorigin>`: a CORS request, as a script's `fetch` is made
        let cors = r.kind == ResKind::Image && r.cors.is_some();
        if cors {
            req.mode = FetchMode::Cors;
            req.credentials = if r.cors == Some(1) { Credentials::Include } else { Credentials::SameOrigin };
        }
        let sink = sink.clone();
        let handle = match r.kind {
            ResKind::Stylesheet => {
                let id = r.id;
                net.fetch(req, move |result| sink(NetEvent::Sheet { tab, nav, page: pid, req: id, result }))
            }
            ResKind::Script => {
                let id = r.id;
                net.fetch(req, move |result| sink(NetEvent::Script { tab, nav, page: pid, req: id, result }))
            }
            ResKind::Font => {
                let id = r.id;
                net.fetch(req, move |result| sink(NetEvent::Font { tab, nav, page: pid, req: id, result }))
            }
            ResKind::Image => {
                let u = r.url.clone();
                // decoding happens here, on the network thread, never on the UI thread
                net.fetch(req, move |result| {
                    let result = result.and_then(|resp| {
                        // (an error status with no picture fails with that status)
                        let mut img = decode_image(&resp).map_err(|e| crate::failures::with_status(e, resp.status))?;
                        let last = resp.url.as_str();
                        img.final_url = (last != u).then(|| last.to_string());
                        img.cors = cors;
                        Ok(img)
                    });
                    sink(NetEvent::Image { tab, nav, page: pid, url: u, result })
                })
            }
        };
        handles.push(handle);
    }
    // the documents of this page's frames
    for fr in page.take_frame_requests() {
        let Ok(url) = Url::parse(&fr.url) else {
            page.frame_failed(fr.node);
            continue;
        };
        let mut req = Request::get(url, ResourceKind::Frame);
        // the document that started the navigation asks: the frame's own when its content
        // navigates it (its address is the referrer), else this one
        let sent = match &fr.from {
            Some((addr, local)) => {
                // (the frame's document has this one above it, and what is above this one)
                let above: Vec<String> = std::iter::once(page.origin()).chain(page.above_origins().iter().cloned()).collect();
                let asker = doc_asker(&fr.by, addr, *local, true, top, top_local).map(|a| Asker { foreign_ancestor: crate::doc_facts::foreign_above(&fr.by, &above), ..a });
                may_send(asker.as_ref(), false, &mut req)
            }
            None => stamp(&mut req),
        };
        if !sent {
            page.frame_failed(fr.node);
            continue;
        }
        // the `<iframe>`'s own policy, or the navigating frame document's; else this document's
        req.referrer_policy = match (&fr.from, fr.referrer_policy) {
            (_, Some(p)) => Some(crate::nav_referrer::net_policy(p)),
            (Some(_), None) => None,
            (None, None) => doc_policy,
        };
        // `Sec-Fetch-Site` is reckoned from the document that started the navigation
        req.navigated_by = Some(match Url::parse(&fr.by) {
            Ok(o) if fr.by != "null" && o.is_http() => invisium_net::NavInitiator::Origin(o),
            _ => invisium_net::NavInitiator::Opaque,
        });
        if let Some((body, content_type)) = fr.body {
            req.method = Method::Post;
            req.headers.push(("Content-Type".to_string(), content_type.unwrap_or_else(|| "application/x-www-form-urlencoded".to_string())));
            req.body = Some(body);
        }
        let sink = sink.clone();
        let node = fr.node;
        handles.push(net.fetch(req, move |result| sink(NetEvent::Frame { tab, nav, page: pid, node, result })));
    }
    // requests made by the page's scripts: always sent as script requests, so the network
    // stack applies the cross-origin rules; a script request never goes out as a plain fetch
    for f in page.take_fetches() {
        let id = f.id;
        let Some(req) = asker.as_ref().and_then(|a| script_request(f, a)) else {
            page.fetch_done(id, None);
            continue;
        };
        let sink = sink.clone();
        handles.push(net.fetch(req, move |result| sink(NetEvent::Fetch { tab, nav, page: pid, id, result })));
    }
    // the WebSockets the page's scripts opened: the network stack decides whether each may
    // connect (it applies the same rules as to requests) and says so through its events
    // (refusing one runs the page's handlers, which may ask for another: a few rounds, so a
    // handler that reconnects at once is served now and one that never stops cannot hold us)
    for _ in 0..3 {
        let asked = page.take_socket_requests();
        if asked.is_empty() {
            break;
        }
        for s in asked {
            let Some(req) = asker.as_ref().and_then(|a| socket_request(&s, a)) else {
                page.socket_event(s.id, SocketEvent::Closed { code: 1006, reason: String::new(), clean: false });
                continue;
            };
            let sink = sink.clone();
            let id = s.id;
            let handle = net.websocket(req, move |event| sink(NetEvent::Socket { tab, nav, page: pid, id, event }));
            page.socket_opened(id, Box::new(Wire(handle)));
        }
    }
}

/// A `data:` address (which a page never opens in a tab).
pub fn is_data_address(url: &str) -> bool {
    scheme_is(url, "data")
}

/// The request of a download a page asked for, stamped with who asked (`None`: one of the
/// browser's own pages).
pub(crate) fn download_request(url: Url, asker: Option<&Asker>) -> Request {
    let mut req = Request::get(url, ResourceKind::Document);
    if let Some(a) = asker {
        a.stamp(&mut req);
    }
    req
}

/// An address of the browser's own pages (`invis:`).
pub(crate) fn is_internal(url: &str) -> bool {
    scheme_is(url, "invis")
}

/// The address that names a document of no origin to the network stack.
fn no_origin() -> Option<Url> {
    Url::parse("data:,").ok()
}

/// What a tab's document is to the network stack as the top of everything in the tab: its web
/// address; for a document with none that is not one of the browser's own (a `data:` document
/// the user opened) a document of no origin, which is third party to every site and counts as
/// public for private-network protection; `None` for the browser's own pages.
pub(crate) fn tab_top(url: &str) -> Option<Url> {
    if is_internal(url) {
        return None;
    }
    Url::parse(url).ok().filter(|u| u.is_http()).or_else(no_origin)
}

/// Who a document's requests come from. The tab's own web document asks as itself; one
/// without a web address as a document of no origin that is its own top (`tab_top`). A framed
/// document asks as its effective origin (inherited by blank and inline documents; opaque for
/// `data:` and sandboxed ones, named by an address without an origin, with no referrer and no
/// cookies for script, in the address space of its embedder: `local`), always with the tab's
/// document as `top_level`. `None`: one of the browser's own pages (or a document framed in
/// one): see `may_send`.
pub(crate) fn doc_asker(origin: &str, url: &str, local: bool, framed: bool, top: Option<&Url>, top_local: bool) -> Option<Asker> {
    let top = top?.clone();
    if !framed {
        let Some(d) = Url::parse(url).ok().filter(|d| d.is_http()) else {
            // its own top, of no origin; public (only a response says a document is local)
            return Some(Asker { referrer: None, top_level: top, initiator: no_origin(), top_local: false, initiator_local: false, opaque: true, referrer_policy: None, foreign_ancestor: false });
        };
        let opaque = origin == "null";
        return Some(Asker { referrer: (!opaque).then(|| d.clone()), top_level: top, initiator: opaque.then(no_origin).flatten(), top_local, initiator_local: false, opaque, referrer_policy: None, foreign_ancestor: false });
    }
    if origin == "null" {
        return Some(Asker { referrer: None, top_level: top, initiator: no_origin(), top_local, initiator_local: local, opaque: true, referrer_policy: None, foreign_ancestor: false });
    }
    // its own address when it has a web one (an inline document has its creator's), else its
    // origin (a blank document)
    let own = Url::parse(url).ok().filter(|u| u.is_http()).or_else(|| Url::parse(origin).ok().filter(|u| u.is_http()))?;
    Some(Asker { referrer: Some(own.clone()), top_level: top, initiator: Some(own), top_local, initiator_local: local, opaque: false, referrer_policy: None, foreign_ancestor: false })
}

/// Who a download a page asked for comes from: the document that asked (origin `by`, address
/// space `by_local`) inside the tab whose document is `tab_doc`. The browser's own pages ask as
/// themselves (`None`).
/// `foreign`: the page said a document above the asking one is foreign (`PageAction::Download`).
/// `doc`: the tab's document (`doc_facts::Doc`), if known.
pub(crate) fn download_asker(doc: Option<crate::doc_facts::Doc>, tab_doc: &str, tab_local: bool, by: &str, by_local: bool, foreign: bool) -> Option<Asker> {
    let top = tab_top(tab_doc)?;
    let top_local = top.is_http() && tab_local;
    // the tab's own document asks with its own address; another (a frame) with its origin
    let tab_origin = top.is_http().then(|| top.origin());
    let own = tab_origin.as_deref() == Some(by);
    let url = if own { tab_doc } else { by };
    // its referrer policy and the documents above it, as its page last told (`doc_facts.rs`)
    let (referrer_policy, foreign_ancestor) = crate::doc_facts::facts(doc, top.as_str(), by, own);
    doc_asker(by, url, by_local, true, Some(&top), top_local).map(|a| Asker { referrer_policy, foreign_ancestor: foreign_ancestor || foreign, ..a })
}

/// Stamp `req` with who asks, or say it may not be sent. Without an asker only the browser's
/// own pages send anything (`internal`).
#[must_use]
pub(crate) fn may_send(asker: Option<&Asker>, internal: bool, req: &mut Request) -> bool {
    match asker {
        Some(a) => {
            a.stamp(req);
            true
        }
        None => internal,
    }
}

/// Who makes a script's request, as the network stack is told. A page's own requests and its
/// workers' requests are both stamped here, so they follow one policy.
#[derive(Clone, Debug)]
pub struct Asker {
    pub referrer: Option<Url>,
    /// The tab's document: partitioning and what counts as third party.
    pub top_level: Url,
    /// The document or worker that asks, when it is not the tab's document: origin checks
    /// (CORS, `Origin`) are made against it. A `data:` address here is the opaque origin.
    pub initiator: Option<Url>,
    pub top_local: bool,
    /// What the network stack said about the initiator's own document, nothing else.
    pub initiator_local: bool,
    /// The asker's origin is opaque ("null"): no cookies, whatever the script asked for.
    pub opaque: bool,
    /// The asking document's referrer policy (`None`: the default).
    pub referrer_policy: Option<invisium_net::RefPolicy>,
    /// A document above the asking one is of another site, or of no origin (`doc_facts.rs`).
    pub foreign_ancestor: bool,
}

impl Asker {
    pub fn stamp(&self, req: &mut Request) {
        req.referrer = self.referrer.clone();
        req.top_level = Some(self.top_level.clone());
        req.top_local = self.top_local;
        req.initiator = self.initiator.clone();
        req.initiator_local = self.initiator.is_some() && self.initiator_local;
        req.referrer_policy = self.referrer_policy;
        req.foreign_ancestor = self.foreign_ancestor;
    }
}

/// The network request for a script's `fetch` / `XMLHttpRequest`: always a script request,
/// so the network stack applies the cross-origin rules. `None` if the address is not valid.
pub fn script_request(f: invisium::page::ScriptFetch, asker: &Asker) -> Option<Request> {
    let url = Url::parse(&f.url).ok()?;
    let mut req = Request::get(url, ResourceKind::Xhr);
    asker.stamp(&mut req);
    req.method = match f.method.as_str() {
        "POST" => Method::Post,
        "HEAD" => Method::Head,
        "PUT" => Method::Put,
        "DELETE" => Method::Delete,
        "PATCH" => Method::Patch,
        "OPTIONS" => Method::Options,
        _ => Method::Get,
    };
    req.headers = f.headers;
    req.body = f.body;
    // the request's own referrer policy may only take away from its document's
    if let Some(p) = f.referrer_policy {
        req.referrer_policy = invisium_net::referrer_at_most(asker.referrer_policy, Some(crate::nav_referrer::net_policy(p)));
    }
    req.mode = if f.same_origin { FetchMode::SameOrigin } else { FetchMode::Cors };
    req.credentials = match f.credentials {
        _ if asker.opaque => Credentials::Omit,
        0 => Credentials::Omit,
        2 => Credentials::Include,
        _ => Credentials::SameOrigin,
    };
    Some(req)
}

/// The network request for a script's `WebSocket`; the network stack decides whether it may
/// connect. `None` if the address is not valid.
pub fn socket_request(s: &invisium::page::SocketRequest, asker: &Asker) -> Option<WsRequest> {
    Some(WsRequest {
        url: Url::parse(&s.url).ok()?,
        protocols: s.protocols.clone(),
        top_level: asker.top_level.clone(),
        initiator: asker.initiator.clone(),
        top_local: asker.top_local,
        initiator_local: asker.initiator.is_some() && asker.initiator_local,
        foreign_ancestor: asker.foreign_ancestor,
    })
}

/// A script's end of a WebSocket.
pub fn page_socket(handle: WsHandle) -> Box<dyn PageSocket> {
    Box::new(Wire(handle))
}

/// What script gets to see of a response: nothing at all if the request failed or was refused.
pub fn fetch_result(result: Result<Response, NetError>) -> Option<FetchResult> {
    let resp = result.ok()?;
    Some(FetchResult {
        status: resp.status,
        url: resp.url.as_str().to_string(),
        headers: resp.headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        body: resp.body,
    })
}

/// `document.cookie` backed by the network stack's jar (which never shows `HttpOnly` cookies
/// to script and applies the cookie policy and partitioning) for the documents of the tab
/// whose document is at `tab_doc` (the hooks are handed down to its frames). Each document is
/// judged as its network requests are (`tab_top`): a frame of another site is third party
/// under the tab's document, so under the default policy it reads "" and its writes are
/// dropped, and where partitioned cookies are allowed it sees the partition of (the tab's
/// site, its own). The browser's own pages have none. A frame below a frame of another site
/// (or of none) is third party too, whatever the tab's document is.
pub fn cookie_access(net: Arc<NetService>, tab_doc: &str) -> CookieAccess {
    let reader = net.clone();
    let top = Rc::new(tab_top(tab_doc));
    let writer_top = top.clone();
    // (an origin that is no web address, "null" included, counts as another site)
    let above = |origins: &[String]| -> Vec<Option<Url>> { origins.iter().map(|o| Url::parse(o).ok().filter(Url::is_http)).collect() };
    (
        Rc::new(move |doc: &str, up: &[String]| match (Url::parse(doc), top.as_ref()) {
            (Ok(u), Some(top)) if u.is_http() => reader.script_cookies_in(&u, top, &above(up)),
            _ => String::new(),
        }),
        Rc::new(move |doc: &str, up: &[String], cookie: &str| {
            if let (Ok(u), Some(top)) = (Url::parse(doc), writer_top.as_ref()) {
                if u.is_http() {
                    net.set_script_cookie_in(&u, top, &above(up), cookie);
                }
            }
        }),
    )
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
    out
}

/// Can the decoder make anything of these bytes (its header probe accepts them, or they are
/// SVG)? Cheap: nothing is decoded.
#[cfg(feature = "images")]
fn image_is_readable(body: &[u8], mime: &str) -> bool {
    mime == "image/svg+xml" || body.iter().take(256).collect::<Vec<_>>().windows(4).any(|w| w == [&b'<', &b's', &b'v', &b'g']) || invisium_gfx::images::probe(body).is_some()
}

#[cfg(not(feature = "images"))]
fn image_is_readable(_body: &[u8], _mime: &str) -> bool {
    true
}

/// A document that is one picture which cannot be shown: the small broken-picture mark with
/// a line of text, and the title says so (otherwise the tab is an empty dark page).
fn broken_image_document(url: &str) -> String {
    let shown: String = url.chars().take(160).collect();
    let more = if url.chars().count() > 160 { "..." } else { "" };
    let shown = format!("{}{}", escape(&shown), more);
    format!(
        "<!doctype html><title>Image can't be shown: {0}</title><body style=\"margin:24px;background:#0a0f1a;color:#d1d5db;font:14px sans-serif\">         <span style=\"display:inline-block;width:14px;height:18px;border:2px solid #9ca3af;border-radius:2px;vertical-align:middle;margin-right:8px\"></span>         <span style=\"vertical-align:middle\">The image can't be shown: the file is damaged or not a picture this browser can read.</span>         <p style=\"color:#9ca3af;word-break:break-all\">{0}</p></body>",
        shown
    )
}

/// The referrer policy a document's response names (`Referrer-Policy`), for its page.
pub fn document_referrer_policy(resp: &Response) -> Option<invisium::page::ReferrerPolicy> {
    crate::nav_referrer::header_policy(&resp.headers)
}

/// The document to show for a successful response.
pub fn document_html(resp: &Response) -> String {
    let mime = resp.mime.as_str();
    let sniff_html = || {
        let head = String::from_utf8_lossy(&resp.body[..resp.body.len().min(512)]).to_ascii_lowercase();
        head.contains("<html") || head.contains("<!doctype") || head.contains("<body") || head.contains("<head")
    };
    if mime == "text/html" || mime == "application/xhtml+xml" || (mime.is_empty() && sniff_html()) {
        return decode_text(&resp.body, resp.charset.as_deref());
    }
    if mime.starts_with("image/") {
        if !image_is_readable(&resp.body, mime) {
            return broken_image_document(resp.url.as_str());
        }
        return format!(
            "<!doctype html><title>{0}</title><body style=\"margin:0;background:#0a0f1a;text-align:center\"><img src=\"{0}\" style=\"max-width:100%\"></body>",
            escape(resp.url.as_str())
        );
    }
    let textual = mime.starts_with("text/") || mime.is_empty() || mime.ends_with("json") || mime.ends_with("xml") || mime.ends_with("javascript");
    if textual {
        let text = decode_text(&resp.body[..resp.body.len().min(2 * 1024 * 1024)], resp.charset.as_deref());
        return format!(
            "<!doctype html><title>{}</title><body style=\"margin:12px;background:#0a0f1a;color:#d1d5db\"><pre style=\"white-space:pre-wrap;word-break:break-all;font-family:monospace;font-size:13px\">{}</pre></body>",
            escape(resp.url.as_str()),
            escape(&text)
        );
    }
    pages::error(
        "This file can't be shown",
        &format!("The server sent a file of type \"{}\" ({} bytes), and there is no Downloads folder to save it in.", mime, resp.body.len()),
        resp.url.as_str(),
        None,
    )
}

/// The document to show when a navigation fails.
pub fn error_html(err: &NetError, url: &str) -> String {
    let (title, detail, retry): (&str, String, bool) = match err {
        NetError::Blocked(BlockReason::Tracker) => ("Blocked: known tracker", "This address is on InvisBrowser's tracker list, so the request was never sent.".into(), false),
        NetError::Blocked(BlockReason::HttpsOnly) => (
            "No secure connection available",
            "HTTPS-only mode is on and this site did not answer over HTTPS. InvisBrowser will not fall back to an unencrypted connection on its own.".into(),
            true,
        ),
        NetError::Blocked(BlockReason::ThirdParty) => ("Blocked by your third-party policy", "Your settings do not allow this request.".into(), false),
        NetError::Blocked(BlockReason::Scheme) => ("Unsupported address", "InvisBrowser only opens http, https and data addresses.".into(), false),
        NetError::Blocked(BlockReason::MixedContent) => ("Blocked: insecure content", "A secure page tried to load this over plain HTTP.".into(), false),
        // a request kept from the local network (a tab's document says more: below)
        NetError::Blocked(BlockReason::PrivateNetwork) => (
            "Blocked: an address on your local network",
            "InvisBrowser kept this request from reaching a device on your local network (a router, a printer, this computer).".into(),
            false,
        ),
        // the user's own navigation, sent on by a public server: the one way on is to open the
        // local address itself, as the user's own navigation
        NetError::LocalNetwork { to, by_user: true } => {
            return pages::error_open(
                "A site sent you on to your local network",
                &format!("You opened {url}, and a public server on the way redirected this tab to an address on your local network (a router, a printer, this computer). InvisBrowser does not let a public site send you there on its own. If you expected to go there, open the address yourself."),
                to,
                to,
            )
        }
        // page content started it: no way on from here, the address stays as text to copy
        NetError::LocalNetwork { to, by_user: false } => {
            return pages::error(
                "A page tried to open an address on your local network",
                "A web page (not you) tried to send this tab to the address below, on your local network (a router, a printer, this computer). InvisBrowser refused it. If you want to go there, type or paste that address into the address bar yourself.",
                to,
                None,
            )
        }
        // reasons the network stack adds later (cross-origin and local-network protection)
        #[allow(unreachable_patterns)]
        NetError::Blocked(_) => ("Blocked by a protection", "InvisBrowser refused this request to protect another site's data or your local network.".into(), false),
        NetError::InvalidUrl(e) => ("That address isn't valid", e.clone(), false),
        NetError::Dns(e) => ("Site not found", format!("The name could not be resolved. {e}"), true),
        NetError::Connect(e) => ("Can't connect", format!("The server did not accept the connection. {e}"), true),
        NetError::Tls(e) => ("Secure connection failed", format!("The site's certificate or encryption could not be verified, so nothing was loaded. {e}"), true),
        NetError::Proxy(e) => ("Proxy problem", format!("The configured proxy could not complete the request. Nothing was sent directly. {e}"), true),
        NetError::Tor(e) => ("Tor is not ready", format!("The request was not sent because it could not go through Tor. {e}"), true),
        NetError::Timeout => ("The site took too long", "No answer arrived in time.".into(), true),
        NetError::TooLarge => ("Too large", "The response was bigger than InvisBrowser's size limit.".into(), false),
        NetError::TooManyRedirects => ("Redirect loop", "The site kept redirecting without arriving anywhere.".into(), true),
        NetError::Protocol(e) => ("The server's answer made no sense", e.clone(), true),
        NetError::Cancelled => ("Cancelled", "The load was stopped.".into(), true),
    };
    pages::error(title, &detail, url, if retry { Some(url) } else { None })
}

/// True if the failure was the privacy policy refusing the request (counts towards the shield).
pub fn is_blocked(err: &NetError) -> bool {
    matches!(err, NetError::Blocked(_) | NetError::LocalNetwork { .. })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_bar_input() {
        let s = "https://html.duckduckgo.com/html/?q=";
        assert_eq!(fix_url("example.com", s), "https://example.com");
        assert_eq!(fix_url("  example.com/a?b=1 ", s), "https://example.com/a?b=1");
        assert_eq!(fix_url("http://x.test/", s), "http://x.test/");
        assert_eq!(fix_url("localhost:8080/x", s), "http://localhost:8080/x");
        assert_eq!(fix_url("rust browser engine", s), format!("{s}rust+browser+engine"));
        assert_eq!(fix_url("what is 1+1?", s), format!("{s}what+is+1%2B1%3F"));
        assert_eq!(fix_url("hello", s), format!("{s}hello"));
        assert_eq!(fix_url("", s), "invis://newtab");
        assert_eq!(fix_url("invis://settings", s), "invis://settings");
    }

    #[test]
    fn address_or_search_one_decision() {
        // what would be searched is no address (headless mode refuses it)
        for q in ["hello", "rust browser engine", r"C:\My Pages\page one.html", "what is 1+1?", "example."] {
            assert_eq!(address_of(q), None, "{q:?}");
        }
        assert_eq!(address_of("example.com").as_deref(), Some("https://example.com"));
        assert_eq!(address_of(" localhost:8080/x ").as_deref(), Some("http://localhost:8080/x"));
        assert_eq!(address_of("http://x.test/").as_deref(), Some("http://x.test/"));
        assert_eq!(address_of("data:text/html,hi").as_deref(), Some("data:text/html,hi"));
        // and the address bar's decision is the same one
        let s = "https://search.test/?q=";
        for q in ["hello", "example.com", "a b", "localhost", "invis://settings", ""] {
            assert_eq!(address_of(q).is_none(), fix_url(q, s).starts_with(s), "{q:?}");
        }
    }

    #[test]
    fn web_pages_cannot_open_internal_pages() {
        let web = "https://example.com/page";
        assert!(page_may_open(web, "https://other.example/"));
        assert!(!page_may_open(web, "invis://settings/toggle?id=https_only"));
        assert!(!page_may_open(web, "invis://settings/set?id=proxy_host&value=evil.example"));
        assert!(!page_may_open(web, "INVIS://settings"));
        assert!(!page_may_open(web, "  invis:settings"));
        assert!(!page_may_open(web, "\tinvis://newtab"));
        assert!(!page_may_open("data:text/html,x", "invis://settings"));
        assert!(page_may_open("invis://settings", "invis://settings/toggle?id=https_only"));
        assert!(page_may_open("invis://newtab", "invis://search?q=x"));
        assert!(page_may_open("invis://newtab", "https://example.com/"));
    }

    #[test]
    fn query_params() {
        assert_eq!(query_param("invis://search?q=a+b%26c&x=1", "q").as_deref(), Some("a b&c"));
        assert_eq!(query_param("invis://settings/toggle?id=https_only", "id").as_deref(), Some("https_only"));
        assert_eq!(query_param("invis://settings", "id"), None);
    }
}

/// The one temporary folder this test process saves downloads in (`INVIS_DOWNLOADS`, set once
/// for every test: never the user's real Downloads folder). Tests use names of their own in it.
#[cfg(test)]
pub(crate) fn test_downloads() -> PathBuf {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("invis-downloads-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("INVIS_DOWNLOADS", &dir);
        dir
    })
    .clone()
}

/// Image requests through the real network stack against local servers.
#[cfg(test)]
#[path = "loader_img_tests.rs"]
mod img_net_tests;

/// Requests of framed documents through the real network stack.
#[cfg(test)]
#[path = "loader_frame_tests.rs"]
mod frame_net_tests;

#[cfg(test)]
mod image_document_tests {
    use super::*;

    fn resp(body: Vec<u8>, mime: &str, url: &str) -> Response {
        Response {
            url: invisium_net::Url::parse(url).expect("url"),
            status: 200,
            headers: invisium_net::Headers::new(),
            body,
            mime: mime.into(),
            charset: None,
            from_cache: false,
            redirects: 0,
            via: invisium_net::Route::Direct,
            served_local: false,
        }
    }

    #[test]
    fn a_picture_that_is_no_picture_says_so_in_title_and_page() {
        let html = document_html(&resp(vec![0, 0, 0], "image/png", "data:image/png;base64,AAAA"));
        assert!(html.contains("<title>Image can't be shown: data:image/png;base64,AAAA</title>"), "{html}");
        assert!(html.contains("The image can't be shown"), "{html}");
        assert!(!html.contains("<img"), "{html}");
        // a long address is cut
        let long = format!("data:image/png;base64,{}", "A".repeat(400));
        let html = document_html(&resp(Vec::new(), "image/gif", &long));
        assert!(html.len() < 1500 && html.contains("..."), "{}", html.len());
        // nothing in an address is markup
        let html = document_html(&resp(Vec::new(), "image/png", "data:image/png,<b>\"&x"));
        assert!(!html.contains("<b>") && html.contains("&lt;b&gt;") && html.contains("&quot;") && html.contains("&amp;x"), "{html}");
    }

    #[cfg(feature = "images")]
    #[test]
    fn a_readable_picture_and_an_svg_stay_pictures() {
        // a 1x1 PNG
        let png: &[u8] = &[
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, 0x49, 0x48, 0x44, 0x52, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 0x1f, 0x15, 0xc4, 0x89, 0, 0, 0, 0x0d, 0x49, 0x44,
            0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xff, 0xff, 0x3f, 0, 5, 0xfe, 2, 0xfe, 0xa7, 0x35, 0x81, 0x84, 0, 0, 0, 0, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ];
        let html = document_html(&resp(png.to_vec(), "image/png", "https://example.test/a.png"));
        assert!(html.contains("<img src="), "{html}");
        let html = document_html(&resp(b"<svg xmlns='http://www.w3.org/2000/svg'/>".to_vec(), "image/svg+xml", "https://example.test/a.svg"));
        assert!(html.contains("<img src="), "{html}");
    }
}

#[cfg(test)]
mod download_tests {
    use super::*;

    #[test]
    fn a_download_never_takes_the_name_of_a_file_that_is_there() {
        let dir = std::env::temp_dir().join(format!("invis-dl-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(unique_path(&dir, "report.pdf"), dir.join("report.pdf"));
        std::fs::write(dir.join("report.pdf"), b"x").unwrap();
        assert_eq!(unique_path(&dir, "report.pdf"), dir.join("report (1).pdf"));
        std::fs::write(dir.join("report (1).pdf"), b"x").unwrap();
        assert_eq!(unique_path(&dir, "report.pdf"), dir.join("report (2).pdf"));
        // no extension, and a name that is only an extension
        std::fs::write(dir.join("LICENSE"), b"x").unwrap();
        assert_eq!(unique_path(&dir, "LICENSE"), dir.join("LICENSE (1)"));
        std::fs::write(dir.join(".profile"), b"x").unwrap();
        assert_eq!(unique_path(&dir, ".profile"), dir.join(".profile (1)"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A page with scripting, laid out, its first scripts run.
    fn page_of(html: &str) -> (Page, std::rc::Rc<std::cell::RefCell<invisium::text::FontSystem>>) {
        let cfg = invisium::page::PageConfig { scripting: true, ..Default::default() };
        let mut page = Page::new("https://example.test/dir/page", html, url_join(), (400.0, 300.0), cfg);
        let fonts = std::rc::Rc::new(std::cell::RefCell::new(invisium::text::FontSystem::new()));
        page.set_fonts(fonts.clone());
        page.update(&mut fonts.borrow_mut());
        for t in 0..4 {
            page.pump(t as f64);
        }
        page.update(&mut fonts.borrow_mut());
        (page, fonts)
    }

    /// An RGBA PNG of `w` x `h` pixels: one stored (uncompressed) deflate block.
    pub(super) fn tiny_png(w: u32, h: u32) -> Vec<u8> {
        fn crc(data: &[u8]) -> u32 {
            let mut c = 0xffff_ffffu32;
            for &b in data {
                c ^= b as u32;
                for _ in 0..8 {
                    c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
                }
            }
            !c
        }
        fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            let mut typed = kind.to_vec();
            typed.extend_from_slice(data);
            out.extend_from_slice(&typed);
            out.extend_from_slice(&crc(&typed).to_be_bytes());
        }
        let mut raw = Vec::new();
        for y in 0..h {
            raw.push(0); // no filter
            for x in 0..w {
                raw.extend_from_slice(&[(x * 80) as u8, (y * 120) as u8, 200, 255]);
            }
        }
        let (mut a, mut b) = (1u32, 0u32);
        for &x in &raw {
            a = (a + x as u32) % 65521;
            b = (b + a) % 65521;
        }
        let mut z = vec![0x78, 0x01, 0x01];
        z.extend_from_slice(&(raw.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(raw.len() as u16)).to_le_bytes());
        z.extend_from_slice(&raw);
        z.extend_from_slice(&((b << 16) | a).to_be_bytes());
        let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&w.to_be_bytes());
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        chunk(&mut out, b"IHDR", &ihdr);
        chunk(&mut out, b"IDAT", &z);
        chunk(&mut out, b"IEND", &[]);
        out
    }

    #[test]
    fn an_image_from_a_blob_address_gets_its_natural_size_without_the_network() {
        let png = tiny_png(3, 2);
        let list = png.iter().map(|b| b.to_string()).collect::<Vec<_>>().join(",");
        let html = format!(
            "<body style='margin:0'><canvas id=c width=3 height=2></canvas><script>var img = document.createElement('img'); img.id = 'i';
            var ctx = document.getElementById('c').getContext('2d');
            img.onload = function () {{
                ctx.drawImage(img, 0, 0);
                console.log('loaded ' + img.naturalWidth + 'x' + img.naturalHeight + ' ' + Array.from(ctx.getImageData(0, 0, 2, 1).data).join(','));
            }};
            img.src = URL.createObjectURL(new Blob([new Uint8Array([{list}])], {{ type: 'image/png' }}));
            URL.revokeObjectURL(img.src);
            document.body.appendChild(img);</script>"
        );
        let (mut page, fonts) = page_of(&html);
        let reqs = page.take_requests();
        assert_eq!(reqs.len(), 1);
        let r = &reqs[0];
        assert!(r.url.starts_with("blob:https://example.test/") && r.kind == ResKind::Image);
        let local = r.local.as_ref().expect("the page resolved the address itself");
        let (bytes, mime) = (local.bytes().to_vec(), local.mime().to_string());
        assert_eq!((bytes.as_slice(), mime.as_str()), (png.as_slice(), "image/png"));
        let img = decode_image_bytes(&bytes, &mime).expect("a valid PNG");
        assert_eq!((img.orig_w, img.orig_h), (3, 2));
        image_arrived(&mut page, &r.url, img, 1);
        page.pump(10.0);
        page.update(&mut fonts.borrow_mut());
        let b = page.layout().box_for_node(page.document().element_by_id("i"));
        let bx = &page.layout().boxes[b as usize];
        assert_eq!((bx.w, bx.h), (3.0, 2.0));
        // `load` came as a task, and the image drew on a canvas
        let log: Vec<String> = page.take_console().into_iter().map(|m| m.text).collect();
        assert!(log.iter().any(|l| l == "loaded 3x2 0,0,200,255,80,0,200,255"), "{log:?}");
    }

    #[test]
    fn a_canvas_png_decodes_with_the_image_decoder_and_fetched_pixels_keep_their_origin() {
        let (mut page, fonts) = page_of(
            "<canvas id=c width=5 height=3></canvas><script>
            var ctx = document.getElementById('c').getContext('2d');
            ctx.fillStyle = 'rgba(200, 10, 30, 0.5)'; ctx.fillRect(0, 0, 3, 3);
            ctx.fillStyle = '#0a0'; ctx.fillRect(3, 1, 2, 2);
            window.url = document.getElementById('c').toDataURL();
            window.want = Array.from(ctx.getImageData(0, 0, 5, 3).data).join(',');
            var mk = function (u, co) { var i = new Image(); if (co) i.crossOrigin = co; i.src = u; return i; };
            window.imgs = [mk('https://example.test/a.png'), mk('https://example.test/r.png'), mk('https://other.test/c.png', 'anonymous')];
            </script>",
        );
        page.eval("console.log(url); console.log(want);");
        let log: Vec<String> = page.take_console().into_iter().map(|m| m.text).collect();
        let b64 = log[0].strip_prefix("data:image/png;base64,").expect("a PNG address");
        let bytes = base64_test_decode(b64);
        let img = decode_image_bytes(&bytes, "image/png").expect("the image decoder reads it");
        let got: Vec<String> = img.rgba.iter().map(|b| b.to_string()).collect();
        assert_eq!((img.width, img.height), (5, 3));
        assert_eq!(got.join(","), log[1]);
        // what the network said travels with the pixels: a redirect to another origin taints,
        // a CORS answer does not
        let reqs = page.take_requests();
        assert_eq!(reqs.iter().find(|r| r.url.ends_with("c.png")).and_then(|r| r.cors), Some(0));
        let pic = |final_url: Option<&str>, cors: bool| DecodedImage { width: 1, height: 1, rgba: vec![1, 2, 3, 255], orig_w: 1, orig_h: 1, final_url: final_url.map(String::from), cors };
        image_arrived(&mut page, "https://example.test/a.png", pic(None, false), 1);
        image_arrived(&mut page, "https://example.test/r.png", pic(Some("https://other.test/x.png"), false), 2);
        image_arrived(&mut page, "https://other.test/c.png", pic(None, true), 3);
        page.pump(10.0);
        page.update(&mut fonts.borrow_mut());
        page.eval(
            "imgs.forEach(function (i, k) { var c = document.createElement('canvas'), x = c.getContext('2d'); x.drawImage(i, 0, 0);
             try { console.log(k + ' ' + x.getImageData(0, 0, 1, 1).data.join(',')); } catch (e) { console.log(k + ' ' + e.name); } });",
        );
        let log: Vec<String> = page.take_console().into_iter().map(|m| m.text).collect();
        assert_eq!(log, ["0 1,2,3,255", "1 SecurityError", "2 1,2,3,255"]);
    }

    fn base64_test_decode(s: &str) -> Vec<u8> {
        let val = |c: u8| match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            _ => 63,
        } as u32;
        let s: Vec<u8> = s.bytes().filter(|&c| c != b'=').collect();
        let mut out = Vec::new();
        for q in s.chunks(4) {
            let mut n = 0u32;
            for (i, &c) in q.iter().enumerate() {
                n |= val(c) << (18 - 6 * i);
            }
            out.extend_from_slice(&n.to_be_bytes()[1..q.len()]);
        }
        out
    }

    #[test]
    fn a_blob_download_is_saved_with_a_safe_name_and_its_exact_bytes() {
        // never the user's real Downloads folder
        let dir = test_downloads();
        let (mut page, _fonts) = page_of(
            r#"<style>body { margin: 0 } button { display: block; height: 40px }</style><button id=go>save</button><script>
            var bytes = new Uint8Array(300);
            for (var i = 0; i < bytes.length; i++) bytes[i] = (i * 7) & 255;
            var url = URL.createObjectURL(new Blob([bytes], { type: 'application/octet-stream' }));
            var names = ['..\\..\\x.bin', 'report' + String.fromCharCode(0x202E) + 'fdp.exe'];
            document.getElementById('go').onclick = function () {
                var a = document.createElement('a');
                a.href = url;
                a.download = names.shift();
                a.click();
            };
            </script>"#,
        );
        let (url, name, bytes, mime) = match page.click(10.0, 10.0, false) {
            invisium::page::PageAction::Download { url, name, bytes: Some(b), mime, .. } => (url, name, b, mime),
            other => panic!("expected a blob download, got {other:?}"),
        };
        let want: Vec<u8> = (0..300u32).map(|i| ((i * 7) & 255) as u8).collect();
        assert_eq!(&*bytes, &want[..]);
        let name = download_name(&name, &url, &mime);
        assert_eq!(name, "x.bin");
        // the application's path: written off the UI thread, reported as a download
        let (tx, rx) = std::sync::mpsc::channel::<NetEvent>();
        let tx = std::sync::Mutex::new(tx);
        let sink: Sink = Arc::new(move |ev| {
            let _ = tx.lock().unwrap().send(ev);
        });
        assert!(save_download(&sink, name.clone(), bytes.to_vec()).is_some());
        let wait = |want_name: &str| {
            let mut saved = None;
            while let Ok(ev) = rx.recv_timeout(std::time::Duration::from_secs(10)) {
                match ev {
                    NetEvent::Download { tab: 0, update: DownloadUpdate::Started { name, path, total }, .. } => {
                        assert_eq!((name.as_str(), total), (want_name, Some(300)));
                        saved = Some(path);
                    }
                    NetEvent::Download { update: DownloadUpdate::Finished(r), .. } => {
                        assert!(r.is_ok());
                        break;
                    }
                    NetEvent::Download { update: DownloadUpdate::Refused(why), .. } => panic!("refused: {why}"),
                    _ => {}
                }
            }
            saved.expect("the download started")
        };
        let path = wait("x.bin");
        assert_eq!(path, dir.join("x.bin"));
        assert_eq!(std::fs::read(&path).unwrap(), want);
        #[cfg(windows)]
        assert_eq!(std::fs::read_to_string(dir.join("x.bin:Zone.Identifier")).unwrap(), "[ZoneTransfer]\r\nZoneId=3\r\n");
        // a second one never overwrites the first
        assert_eq!(write_download(&dir, &name, b"two").unwrap(), dir.join("x (1).bin"));
        assert_eq!(std::fs::read(&path).unwrap(), want);
        // a program under a name that hides its extension: made visible and defused
        page.update(&mut _fonts.borrow_mut());
        let (url, name, bytes, mime) = match page.click(10.0, 10.0, false) {
            invisium::page::PageAction::Download { url, name, bytes: Some(b), mime, .. } => (url, name, b, mime),
            other => panic!("expected a blob download, got {other:?}"),
        };
        let (name, defused) = defuse_page_file(download_name(&name, &url, &mime));
        assert_eq!((name.as_str(), defused), ("report_fdp.exe.download", true));
        assert!(save_download(&sink, name, bytes.to_vec()).is_some());
        let path = wait("report_fdp.exe.download");
        assert_eq!(std::fs::read(&path).unwrap(), want);
        #[cfg(windows)]
        assert!(std::fs::read_to_string(dir.join("report_fdp.exe.download:Zone.Identifier")).unwrap().contains("ZoneId=3"));
        for f in ["x.bin", "x (1).bin", "report_fdp.exe.download"] {
            let _ = std::fs::remove_file(dir.join(f));
        }
    }

    #[test]
    fn a_file_that_is_gone_is_not_made_again_by_its_mark() {
        let dir = test_downloads();
        let moved = dir.join("moved-away.bin");
        mark_from_internet(&moved);
        assert!(!moved.exists(), "marking recreated a file the user moved");
    }

    #[test]
    fn program_files_a_page_makes_are_defused_and_object_addresses_never_navigate() {
        for program in [
            "setup.exe", "a.EXE", "x.js", "y.Ps1", "z.lnk", "w.exe. . ", "v.msix", "u.application", "t.chm", "s.msc", "r.PY", "q.pyw", "p.iso", "o.vhdx", "n.library-ms", "m.search-ms",
            "l.settingcontent-ms", "k.docm", "j.XLSM", "i.pptm", "h.appinstaller", "g.msixbundle", "f.psm1", "e.ps1xml", "d.mht", "c.xll", "b.ws", "a.vb", "z.sct", "y.wsc", "x.shs", "w.diagcab",
        ] {
            assert!(is_program_name(program), "{program}");
        }
        for plain in ["report.pdf", "photo.png", "noext", "exe", "archive.zip", "a.exe.txt"] {
            assert!(!is_program_name(plain), "{plain}");
        }
        assert_eq!(defuse_page_file("w.exe. .".into()), ("w.exe.download".to_string(), true));
        assert_eq!(defuse_page_file("notes.txt".into()), ("notes.txt".to_string(), false));
        for blob in ["blob:https://example.test/x", " BLOB:null/y", "\u{0}blob:x"] {
            assert!(is_object_address(blob), "{blob:?}");
        }
        for other in ["https://example.test/blob:x", "data:,blob:", "blo", "é"] {
            assert!(!is_object_address(other), "{other:?}");
        }
    }

    #[test]
    fn hostile_download_names_are_made_safe() {
        let blob = "blob:https://example.test/00000000-0000-4000-8000-000000000000";
        assert_eq!(download_name("..\\..\\x", blob, ""), "x");
        assert_eq!(download_name("../../etc/passwd", blob, ""), "passwd");
        assert_eq!(download_name("C:\\Windows\\evil.dll", blob, ""), "evil.dll");
        assert_eq!(download_name("CON", blob, ""), "_CON");
        assert_eq!(download_name("nul.txt", blob, ""), "_nul.txt");
        assert_eq!(download_name("lpt1", blob, ""), "_lpt1");
        assert_eq!(download_name("a<b>c:d|e?.txt", blob, ""), "a_b_c_d_e_.txt");
        assert_eq!(download_name(" ..hidden.. ", blob, ""), "hidden");
        let long = download_name(&format!("{}.pdf", "a".repeat(5000)), blob, "");
        assert!(long.len() <= 150 && long.ends_with(".pdf"), "{long}");
        let wide = download_name(&"é".repeat(5000), blob, "");
        assert!(!wide.is_empty() && wide.len() <= 150);
        // nothing usable: a name from the address or the type
        assert_eq!(download_name("", blob, "text/plain;charset=utf-8"), "download.txt");
        assert_eq!(download_name("...", "data:image/png;base64,AAAA", "image/png"), "download.png");
        assert_eq!(download_name("", "https://example.test/files/report%20v2.pdf", ""), "report v2.pdf");
        assert_eq!(download_name("", "https://example.test/", ""), "download");
        // invisible formatting is made visible before extensions and device names are judged
        assert_eq!(download_name("report\u{202E}fdp.exe", blob, ""), "report_fdp.exe");
        assert_eq!(download_name("a\u{2066}b\u{2069}\u{200B}\u{200F}\u{2060}\u{2064}\u{FEFF}\u{00AD}\u{061C}\u{2028}\u{2029}.txt", blob, ""), "a_b__________.txt");
        assert_eq!(download_name("CON\u{200B}", blob, ""), "CON_");
        assert_eq!(download_name("\u{202E}", blob, "text/plain"), "_");
    }

    #[test]
    fn only_what_a_tab_cannot_show_is_kept_as_a_file() {
        for shown in ["", "text/html", "application/xhtml+xml", "image/png", "text/plain", "application/json", "image/svg+xml", "text/javascript"] {
            assert!(shown_in_tab(shown), "{shown}");
        }
        for kept in ["application/pdf", "application/zip", "application/octet-stream", "video/mp4", "audio/mpeg", "application/x-msdownload"] {
            assert!(!shown_in_tab(kept), "{kept}");
        }
    }
}

#[cfg(test)]
mod origin_tests {
    use super::*;

    /// What the page's first script logs, with the browser's own address parser.
    fn first_log(url: &str, script: &str) -> String {
        let cfg = invisium::page::PageConfig { scripting: true, ..Default::default() };
        let mut page = Page::new(url, &format!("<body><script>{script}</script>"), url_join(), (400.0, 300.0), cfg);
        page.pump(0.0);
        page.take_console().into_iter().map(|m| m.text).next().unwrap_or_default()
    }

    #[test]
    fn origins_come_from_the_address_parser() {
        let made = "console.log(URL.createObjectURL(new Blob(['x'])))";
        // a backslash ends the host, as the parser reads it: the origin is good.test
        let u = first_log("https://good.test\\@evil.test/", made);
        assert!(u.starts_with("blob:https://good.test/"), "{u}");
        // user information and case are no part of an origin; a default port is not either
        let u = first_log("HTTPS://user:pw@Good.Test:443/x", made);
        assert!(u.starts_with("blob:https://good.test/"), "{u}");
        // two local files: opaque, nothing shared
        let u = first_log("file:///C:/a.html", made);
        assert!(u.starts_with("blob:null/"), "{u}");
    }
}
