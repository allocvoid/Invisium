//! `invis://history` and `invis://bookmarks`. Every title and address on these pages came from
//! the web: all of it is escaped, and an address becomes a link only if it is a plain `http` /
//! `https` address. The pages' actions are `invis://` links and GET forms, which only the
//! browser's own pages may open.

use super::{document, enc, esc};
use std::fmt::Write;

/// One history entry as shown (newest first).
pub struct HistoryRow {
    pub url: String,
    pub title: String,
    /// The day it was last visited ("2026-11-19") and the time ("14:05").
    pub day: String,
    pub time: String,
    pub visits: u32,
}

pub struct BookmarkRow {
    pub url: String,
    pub title: String,
}

/// `href` value for a stored address: only plain `http://` / `https://` addresses, escaped.
/// Anything else (`javascript:`, `invis:`, `file:`, `data:` ...) is never a link.
pub fn web_href(url: &str) -> Option<String> {
    let b = url.as_bytes();
    let starts = |p: &[u8]| b.len() > p.len() && b[..p.len()].eq_ignore_ascii_case(p);
    let plain = !url.chars().any(|c| c.is_control() || c.is_whitespace());
    ((starts(b"http://") || starts(b"https://")) && plain).then(|| esc(url))
}

/// The title as a link to its address (or as text when the address may not be opened).
fn titled_link(url: &str, title: &str) -> String {
    let label = if title.trim().is_empty() { url } else { title };
    match web_href(url) {
        Some(href) => format!("<a href=\"{href}\">{}</a>", esc(label)),
        None => esc(label),
    }
}

/// `rows`: the entries to show, newest first; `total`: how many match in all;
/// `on_disk`: history is also written to the settings folder; `token`: the browser's per-run
/// action token, carried by every action link (an action without it opens the plain page).
pub fn history(rows: &[HistoryRow], filter: &str, total: usize, on_disk: bool, token: &str) -> String {
    let t = enc(token);
    let mut b = String::from("<h1>History</h1><div class=\"card\">");
    let _ = write!(
        b,
        "<form class=\"search\" action=\"invis://history\" method=\"get\"><input class=\"form-input\" name=\"q\" value=\"{}\" placeholder=\"Filter by title or address\"><button class=\"btn-primary-sm\" type=\"submit\">Filter</button></form>",
        esc(filter)
    );
    let kept = if on_disk {
        "History is kept in memory and saved in the settings folder (Settings: Keep history on disk)."
    } else {
        "History is kept in memory only and is gone when you close the browser."
    };
    let _ = write!(b, "<p>{kept} Days and times are UTC.</p>");
    let _ = write!(
        b,
        "<div class=\"choices\"><a class=\"choice\" href=\"invis://history/clear?range=hour&amp;t={t}\">Clear the last hour</a><a class=\"choice\" href=\"invis://history/clear?range=all&amp;t={t}\">Clear everything</a></div></div>"
    );
    if rows.is_empty() {
        let none = if filter.is_empty() { "Nothing here yet." } else { "No entry matches the filter." };
        let _ = write!(b, "<div class=\"card\"><p>{none}</p></div>");
    }
    if total > rows.len() {
        let _ = write!(b, "<p>Showing the newest {} of {} entries: use the filter to find older ones.</p>", rows.len(), total);
    }
    let q = if filter.is_empty() { String::new() } else { format!("&amp;q={}", enc(filter)) };
    let mut day: Option<&str> = None;
    for r in rows {
        if day != Some(r.day.as_str()) {
            if day.is_some() {
                b.push_str("</div>");
            }
            let _ = write!(b, "<div class=\"card\"><h2>{}</h2>", esc(&r.day));
            day = Some(&r.day);
        }
        let visits = if r.visits == 1 { String::new() } else { format!(" - {} visits", r.visits) };
        let _ = write!(
            b,
            "<div class=\"row\"><div class=\"row-text\"><div class=\"row-label\">{}</div><div class=\"row-detail\">{} - {}{}</div></div><a class=\"choice\" href=\"invis://history/remove?url={}{q}&amp;t={t}\">Remove</a></div>",
            titled_link(&r.url, &r.title),
            esc(&r.time),
            esc(&r.url),
            visits,
            enc(&r.url)
        );
    }
    if day.is_some() {
        b.push_str("</div>");
    }
    document("History", "history", &b)
}

/// The bookmarks, in the user's order. `token`: as for `history`.
pub fn bookmarks(rows: &[BookmarkRow], token: &str) -> String {
    let t = enc(token);
    let mut b = String::from("<h1>Bookmarks</h1>");
    b.push_str("<p>Saved in the settings folder; they never leave this device. Press Ctrl+D or the star in the address bar to add or remove the page you are on. Folders are not done yet.</p>");
    if rows.is_empty() {
        b.push_str("<div class=\"card\"><p>No bookmarks yet.</p></div>");
        return document("Bookmarks", "bookmarks", &b);
    }
    b.push_str("<div class=\"card\">");
    for (i, r) in rows.iter().enumerate() {
        let u = enc(&r.url);
        let mut moves = String::new();
        if i > 0 {
            let _ = write!(moves, "<a class=\"choice\" href=\"invis://bookmarks/up?url={u}&amp;t={t}\">Up</a>");
        }
        if i + 1 < rows.len() {
            let _ = write!(moves, "<a class=\"choice\" href=\"invis://bookmarks/down?url={u}&amp;t={t}\">Down</a>");
        }
        let _ = write!(
            b,
            "<div class=\"row\"><div class=\"row-text\"><div class=\"row-label\">{}</div><div class=\"row-detail\">{}</div>\
<form action=\"invis://bookmarks/rename\" method=\"get\"><input type=\"hidden\" name=\"url\" value=\"{}\"><input type=\"hidden\" name=\"t\" value=\"{}\"><input class=\"form-input\" name=\"title\" value=\"{}\"><button class=\"btn-primary-sm\" type=\"submit\">Rename</button></form></div>\
<div class=\"choices\">{moves}<a class=\"choice\" href=\"invis://bookmarks/remove?url={u}&amp;t={t}\">Remove</a></div></div>",
            titled_link(&r.url, &r.title),
            esc(&r.url),
            esc(&r.url),
            esc(token),
            esc(&r.title)
        );
    }
    b.push_str("</div>");
    document("Bookmarks", "bookmarks", &b)
}
