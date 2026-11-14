//! The window's half of reusing web font face ids (`invisium::text`: a web face nobody holds
//! is retired; its id may name another face only once the window reclaimed it).
//!
//! The hand-shake, one round at a time:
//! 1. `FontSystem::retired_faces()` is taken (ids and their retirement).
//! 2. Every page thread gets `ToPage::FontSync(round)` and answers `FromPage::FontSync` after
//!    everything it said before: a frame naming a retired face was made while some page held
//!    it, so before it was retired, so before the round began; by the answer it has arrived.
//!    (Pages on the window's thread answer at once: nothing of theirs is in flight.)
//! 3. When every thread answered, no frame a tab keeps may name a retired face. A tab's frame
//!    of a document it no longer shows is dropped; a shown one that names one ends the round
//!    (the next round tries again once that page has painted anew).
//! 4. The renderer's glyph cache is emptied (`evict`), and only then the ids are given back
//!    (`FontSystem::reclaim_faces`). A slot retired again meanwhile is not freed.

use crate::app::Browser;
use crate::msg::ToPage;
use invisium::text::{FontSystem, RetiredFaces};
use std::collections::HashSet;
use std::time::{Duration, Instant};

/// Shortest time between two rounds.
pub(crate) const FONT_ROUND_GAP: Duration = Duration::from_millis(250);

pub(crate) struct FontRound {
    pub(crate) round: u64,
    pub(crate) retired: RetiredFaces,
    /// Page threads (by tab id) that have not answered yet.
    pub(crate) waiting: HashSet<u64>,
}

impl Browser {
    /// Reclaim retired font faces when it is safe (see the module). `evict` empties the
    /// renderer's glyph cache. Returns the number of face slots given back.
    pub fn font_upkeep(&mut self, evict: &mut dyn FnMut()) -> usize {
        if self.font_round.is_none() {
            if FontSystem::retired_count() == 0 || self.font_tried.is_some_and(|t| t.elapsed() < FONT_ROUND_GAP) {
                return 0;
            }
            self.font_tried = Some(Instant::now());
            self.font_rounds += 1;
            let round = self.font_rounds;
            let retired = FontSystem::retired_faces();
            let threads: Vec<usize> = (0..self.tabs.len()).filter(|&i| self.tabs[i].pages.is_thread() && !self.tabs[i].pages.is_gone()).collect();
            let waiting = threads.iter().map(|&i| self.tabs[i].id).collect();
            self.font_round = Some(FontRound { round, retired, waiting });
            for i in threads {
                self.to_page(i, ToPage::FontSync(round));
            }
        }
        // (answers are taken where everything a page says is: `from_page`)
        let ids: HashSet<u64> = self.tabs.iter().filter(|t| t.pages.is_thread() && !t.pages.is_gone()).map(|t| t.id).collect();
        let Some(r) = self.font_round.as_mut() else { return 0 };
        // a tab that closed, or whose thread ended, has nothing more to say
        r.waiting.retain(|id| ids.contains(id));
        if !r.waiting.is_empty() {
            return 0;
        }
        let Some(r) = self.font_round.take() else { return 0 };
        for t in &mut self.tabs {
            if t.held_frame.as_ref().is_some_and(|f| r.retired.named_by(&f.glyphs)) {
                // (a held picture is shown later: it must not name a reused face either)
                return 0;
            }
            let Some(f) = t.frame.as_ref() else { continue };
            if !r.retired.named_by(&f.glyphs) {
                continue;
            }
            if f.nav != t.state.nav {
                // a picture of a document the tab no longer shows is never drawn again
                t.frame = None;
            } else {
                return 0;
            }
        }
        evict();
        FontSystem::reclaim_faces(&r.retired)
    }

    /// A page thread answered `ToPage::FontSync(round)`.
    pub(crate) fn font_synced(&mut self, tab: u64, round: u64) {
        if let Some(r) = self.font_round.as_mut().filter(|r| r.round == round) {
            r.waiting.remove(&tab);
        }
    }
}
