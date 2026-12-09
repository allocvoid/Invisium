//! Faults found by driving the real window (ROUND5 PAGEFIX), the engine's side.

use super::tests::T;
use crate::page::PointerButton as B;

fn said(t: &mut T, expr: &str) -> String {
    t.p.eval(&format!("console.log(String({expr}));"));
    t.step(0.0);
    t.logs().last().map(|l| l.to_string()).unwrap_or_default()
}

#[test]
fn handler_attributes_run_in_a_document_without_a_script_element() {
    let mut t = T::new(
        "<body style='margin:0' onload=\"document.title='loaded'\">\
         <button id=b style='display:block;width:100px;height:40px' onclick=\"document.title='clicked'\">x</button>\
         <div id=d style='width:100px;height:40px' onmouseover=\"this.textContent='over'\"></div>",
    );
    t.step(1.0);
    assert_eq!(t.p.title, "loaded", "body onload ran");
    t.p.press(10.0, 10.0, B::Primary);
    let _ = t.p.release(10.0, 10.0, B::Primary, false);
    t.step(2.0);
    assert_eq!(t.p.title, "clicked");
    t.p.mouse_move(10.0, 60.0);
    t.p.frame(3.0);
    t.step(3.0);
    assert_eq!(said(&mut t, "document.getElementById('d').textContent"), "over");
}

#[test]
fn a_document_without_handlers_or_scripts_starts_no_engine() {
    let mut t = T::new("<body><p title='on purpose' data-on='x'>text</p><a href='#x'>link</a>");
    for k in 0..5 {
        t.step(k as f64 * 16.0);
    }
    assert!(!t.p.has_script());
}

fn key(k: &str, code: &str) -> crate::page::KeyIn {
    crate::page::KeyIn { key: k.into(), code: code.into(), repeat: false, location: 0 }
}

const KEYLOG: &str = "<body><input id=f><script>var log = [];\
    ['keydown', 'keypress', 'keyup', 'beforeinput', 'input'].forEach(function (t) {\
      document.addEventListener(t, function (e) {\
        log.push(t + ':' + (e.key || e.data || '') + ':' + (e.code || '') + ':' + (e.keyCode || 0) + ':' + (e.which || 0) + ':' + (e.repeat ? 'r' : '') + (e.ctrlKey ? 'c' : '') + ':' + e.target.nodeName);\
        if (window.stop && t === window.stop) e.preventDefault();\
      });\
    });</script>";

#[test]
fn a_printable_key_without_focus_reaches_the_document() {
    let mut t = T::new(KEYLOG);
    assert!(t.p.keys_may_cancel(), "a keydown listener may cancel scrolling keys");
    let k = key("a", "KeyA");
    let (ok, _) = t.p.key_down(&k, Some("a"));
    assert!(ok);
    let _ = t.p.key_up(&k);
    let r = crate::page::KeyIn { repeat: true, ..key("ArrowDown", "ArrowDown") };
    t.p.set_modifiers(true, false, false);
    let _ = t.p.key_down(&r, None);
    t.p.set_modifiers(false, false, false);
    assert_eq!(
        said(&mut t, "log.join(' ')"),
        "keydown:a:KeyA:65:65::BODY keypress:a:KeyA:97:97::BODY keyup:a:KeyA:65:65::BODY keydown:ArrowDown:ArrowDown:40:40:rc:BODY"
    );
}

