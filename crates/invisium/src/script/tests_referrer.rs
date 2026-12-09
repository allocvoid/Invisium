//! Referrer policies of documents and elements (`page_referrer.rs`): the words the engine
//! reads and hands to the embedder with each request and navigation.

use super::tests::T;
use super::tests_frames::{child, inline, run};
use crate::page::{PageAction, RefChoice, ReferrerPolicy as P, ResKind};

#[test]
fn the_words_of_the_header_the_meta_and_the_attribute() {
    assert_eq!(P::token(" Strict-Origin "), Some(P::StrictOrigin));
    assert_eq!(P::token("never"), None, "a legacy word is the meta's only");
    assert_eq!(P::token(""), None);
    // a list: the last known value wins, unknown ones are ignored
    assert_eq!(P::header("no-referrer, unsafe-url, bogus"), Some(P::UnsafeUrl));
    assert_eq!(P::header("same-origin,,whatever"), Some(P::SameOrigin));
    assert_eq!(P::header("bogus"), None);
    for (word, want) in [("never", P::NoReferrer), ("default", P::StrictOriginWhenCrossOrigin), ("always", P::UnsafeUrl), ("origin-when-crossorigin", P::OriginWhenCrossOrigin), ("ORIGIN", P::Origin)] {
        assert_eq!(P::meta(word), Some(want), "{word}");
    }
    assert_eq!(P::meta("no-referrer, origin"), None, "the meta takes one value");
    for p in [P::NoReferrer, P::NoReferrerWhenDowngrade, P::Origin, P::OriginWhenCrossOrigin, P::SameOrigin, P::StrictOrigin, P::StrictOriginWhenCrossOrigin, P::UnsafeUrl] {
        assert_eq!(P::token(p.as_str()), Some(p));
    }
}

#[test]
fn a_document_has_the_policy_of_its_last_valid_meta() {
    assert_eq!(T::new("<p>x").p.referrer_policy(), None);
    // (the header comes first, put in as a meta by the embedder: a later meta replaces it)
    let t = T::new("<meta name=referrer content=same-origin><meta name=referrer content=bogus><meta name=Referrer content=never>");
    assert_eq!(t.p.referrer_policy(), Some(P::NoReferrer));
    let t = T::new("<meta name=referrer content=origin><meta name=description content=never>");
    assert_eq!(t.p.referrer_policy(), Some(P::Origin));
    // a meta inserted later replaces it; removing the element undoes nothing
    let mut t = T::new("<meta id=m name=referrer content=origin>");
    t.p.eval("document.getElementById('m').remove();");
    run(&mut t, 1, 1);
    assert_eq!(t.p.referrer_policy(), Some(P::Origin));
    t.p.eval("var m = document.createElement('meta'); m.name = 'referrer'; m.content = 'no-referrer'; document.head.appendChild(m);");
    run(&mut t, 2, 1);
    assert_eq!(t.p.referrer_policy(), Some(P::NoReferrer));
}

#[test]
fn an_element_chooses_its_own_policy_for_what_it_loads() {
    let mut t = T::new(
        "<link rel=stylesheet href=/plain.css><link rel='stylesheet noreferrer' href=/none.css>
         <img src=/own.png referrerpolicy=unsafe-url><img src=/bogus.png referrerpolicy=bogus><img src=/doc.png>
         <script src=/s.js referrerpolicy=origin></script>
         <iframe src='https://w.test/f' referrerpolicy=same-origin></iframe><iframe src='https://w.test/g'></iframe>",
    );
    let reqs = t.p.take_requests();
    let policy = |end: &str| reqs.iter().find(|r| r.url.ends_with(end)).unwrap_or_else(|| panic!("{end}: {reqs:?}")).referrer_policy;
    assert_eq!(policy("/plain.css"), None);
    assert_eq!(policy("/none.css"), Some(P::NoReferrer));
    assert_eq!(policy("/own.png"), Some(P::UnsafeUrl));
    assert_eq!(policy("/bogus.png"), None, "an unknown value is the document's");
    assert_eq!(policy("/doc.png"), None);
    assert_eq!(reqs.iter().find(|r| r.url.ends_with("/s.js")).map(|r| (r.kind, r.referrer_policy)), Some((ResKind::Script, Some(P::Origin))));
    let frames = t.p.take_frame_requests();
    let frame = |end: &str| frames.iter().find(|r| r.url.ends_with(end)).expect("a frame request").referrer_policy;
    assert_eq!((frame("/f"), frame("/g")), (Some(P::SameOrigin), None));
}

