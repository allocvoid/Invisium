//! What the browser keeps of where the user went: history (memory only unless the user turns
//! on "Keep history on disk") and bookmarks (always on disk). Nothing here is ever sent
//! anywhere or shown to pages; the only readers are the browser's own pages and the address
//! bar's suggestions.
//!
//! Files (in the settings folder) are read as untrusted input: the whole file is capped, at
//! most `MAX_LINES` lines are looked at, every field is bounded, bad lines are skipped, and
//! only `http` / `https` addresses are kept, without any user name or password in them. A
//! file that exists but cannot be read is never written over. Files are written atomically:
//! a temporary file, then a rename over the old one.

use crate::bookmarks::{Bookmarks, BOOKMARKS_FILE};
use crate::history::History;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Longest address or title kept, in bytes. A longer address is not kept at all (a cut one
/// would name a page that was never visited); a longer title is cut.
pub const MAX_FIELD: usize = 2048;
/// Longest file read; the rest of a larger one is ignored.
pub const MAX_FILE: u64 = 32 << 20;
/// Most lines of a file looked at (the browser writes at most 10,000): this bounds the work
/// a damaged or hostile file can cause.
pub const MAX_LINES: usize = 100_000;
pub const HISTORY_FILE: &str = "history.txt";
/// History on disk is written at most this often (and when the browser quits).
const WRITE_EVERY: Duration = Duration::from_secs(5);

/// `s` with control characters replaced by spaces, cut to `MAX_FIELD` bytes.
pub fn clean(s: &str) -> String {
    let mut out = String::with_capacity(s.len().min(MAX_FIELD));
    for c in s.chars() {
        if out.len() + c.len_utf8() > MAX_FIELD {
            break;
        }
        out.push(if c.is_control() { ' ' } else { c });
    }
    out
}

/// May this stored address be opened? Only plain `http://` and `https://` addresses: never
/// `javascript:`, `invis:`, `file:`, `data:` or anything else, whatever a file says.
pub fn is_web(url: &str) -> bool {
    let b = url.as_bytes();
    let starts = |p: &[u8]| b.len() > p.len() && b[..p.len()].eq_ignore_ascii_case(p);
    (starts(b"http://") || starts(b"https://"))
        && !url.chars().any(|c| c.is_control() || c.is_whitespace())
        && invisium_net::Url::parse(url).is_ok_and(|u| u.is_http())
}

/// `url` without the user name and password: everything between `://` and the end of the
/// host part (the first `/`, `?`, `#` or `\`) up to its LAST `@` goes. An `@` in the path stays.
/// Only a `://` right after a scheme counts (not one further on, in a query).
pub fn strip_userinfo(url: &str) -> String {
    let Some(p) = url.find("://") else { return url.to_string() };
    if p == 0 || !url[..p].bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.')) {
        return url.to_string();
    }
    let start = p + 3;
    let rest = &url[start..];
    let end = rest.find(['/', '?', '#', '\\']).unwrap_or(rest.len());
    match rest[..end].rfind('@') {
        Some(at) => format!("{}{}", &url[..start], &rest[at + 1..]),
        None => url.to_string(),
    }
}

/// The form of `url` history and bookmarks keep: a web address, without credentials, no
/// longer than `MAX_FIELD`. `None`: it is not kept (and not bookmarkable).
pub fn web_address(url: &str) -> Option<String> {
    let s = strip_userinfo(url);
    (s.len() <= MAX_FIELD && is_web(&s)).then_some(s)
}

/// Write `text` to `path` atomically: a temporary file next to it, then a rename. On any
/// failure the temporary file is removed.
pub fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    write_atomic_with(path, |f| {
        use std::io::Write;
        f.write_all(text.as_bytes())?;
        f.sync_all()
    })
}

/// `write_atomic` with the writing step given (tests make it fail, as a full disk would).
pub(crate) fn write_atomic_with(path: &Path, write: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    let written = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        write(&mut f)?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// What reading a file gave.
#[derive(Debug)]
pub enum FileText {
    /// There is no such file (nothing saved yet).
    Missing,
    Text(String),
    /// It exists but could not be read (locked, no permission, ...): never write over it.
    Unreadable(std::io::Error),
}

/// A file's text, at most `MAX_FILE` bytes of it, any bytes accepted (invalid UTF-8 becomes
/// replacement characters).
pub fn read_bounded(path: &Path) -> FileText {
    let f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return FileText::Missing,
        Err(e) => return FileText::Unreadable(e),
    };
    let mut bytes = Vec::new();
    match f.take(MAX_FILE).read_to_end(&mut bytes) {
        Ok(_) => FileText::Text(String::from_utf8_lossy(&bytes).into_owned()),
        Err(e) => FileText::Unreadable(e),
    }
}

pub struct Library {
    pub history: History,
    pub bookmarks: Bookmarks,
    /// The settings folder (`None`: nothing is read or written, as in tests).
    dir: Option<PathBuf>,
    keep_history: bool,
    /// The history file's entries are in memory (or there is no file): writing it loses nothing.
    history_synced: bool,
    /// A file exists that could not be read: it is never written over.
    bookmarks_unreadable: bool,
    history_unreadable: bool,
    /// Something the user should be told (a file could not be read).
    notice: Option<String>,
    /// The address each tab last added to history (a reload of it adds nothing).
    last_by_tab: HashMap<u64, String>,
    history_dirty: bool,
    last_write: Option<Instant>,
}

impl Library {
    /// Nothing on disk: history and bookmarks live and die with this value.
    pub fn in_memory() -> Library {
        Library {
            history: History::default(),
            bookmarks: Bookmarks::default(),
            dir: None,
            keep_history: false,
            history_synced: true,
            bookmarks_unreadable: false,
            history_unreadable: false,
            notice: None,
            last_by_tab: HashMap::new(),
            history_dirty: false,
            last_write: None,
        }
    }