#[test]
fn typing_in_a_field_fires_the_whole_chain_in_order() {
    let mut t = T::new(KEYLOG);
    t.p.eval("document.getElementById('f').focus();");
    t.step(1.0);
    let k = key("z", "KeyZ");
    let (ok, _) = t.p.key_down(&k, Some("z"));
    assert!(ok);
    let _ = t.p.text_input("z");
    let _ = t.p.key_up(&k);
    // an editing key: the engine's own keydown / keyup stay silent (no double events)
    let b = key("Backspace", "Backspace");
    let _ = t.p.key_down(&b, None);
    let _ = t.p.backspace();
    let _ = t.p.key_up(&b);
    assert_eq!(
        said(&mut t, "log.join(' ')"),
        "keydown:z:KeyZ:90:90::INPUT keypress:z:KeyZ:122:122::INPUT beforeinput:z::0:0::INPUT input:z::0:0::INPUT keyup:z:KeyZ:90:90::INPUT \
         keydown:Backspace:Backspace:8:8::INPUT beforeinput:::0:0::INPUT input:::0:0::INPUT keyup:Backspace:Backspace:8:8::INPUT"
    );
}

#[test]
fn a_cancelled_keydown_or_keypress_says_so() {
    let mut t = T::new(KEYLOG);
    t.p.eval("window.stop = 'keydown';");
    t.step(1.0);
    assert!(!t.p.key_down(&key("x", "KeyX"), Some("x")).0);
    assert_eq!(said(&mut t, "log.join(' ')"), "keydown:x:KeyX:88:88::BODY", "no keypress after a cancelled keydown");
    t.p.eval("window.stop = 'keypress'; log = [];");
    t.step(2.0);
    assert!(!t.p.key_down(&key("x", "KeyX"), Some("x")).0);
    // what a page sends cannot smuggle fields into the event
    assert!(t.p.key_down(&key("q|1|2", "KeyQ|9"), None).0);
    assert_eq!(said(&mut t, "log.slice(2).join(' ')"), "keydown:q12:KeyQ9:0:0::BODY");
}

const HIST: &str = "<body style='margin:0'><a id=l href='#s' style='display:block;height:40px'>to s</a>\
    <div style='height:2000px'></div><div id=s style='height:3000px'>s</div><script>var log = [];\
    addEventListener('hashchange', function (e) { log.push('hash:' + e.oldURL.split('#')[1] + '>' + e.newURL.split('#')[1]); });\
    addEventListener('popstate', function (e) { log.push('pop:' + JSON.stringify(e.state) + ':' + location.href.split('/').pop()); });</script>";

#[test]
fn a_fragment_link_adds_an_entry_and_going_back_restores_the_scroll() {
    let mut t = T::new(HIST);
    let start = t.p.url.clone();
    t.p.press(10.0, 10.0, B::Primary);
    let _ = t.p.release(10.0, 10.0, B::Primary, false);
    t.step(1.0);
    let navs = t.p.take_same_doc();
    assert_eq!(navs, vec![crate::page::SameDocNav { url: format!("{start}#s"), sid: 1, from: 0, replace: false }]);
    let y = t.p.scroll().1;
    assert!(y >= 2000.0, "scrolled to the target: {y}");
    // the user scrolls a little, goes Back (the start), then Forward
    let _ = t.p.traverse_to(0, &start);
    t.step(2.0);
    assert_eq!(t.p.scroll().1, 0.0);
    assert_eq!(t.p.url, start);
    let _ = t.p.traverse_to(1, &format!("{start}#s"));
    t.step(3.0);
    assert_eq!(t.p.scroll().1, y);
    assert_eq!(said(&mut t, "log.join(' ') + ' ' + history.length"), "hash:undefined>s pop:null:page?q=1 hash:s>undefined pop:null:page?q=1#s hash:undefined>s 2");
    assert!(t.p.take_same_doc().is_empty(), "going back and forth adds nothing");
}