#[test]
fn a_blank_or_inline_frame_has_its_creators_policy_until_it_says_its_own() {
    let mut t = T::new(&format!(
        "<meta name=referrer content=strict-origin>{}{}<iframe id=b></iframe>",
        inline("i", "", "<p>inline"),
        inline("o", "", "<meta name=referrer content=no-referrer><p>own"),
    ));
    run(&mut t, 1, 2);
    assert_eq!(child(&t, "i").referrer_policy(), Some(P::StrictOrigin));
    assert_eq!(child(&t, "b").referrer_policy(), Some(P::StrictOrigin));
    assert_eq!(child(&t, "o").referrer_policy(), Some(P::NoReferrer));
    assert_eq!(t.p.referrer_policy(), Some(P::StrictOrigin));
}

#[test]
fn a_frame_navigated_by_its_own_content_goes_with_that_documents_policy() {
    let mut t = T::new(&format!("{}", inline("o", "", "<meta name=referrer content=no-referrer><p>own")));
    run(&mut t, 1, 2);
    let n = t.p.document().element_by_id("o");
    t.p.frames.get_mut(&n).expect("shown").page.eval("location.href = 'https://w.test/next';");
    run(&mut t, 3, 2);
    let reqs = t.p.take_frame_requests();
    let r = reqs.iter().find(|r| r.url == "https://w.test/next").unwrap_or_else(|| panic!("{reqs:?}"));
    assert_eq!(r.referrer_policy, Some(P::NoReferrer));
}

#[test]
fn a_link_or_form_says_what_its_navigation_may_tell() {
    let at = |y: f32| format!("position:absolute;left:0;top:{y}px;width:200px;height:20px;display:block");
    let mut t = T::new(&format!(
        "<meta name=referrer content=origin><body style='margin:0'>
         <a id=n rel='nofollow noreferrer' href='https://w.test/n' style='{}'>n</a>
         <a id=p referrerpolicy=same-origin href='https://w.test/p' style='{}'>p</a>
         <a id=d href='https://w.test/d' style='{}'>d</a>
         <form id=f rel=noreferrer action='https://w.test/f'></form>",
        at(0.0),
        at(30.0),
        at(60.0)
    ));
    for (y, url, want) in [(10.0, "https://w.test/n", P::NoReferrer), (40.0, "https://w.test/p", P::SameOrigin), (70.0, "https://w.test/d", P::Origin)] {
        let a = t.p.click(10.0, y, false);
        let a = if a == PageAction::Redraw || a == PageAction::None { t.p.take_action().unwrap_or(a) } else { a };
        assert_eq!(a, PageAction::Navigate { url: url.into(), new_tab: false }, "{url}");
        assert_eq!(t.p.take_nav_referrer(url), RefChoice { policy: Some(want) }, "{url}");
    }
    t.p.eval("document.getElementById('f').submit();");
    run(&mut t, 1, 1);
    let Some(PageAction::Submit { url, .. }) = t.p.take_action() else { panic!("no submission") };
    assert_eq!(t.p.take_nav_referrer(&url).policy, Some(P::NoReferrer));
    // a navigation of no link (script): the document's own; a link's choice for another address
    // is not its
    assert_eq!(t.p.take_nav_referrer("https://w.test/other").policy, Some(P::Origin));
    let _ = t.p.click(10.0, 10.0, false);
    let _ = t.p.take_action();
    assert_eq!(t.p.take_nav_referrer("https://w.test/other").policy, Some(P::Origin));
}
