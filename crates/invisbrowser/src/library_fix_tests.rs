//! History and bookmarks, the review's fix round: credentials, bounded reading, overlong
//! addresses, unreadable files, the temporary file, a damaged settings file, addresses from the
//! command line, the per-run action token, and what web pages cannot reach.
//! Everything here is in memory or in a temporary folder of its own: never the user's.

use crate::bookmarks::{Bookmarks, BOOKMARKS_FILE};
use crate::history::History;
use crate::internal_guard::{from_outside, new_token, token_ok};
use crate::library::{strip_userinfo, web_address, Library, HISTORY_FILE, MAX_FIELD};
use crate::library_tests::{act, browser, commit, temp_dir, urls};
use std::time::{Duration, Instant};

fn notice(b: &crate::app::Browser) -> Option<&str> {
    b.notice.as_ref().map(|n| n.0.as_str())
}

/// Let the tab's page run for a while (its scripts, timers and what they ask for).
fn run_for(b: &mut crate::app::Browser, rx: &std::sync::mpsc::Receiver<crate::loader::NetEvent>, ms: u64) {
    let until = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < until {
        if let Ok(ev) = rx.recv_timeout(Duration::from_millis(20)) {
            b.on_net(ev);
        }
        b.tick();
    }
}

// ---- 1. credentials in addresses

#[test]
fn credentials_are_never_stored() {
    assert_eq!(strip_userinfo("https://user:secret@a.example/"), "https://a.example/");
    assert_eq!(strip_userinfo("https://a@b@c.example/"), "https://c.example/");
    assert_eq!(strip_userinfo("https://u:p@a.example?x#y"), "https://a.example?x#y");
    assert_eq!(strip_userinfo("https://a.example/mail/user@host?to=x@y#z@w"), "https://a.example/mail/user@host?to=x@y#z@w");
    assert_eq!(strip_userinfo("https:a.example/?r=http://u@x.example/"), "https:a.example/?r=http://u@x.example/");
    // history, as the browser records it
    let mut lib = Library::in_memory();
    lib.committed(1, "https://user:secret@a.example/", "A");
    lib.committed(1, "https://a@b@c.example/", "C");
    lib.committed(1, "https://d.example/mail/user@host", "D");
    assert_eq!(urls(&lib.history), ["https://a.example/", "https://c.example/", "https://d.example/mail/user@host"]);
    assert!(!lib.history.to_text().contains("secret"));
    // the page's title, told against the address with credentials, still finds its entry
    lib.retitle(1, "https://d.example/mail/user@host", "D2");
    assert_eq!(lib.history.entries()[2].title, "D2");
    // bookmarks
    let mut b = Bookmarks::default();
    assert!(b.add("https://user:secret@a.example/", "A"));
    assert!(b.contains("https://a.example/"));
    assert_eq!(b.toggle("https://other:pw@a.example/", "A"), Some(false), "the same page, whoever signs in");
    assert!(b.add("https://a@b@c.example/x@y", "C"));
    assert_eq!(b.items()[0].url, "https://c.example/x@y");
    // files written by an older build or by hand
    let h = History::from_text("1\t1\thttps://user:secret@a.example/\tA\n2\t1\thttps://a@b@c.example/p@q\tC\n");
    assert_eq!(urls(&h), ["https://a.example/", "https://c.example/p@q"]);
    let b = Bookmarks::from_text("https://user:secret@a.example/\tA\nhttps://a.example/\tagain\nhttps://a@b@c.example/\tC\n");
    assert_eq!(b.items().iter().map(|m| m.url.as_str()).collect::<Vec<_>>(), ["https://a.example/", "https://c.example/"]);
    assert!(!b.to_text().contains("secret") && !h.to_text().contains("secret"));
    // the star of a page reached with credentials
    let (mut br, _rx) = browser();
    let idx = br.new_tab("invis://newtab");
    br.active = idx;
    commit(&mut br, idx, "https://user:secret@s.example/", "", false);
    assert_eq!(urls(&br.library.history), ["https://s.example/"]);
    br.toggle_bookmark(idx);
    assert_eq!(br.library.bookmarks.items()[0].url, "https://s.example/");
    assert_eq!(br.bookmarked(), Some(true));
}