#[test]
fn push_and_replace_state_keep_their_states_and_their_origin() {
    let mut t = T::new(HIST);
    let start = t.p.url.clone();
    assert_eq!(said(&mut t, "(history.pushState({a: 1}, '', '/x'), history.replaceState({b: 2}, ''), location.href + ' ' + JSON.stringify(history.state))"), "https://example.test/x {\"b\":2}");
    let navs = t.p.take_same_doc();
    assert_eq!(navs.len(), 2);
    assert_eq!((navs[0].sid, navs[0].from, navs[0].replace), (1, 0, false));
    assert_eq!((navs[1].sid, navs[1].url.as_str(), navs[1].replace), (1, "https://example.test/x", true));
    for bad in ["https://other.test/x", "invis://settings", "http://example.test/x"] {
        assert_eq!(said(&mut t, &format!("(function () {{ try {{ history.pushState(null, '', '{bad}'); return 'no'; }} catch (e) {{ return e.name; }} }})()")), "SecurityError", "{bad}");
    }
    assert!(t.p.take_same_doc().is_empty());
    let _ = t.p.traverse_to(0, &start);
    t.step(1.0);
    assert_eq!(said(&mut t, "JSON.stringify(history.state) + ' ' + location.pathname"), "null /dir/page");
    let _ = t.p.traverse_to(1, "https://example.test/x");
    t.step(2.0);
    assert_eq!(said(&mut t, "log.join(' ')"), "pop:null:page?q=1 pop:{\"b\":2}:x");
    // the embedder cannot move it to another origin either
    assert_eq!(t.p.traverse_to(0, "https://other.test/"), crate::page::PageAction::None);
    assert_eq!(t.p.url, "https://example.test/x");
}

#[test]
fn location_hash_is_a_fragment_navigation() {
    let mut t = T::new(HIST);
    t.p.eval("location.hash = 's';");
    t.step(1.0);
    t.step(2.0);
    assert!(t.p.scroll().1 >= 2000.0);
    assert_eq!(t.p.take_same_doc().len(), 1);
    assert_eq!(said(&mut t, "log.join(' ')"), "hash:undefined>s");
}

const SELECTS: &str = "<body style='margin:0'><form id=f><select id=s name=s style='display:block;height:30px'>\
    <option value=a>Apple</option><option value=b disabled>Banana</option><option value=c>Cherry</option>\
    <optgroup label=g disabled><option value=d>Date</option></optgroup><option value=e>Elder\nberry</option></select>\
    <select id=m name=m multiple size=3 style='display:block;font-size:16px;line-height:20px'>\
    <option>one</option><option>two</option><option>three</option><option>four</option><option>five</option></select></form>\
    <script>var s = document.getElementById('s'), m = document.getElementById('m'), f = document.getElementById('f'); var log = []; ['input', 'change'].forEach(function (t) { document.addEventListener(t, function (e) {\
    log.push(t + ':' + e.target.id + '=' + (e.target.multiple ? Array.prototype.map.call(e.target.selectedOptions, function (o) { return o.value; }).join(',') : e.target.value)); }); });</script>";

fn click_at(t: &mut T, x: f32, y: f32) {
    t.p.press(x, y, B::Primary);
    let _ = t.p.release(x, y, B::Primary, false);
}

#[test]
fn a_drop_down_asks_the_window_and_checks_the_answer() {
    let mut t = T::new(SELECTS);
    t.step(1.0);
    click_at(&mut t, 10.0, 10.0);
    let ask = t.p.take_dropdown().expect("the list is asked for");
    let labels: Vec<(&str, bool)> = ask.options.iter().map(|(l, e)| (l.as_str(), *e)).collect();
    assert_eq!(labels, vec![("Apple", true), ("Banana", false), ("Cherry", true), ("Date", false), ("Elder berry", true)]);
    assert_eq!((ask.selected, ask.keyboard, ask.rect.1, ask.rect.3), (Some(0), false, 0.0, 30.0));
    assert_eq!(said(&mut t, "log.length"), "0", "opening changes nothing");
    // an old question, a disabled option, a number past the end: nothing
    assert_eq!(t.p.dropdown_pick(ask.token + 1, Some(2)), crate::page::PageAction::None);
    click_at(&mut t, 10.0, 10.0);
    let ask = t.p.take_dropdown().unwrap();
    let _ = t.p.dropdown_pick(ask.token, Some(1));
    click_at(&mut t, 10.0, 10.0);
    let ask = t.p.take_dropdown().unwrap();
    let _ = t.p.dropdown_pick(ask.token, Some(99));
    assert_eq!(said(&mut t, "s.value + ' ' + log.length"), "a 0");
    click_at(&mut t, 10.0, 10.0);
    let ask = t.p.take_dropdown().unwrap();
    let _ = t.p.dropdown_pick(ask.token, Some(2));
    let _ = t.p.dropdown_pick(ask.token, Some(4));
    assert_eq!(said(&mut t, "s.value + ' ' + s.selectedIndex + ' ' + log.join(' ')"), "c 2 input:s=c change:s=c", "one answer per question");
}

