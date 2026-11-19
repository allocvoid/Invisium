//! `invis://history...` and `invis://bookmarks...`: the pages and the actions their links carry
//! (remove, clear, rename, reorder). Reached only through `Browser::navigate`, which web content
//! reaches only through `Browser::navigate_from_page` (`loader::page_may_open` refuses every
//! `invis:` address to a page that is not the browser's own). An action runs only with the
//! run's token (`internal_guard.rs`); without it the plain page opens and nothing changes.

use crate::internal::Internal;
use crate::internal_guard::token_ok;
use crate::library::Library;
use crate::loader::query_param;
use invis_chrome::pages::library::{self as page, BookmarkRow, HistoryRow};

/// Most history entries one page shows (the filter finds the others).
pub const MAX_SHOWN: usize = 500;

/// The page or action for `url`, if it is one of these. The flag: an action ran (the page it
/// redirects to replaces the current entry of the tab's history instead of adding one).
/// `token`: the run's action token.
pub fn handle(url: &str, lib: &mut Library, token: &str) -> Option<(Internal, bool)> {
    let path = url.strip_prefix("invis://")?.split(['?', '#']).next().unwrap_or("").trim_end_matches('/');
    let to = |u: &str, acted: bool| (Internal::Redirect { url: u.to_string(), settings_changed: false }, acted);
    let back_to_history = || match query_param(url, "q").filter(|q| !q.is_empty()) {
        Some(q) => format!("invis://history?q={}", crate::loader::encode_query(&q)),
        None => "invis://history".to_string(),
    };
    let allowed = token_ok(url, token);
    Some(match path {
        "history" => (Internal::Html(history_page(lib, &query_param(url, "q").unwrap_or_default(), token)), false),
        "history/remove" => {
            if let Some(u) = query_param(url, "url").filter(|_| allowed) {
                if lib.history.remove(&u) {
                    lib.history_edited();
                }
            }
            to(&back_to_history(), allowed)
        }
        "history/clear" => {
            if allowed {
                match query_param(url, "range").as_deref() {
                    Some("hour") => {
                        lib.history.clear_since(crate::history::now().saturating_sub(3600));
                    }
                    Some("all") => lib.history.clear(),
                    _ => {}
                }
                lib.history_edited();
            }
            to("invis://history", allowed)
        }
        "bookmarks" => (Internal::Html(bookmarks_page(lib, token)), false),
        "bookmarks/remove" | "bookmarks/rename" | "bookmarks/up" | "bookmarks/down" => {
            // (a bookmarks file that exists but could not be read is never written over)
            if allowed && lib.bookmarks_writable() {
                let u = query_param(url, "url").unwrap_or_default();
                let changed = match path {
                    "bookmarks/remove" => lib.bookmarks.remove(&u),
                    "bookmarks/rename" => lib.bookmarks.rename(&u, &query_param(url, "title").unwrap_or_default()),
                    p => lib.bookmarks.shift(&u, p == "bookmarks/up"),
                };
                if changed {
                    lib.save_bookmarks();
                }
            }
            to("invis://bookmarks", allowed)
        }
        _ => return None,
    })
}

/// The bookmarks page.
pub fn bookmarks_page(lib: &Library, token: &str) -> String {
    let rows: Vec<BookmarkRow> = lib.bookmarks.items().iter().map(|b| BookmarkRow { url: b.url.clone(), title: b.title.clone() }).collect();
    page::bookmarks(&rows, token)
}

/// The history page: entries whose title or address holds `filter` (any case), newest first.
pub fn history_page(lib: &Library, filter: &str, token: &str) -> String {
    let filter = crate::library::clean(filter.trim());
    let f = filter.to_lowercase();
    let matching = lib.history.entries().iter().rev().filter(|e| f.is_empty() || e.url.to_lowercase().contains(&f) || e.title.to_lowercase().contains(&f));
    let mut total = 0;
    let mut rows = Vec::new();
    for e in matching {
        total += 1;
        if rows.len() < MAX_SHOWN {
            rows.push(HistoryRow {
                url: e.url.clone(),
                title: e.title.clone(),
                day: crate::history::day_label(e.time),
                time: crate::history::time_label(e.time),
                visits: e.visits,
            });
        }
    }
    page::history(&rows, &filter, total, lib.keeps_history(), token)
}
