//! A tab's session history: the addresses Back and Forward go through, each with what
//! `app_history.rs` knows of it (the document that made it by a same-document navigation, and
//! whether a page added it without the user). The marks live in the entry itself, so they are
//! cut and pushed with it and can never point at another entry. So does who asked for the
//! navigation that made it (`nav_by.rs`): every replay of the entry is sent as that document's.

use crate::nav_by::NavBy;
use std::ops::Index;

/// Which document made an entry without a load, and whether the user asked for it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DocMark {
    /// The document (`Tab::nav` of its navigation) and its own entry number.
    pub nav: u64,
    pub sid: u32,
    /// Added by the page without the user: Back / Forward pass over it.
    pub skip: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Entry {
    pub url: String,
    pub mark: Option<DocMark>,
    /// Its document sent the tab on to another without the user (`app_history.rs`): Back /
    /// Forward pass over it.
    pub left: bool,
    /// The document that asked for the navigation that made it (`None`: the user). A
    /// same-document entry has its document's.
    pub by: Option<NavBy>,
}

/// Most entries a tab keeps: past that the oldest go.
pub const MAX_ENTRIES: usize = 50;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TabHistory {
    entries: Vec<Entry>,
}

impl TabHistory {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&self, i: usize) -> Option<&String> {
        self.entries.get(i).map(|e| &e.url)
    }

    /// The address of entry `i`, to change in place (the entry's marks stay).
    pub fn get_mut(&mut self, i: usize) -> Option<&mut String> {
        self.entries.get_mut(i).map(|e| &mut e.url)
    }

    #[cfg(test)]
    pub fn last(&self) -> Option<&String> {
        self.entries.last().map(|e| &e.url)
    }

    pub fn truncate(&mut self, n: usize) {
        self.entries.truncate(n);
    }

    /// A new entry made by a load (no marks) that `by` asked for.
    pub(crate) fn push_by(&mut self, url: String, by: Option<NavBy>) {
        self.entries.push(Entry { url, mark: None, left: false, by });
    }

    /// Who asked for the navigation that made entry `i`.
    pub(crate) fn by(&self, i: usize) -> Option<&NavBy> {
        self.entries.get(i).and_then(|e| e.by.as_ref())
    }

    /// Entry `i` was made again by a navigation `by` asked for (it replaced the entry's document).
    pub(crate) fn set_by(&mut self, i: usize, by: Option<NavBy>) {
        if let Some(e) = self.entries.get_mut(i) {
            e.by = by;
        }
    }

    #[cfg(test)]
    pub fn insert(&mut self, i: usize, url: String) {
        self.entries.insert(i, Entry { url, mark: None, left: false, by: None });
    }

    #[cfg(test)]
    pub fn iter(&self) -> impl Iterator<Item = &String> {
        self.entries.iter().map(|e| &e.url)
    }

    pub(crate) fn mark(&self, i: usize) -> Option<DocMark> {
        self.entries.get(i).and_then(|e| e.mark)
    }

    pub(crate) fn set_mark(&mut self, i: usize, mark: Option<DocMark>) {
        if let Some(e) = self.entries.get_mut(i) {
            e.mark = mark;
        }
    }

    /// A same-document entry after the last one (its document's): who asked for that
    /// document is who asked for this one.
    pub(crate) fn push_marked(&mut self, url: String, mark: DocMark) {
        let by = self.entries.last().and_then(|e| e.by.clone());
        self.entries.push(Entry { url, mark: Some(mark), left: false, by });
    }

    pub(crate) fn set_left(&mut self, i: usize, left: bool) {
        if let Some(e) = self.entries.get_mut(i) {
            e.left = left;
        }
    }

    /// Back / Forward pass over entry `i`: a page added it by itself, or its document sent the
    /// tab on by itself.
    pub(crate) fn skipped(&self, i: usize) -> bool {
        self.entries.get(i).is_some_and(|e| e.left || e.mark.is_some_and(|m| m.skip))
    }

    /// A new document was put in entry `i`: what was known of the one before goes.
    pub(crate) fn fresh(&mut self, i: usize) {
        if let Some(e) = self.entries.get_mut(i) {
            e.mark = None;
            e.left = false;
        }
    }

    /// At most `MAX_ENTRIES`, and `pos` (the tab's place) moves with the rest. Entries Back
    /// and Forward pass over go first, the oldest first (so a page that adds entries by itself
    /// never pushes the user's earlier pages out), then the oldest of the others; never the
    /// one at `pos`.
    pub(crate) fn cap(&mut self, pos: &mut usize) {
        while self.entries.len() > MAX_ENTRIES {
            let i = (0..self.entries.len()).find(|&i| i != *pos && self.skipped(i)).unwrap_or(if *pos == 0 { 1 } else { 0 });
            self.entries.remove(i);
            if i < *pos {
                *pos -= 1;
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Same-document entries held.
    pub(crate) fn marked(&self) -> usize {
        self.entries.iter().filter(|e| e.mark.is_some()).count()
    }
}

impl Index<usize> for TabHistory {
    type Output = String;
    fn index(&self, i: usize) -> &String {
        &self.entries[i].url
    }
}

impl From<Vec<String>> for TabHistory {
    fn from(v: Vec<String>) -> TabHistory {
        TabHistory { entries: v.into_iter().map(|url| Entry { url, mark: None, left: false, by: None }).collect() }
    }
}