#[test]
fn keys_work_a_focused_drop_down() {
    let mut t = T::new(SELECTS);
    t.step(1.0);
    t.p.eval("s.focus();");
    t.step(2.0);
    assert!(t.p.keys_may_cancel(), "a focused select takes keys before the window scrolls");
    let (ok, _) = t.p.key_down(&key("ArrowDown", "ArrowDown"), None);
    assert!(!ok, "the select used the key");
    let _ = t.p.key_down(&key("e", "KeyE"), Some("e"));
    let _ = t.p.key_down(&key("ArrowDown", "ArrowDown"), None);
    let _ = t.p.key_down(&key("Home", "Home"), None);
    assert_eq!(said(&mut t, "log.join(' ')"), "input:s=c change:s=c input:s=e change:s=e input:s=a change:s=a");
    assert!(t.p.take_dropdown().is_none());
    let _ = t.p.key_down(&key("Enter", "Enter"), Some("\r"));
    assert!(t.p.take_dropdown().is_some_and(|a| a.keyboard));
}

#[test]
fn a_list_box_picks_with_click_ctrl_and_shift() {
    let mut t = T::new(SELECTS);
    t.step(1.0);
    let r = said(&mut t, "(function () { var r = m.getBoundingClientRect(); return r.top + ' ' + r.height; })()");
    let top: f32 = r.split(' ').next().unwrap().parse().unwrap();
    assert!(r.ends_with(" 60") || r.split(' ').nth(1).unwrap().parse::<f32>().unwrap() >= 60.0, "three rows: {r}");
    let row = |i: f32| top + 2.0 + i * 20.0 + 10.0;
    click_at(&mut t, 10.0, row(0.0));
    t.p.set_modifiers(true, false, false);
    click_at(&mut t, 10.0, row(2.0));
    t.p.set_modifiers(false, true, false);
    click_at(&mut t, 10.0, row(1.0));
    t.p.set_modifiers(false, false, false);
    assert_eq!(said(&mut t, "log.filter(function (l) { return l[0] === 'c'; }).join(' ')"), "change:m=one change:m=one,three change:m=two,three");
    assert!(t.p.take_dropdown().is_none(), "a list box is drawn in the page");
    // keys move and keep the row in sight
    t.p.eval("m.focus();");
    t.step(2.0);
    for _ in 0..3 {
        let _ = t.p.key_down(&key("ArrowDown", "ArrowDown"), None);
    }
    assert_eq!(said(&mut t, "m.value + ' ' + new FormData(f).getAll('m').join(',')"), "five five");
}

#[test]
fn an_inline_key_handler_beside_a_script_may_cancel_keys() {
    let mut t = T::new("<body><script>var x = 1;</script><div onkeydown='return false'>x</div>");
    t.step(1.0);
    assert!(t.p.keys_may_cancel());
    let mut t = T::new("<body><div id=d>x</div><script>document.getElementById('d').setAttribute('onkeydown', 'return false');</script>");
    t.step(1.0);
    assert!(t.p.keys_may_cancel(), "set by script");
}