// ---- 2. reading a large file is bounded work

#[test]
fn large_history_and_bookmark_files_are_read_in_bounded_time() {
    // 1,700,000 distinct addresses (about 32 MiB)
    let mut text = String::with_capacity(34 << 20);
    for n in 0..1_700_000u32 {
        text.push_str("1\t1\thttp://a/");
        text.push_str(&n.to_string());
        text.push('\n');
    }
    let start = Instant::now();
    let h = History::from_text(&text);
    let took = start.elapsed();
    assert_eq!(h.len(), crate::history::MAX_ENTRIES);
    assert_eq!(h.entries().last().unwrap().url, "http://a/1699999", "the newest lines are kept");
    assert!(took < Duration::from_secs(30), "reading took {took:?}");
    // 9,999 bookmarks, then 2,000,000 lines repeating one of them
    let mut text = String::with_capacity(60 << 20);
    for n in 0..9_999u32 {
        text.push_str("http://b/");
        text.push_str(&n.to_string());
        text.push_str("\tt\n");
    }
    for _ in 0..2_000_000 {
        text.push_str("http://b/1\tt\n");
    }
    let start = Instant::now();
    let b = Bookmarks::from_text(&text);
    let took = start.elapsed();
    assert_eq!(b.items().len(), 9_999);
    assert!(took < Duration::from_secs(30), "reading took {took:?}");
}

// ---- 3. overlong addresses

#[test]
fn an_overlong_address_is_neither_history_nor_bookmarkable() {
    let long = format!("https://a.example/?{}", "x".repeat(3000));
    assert_eq!(web_address(&long), None);
    let edge = format!("https://a.example/?{}", "x".repeat(MAX_FIELD - "https://a.example/?".len()));
    assert_eq!(web_address(&edge).as_deref(), Some(edge.as_str()), "exactly the bound is kept");
    let (mut b, _rx) = browser();
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    commit(&mut b, idx, &long, "", false);
    assert_eq!(b.library.history.len(), 0, "no cut address that was never visited");
    for _ in 0..2 {
        b.notice = None;
        b.toggle_bookmark(idx);
        assert!(b.library.bookmarks.items().is_empty());
        assert!(notice(&b).is_some_and(|n| n.contains("too long")), "{:?}", notice(&b));
    }
    assert_eq!(b.bookmarked(), None, "no star for a page that cannot be bookmarked");
}

// ---- 4. a file that exists but cannot be read is never written over

#[cfg(windows)]
fn lock(path: &std::path::Path) -> std::fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().read(true).share_mode(0).open(path).unwrap()
}

