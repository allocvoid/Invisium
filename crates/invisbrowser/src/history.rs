//! History: one entry per address the user went to (its latest title, when it was last
//! visited, how often). Kept in memory; written to the settings folder only when the user
//! turned on "Keep history on disk" (`library.rs` decides when).
//!
//! File format (`history.txt`, UTF-8, one entry per line, oldest first):
//! `<unix seconds>\t<visits>\t<address>\t<title>`; a first line starting with `#` names the
//! format. Fields never hold control characters (they are replaced when stored), so a tab or a
//! line break cannot come from a field. Bad lines are skipped.

use crate::library::{clean, web_address, MAX_LINES};
use std::collections::HashSet;

/// Most entries kept: older ones are dropped.
pub const MAX_ENTRIES: usize = 10_000;
/// Most visits counted for one address (a damaged file cannot claim more).
const MAX_VISITS: u32 = 1_000_000;
const HEADER: &str = "# InvisBrowser history v1";

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub url: String,
    pub title: String,
    /// When it was last visited (seconds since 1970, UTC).
    pub time: u64,
    pub visits: u32,
}

/// Entries, oldest first (the newest is the last).
#[derive(Default, Debug)]
pub struct History {
    entries: Vec<Entry>,
}

impl History {
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    fn find(&self, url: &str) -> Option<usize> {
        self.entries.iter().rposition(|e| e.url == url)
    }

    /// A visit of `url` at `now`. Only `http` / `https` addresses no longer than `MAX_FIELD`
    /// are kept, without credentials (`library::web_address`). True if recorded.
    pub fn visit(&mut self, url: &str, title: &str, now: u64) -> bool {
        let Some(url) = web_address(url) else { return false };
        let title = clean(title);
        let entry = match self.find(&url) {
            Some(i) => {
                let mut e = self.entries.remove(i);
                e.visits = e.visits.saturating_add(1).min(MAX_VISITS);
                e.time = e.time.max(now);
                if !title.is_empty() {
                    e.title = title;
                }
                e
            }
            None => Entry { url, title, time: now, visits: 1 },
        };
        self.entries.push(entry);
        self.trim();
        true
    }

    fn trim(&mut self) {
        if self.entries.len() > MAX_ENTRIES {
            let extra = self.entries.len() - MAX_ENTRIES;
            self.entries.drain(..extra);
        }
    }

    /// The page at `url` told its title. True if an entry changed.
    pub fn retitle(&mut self, url: &str, title: &str) -> bool {
        let title = clean(title);
        match self.find(url) {
            Some(i) if !title.is_empty() && self.entries[i].title != title => {
                self.entries[i].title = title;
                true
            }
            _ => false,
        }
    }

    pub fn remove(&mut self, url: &str) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.url != url);
        before != self.entries.len()
    }

    /// Forget every entry visited at or after `since`. Returns how many went.
    pub fn clear_since(&mut self, since: u64) -> usize {
        let before = self.entries.len();
        self.entries.retain(|e| e.time < since);
        before - self.entries.len()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn to_text(&self) -> String {
        let mut out = String::with_capacity(64 + self.entries.len() * 96);
        out.push_str(HEADER);
        out.push('\n');
        for e in &self.entries {
            out.push_str(&format!("{}\t{}\t{}\t{}\n", e.time, e.visits, e.url, e.title));
        }
        out
    }

    /// Read a file's text (untrusted: every field bounded, bad lines skipped, an address seen
    /// twice kept once, its later line winning). The file is newest last, so it is read from the
    /// end: at most `MAX_ENTRIES` entries are kept and at most `MAX_LINES` lines looked at, so
    /// the work is bounded whatever the file holds.
    pub fn from_text(text: &str) -> History {
        let mut seen: HashSet<&str> = HashSet::new();
        let mut kept: HashSet<String> = HashSet::new();
        let mut entries = Vec::new();
        for line in text.lines().rev().filter(|l| !l.starts_with('#')).take(MAX_LINES) {
            if entries.len() >= MAX_ENTRIES {
                break;
            }
            let mut f = line.splitn(4, '\t');
            let (Some(time), Some(visits), Some(url), title) = (f.next(), f.next(), f.next(), f.next()) else { continue };
            // (a line repeating an address already looked at costs no parsing)
            if !seen.insert(url) {
                continue;
            }
            let (Ok(time), Ok(visits)) = (time.parse::<u64>(), visits.parse::<u32>()) else { continue };
            let Some(url) = web_address(url).filter(|_| visits > 0) else { continue };
            if !kept.insert(url.clone()) {
                continue;
            }
            entries.push(Entry { url, title: clean(title.unwrap_or("")), time, visits: visits.min(MAX_VISITS) });
        }
        entries.reverse();
        // the file is in visit order; a hand-edited one may not be
        entries.sort_by_key(|e| e.time);
        History { entries }
    }
}

/// Seconds since 1970 (UTC) now.
pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// The calendar day (UTC) of `t`: (year, month 1-12, day 1-31).
pub fn civil_day(t: u64) -> (i64, u32, u32) {
    // days since 1970-01-01 to a proleptic Gregorian date (H. Hinnant's algorithm)
    let z = (t / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    (y, m, d)
}

/// "2026-11-19" for `t` (UTC).
pub fn day_label(t: u64) -> String {
    let (y, m, d) = civil_day(t);
    format!("{y:04}-{m:02}-{d:02}")
}

/// "14:05" for `t` (UTC).
pub fn time_label(t: u64) -> String {
    let s = t % 86_400;
    format!("{:02}:{:02}", s / 3600, s % 3600 / 60)
}
