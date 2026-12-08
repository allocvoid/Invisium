//! Bookmarks: a list in the user's order, each at the top level or in one folder (one level of
//! folders: `bookmark_folders.rs`). Always on disk.
//!
//! File format (`bookmarks.txt` in the settings folder, UTF-8, one bookmark per line, in order):
//! `<address>\t<title>`; lines starting with `#` are ignored by the reader of the first version
//! (the first line names the format). Version 2 adds folders as such lines, so a file written
//! now is still read whole by the older code (it shows every bookmark at the top level): the
//! top-level bookmarks come first, then for each folder a line `#folder\t<name>` followed by
//! its bookmarks. Fields never hold control characters, so a tab or line break cannot come
//! from a field. Bad lines (no tab, not an `http` / `https` address, an address seen before)
//! are skipped.

use crate::library::{clean, web_address, MAX_LINES};
use std::collections::HashSet;

#[path = "bookmark_folders.rs"]
pub mod folders;

pub const MAX_BOOKMARKS: usize = 10_000;
pub const BOOKMARKS_FILE: &str = "bookmarks.txt";
const HEADER: &str = "# InvisBrowser bookmarks v2";

#[derive(Clone, Debug, PartialEq)]
pub struct Bookmark {
    pub url: String,
    pub title: String,
    /// The folder it is in; "" at the top level.
    pub folder: String,
}

#[derive(Default, Debug)]
pub struct Bookmarks {
    items: Vec<Bookmark>,
    /// The folders, in the user's order (a folder may be empty).
    folders: Vec<String>,
}

impl Bookmarks {
    pub fn items(&self) -> &[Bookmark] {
        &self.items
    }

    fn find(&self, url: &str) -> Option<usize> {
        self.items.iter().position(|b| b.url == url)
    }

    pub fn contains(&self, url: &str) -> bool {
        self.find(url).is_some()
    }

    /// Add `url` (at the end), kept without credentials. False if it may not be bookmarked (not
    /// a web address, or longer than `MAX_FIELD`), is already, or the list is full.
    pub fn add(&mut self, url: &str, title: &str) -> bool {
        if self.items.len() >= MAX_BOOKMARKS {
            return false;
        }
        let Some(url) = web_address(url) else { return false };
        if self.contains(&url) {
            return false;
        }
        let title = clean(title.trim());
        self.items.push(Bookmark { url, title, folder: String::new() });
        true
    }

    pub fn remove(&mut self, url: &str) -> bool {
        match self.find(url) {
            Some(i) => {
                self.items.remove(i);
                true
            }
            None => false,
        }
    }

    /// Add or remove the bookmark for `url`: `Some(true)` added, `Some(false)` removed, `None`
    /// refused (not a web address, or the list is full).
    pub fn toggle(&mut self, url: &str, title: &str) -> Option<bool> {
        let url = web_address(url)?;
        if self.remove(&url) {
            return Some(false);
        }
        self.add(&url, title).then_some(true)
    }

    pub fn rename(&mut self, url: &str, title: &str) -> bool {
        match self.find(url) {
            Some(i) => {
                self.items[i].title = clean(title.trim());
                true
            }
            None => false,
        }
    }

    /// Move the bookmark for `url` one place up (`up`) or down among those in its folder. True
    /// if it moved.
    pub fn shift(&mut self, url: &str, up: bool) -> bool {
        let Some(i) = self.find(url) else { return false };
        let same = |j: &usize| self.items[*j].folder == self.items[i].folder;
        let j = if up { (0..i).rev().find(same) } else { (i + 1..self.items.len()).find(same) };
        match j {
            Some(j) => {
                self.items.swap(i, j);
                true
            }
            None => false,
        }
    }

    pub fn to_text(&self) -> String {
        let mut out = String::with_capacity(64 + self.items.len() * 96);
        out.push_str(HEADER);
        out.push('\n');
        for b in self.items.iter().filter(|b| b.folder.is_empty()) {
            out.push_str(&format!("{}\t{}\n", b.url, b.title));
        }
        for f in &self.folders {
            out.push_str(&format!("{}{f}\n", folders::FOLDER_LINE));
            for b in self.items.iter().filter(|b| &b.folder == f) {
                out.push_str(&format!("{}\t{}\n", b.url, b.title));
            }
        }
        out
    }

    /// Read a file's text (untrusted: fields bounded, bad lines skipped, an address kept once,
    /// at most `MAX_BOOKMARKS` kept and `MAX_LINES` lines looked at: the work is bounded
    /// whatever the file holds).
    pub fn from_text(text: &str) -> Bookmarks {
        let mut items = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        let mut kept: HashSet<String> = HashSet::new();
        let mut list = folders::FolderList::default();
        for line in text.lines().filter(|l| !l.starts_with('#') || l.starts_with(folders::FOLDER_LINE)).take(MAX_LINES) {
            if let Some(name) = line.strip_prefix(folders::FOLDER_LINE) {
                list.begin(name);
                continue;
            }
            if items.len() >= MAX_BOOKMARKS {
                break;
            }
            let Some((url, title)) = line.split_once('\t') else { continue };
            // (a line repeating an address already looked at costs no parsing)
            if !seen.insert(url) {
                continue;
            }
            let Some(url) = web_address(url) else { continue };
            if kept.insert(url.clone()) {
                items.push(Bookmark { url, title: clean(title.trim()), folder: list.current.clone() });
            }
        }
        Bookmarks { items, folders: list.names }
    }
}