#[test]
fn a_fragment_link_on_an_internal_page_still_scrolls() {
    let mut t = T::new(HIST);
    t.p.url = "invis://about".into();
    t.p.base_url = "invis://about".into();
    t.p.press(10.0, 10.0, B::Primary);
    let action = t.p.release(10.0, 10.0, B::Primary, false);
    t.step(1.0);
    assert!(!matches!(action, crate::page::PageAction::Navigate { .. }), "{action:?}");
    assert!(t.p.scroll().1 >= 2000.0, "{:?}", t.p.scroll());
    assert!(t.p.take_same_doc().is_empty(), "no entry for an internal page");
}

#[test]
fn history_states_are_bounded_and_go_asks_the_window() {
    let mut t = T::new(HIST);
    assert_eq!(said(&mut t, "(function () { try { history.pushState('x'.repeat(400000), ''); return 'kept'; } catch (e) { return e.name; } })()"), "DataCloneError");
    assert!(t.p.take_same_doc().is_empty());
    t.p.eval("history.back(); history.go(5);");
    t.step(1.0);
    assert_eq!(t.p.take_history_go(), Some(-1), "the first request of a turn");
    assert_eq!(t.p.take_history_go(), None);
}

#[test]
fn a_select_in_a_frame_asks_through_its_page_and_hears_the_answer() {
    use std::cell::RefCell;
    use std::rc::Rc;
    let cfg = crate::page::PageConfig { scripting: true, ..crate::page::PageConfig::default() };
    let html = "<body style='margin:0'><p style='margin:0;height:40px'>top</p>\
        <iframe id=f src='/inner.html' style='border:0;width:300px;height:100px;display:block'></iframe>";
    let mut p = crate::page::Page::new("https://example.test/", html, super::tests::join(), (800.0, 600.0), cfg);
    let fonts = Rc::new(RefCell::new(crate::text::FontSystem::new()));
    p.set_fonts(fonts.clone());
    p.update(&mut fonts.borrow_mut());
    let reqs = p.take_frame_requests();
    p.frame_loaded(
        reqs[0].node,
        "https://example.test/inner.html",
        "<body style='margin:0'><select id=s style='display:block;margin:10px 0 0 20px;height:30px'><option>a</option><option>b</option></select>\
         <script>document.getElementById('s').addEventListener('change', function (e) { console.log('frame change ' + e.target.value); });</script>",
        false,
    );
    for k in 0..4 {
        p.pump(k as f64);
        p.update(&mut fonts.borrow_mut());
    }
    p.press(30.0, 60.0, B::Primary);
    let _ = p.release(30.0, 60.0, B::Primary, false);
    let ask = p.take_dropdown().expect("the frame's list reaches the top page");
    assert_eq!((ask.rect.0, ask.rect.1, ask.rect.3), (20.0, 50.0, 30.0), "moved into the top page");
    assert_eq!(p.dropdown_pick(ask.token + 7, Some(1)), crate::page::PageAction::None);
    p.press(30.0, 60.0, B::Primary);
    let _ = p.release(30.0, 60.0, B::Primary, false);
    let ask = p.take_dropdown().unwrap();
    let _ = p.dropdown_pick(ask.token, Some(1));
    p.pump(10.0);
    p.update(&mut fonts.borrow_mut());
    let log: Vec<String> = p.take_console().into_iter().map(|m| m.text).collect();
    assert!(log.iter().any(|l| l == "frame change b"), "{log:?}");
}

#[test]
fn the_wheel_scrolls_a_list_box() {
    let mut t = T::new(SELECTS);
    t.step(1.0);
    assert!(t.p.wheel_needs_page(), "a list box takes the wheel first");
    let r = said(&mut t, "m.getBoundingClientRect().top");
    let top: f32 = r.parse().unwrap();
    let y = top + 12.0;
    assert_eq!(t.p.wheel_at(10.0, y, 0.0, 40.0), (0.0, 0.0), "the list box took it");
    assert_eq!(t.p.wheel_at(10.0, y, 0.0, 40.0), (0.0, 40.0), "at its end the rest goes on");
    click_at(&mut t, 10.0, y);
    assert_eq!(said(&mut t, "m.value"), "three", "the first row shown is now the third option");
}
