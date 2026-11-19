//! The browser's side of history and bookmarks: the star (Ctrl+D) and the address bar's
//! suggestions. Suggestions come from memory only: nothing is fetched, prefetched or looked up
//! for text being typed.

use crate::app::Browser;
use crate::library::{is_web, strip_userinfo, web_address, Library};
use invis_chrome::Suggestion;

impl Browser {
    /// Is the visible page bookmarked? `None` when it cannot be (not an `http` / `https` page).
    pub fn bookmarked(&self) -> Option<bool> {
        let url = web_address(&self.tabs.get(self.active)?.url)?;
        Some(self.library.bookmarks.contains(&url))
    }

    /// Ctrl+D or the star: add or remove the bookmark for tab `idx`'s page.
    pub fn toggle_bookmark(&mut self, idx: usize) {
        let Some(tab) = self.tabs.get(idx) else { return };
        let (url, title) = (tab.url.clone(), tab.title.clone());
        if !is_web(&strip_userinfo(&url)) {
            return self.say("Only web pages (http or https) can be bookmarked");
        }
        if web_address(&url).is_none() {
            return self.say("This address is too long to bookmark (more than 2 KiB)");
        }
        if !self.library.bookmarks_writable() {
            return self.say("Bookmarks could not be read from the settings folder, so they are not changed (the file is left as it is)");
        }
        match self.library.bookmarks.toggle(&url, &title) {
            Some(added) => {
                self.library.save_bookmarks();
                self.say(if added { "Bookmarked (Ctrl+Shift+O shows all bookmarks)" } else { "Bookmark removed" });
            }
            None => self.say("Too many bookmarks: remove some first"),
        }
    }

    /// Up to six suggestions for `text` typed in the address bar.
    pub fn suggestions(&self, text: &str) -> Vec<Suggestion> {
        suggest(&self.library, text, invis_chrome::MAX_SUGGESTIONS)
    }
}

/// Bookmarks and history entries whose title or address holds `text` (any case): bookmarks
/// first, in the user's order, then history, the most recent day first and, within a day, the
/// most visited first. Only `http` / `https` addresses; each address once.
pub fn suggest(lib: &Library, text: &str, max: usize) -> Vec<Suggestion> {
    let q = text.trim().to_lowercase();
    if q.is_empty() || max == 0 {
        return Vec::new();
    }
    let hit = |url: &str, title: &str| url.to_lowercase().contains(&q) || title.to_lowercase().contains(&q);
    let mut out: Vec<Suggestion> = Vec::new();
    for b in lib.bookmarks.items() {
        if out.len() >= max {
            return out;
        }
        if is_web(&b.url) && hit(&b.url, &b.title) {
            out.push(Suggestion { title: b.title.clone(), url: b.url.clone(), bookmark: true });
        }
    }
    let mut found: Vec<&crate::history::Entry> = lib.history.entries().iter().filter(|e| hit(&e.url, &e.title) && !lib.bookmarks.contains(&e.url)).collect();
    found.sort_by(|a, b| (b.time / 86_400, b.visits, b.time).cmp(&(a.time / 86_400, a.visits, a.time)));
    for e in found {
        if out.len() >= max {
            break;
        }
        if is_web(&e.url) {
            out.push(Suggestion { title: e.title.clone(), url: e.url.clone(), bookmark: false });
        }
    }
    out
}
