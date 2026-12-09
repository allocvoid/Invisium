//! Frames, fifth part: a page never opens a `data:` document in a tab; cookie access is a
//! question of each document's own origin; a `blob:` document made by an opaque one is opaque.

use super::tests::T;
use super::tests_frames::{has, inline, run};
use crate::page::{CookieAccess, Page};
use std::rc::Rc;

/// Cookie hooks that answer `k=v` whatever the address (so only the engine's own rule keeps
/// a document from them).
fn jar() -> CookieAccess {
    (Rc::new(|_: &str, _: &[String]| "k=v".to_string()), Rc::new(|_: &str, _: &[String], _: &str| {}))
}

#[test]
fn a_page_never_opens_a_data_document_in_a_tab() {
    let mut t = T::new("<body style='margin:0'><a id=l href='data:text/html,link'>l</a>
        <a id=n target=_blank href='data:text/html,tab' style='position:absolute;left:0;top:100px;width:100px;height:20px;display:block'>n</a>
        <button onclick=\"window.open('data:text/html,popup')\" style='position:absolute;left:0;top:200px;width:100px;height:20px'>b</button>
        <form id=f action='data:text/html,form'></form>");
    run(&mut t, 1, 1);
    for code in ["location.href = 'data:text/html,a';", "location = 'data:text/html,b';", "document.getElementById('f').submit();", "document.getElementById('l').click();"] {
        t.p.eval(code);
        run(&mut t, 2, 1);
        let a = t.p.take_action();
        assert!(matches!(a, None | Some(crate::page::PageAction::None)), "{code}: {a:?}");
    }
    // the user's clicks: a link to a new tab, and a popup opened in answer
    for y in [110.0, 210.0] {
        let a = t.p.click(10.0, y, false);
        run(&mut t, 3, 1);
        let later = t.p.take_action();
        assert!(matches!(a, crate::page::PageAction::None | crate::page::PageAction::Redraw) && matches!(later, None | Some(crate::page::PageAction::None)), "{y}: {a:?} {later:?}");
    }
    let lines = t.log.iter().filter(|l| l.starts_with("warn: Navigation to data:") && l.contains("may not open a data: address")).count();
    // (`window.open` opens nothing in this engine yet: no line for it)
    assert_eq!(lines, 5, "{:#?}", t.log);
}

#[test]
fn cookie_access_is_a_question_of_each_documents_own_origin() {
    let mut t = T::new("");
    t.p = Page::new("https://example.test/", "<body><iframe id=d src='data:text/html,x'></iframe>", super::tests::join(), (800.0, 600.0), crate::page::PageConfig { scripting: true, ..Default::default() });
    t.p.set_cookie_access(jar());
    let r = t.p.take_frame_requests().pop().expect("the data: frame");
    t.p.frame_loaded(r.node, &r.url, "<script>console.log('data [' + document.cookie + ']');</script><iframe src='https://w.test/x'></iframe>", false);
    run(&mut t, 1, 2);
    let d = t.p.frames.get_mut(&r.node).expect("shown");
    let inner = d.page.take_frame_requests().pop().expect("the web frame inside");
    d.page.frame_loaded(inner.node, &inner.url, "<script>console.log('web [' + document.cookie + ']');</script>", false);
    run(&mut t, 3, 2);
    // The engine's part only: an opaque document never asks, a web document asks the jar for
    // its own address (this stand-in jar answers every address). What a web frame of another
    // site than the tab's is then told is the embedder's jar, under the tab's document:
    // `invisbrowser` `loader::cookie_access` (nothing by default, its partition where allowed).
    assert!(has(&t, "log: data []") && has(&t, "log: web [k=v]"), "{:#?}", t.log);
}

#[test]
fn a_blob_document_made_by_an_opaque_document_is_opaque() {
    let maker = "<script>
        var probe = '<scr' + 'ipt>var o = [];'
          + 'o.push(\"cookie [\" + document.cookie + \"]\");'
          + 'try { localStorage.length; o.push(\"storage ok\"); } catch (e) { o.push(\"storage \" + e.name); }'
          + 'console.log(\"blob doc: \" + o.join(\" | \"));</scr' + 'ipt>';
        var f = document.createElement('iframe');
        f.src = URL.createObjectURL(new Blob([probe], { type: 'text/html' }));
        document.body.appendChild(f);
        </script>";
    let mut t = T::new("");
    t.p = Page::new("https://example.test/", &format!("<body>{}", inline("o", "sandbox='allow-scripts'", maker)), super::tests::join(), (800.0, 600.0), crate::page::PageConfig { scripting: true, ..Default::default() });
    t.p.set_cookie_access(jar());
    run(&mut t, 1, 6);
    assert!(has(&t, "log: blob doc: cookie [] | storage SecurityError"), "{:#?}", t.log);
    let mut origins = Vec::new();
    t.p.for_each_page(&mut |p| origins.push((p.frame_depth, p.url.get(..5).unwrap_or("").to_string(), p.origin())));
    let blob = origins.iter().find(|o| o.0 == 2).unwrap_or_else(|| panic!("{origins:?}"));
    assert_eq!((blob.1.as_str(), blob.2.as_str()), ("blob:", "null"));
}

#[test]
fn a_data_document_the_user_opened_may_reload_itself_and_nothing_more() {
    let me = "data:text/html,<form id=f></form>";
    let mut t = T::new("");
    t.p = Page::new(me, "<body><form id=f></form>", super::tests::join(), (800.0, 600.0), crate::page::PageConfig { scripting: true, ..Default::default() });
    run(&mut t, 1, 1);
    t.p.eval("location.reload();");
    run(&mut t, 2, 1);
    assert_eq!(t.p.take_action(), Some(crate::page::PageAction::Navigate { url: me.to_string(), new_tab: false }));
    // another data: address, and a form with no action (which names the document itself)
    for code in ["location.href = 'data:text/html,other';", "document.getElementById('f').submit();"] {
        t.p.eval(code);
        run(&mut t, 3, 1);
        let a = t.p.take_action();
        assert!(matches!(a, None | Some(crate::page::PageAction::None)), "{code}: {a:?}");
    }
}

#[test]
fn the_cookie_jar_is_told_every_document_above() {
    use std::cell::RefCell;
    let seen: Rc<RefCell<Vec<String>>> = Rc::default();
    let s = seen.clone();
    let jar: CookieAccess = (Rc::new(move |doc: &str, above: &[String]| {
        s.borrow_mut().push(format!("{doc} <- {}", above.join(" <- ")));
        String::new()
    }), Rc::new(|_: &str, _: &[String], _: &str| {}));
    let mut t = T::new("");
    t.p = Page::new("https://example.test/", "<body><iframe src='https://w.test/mid'></iframe>", super::tests::join(), (800.0, 600.0), crate::page::PageConfig { scripting: true, ..Default::default() });
    t.p.set_cookie_access(jar);
    let r = t.p.take_frame_requests().pop().expect("the frame");
    t.p.frame_loaded(r.node, &r.url, "<iframe src='https://example.test/inner'></iframe>", false);
    run(&mut t, 1, 2);
    let mid = t.p.frames.get_mut(&r.node).expect("shown");
    let inner = mid.page.take_frame_requests().pop().expect("the frame inside");
    mid.page.frame_loaded(inner.node, &inner.url, "<script>document.cookie;</script>", false);
    run(&mut t, 3, 2);
    assert_eq!(*seen.borrow(), vec!["https://example.test/inner <- https://w.test <- https://example.test".to_string()]);
}

#[test]
fn a_new_tab_a_framed_document_asks_for_names_that_document() {
    let mut t = T::new("");
    let cfg = crate::page::PageConfig { scripting: true, ..Default::default() };
    t.p = Page::new("https://example.test/", "<body style='margin:0'><iframe style='border:0' src='https://widget.test/mid'></iframe>", super::tests::join(), (800.0, 600.0), cfg);
    let r = t.p.take_frame_requests().pop().expect("the frame");
    t.p.frame_loaded(r.node, &r.url, "<body style='margin:0'><iframe style='border:0' src='https://example.test/inner'></iframe>", false);
    run(&mut t, 1, 2);
    let mid = t.p.frames.get_mut(&r.node).expect("shown");
    let inner = mid.page.take_frame_requests().pop().expect("the frame inside");
    let link = "<body style='margin:0'><a target=_blank referrerpolicy=origin href='https://example.test/new' style='display:block;width:100px;height:20px'>n</a>";
    mid.page.frame_loaded(inner.node, &inner.url, link, true);
    run(&mut t, 2, 2);
    let a = t.p.click(10.0, 10.0, false);
    assert_eq!(a, crate::page::PageAction::Navigate { url: "https://example.test/new".into(), new_tab: true });
    let o = t.p.take_frame_opener("https://example.test/new").expect("the framed document asked");
    assert_eq!((o.origin.as_str(), o.address.as_str(), o.local), ("https://example.test", "https://example.test/inner", true));
    assert_eq!(o.above, vec!["https://widget.test".to_string(), "https://example.test".to_string()]);
    assert_eq!(o.policy, Some(crate::page::ReferrerPolicy::Origin));
    // taken once, and only for that address
    assert!(t.p.take_frame_opener("https://example.test/new").is_none());
}

#[test]
fn a_new_tab_a_sandbox_refuses_leaves_no_asker_behind() {
    for (sandbox, allowed) in ["allow-scripts", "allow-scripts allow-popups"].into_iter().zip([false, true]) {
        let mut t = T::new("");
        let cfg = crate::page::PageConfig { scripting: true, ..Default::default() };
        let top = format!("<body style='margin:0'><iframe sandbox='{sandbox}' style='border:0' src='https://widget.test/f'></iframe>");
        t.p = Page::new("https://example.test/", &top, super::tests::join(), (800.0, 600.0), cfg);
        let r = t.p.take_frame_requests().pop().expect("the frame");
        let link = "<body style='margin:0'><a target=_blank href='https://example.test/new' style='display:block;width:100px;height:20px'>n</a>";
        t.p.frame_loaded(r.node, &r.url, link, false);
        run(&mut t, 1, 2);
        let a = t.p.click(10.0, 10.0, false);
        let asked = a == crate::page::PageAction::Navigate { url: "https://example.test/new".into(), new_tab: true };
        assert_eq!(asked, allowed, "{sandbox}: {a:?}");
        // (named only for a new tab that is asked for: none waits for a later one)
        assert_eq!(t.p.take_frame_opener("https://example.test/new").is_some(), allowed, "{sandbox}");
    }
}
