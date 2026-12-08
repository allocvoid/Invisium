//! Files a page made: the window's names, "Save image" for `blob:` and `data:` pictures.
//! Local material only; files go to the test process's own downloads folder.

use super::{page_file_name, sniffed_extension};
use crate::app::Browser;
use crate::context_menu::item::SAVE_IMAGE;
use crate::context_menu::Shown;
use crate::edit_keys::Clip;
use crate::loader::{self, DownloadUpdate, NetEvent, Sink};
use crate::msg::{Pointer, ToPage};
use crate::settings::Settings;
use invis_chrome::MenuEntry;
use invisium::page::PointerButton;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A 1x1 PNG.
const PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

#[test]
fn the_window_names_files_by_what_the_bytes_are() {
    assert_eq!(sniffed_extension(b"\x89PNG\r\n\x1a\nrest"), ".png");
    assert_eq!(sniffed_extension(b"\xff\xd8\xff\xe0"), ".jpg");
    assert_eq!(sniffed_extension(b"GIF89a.."), ".gif");
    assert_eq!(sniffed_extension(b"RIFF\0\0\0\0WEBPVP8 "), ".webp");
    assert_eq!(sniffed_extension(b"%PDF-1.7"), ".pdf");
    assert_eq!(sniffed_extension(b"\xef\xbb\xbf<?xml version='1.0'?><svg xmlns='x'/>"), ".svg");
    assert_eq!(sniffed_extension(b"<svg xmlns='http://www.w3.org/2000/svg'/>"), ".svg");
    assert_eq!(sniffed_extension(b"a,b\n1,2\n"), ".txt");
    assert_eq!(sniffed_extension(b"\0\0\0"), "");
    assert_eq!(sniffed_extension(b"MZ\x90\0"), "");
    assert_eq!(sniffed_extension(b""), "");
    // a cut multi-byte character at the end of the window is still text
    let mut t = vec![b'a'; 511];
    t.extend_from_slice("\u{e9}".as_bytes());
    assert_eq!(sniffed_extension(&t), ".txt");
    // names: never from the address, a program defused, the page's own name made safe
    assert_eq!(page_file_name("", b"\x89PNG\r\n\x1a\n"), "image.png");
    assert_eq!(page_file_name("", b"\0\x01"), "download");
    assert_eq!(page_file_name("", b"hello"), "download.txt");
    assert_eq!(page_file_name("../../a.exe", b"\x89PNG\r\n\x1a\n"), "a.exe.download");
    assert_eq!(page_file_name("report.csv", b"a,b"), "report.csv");
}

fn browser() -> (Browser, Receiver<NetEvent>) {
    loader::test_downloads();
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let sink: Sink = Arc::new(move |ev| {
        let _ = tx.lock().unwrap().send(ev);
    });
    let mut b = Browser::with_settings(sink, Settings::default());
    b.settings.javascript = true;
    b.viewport = (400.0, 300.0);
    (b, rx)
}

fn tab_with(b: &mut Browser, html: &str) -> usize {
    let idx = b.new_tab("invis://newtab");
    b.active = idx;
    let nav = b.next_nav;
    b.next_nav += 1;
    b.tabs[idx].nav = nav;
    b.install(idx, nav, "https://example.test/page".into(), html.into(), false, false);
    b.frame_active();
    idx
}

fn load_images(b: &mut Browser, rx: &Receiver<NetEvent>) {
    let since = Instant::now();
    let tab = b.tabs[b.active].id;
    loop {
        for (t, key, ..) in std::mem::take(&mut b.uploads) {
            b.images_uploaded(t, vec![(key, 99)]);
            if t == tab {
                b.frame_active();
                return;
            }
        }
        assert!(since.elapsed() < Duration::from_secs(10), "the image never decoded");
        if let Ok(ev) = rx.recv_timeout(Duration::from_millis(50)) {
            b.on_net(ev);
        }
    }
}

fn right_click(b: &mut Browser, x: f32, y: f32) -> Shown {
    let idx = b.active;
    b.to_page(idx, ToPage::Pointer(Pointer::Down { x, y, button: PointerButton::Secondary }));
    b.to_page(idx, ToPage::Pointer(Pointer::Up { x, y, button: PointerButton::Secondary, new_tab: false }));
    b.context_ask(x, y, (x, y), false, false);
    let s = b.ctx.ready.take().expect("a menu");
    b.ctx.shown = Some(s.clone());
    s
}

