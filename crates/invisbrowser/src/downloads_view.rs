//! The `invis://downloads` list: its rows (with the local time each download started), and
//! keeping a shown list current. The list is a page built when it loads; a tab showing it is
//! loaded again when a download starts, ends or is refused (not on progress), so the page
//! never says "Nothing has been downloaded" while the status line reports a download.

use crate::app::{Browser, Download};
use crate::local_time::Zone;

/// The list's rows, newest first: (file name, "14:05 - what became of it").
pub fn rows(downloads: &[Download]) -> Vec<(String, String)> {
    let zone = Zone::here();
    rows_in(downloads, zone)
}

pub(crate) fn rows_in(downloads: &[Download], zone: Zone) -> Vec<(String, String)> {
    downloads.iter().rev().map(|d| (d.name.clone(), format!("{} {} - {}", zone.day(d.started), zone.time(d.started), d.describe()))).collect()
}

/// Is `url` the downloads list?
fn is_list(url: &str) -> bool {
    url.trim_end_matches('/').eq_ignore_ascii_case("invis://downloads")
}

impl Browser {
    /// A download started, ended or was refused: every tab showing the list loads it again.
    pub(crate) fn downloads_changed(&mut self) {
        for idx in 0..self.tabs.len() {
            if is_list(&self.tabs[idx].url) && !self.tabs[idx].doc_pending {
                // (set first: the list may be shown again before `reload` returns)
                self.tabs[idx].keep_view = Some((self.tabs[idx].state.scroll, false));
                self.reload(idx);
            }
        }
    }

    /// The tab's document just shown is the downloads list made again by `downloads_changed`.
    /// (Any other document drops the mark.)
    pub(crate) fn list_shown_again(&mut self, idx: usize) -> bool {
        let tab = &mut self.tabs[idx];
        match tab.keep_view.take() {
            Some((at, false)) if is_list(&tab.url) => {
                tab.keep_view = Some((at, true));
                true
            }
            _ => false,
        }
    }

    /// The list made again has a layout (its state names a content size): where to scroll it
    /// back to, once.
    pub(crate) fn list_laid_out(&mut self, idx: usize) -> Option<(f32, f32)> {
        let tab = &mut self.tabs[idx];
        if !matches!(tab.keep_view, Some((_, true))) || tab.state.content.1 <= 0.0 {
            return None;
        }
        tab.keep_view.take().map(|k| k.0).filter(|&(x, y)| x.is_finite() && y.is_finite() && (x, y) != (0.0, 0.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::DownloadState;

    fn download(name: &str, started: u64) -> Download {
        Download { id: 1, name: name.into(), path: Default::default(), received: 0, total: None, state: DownloadState::Running, handle: None, started }
    }

    #[test]
    fn rows_are_newest_first_with_the_local_start_time() {
        let list = [download("a.txt", 1_795_131_000), download("b.png", 1_795_131_060)];
        let r = rows_in(&list, Zone { offset: Some(60) });
        assert_eq!(r[0].0, "b.png");
        assert!(r[0].1.starts_with("2026-11-20 00:31 - "), "{}", r[0].1);
        assert!(r[1].1.starts_with("2026-11-20 00:30 - "), "{}", r[1].1);
        assert!(rows_in(&list, Zone { offset: None })[1].1.starts_with("2026-11-19 23:30 - "));
    }

    #[test]
    fn a_shown_list_follows_a_download() {
        crate::loader::test_downloads();
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = std::sync::Mutex::new(tx);
        let sink: crate::loader::Sink = std::sync::Arc::new(move |ev| {
            let _ = tx.lock().unwrap().send(ev);
        });
        let mut b = Browser::with_settings(sink, crate::settings::Settings::default());
        let list = b.new_tab("invis://downloads");
        b.active = list;
        let html = |b: &mut Browser| {
            let page = &mut b.tabs[list].pages.host().expect("a host").page.as_mut().expect("a page").page;
            page.document().text_content(invisium::dom::DOCUMENT_NODE)
        };
        assert!(html(&mut b).contains("Nothing has been downloaded"));
        let other = b.new_tab("invis://newtab");
        b.download_from_page(other, "https://example.test/", "data:text/plain,hello", "", None, "");
        let since = std::time::Instant::now();
        while since.elapsed() < std::time::Duration::from_secs(10) {
            let Ok(ev) = rx.recv_timeout(std::time::Duration::from_millis(100)) else { continue };
            let done = matches!(&ev, crate::loader::NetEvent::Download { update: crate::loader::DownloadUpdate::Finished(_), .. });
            b.on_net(ev);
            if done {
                break;
            }
        }
        let text = html(&mut b);
        assert!(text.contains("download.txt"), "{text}");
        // (fix round) the list made again keeps the notice and the scroll position
        b.notice = Some(("kept".into(), None));
        b.downloads.extend((0..80).map(|i| download(&format!("f{i}.txt"), 1_795_131_000)));
        b.viewport = (400.0, 300.0);
        b.downloads_changed();
        b.frame_active();
        b.to_page(list, crate::msg::ToPage::ScrollTo { x: 0.0, y: 300.0 });
        b.frame_active();
        assert_eq!(b.tabs[list].state.scroll.1, 300.0);
        b.downloads_changed();
        b.frame_active();
        assert_eq!(b.tabs[list].state.scroll.1, 300.0, "the scroll position is kept");
        assert!(b.notice.as_ref().is_some_and(|n| n.0 == "kept"), "the notice is kept: {:?}", b.notice);
        assert!(!text.contains("Nothing has been downloaded"), "{text}");
        if let Some(d) = b.downloads.first() {
            let _ = std::fs::remove_file(&d.path);
        }
    }
}
