//! `<a download>`: which activations may save a file, and what the embedder is handed.
//!
//! A page may start a download only in answer to the user: while a user input event is
//! handled, or by script within 5 seconds of the last one. A download that starts consumes
//! that input: the next one needs a new physical input (a button or key going down; the
//! mouseup and click of the same press are no new input), and a document starts at most 10
//! per minute.
//! Every time stamp here is the page clock (`Page::clock_ms`).

use super::blobs::is_blob;
use super::{Page, PageAction};

/// A download started by script must follow a user input within this long (milliseconds).
const ACTIVATION_MS: f64 = 5000.0;
/// Downloads one document may start per minute.
const MAX_DOWNLOADS_PER_MINUTE: usize = 10;
/// The largest file a page may hand over from its own bytes (`blob:` or `data:`).
pub(crate) const MAX_PAGE_DOWNLOAD: usize = 512 << 20;

/// Download bookkeeping of one document.
pub(crate) struct DownloadState {
    /// Page time of the last user input event.
    pub last_input_ms: f64,
    /// A download already used the user's current physical input (a button press or a key
    /// press). The events one press makes (mousedown, mouseup, click) are one input: only the
    /// next press (`new_input`) allows another download.
    pub used: bool,
    /// Page times of the downloads this document started in the last minute.
    pub stamps: Vec<f64>,
}

impl Default for DownloadState {
    fn default() -> Self {
        DownloadState { last_input_ms: f64::NEG_INFINITY, used: false, stamps: Vec::new() }
    }
}

impl DownloadState {
    /// A user input event (press, release, click, key) reached this document at page time
    /// `now`. It renews how recent the input is, not whether a download may use it.
    pub fn user_input(&mut self, now: f64) {
        self.last_input_ms = now;
    }

    /// A new physical input began in this document: a pointer button or a key went down.
    pub fn new_input(&mut self) {
        self.used = false;
    }
}

pub(super) fn link_download(page: &mut Page, url: String, name: String, new_tab: bool, now: f64, user: bool) -> Result<PageAction, String> {
    let low = url.trim_start().to_ascii_lowercase();
    let bytes = if is_blob(&low) {
        match page.find_blob(&url) {
            Some(e) => Some(e),
            None => return Err(format!("Download of {url} failed: no such blob address (it may have been revoked)")),
        }
    } else if low.starts_with("data:") {
        None
    } else if low.starts_with("http://") || low.starts_with("https://") {
        // a download attribute only counts for the page's own origin; elsewhere the
        // server decides, as if the attribute were not there
        if Some(super::frames::origin_of(&page.join, &url)) != page.blob_origin() {
            return Ok(PageAction::Navigate { url, new_tab });
        }
        None
    } else if low.starts_with("javascript:") {
        return Ok(PageAction::None);
    } else {
        return Ok(PageAction::Navigate { url, new_tab });
    };
    let shown = short(&url);
    let d = &mut page.dl;
    if d.used || !(user || now - d.last_input_ms <= ACTIVATION_MS) {
        return Err(format!("Download of {shown} refused: a page may only start a download in answer to the user"));
    }
    d.stamps.retain(|&t| now - t < 60_000.0 && t <= now);
    if d.stamps.len() >= MAX_DOWNLOADS_PER_MINUTE {
        return Err(format!("Download of {shown} refused: too many downloads from this page"));
    }
    let size = bytes.as_ref().map_or(if low.starts_with("data:") { url.len() } else { 0 }, |e| e.bytes().len());
    if size > MAX_PAGE_DOWNLOAD {
        return Err(format!("Download of {shown} refused: a file a page makes may be at most 512 MiB"));
    }
    d.stamps.push(now);
    d.used = true;
    // the embedder gets a handle on the bytes, not a copy: they stay counted where they are
    let (bytes, mime) = match bytes {
        Some(e) => {
            let mime = e.mime.clone();
            (Some(super::blobs::LocalBody(e)), mime)
        }
        None => (None, String::new()),
    };
    Ok(PageAction::Download { url, name, bytes, mime, by: page.origin(), by_local: page.served_local, above: page.xdoc.above.clone() })
}

/// An address as a console line shows it (a `data:` address can be huge).
fn short(url: &str) -> String {
    if url.len() <= 120 {
        return url.to_string();
    }
    let mut cut = 100;
    while !url.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}...", &url[..cut])
}

#[cfg(test)]
mod tests {
    use super::super::blobs::BlobEntry;
    use super::super::{Page, PageAction, PageConfig, PickedFile};
    use std::rc::Rc;

    #[test]
    fn a_page_file_over_the_size_bound_is_refused() {
        let join: super::super::UrlJoin = Rc::new(|_: &str, r: &str| Some(r.to_string()));
        let mut p = Page::new("https://example.test/", "<p>x</p>", join, (100.0, 100.0), PageConfig::default());
        // zeroed memory the system hands out lazily: nothing is written
        let big = Rc::new(PickedFile { name: "big".into(), mime: String::new(), last_modified_ms: 0.0, bytes: vec![0; super::MAX_PAGE_DOWNLOAD + 1] });
        let small = Rc::new(PickedFile { name: "small".into(), mime: String::new(), last_modified_ms: 0.0, bytes: vec![7; 3] });
        p.blob.registry.borrow_mut().insert("blob:https://example.test/big".into(), BlobEntry::picked(big, 0, super::MAX_PAGE_DOWNLOAD + 1, String::new()));
        p.blob.registry.borrow_mut().insert("blob:https://example.test/small".into(), BlobEntry::picked(small, 0, 3, String::new()));
        let r = p.link_download("blob:https://example.test/big".into(), "big.bin".into(), false, 0.0, true);
        assert!(matches!(&r, Err(t) if t.contains("at most 512 MiB")), "{:?}", r.is_ok());
        // the refusal used neither the activation nor the rate
        let r = p.link_download("blob:https://example.test/small".into(), "s.bin".into(), false, 0.0, true);
        assert!(matches!(r, Ok(PageAction::Download { bytes: Some(b), .. }) if *b == [7, 7, 7]));
    }
}