fn save_enabled(b: &Browser, s: &Shown) -> bool {
    b.context_entries(s).iter().any(|e| matches!(e, MenuEntry::Item { id: SAVE_IMAGE, enabled: true, .. }))
}

/// The name the saved file got and its bytes, once the download finished.
fn saved(b: &mut Browser, rx: &Receiver<NetEvent>) -> (String, Vec<u8>) {
    let since = Instant::now();
    let mut file = None;
    while since.elapsed() < Duration::from_secs(10) {
        let Ok(ev) = rx.recv_timeout(Duration::from_millis(100)) else { continue };
        let mut done = false;
        if let NetEvent::Download { update, .. } = &ev {
            match update {
                DownloadUpdate::Started { name, path, .. } => file = Some((name.clone(), path.clone())),
                DownloadUpdate::Finished(r) => {
                    assert!(r.is_ok());
                    done = true;
                }
                DownloadUpdate::Refused(why) => panic!("refused: {why}"),
                _ => {}
            }
        }
        b.on_net(ev);
        if done {
            let (name, path) = file.expect("it started");
            let bytes = std::fs::read(&path).unwrap();
            let _ = std::fs::remove_file(&path);
            return (name, bytes);
        }
    }
    panic!("nothing was saved: {:?}", b.notice);
}

fn stem_ext(name: &str) -> (&str, &str) {
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    // "image (2)" -> "image"
    (stem.split(" (").next().unwrap_or(stem), ext)
}

const BLOB_PAGE: &str = "<style>body{margin:0}</style><img id=i style='display:block;width:40px;height:40px'><script>\
    var s = atob('PNG'), a = new Uint8Array(s.length);\
    for (var k = 0; k < s.length; k++) a[k] = s.charCodeAt(k);\
    /* the declared type lies: the name follows the bytes */\
    var u = URL.createObjectURL(new Blob([a], { type: 'text/html' }));\
    document.getElementById('i').src = u;\
    </script>";

#[test]
fn save_image_on_a_blob_picture_takes_the_pages_bytes_under_the_windows_name() {
    let (mut b, rx) = browser();
    let idx = tab_with(&mut b, &BLOB_PAGE.replace("PNG", PNG_B64));
    load_images(&mut b, &rx);
    let s = right_click(&mut b, 10.0, 10.0);
    assert!(s.info.image.as_deref().is_some_and(|u| u.starts_with("blob:")), "{:?}", s.info.image);
    assert!(save_enabled(&b, &s));
    let mut clip = Clip::memory();
    b.context_pick(SAVE_IMAGE, &mut clip);
    let (name, bytes) = saved(&mut b, &rx);
    assert_eq!(stem_ext(&name), ("image", "png"));
    assert_eq!(bytes, invisium_net::parse_data_url(&format!("data:;base64,{PNG_B64}")).unwrap().1);
    // the page bookkeeping of files it made is clear again
    assert!(b.waiting_bodies.is_empty());
    // a revoked address: nothing is saved, the user is told
    let page = &mut b.tabs[idx].pages.host().unwrap().page.as_mut().unwrap().page;
    page.eval("URL.revokeObjectURL(document.getElementById('i').src)");
    b.to_page(idx, ToPage::SaveImage { url: s.info.image.clone().unwrap() });
    assert!(b.notice.as_ref().is_some_and(|n| n.0.contains("no longer there")), "{:?}", b.notice);
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "no download");
}

#[test]
fn save_image_on_a_data_picture_is_named_by_the_window_not_the_address() {
    let (mut b, rx) = browser();
    tab_with(&mut b, &format!("<style>body{{margin:0}}</style><img src='data:image/png;base64,{PNG_B64}' style='display:block;width:40px;height:40px'>"));
    load_images(&mut b, &rx);
    let s = right_click(&mut b, 10.0, 10.0);
    assert!(save_enabled(&b, &s));
    let mut clip = Clip::memory();
    b.context_pick(SAVE_IMAGE, &mut clip);
    let (name, bytes) = saved(&mut b, &rx);
    assert_eq!(stem_ext(&name), ("image", "png"));
    assert!(bytes.starts_with(b"\x89PNG"));
}

