//! A navigation a page asks for never goes through the address bar's fix-up or search
//! (`page_target.rs`): `javascript:`, text that is not an address, `file:` from a web page are
//! refused quietly. Against a server on 127.0.0.1 only (it also plays the search engine).

use crate::nav_asker_tests::{browser, serve, settle, tab_at};

#[test]
fn a_page_never_sends_a_tab_to_the_search_engine_or_to_what_is_not_an_address() {
    let (port, heads) = serve();
    let (mut b, rx) = browser();
    b.settings.search = format!("http://127.0.0.1:{port}/search?q=");
    // a local page, so that a normal link to the server may go
    let from = format!("http://127.0.0.1:{port}/page");
    let idx = tab_at(&mut b, &from, true);
    let before = (b.tabs[idx].nav, b.tabs[idx].pos, b.tabs[idx].url.clone(), b.tabs[idx].history[b.tabs[idx].pos].clone());
    for to in ["javascript:void 0", " JaVa\tScript:x=1", "hello world", "file:///c:/x", "vbscript:x", "mailto:a@b.example"] {
        // a link, a form, a new-tab link, the menu's "Open link in new tab"
        let tabs = b.tabs.len();
        assert_eq!(b.navigate_from_page(idx, &from, to, None, false), None, "{to:?}");
        assert_eq!(b.page_navigation(idx, &from, to, Some((b"a=1".to_vec(), None)), false, true), None, "{to:?}");
        assert_eq!(b.navigate_from_page(idx, &from, to, None, true), None, "{to:?}");
        b.context_open(idx, &from, to);
        assert_eq!(b.tabs.len(), tabs, "{to:?}: no new tab");
        // a replay of an entry asked for by the page: nothing either
        let by = crate::nav_by::NavBy::document(&from, true, None, None);
        b.navigate_by(idx, to, true, None, Some(by));
        let t = &b.tabs[idx];
        assert_eq!((t.nav, t.pos, t.url.clone(), t.history[t.pos].clone()), before, "{to:?}: the tab stays where it is");
    }
    // a normal link still goes
    let link = format!("http://127.0.0.1:{port}/next");
    assert_eq!(b.navigate_from_page(idx, &from, &link, None, false), Some(idx));
    assert_eq!(settle(&mut b, &rx, idx), Ok(()));
    let heads_now: Vec<String> = heads.lock().unwrap().clone();
    assert!(heads_now.iter().all(|h| !h.starts_with("GET /search")), "nothing went to the search engine: {heads_now:?}");
    assert!(heads_now.iter().any(|h| h.starts_with("GET /next ")));
    // what the user types still searches
    b.navigate(idx, "hello world", true, None);
    assert_eq!(settle(&mut b, &rx, idx), Ok(()));
    assert!(heads.lock().unwrap().iter().any(|h| h.starts_with("GET /search?q=hello+world ")));
}
