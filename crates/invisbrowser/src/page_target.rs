//! What page content may send a tab to. A navigation a page asked for (a link, a script, a
//! form, a meta refresh, `window.open`, a frame, the menu's "Open link in new tab", a replay of
//! such an entry) is never what the user typed: it never goes through the address bar's
//! fix-up (`loader::fix_url`), which would turn text that is not an address into a search and
//! hand page-chosen text to the search engine. Its target must already be an absolute address
//! with a scheme a tab navigates to; anything else is refused quietly (no request, no search,
//! the tab stays where it is).

use crate::loader;

/// May content of the page at `from` send a tab to `to`? `http:` / `https:` addresses that
/// parse; `data:` and `blob:` (their own rules follow: `app_nav.rs`, `navigate_by`);
/// `about:blank`; `invis:` only from the browser's own pages (`loader::page_may_open`).
/// Never `javascript:`, `vbscript:`, `file:`, another scheme, or text that is not an address.
pub fn page_may_go(from: &str, to: &str) -> bool {
    if !loader::page_may_open(from, to) {
        return false;
    }
    // the scheme as the URL parser reads it (case, spaces around, tabs and newlines inside)
    let Some(scheme) = invisium_net::scheme_of(to) else { return false };
    match scheme.as_str() {
        "http" | "https" => invisium_net::Url::parse(to.trim()).is_ok(),
        "data" | "blob" | "invis" => true,
        "about" => to.trim().eq_ignore_ascii_case("about:blank"),
        // (the history tests' pages live at an address no network serves: `pagefix_tests.rs`)
        #[cfg(test)]
        "x-test" => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::page_may_go;

    #[test]
    fn a_page_reaches_only_real_addresses() {
        let web = "https://site.example/page";
        for ok in ["https://other.example/", "http://a.example/x?q=1", "data:text/html,x", "about:blank", "blob:https://site.example/1"] {
            assert!(page_may_go(web, ok), "{ok}");
        }
        for no in ["javascript:void 0", " JaVa\tScript:alert(1)", "vbscript:x", "file:///c:/x", "hello world", "site.example", "", "mailto:a@b.example", "ftp://x.example/", "invis://settings", "about:config", "https://"] {
            assert!(!page_may_go(web, no), "{no:?}");
        }
        assert!(page_may_go("invis://newtab", "invis://settings"));
    }
}
