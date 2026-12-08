//! Bookmark folders, one level: a bookmark is at the top level or in one folder; a folder can be
//! made, renamed and deleted (its bookmarks go to the top level, they are not deleted), and a
//! bookmark moved between them. In the file a folder is a `#folder\t<name>` line (see
//! `bookmarks.rs`), which the first version's reader skips as a comment.

use super::{Bookmarks, MAX_BOOKMARKS};
use crate::library::clean;

/// The line that starts a folder in the file.
pub const FOLDER_LINE: &str = "#folder\t";
pub const MAX_FOLDERS: usize = 200;
/// Longest folder name (characters).
pub const MAX_FOLDER_NAME: usize = 100;

/// A folder name as kept: one line of text, trimmed, at most `MAX_FOLDER_NAME` characters;
/// `None` if nothing is left.
pub fn folder_name(raw: &str) -> Option<String> {
    let t: String = clean(raw.trim()).chars().take(MAX_FOLDER_NAME).collect();
    let t = t.trim().to_string();
    (!t.is_empty()).then_some(t)
}

fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// The folders as a file is read: the folder the following lines are in.
#[derive(Default)]
pub(crate) struct FolderList {
    pub names: Vec<String>,
    pub current: String,
}

impl FolderList {
    /// A `#folder` line: later bookmarks go into that folder (an empty name, or one past the
    /// most folders, means the top level; a name seen before means that folder again).
    pub fn begin(&mut self, raw: &str) {
        self.current = match folder_name(raw) {
            Some(n) => match self.names.iter().find(|f| same_name(f, &n)) {
                Some(f) => f.clone(),
                None if self.names.len() < MAX_FOLDERS => {
                    self.names.push(n.clone());
                    n
                }
                None => String::new(),
            },
            None => String::new(),
        };
    }
}

impl Bookmarks {
    /// The folders, in order.
    pub fn folders(&self) -> &[String] {
        &self.folders
    }

    fn folder_index(&self, name: &str) -> Option<usize> {
        self.folders.iter().position(|f| f == name)
    }

    /// Make a folder (at the end). False if the name is empty, taken (in any case) or there are
    /// as many folders as may be.
    pub fn add_folder(&mut self, raw: &str) -> bool {
        let Some(n) = folder_name(raw) else { return false };
        if self.folders.len() >= MAX_FOLDERS || self.folders.iter().any(|f| same_name(f, &n)) {
            return false;
        }
        self.folders.push(n);
        true
    }

    /// Rename folder `old`; its bookmarks stay in it. False if there is no such folder or the
    /// new name is empty or another folder's.
    pub fn rename_folder(&mut self, old: &str, raw: &str) -> bool {
        let (Some(i), Some(n)) = (self.folder_index(old), folder_name(raw)) else { return false };
        if self.folders.iter().enumerate().any(|(j, f)| j != i && same_name(f, &n)) {
            return false;
        }
        for b in self.items.iter_mut().filter(|b| b.folder == old) {
            b.folder = n.clone();
        }
        self.folders[i] = n;
        true
    }

    /// Delete folder `name`: its bookmarks go to the top level (after the ones there), none is
    /// deleted. False if there is no such folder.
    pub fn delete_folder(&mut self, name: &str) -> bool {
        let Some(i) = self.folder_index(name) else { return false };
        self.folders.remove(i);
        let (mut moved, mut rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.items).into_iter().partition(|b| b.folder == name);
        for b in &mut moved {
            b.folder.clear();
        }
        rest.extend(moved);
        self.items = rest;
        debug_assert!(self.items.len() <= MAX_BOOKMARKS);
        true
    }

    /// Move the bookmark for `url` to the end of `folder` ("" is the top level). False if there
    /// is no such bookmark or folder, or it is there already.
    pub fn move_to(&mut self, url: &str, folder: &str) -> bool {
        if !folder.is_empty() && self.folder_index(folder).is_none() {
            return false;
        }
        let Some(i) = self.items.iter().position(|b| b.url == url) else { return false };
        if self.items[i].folder == folder {
            return false;
        }
        let mut b = self.items.remove(i);
        b.folder = folder.to_string();
        self.items.push(b);
        true
    }
}

#[cfg(test)]
#[path = "bookmark_folders_tests.rs"]
mod tests;