#[cfg(windows)]
#[test]
fn a_locked_bookmarks_or_history_file_is_not_written_over() {
    let dir = temp_dir("locked");
    let marks = dir.join(BOOKMARKS_FILE);
    let hist = dir.join(HISTORY_FILE);
    let saved_marks = "# InvisBrowser bookmarks v1\nhttps://keep.example/\tKeep\n";
    let saved_hist = "5\t1\thttps://kept.example/\tKept\n";
    std::fs::write(&marks, saved_marks).unwrap();
    std::fs::write(&hist, saved_hist).unwrap();
    let (held_m, held_h) = (lock(&marks), lock(&hist));
    let mut lib = Library::open(dir.clone(), Some(true));
    drop((held_m, held_h));
    assert!(lib.bookmarks.items().is_empty() && lib.history.len() == 0);
    assert!(lib.take_notice().is_some(), "the user is told");
    let (mut b, _rx) = browser();
    b.library = lib;
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    commit(&mut b, idx, "https://new.example/", "", false);
    b.library.flush();
    b.toggle_bookmark(idx);
    assert!(notice(&b).is_some_and(|n| n.contains("not changed")), "{:?}", notice(&b));
    act(&mut b, idx, "invis://history/clear?range=all");
    b.library.flush();
    assert_eq!(std::fs::read_to_string(&marks).unwrap(), saved_marks);
    assert_eq!(std::fs::read_to_string(&hist).unwrap(), saved_hist);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_unreadable_bookmarks_file_is_left_alone() {
    // a folder where the file should be: it exists, but cannot be read as a file
    let dir = temp_dir("unreadable");
    std::fs::create_dir_all(dir.join(BOOKMARKS_FILE).join("inside")).unwrap();
    let mut lib = Library::open(dir.clone(), Some(false));
    assert!(!lib.bookmarks_writable());
    assert!(lib.take_notice().is_some_and(|n| n.contains("Bookmarks could not be read")));
    let (mut b, _rx) = browser();
    b.library = lib;
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    commit(&mut b, idx, "https://a.example/", "", false);
    b.toggle_bookmark(idx);
    assert!(b.library.bookmarks.items().is_empty(), "not even in memory: it would be lost");
    assert!(dir.join(BOOKMARKS_FILE).join("inside").is_dir());
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- 5. the temporary file never stays behind

#[test]
fn a_failed_write_leaves_no_temporary_file() {
    let dir = temp_dir("tmpfile");
    let path = dir.join(HISTORY_FILE);
    std::fs::write(&path, "old").unwrap();
    let got = crate::library::write_atomic_with(&path, |f| {
        use std::io::Write;
        f.write_all(b"1\t1\thttps://private.example/\tx\n")?;
        Err(std::io::Error::other("disk full"))
    });
    assert!(got.is_err());
    assert!(!dir.join("history.tmp").exists(), "the temporary file with history in it was removed");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "old");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- 6. a damaged settings file does not delete history

#[test]
fn history_is_deleted_only_when_the_setting_is_known_to_be_off() {
    use crate::settings::keep_history_in;
    assert_eq!(keep_history_in("# x\nkeep_history=on\n"), Some(true));
    assert_eq!(keep_history_in("keep_history=on\nkeep_history = off\n"), Some(false), "the last line wins, as when loading");
    assert_eq!(keep_history_in("javascript=on\n"), None);
    assert_eq!(keep_history_in("keep_history=\u{fffd}\u{fffd}\n"), None);
    assert_eq!(keep_history_in(""), None);
    let dir = temp_dir("damaged-settings");
    let file = dir.join(HISTORY_FILE);
    std::fs::write(&file, "5\t1\thttps://kept.example/\tKept\n").unwrap();
    // the setting is not known: the file stays and is not read
    let mut lib = Library::open(dir.clone(), None);
    assert!(file.exists());
    assert_eq!(lib.history.len(), 0);
    lib.committed(1, "https://new.example/", "N");
    lib.flush();
    lib.set_keep_history(false);
    assert!(file.exists(), "nothing deleted while the setting is unknown");
    // the user turns it on: the file is read, merged and written
    lib.set_keep_history(true);
    assert_eq!(urls(&lib.history), ["https://kept.example/", "https://new.example/"]);
    assert_eq!(urls(&Library::open(dir.clone(), Some(true)).history), ["https://kept.example/", "https://new.example/"]);
    // known to be off: deleted
    let _ = Library::open(dir.clone(), Some(false));
    assert!(!file.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- 7. addresses from the command line never run an action

#[test]
fn an_address_from_the_command_line_opens_the_plain_page() {
    for (given, want) in [
        ("invis://history/clear?range=all", "invis://history"),
        ("invis://history/remove?url=https%3A%2F%2Fa.example%2F", "invis://history"),
        ("  INVIS:History/clear?range=all", "invis://history"),
        ("invis:///bookmarks/remove?url=x", "invis://bookmarks"),
        ("invis://bookmarks/rename?url=x&title=y", "invis://bookmarks"),
        ("invis://settings/set?id=proxy_host&value=evil.example", "invis://settings"),
        ("invis://settings/toggle?id=https_only", "invis://settings"),
        ("invis://settings?x#y", "invis://settings"),
        ("invis://", "invis://newtab"),
        ("https://a.example/invis://history/clear", "https://a.example/invis://history/clear"),
        ("example.org", "example.org"),
    ] {
        assert_eq!(from_outside(given), want, "{given}");
    }
    // the browser, given what the window makes of it, runs nothing
    let (mut b, _rx) = browser();
    let idx = b.new_tab("invis://newtab");
    commit(&mut b, idx, "https://a.example/", "", false);
    b.library.bookmarks.add("https://a.example/", "A");
    for given in ["invis://history/clear?range=all", "invis://bookmarks/remove?url=https%3A%2F%2Fa.example%2F"] {
        let start = from_outside(given);
        let t = b.new_tab(&start);
        assert_eq!(b.tabs[t].url, start);
    }
    assert_eq!(b.library.history.len(), 1);
    assert_eq!(b.library.bookmarks.items().len(), 1);
}

// ---- 8. the per-run token

#[test]
fn tokens_are_fresh_and_checked_exactly() {
    let (a, b) = (new_token(), new_token());
    assert_ne!(a, b);
    assert!(a.len() == 32 && a.bytes().all(|c| c.is_ascii_hexdigit()));
    let url = |t: &str| format!("invis://history/clear?range=all&t={t}");
    assert!(token_ok(&url(&a), &a));
    assert!(!token_ok(&url(&b), &a));
    assert!(!token_ok(&url(&a[..31]), &a));
    assert!(!token_ok(&url(&format!("{a}0")), &a));
    assert!(!token_ok("invis://history/clear?range=all", &a));
    assert!(!token_ok(&url(""), ""), "no action at all without a token (headless)");
}

#[test]
fn an_action_without_the_runs_token_opens_the_plain_page() {
    let (mut b, _rx) = browser();
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    commit(&mut b, idx, "https://a.example/", "", false);
    b.library.bookmarks.add("https://a.example/", "A");
    let other = new_token();
    // typed or pasted: no token, a wrong one, one from another run
    for t in [String::new(), "&t=".to_string(), "&t=0000".to_string(), format!("&t={other}")] {
        for (action, page) in [
            ("invis://history/clear?range=all", "invis://history"),
            ("invis://history/remove?url=https%3A%2F%2Fa.example%2F", "invis://history"),
            ("invis://bookmarks/remove?url=https%3A%2F%2Fa.example%2F", "invis://bookmarks"),
            ("invis://bookmarks/rename?url=https%3A%2F%2Fa.example%2F&title=pwned", "invis://bookmarks"),
            ("invis://settings/set?id=proxy_host&value=evil.example", "invis://settings"),
            ("invis://settings/toggle?id=https_only", "invis://settings"),
        ] {
            let https_only = b.settings.https_only;
            b.navigate(idx, &format!("{action}{t}"), true, None);
            assert_eq!(b.tabs[idx].url, page, "{action}{t}");
            assert_eq!(b.library.history.len(), 1, "{action}{t}");
            assert_eq!(b.library.bookmarks.items()[0].title, "A", "{action}{t}");
            assert!(b.settings.proxy_host.is_empty() && b.settings.https_only == https_only, "{action}{t}");
        }
    }
    // the same with the run's token: it acts
    act(&mut b, idx, "invis://bookmarks/rename?url=https%3A%2F%2Fa.example%2F&title=Mine");
    assert_eq!(b.library.bookmarks.items()[0].title, "Mine");
    act(&mut b, idx, "invis://history/clear?range=all");
    assert_eq!(b.library.history.len(), 0);
}

/// The `href`s of `html` (with `&amp;` read back), as the page's links would go.
fn hrefs(html: &str) -> Vec<String> {
    html.split("href=\"").skip(1).map(|s| s.split('"').next().unwrap().replace("&amp;", "&")).collect()
}

#[test]
fn the_internal_pages_own_links_and_forms_carry_the_token() {
    let (mut b, _rx) = browser();
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    for u in ["https://a.example/", "https://b.example/"] {
        commit(&mut b, idx, u, "", false);
        b.library.bookmarks.add(u, "x");
    }
    let token = b.action_token.clone();
    // every action link of the three pages carries this run's token
    let history = crate::library_pages::history_page(&b.library, "", &token);
    let bookmarks = crate::library_pages::bookmarks_page(&b.library, &token);
    let settings = invis_chrome::pages::settings(&b.settings.sections(), &token);
    for html in [&history, &bookmarks, &settings] {
        let actions: Vec<String> = hrefs(html).into_iter().filter(|h| h.starts_with("invis://") && h.contains('?')).collect();
        assert!(!actions.is_empty());
        for a in &actions {
            assert!(token_ok(a, &token), "{a}");
        }
        // (an action is a path below a page: `invis://history` itself, the filter, is none)
        for form in html.split("<form action=\"invis://").skip(1).filter(|f| f.split('"').next().unwrap().contains('/')) {
            let form = form.split("</form>").next().unwrap();
            assert!(form.contains(&format!("name=\"t\" value=\"{token}\"")), "{form}");
        }
    }
    // following them works (the settings page's links are checked above without running
    // them: running one would write the settings file of the user's own folder)
    let remove = hrefs(&history).into_iter().find(|h| h.starts_with("invis://history/remove?url=https%3A%2F%2Fa.example")).unwrap();
    b.navigate(idx, "invis://history", true, None);
    b.navigate_from_page(idx, "invis://history", &remove, None, false);
    assert_eq!(urls(&b.library.history), ["https://b.example/"]);
    let down = hrefs(&bookmarks).into_iter().find(|h| h.starts_with("invis://bookmarks/down?")).unwrap();
    b.navigate_from_page(idx, "invis://bookmarks", &down, None, false);
    assert_eq!(b.library.bookmarks.items()[0].url, "https://b.example/");
    let clear = hrefs(&history).into_iter().find(|h| h.contains("range=all")).unwrap();
    b.navigate_from_page(idx, "invis://history", &clear, None, false);
    assert_eq!(b.library.history.len(), 0);
    // the address the tab shows afterwards is the plain page: the token is not in it
    assert_eq!(b.tabs[idx].url, "invis://history");
    assert!(b.tabs[idx].history.iter().all(|h| !h.contains(&token)));
}

// ---- 9. what the review asked to see tested

#[test]
fn meta_refresh_and_window_open_from_a_web_page_do_nothing() {
    use crate::msg::{Ask, FromPage};
    let (mut b, rx) = browser();
    b.settings.javascript = true;
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    commit(&mut b, idx, "https://a.example/", "", false);
    commit(
        &mut b,
        idx,
        "https://evil.example/",
        "<meta http-equiv=\"refresh\" content=\"0;url=invis://history/clear?range=all\">\
         <meta http-equiv=refresh content='0; URL=invis://settings/set?id=proxy_host&value=evil.example'>\
         <script>window.open('invis://history/clear?range=all'); window.open('invis://bookmarks', '_blank');</script>",
        false,
    );
    b.frame_active();
    run_for(&mut b, &rx, 600);
    // what a page's refresh or window.open becomes when the engine asks for it
    let nav = b.tabs[idx].state.nav;
    for (url, new_tab) in [("invis://history/clear?range=all", false), ("invis://history/clear?range=all", true), ("invis://settings/set?id=proxy_host&value=evil.example", true)] {
        b.from_page(idx, FromPage::Action { nav, ask: Ask::Navigate { url: url.into(), new_tab }, user: true });
    }
    assert_eq!(urls(&b.library.history), ["https://a.example/", "https://evil.example/"]);
    assert!(b.settings.proxy_host.is_empty());
    assert!(b.tabs.iter().all(|t| !t.url.starts_with("invis://history") && !t.url.starts_with("invis://settings")));
    assert_eq!(b.tabs.len(), 1, "no window was opened");
}

#[test]
fn going_back_after_an_action_does_not_run_it_again() {
    let (mut b, _rx) = browser();
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    commit(&mut b, idx, "https://a.example/", "", false);
    b.navigate(idx, "invis://history", true, None);
    act(&mut b, idx, "invis://history/clear?range=all");
    assert_eq!(b.library.history.len(), 0);
    assert!(b.tabs[idx].history.iter().all(|h| !h.contains("/clear")), "{:?}", b.tabs[idx].history);
    // the tab goes on (a new entry; a web page commits in it, as a followed link would), then
    // back to the history page, forward to an internal page, back, and a reload
    b.navigate(idx, "invis://about", true, None);
    commit(&mut b, idx, "https://b.example/", "", false);
    assert_eq!(b.library.history.len(), 1);
    b.back(idx);
    assert_eq!(b.tabs[idx].url, "invis://history");
    b.reload(idx);
    b.navigate(idx, "invis://about", true, None);
    b.back(idx);
    assert_eq!(b.tabs[idx].url, "invis://history");
    assert_eq!(urls(&b.library.history), ["https://b.example/"], "the action did not run again");
}
