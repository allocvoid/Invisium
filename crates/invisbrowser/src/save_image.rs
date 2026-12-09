//! Files whose bytes a page made (`blob:` and `data:` addresses): "Save image" from the
//! browser's menu and a page's own downloads of them.
//!
//! - The WINDOW names the file: a name the page suggested (`<a download>`) made safe, else
//!   "image" or "download" with an extension from what the bytes are (sniffed here), never text
//!   from the address and never the type the page declared. A program's name is defused.
//! - A `data:` address is decoded here and written like a `blob:` one; it is never handed to
//!   the network stack (whose name for it would be cut from the address).
//! - "Save image" on a `blob:` picture asks the page that owns it for the bytes
//!   (`ToPage::SaveImage`); the page's host answers through the ordinary download path
//!   (`Ask::Download` with a held body, `ToPage::TakeBody`), so the size and per-tab bounds of
//!   `download_from_page` apply, and the name it suggests is empty.

use crate::app::Browser;
use crate::host::PageHost;
use crate::loader;
use crate::msg::{Ask, FromPage};
use invisium::page::PageAction;

/// The extension for what the bytes are (with its dot), "" if they are nothing known.
pub fn sniffed_extension(b: &[u8]) -> &'static str {
    let starts = |m: &[u8]| b.starts_with(m);
    let head = &b[..b.len().min(512)];
    let text = match std::str::from_utf8(head) {
        Ok(t) => Some(t),
        // a multi-byte character cut by the 512-byte window is still text
        Err(e) if e.error_len().is_none() => std::str::from_utf8(&head[..e.valid_up_to()]).ok(),
        Err(_) => None,
    };
    if starts(b"\x89PNG\r\n\x1a\n") {
        ".png"
    } else if starts(b"\xff\xd8\xff") {
        ".jpg"
    } else if starts(b"GIF87a") || starts(b"GIF89a") {
        ".gif"
    } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        ".webp"
    } else if b.len() >= 12 && &b[4..8] == b"ftyp" && (&b[8..12] == b"avif" || &b[8..12] == b"avis") {
        ".avif"
    } else if starts(b"BM") && b.len() >= 26 {
        ".bmp"
    } else if starts(b"\0\0\x01\0") {
        ".ico"
    } else if starts(b"%PDF-") {
        ".pdf"
    } else if starts(b"PK\x03\x04") {
        ".zip"
    } else if let Some(t) = text.filter(|t| !t.contains('\0')) {
        if t.trim_start_matches('\u{feff}').trim_start().starts_with('<') && t.to_ascii_lowercase().contains("<svg") {
            ".svg"
        } else if b.is_empty() {
            ""
        } else {
            ".txt"
        }
    } else {
        ""
    }
}

/// The name a file a page made is saved under (see the module comment).
pub fn page_file_name(suggested: &str, bytes: &[u8]) -> String {
    let own = loader::safe_file_name(suggested);
    let name = if own.is_empty() {
        let ext = sniffed_extension(bytes);
        let stem = if matches!(ext, ".png" | ".jpg" | ".gif" | ".webp" | ".avif" | ".bmp" | ".ico" | ".svg") { "image" } else { "download" };
        format!("{stem}{ext}")
    } else {
        own
    };
    loader::defuse_page_file(name).0
}

/// The name of a `data:` address a tab does not show (navigated to, written to disk as it
/// arrives, so its bytes cannot be looked at first): "download" with the extension of a
/// harmless declared type (`loader::download_name`'s list, no program types), never text from
/// the address; defused all the same.
pub fn data_document_name(mime: &str) -> String {
    loader::defuse_page_file(loader::download_name("", "data:", mime)).0
}

impl Browser {
    /// Save a `data:` address (already allowed by `download_from_page`): decoded here and
    /// written under the window's name. `tab` / `size` are for the page-made bookkeeping.
    /// The address is decoded and its bytes sniffed on the writing thread: a large one never
    /// holds up the window (`download_from_page` bounds its length first).
    pub(crate) fn save_data_address(&mut self, tab: u64, url: &str, name: &str, size: u64) {
        let (url, name) = (url.to_string(), name.to_string());
        let made = move || {
            let (_, bytes) = invisium_net::parse_data_url(url.trim()).ok_or("Download refused: the data address is not valid")?;
            Ok((page_file_name(&name, &bytes), bytes))
        };
        match loader::save_download_made(&self.sink, made) {
            Some(id) => self.page_made.push((id, tab, size)),
            None => self.say("There is no Downloads folder to save the file in"),
        }
    }
}

/// The page thread's side of "Save image" for a `blob:` picture (`ToPage::SaveImage`): the
/// bytes the address names for this document go out as a download with no suggested name.
pub(crate) fn host_save_image(h: &mut PageHost, url: String) {
    let Some(lp) = h.page.as_ref() else { return };
    let nav = lp.nav;
    // The bytes are already here, so nothing is asked of the network: the asker is the document itself.
    let (by, by_local, lp_above) = (lp.page.origin(), lp.page.served_local, lp.page.above_origins().to_vec());
    match lp.page.blob_body(&url) {
        Some(body) => {
            let mime = body.mime().to_string();
            h.ask(PageAction::Download { url, name: String::new(), bytes: Some(body), mime, by, by_local, above: lp_above }, nav, true);
        }
        None => h.out.push(FromPage::Action { nav, ask: Ask::Notice("Save image: the picture's data is no longer there".into()), user: true }),
    }
}

#[cfg(test)]
#[path = "save_image_tests.rs"]
mod tests;