#[test]
fn a_pages_data_download_gets_a_neutral_name() {
    let (mut b, rx) = browser();
    let idx = tab_with(&mut b, "<p>x");
    b.download_from_page(idx, "https://example.test/page", "data:application/octet-stream;base64,AAAA", "", None, "");
    let (name, bytes) = saved(&mut b, &rx);
    assert_eq!(stem_ext(&name), ("download", ""));
    assert_eq!(bytes, [0, 0, 0]);
}

#[test]
fn a_data_address_a_tab_does_not_show_is_named_by_its_type_only() {
    use super::data_document_name;
    assert_eq!(data_document_name("application/octet-stream"), "download");
    assert_eq!(data_document_name("application/pdf"), "download.pdf");
    assert_eq!(data_document_name("application/x-msdownload"), "download");
    // the navigation path: the file lands under that name, not the address's tail
    let (mut b, rx) = browser();
    let idx = tab_with(&mut b, "<p>x");
    b.navigate(idx, "data:application/octet-stream;base64,AAAA", true, None);
    let (name, bytes) = saved(&mut b, &rx);
    assert_eq!(stem_ext(&name), ("download", ""));
    assert_eq!(bytes, [0, 0, 0]);
}

/// (fix round) A `data:` save is decoded on the writing thread: the window's call returns at
/// once with the download listed, and a bad address is refused from there.
#[test]
fn a_data_save_is_decoded_off_the_window_thread() {
    let (mut b, rx) = browser();
    let idx = tab_with(&mut b, "<p>x");
    let tab = b.tabs[idx].id;
    b.save_data_address(tab, "data:text/plain;no comma here", "", 0);
    assert_eq!(b.page_made.len(), 1, "listed before any decoding");
    assert!(b.notice.is_none());
    let since = Instant::now();
    loop {
        let ev = rx.recv_timeout(Duration::from_secs(10)).expect("the writing thread answers");
        if let NetEvent::Download { update: DownloadUpdate::Refused(why), .. } = &ev {
            assert!(why.contains("not valid"), "{why}");
            break;
        }
        assert!(since.elapsed() < Duration::from_secs(10));
    }
}

/// (fix round) A `blob:` picture inside a frame: "Save image" is off (the top document's
/// store is not the frame's), and picking it saves nothing.
#[test]
fn save_image_is_off_for_a_blob_picture_in_a_frame() {
    let (mut b, rx) = browser();
    tab_with(&mut b, &BLOB_PAGE.replace("PNG", PNG_B64));
    load_images(&mut b, &rx);
    let mut s = right_click(&mut b, 10.0, 10.0);
    assert!(save_enabled(&b, &s));
    s.info.in_frame = true;
    assert!(!save_enabled(&b, &s));
    b.ctx.shown = Some(s);
    let mut clip = Clip::memory();
    b.context_pick(SAVE_IMAGE, &mut clip);
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "no download");
}

/// (fix round) "Copy link address" on an action link of a browser page is off and copies
/// nothing; on a web link it copies the address.
#[test]
fn copy_link_is_off_for_an_action_link() {
    use crate::context_menu::item::COPY_LINK;
    use invis_chrome::Clipboard;
    let (mut b, rx) = browser();
    tab_with(&mut b, "<style>body{margin:0}</style><a href='https://example.test/x' style='display:block;height:40px'>x</a>");
    let _ = &rx;
    let mut s = right_click(&mut b, 10.0, 10.0);
    let on = |b: &Browser, s: &Shown| b.context_entries(s).iter().any(|e| matches!(e, MenuEntry::Item { id: COPY_LINK, enabled: true, .. }));
    assert!(on(&b, &s));
    s.info.link = Some("invis://history?clear=1&t=abc".to_string());
    assert!(!on(&b, &s));
    b.ctx.shown = Some(s);
    let mut clip = Clip::memory();
    b.context_pick(COPY_LINK, &mut clip);
    assert_eq!(clip.get(), None);
}