    /// The library kept in `dir`. `keep_history`: the setting as read from the settings file
    /// (`None`: it could not be read). History is read only when it is on; a history file is
    /// deleted only when it is known to be off; when unknown the file is left alone.
    pub fn open(dir: PathBuf, keep_history: Option<bool>) -> Library {
        let mut lib = Library::in_memory();
        lib.dir = Some(dir);
        lib.keep_history = keep_history == Some(true);
        match lib.path(BOOKMARKS_FILE).map(|p| read_bounded(&p)) {
            Some(FileText::Text(text)) => lib.bookmarks = Bookmarks::from_text(&text),
            Some(FileText::Unreadable(e)) => {
                lib.bookmarks_unreadable = true;
                lib.notice = Some(format!("Bookmarks could not be read ({e}): they are not changed until the browser can read them"));
            }
            _ => {}
        }
        match keep_history {
            Some(true) => lib.load_history(),
            Some(false) => lib.delete_history_file(),
            None => lib.history_synced = false,
        }
        lib
    }

    /// Read the history file into memory (entries in memory now count as the newer ones).
    fn load_history(&mut self) {
        match self.path(HISTORY_FILE).map(|p| read_bounded(&p)) {
            Some(FileText::Text(text)) => {
                let mut all = text;
                all.push('\n');
                all.push_str(&self.history.to_text());
                self.history = History::from_text(&all);
                self.history_synced = true;
                self.history_unreadable = false;
            }
            Some(FileText::Unreadable(e)) => {
                self.history_unreadable = true;
                self.notice = Some(format!("History could not be read from the settings folder ({e}): it is not saved there until it can be"));
            }
            _ => self.history_synced = true,
        }
    }

    fn path(&self, name: &str) -> Option<PathBuf> {
        self.dir.as_ref().map(|d| d.join(name))
    }

    pub fn keeps_history(&self) -> bool {
        self.keep_history
    }

    /// Bookmarks may be changed (their file, if any, could be read).
    pub fn bookmarks_writable(&self) -> bool {
        !self.bookmarks_unreadable
    }

    /// What the user should be told, once.
    pub fn take_notice(&mut self) -> Option<String> {
        self.notice.take()
    }

    /// Tab `tab` committed a top-level navigation to `url` (the browser's own word, never the
    /// page's). Only `http` / `https` addresses no longer than `MAX_FIELD` count, kept without
    /// credentials; the same address again in the same tab (a reload) adds nothing.
    pub fn committed(&mut self, tab: u64, url: &str, title: &str) {
        let Some(url) = web_address(url) else {
            self.last_by_tab.remove(&tab);
            return;
        };
        if self.last_by_tab.get(&tab) == Some(&url) {
            return;
        }
        if self.history.visit(&url, title, crate::history::now()) {
            self.last_by_tab.insert(tab, url);
            self.history_changed();
        }
    }

    /// The page tab `tab` shows at `url` told its title.
    pub fn retitle(&mut self, tab: u64, url: &str, title: &str) {
        let Some(url) = web_address(url) else { return };
        if self.last_by_tab.get(&tab) == Some(&url) && self.history.retitle(&url, title) {
            self.history_changed();
        }
    }

    pub fn tab_closed(&mut self, tab: u64) {
        self.last_by_tab.remove(&tab);
    }

    /// History changed: written now if it is kept on disk and was not written lately.
    pub fn history_changed(&mut self) {
        self.history_dirty = true;
        if self.last_write.map_or(true, |t| t.elapsed() >= WRITE_EVERY) {
            self.flush();
        }
    }

    /// The user acted on history (removed, cleared): written at once.
    pub fn history_edited(&mut self) {
        self.history_dirty = true;
        self.flush();
    }

    /// Write history if it changed and is kept on disk (never over a file that could not be read).
    pub fn flush(&mut self) {
        if !self.history_dirty || !self.keep_history || self.history_unreadable || !self.history_synced {
            return;
        }
        if let Some(p) = self.path(HISTORY_FILE) {
            if let Err(e) = write_atomic(&p, &self.history.to_text()) {
                eprintln!("could not write history: {e}");
            }
        }
        self.history_dirty = false;
        self.last_write = Some(Instant::now());
    }

    /// Something changed a while ago and is not written yet.
    pub fn flush_if_due(&mut self) {
        if self.history_dirty && self.last_write.map_or(true, |t| t.elapsed() >= WRITE_EVERY) {
            self.flush();
        }
    }

    /// The setting "Keep history on disk", changed by the user: on writes what is in memory
    /// (with a file not read yet merged in first), off deletes the file.
    pub fn set_keep_history(&mut self, on: bool) {
        if on == self.keep_history {
            return;
        }
        self.keep_history = on;
        if on {
            if !self.history_synced || self.history_unreadable {
                self.load_history();
            }
            self.history_edited();
        } else {
            self.delete_history_file();
            self.history_unreadable = false;
        }
    }

    /// Bookmarks changed: written at once (they are always kept on disk), unless their file
    /// exists but could not be read.
    pub fn save_bookmarks(&self) {
        if self.bookmarks_unreadable {
            return;
        }
        if let Some(p) = self.path(BOOKMARKS_FILE) {
            if let Err(e) = write_atomic(&p, &self.bookmarks.to_text()) {
                eprintln!("could not write bookmarks: {e}");
            }
        }
    }

    fn delete_history_file(&mut self) {
        if let Some(p) = self.path(HISTORY_FILE) {
            let _ = std::fs::remove_file(&p);
            let _ = std::fs::remove_file(p.with_extension("tmp"));
        }
        self.history_synced = true;
    }
}
