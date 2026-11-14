//! The window's half of reusing web font face ids (`invisium::text`: a web face nobody holds
//! is retired; its id may name another face only once the window reclaimed it).
//!
//! The hand-shake, one round at a time:
//! 1. `FontSystem::retired_faces()` is taken (ids and their retirement).
//! 2. Every page thread gets `ToPage::FontSync(round)` and answers `FromPage::FontSync` after
//!    everything it said before: a frame naming a retired face was made while some page held
//!    it, so before it was retired, so before the round began; by the answer it has arrived.
//!    (Pages on the window's thread answer at once: nothing of theirs is in flight.)
//! 3. When every thread answered, or `FONT_ANSWER_WAIT` passed, no frame a tab keeps may name
//!    a face about to be reclaimed. A tab's frame of a document it no longer shows is dropped;
//!    a shown one that names one ends the round (the next round tries again once that page
//!    has painted anew).
//! 4. The renderer's glyph cache is emptied (`evict`), and only then the ids are given back
//!    (`FontSystem::reclaim_faces`). A slot retired again meanwhile is not freed.
//!
//! A thread that does not answer in time (a hung page) is left out of the round, and only the
//! faces it provably cannot name are given back (see `font_upkeep`).

use crate::app::Browser;
use crate::msg::ToPage;
use invisium::text::{FontSystem, RetiredFaces};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Shortest time between two rounds.
pub(crate) const FONT_ROUND_GAP: Duration = Duration::from_millis(250);
/// Longest a round waits for a page thread's answer before it goes on without it.
pub(crate) const FONT_ANSWER_WAIT: Duration = Duration::from_secs(2);

pub(crate) struct FontRound {
    pub(crate) round: u64,
    pub(crate) retired: Arc<RetiredFaces>,
    /// When it began (when `retired` was taken).
    pub(crate) started: Instant,
    /// Page threads (by tab id) that have not answered yet.
    pub(crate) waiting: HashSet<u64>,
}

/// What the window knows of one page thread (by tab id in `Browser::font_threads`).
pub(crate) struct FontThread {
    /// The retired faces at the last moment by which everything the thread said earlier is
    /// known to have arrived: when it started, or when a round it answered began. It never
    /// names one of these that is still retired (the slot's generation is unchanged). `None`:
    /// not known (a thread the window did not see start), so it is safe from nothing.
    pub(crate) safe: Option<(Instant, Arc<RetiredFaces>)>,
    /// A round it was asked about and has not answered yet: (round, when it began, its faces).
    pub(crate) owed: Option<(u64, Instant, Arc<RetiredFaces>)>,
}

impl FontThread {
    /// A thread that starts now: it can name no face that is retired already.
    pub(crate) fn new() -> FontThread {
        FontThread { safe: Some((Instant::now(), Arc::new(FontSystem::retired_faces()))), owed: None }
    }
}

impl Browser {
    /// Reclaim retired font faces when it is safe (see the module). `evict` empties the
    /// renderer's glyph cache. Returns the number of face slots given back.
    ///
    /// The rule: an id is never reclaimed while a page thread that has not answered could
    /// still draw with it. A thread that answered round `r` has delivered every frame made
    /// before `r` began, so the faces retired by then (`r`'s set) are safe from it. A thread
    /// still owing an answer (asked in this round and silent for `FONT_ANSWER_WAIT`, or still
    /// silent from an earlier round: it is not asked again until it answers) is left out of
    /// the round; it could name any face retired after its `safe` point. So with silent
    /// threads only the faces of the OLDEST `safe` set among them are reclaimed (a face still
    /// retired with the same generation that was retired then is retired in every later set,
    /// so that set is safe from every silent thread, and from the answering ones, whose set
    /// holds it too); the faces retired since stay retired until the silent thread answers,
    /// ends, or its tab goes. When any silent thread has no known `safe` point, nothing at
    /// all is reclaimed in that round.
    pub fn font_upkeep(&mut self, evict: &mut dyn FnMut()) -> usize {
        let live: Vec<u64> = self.tabs.iter().filter(|t| t.pages.is_thread() && !t.pages.is_gone()).map(|t| t.id).collect();
        // (a tab that closed, or whose thread ended, has nothing more to say)
        self.font_threads.retain(|id, _| live.contains(id));
        if self.font_round.is_none() {
            if FontSystem::retired_count() == 0 || self.font_tried.is_some_and(|t| t.elapsed() < FONT_ROUND_GAP) {
                return 0;
            }
            self.font_tried = Some(Instant::now());
            self.font_rounds += 1;
            let round = self.font_rounds;
            let started = Instant::now();
            let retired = Arc::new(FontSystem::retired_faces());
            let mut ask = Vec::new();
            for &id in &live {
                let t = self.font_threads.entry(id).or_insert(FontThread { safe: None, owed: None });
                // a thread still silent from an earlier round is not asked again
                if t.owed.is_none() {
                    t.owed = Some((round, started, retired.clone()));
                    ask.push(id);
                }
            }
            self.font_round = Some(FontRound { round, retired, started, waiting: ask.iter().copied().collect() });
            for id in ask {
                if let Some(i) = self.index_of(id) {
                    self.to_page(i, ToPage::FontSync(round));
                }
            }
        }
        // (answers are taken where everything a page says is: `from_page`)
        let Some(r) = self.font_round.as_mut() else { return 0 };
        r.waiting.retain(|id| live.contains(id));
        if !r.waiting.is_empty() && r.started.elapsed() < FONT_ANSWER_WAIT {
            return 0;
        }
        let Some(r) = self.font_round.take() else { return 0 };
        // what may be given back: the round's faces, or the oldest safe set of a silent thread
        // (a silent thread whose safe set is not known: nothing is given back in this round)
        let silent: Vec<&FontThread> = self.font_threads.values().filter(|t| t.owed.is_some()).collect();
        if silent.iter().any(|t| t.safe.is_none()) {
            return 0;
        }
        let faces = silent
            .iter()
            .filter_map(|t| t.safe.as_ref())
            .min_by_key(|s| s.0)
            .map_or_else(|| r.retired.clone(), |s| s.1.clone());
        for t in &mut self.tabs {
            if t.held_frame.as_ref().is_some_and(|f| faces.named_by(&f.glyphs)) {
                // (a held picture is shown later: it must not name a reused face either)
                return 0;
            }
            let Some(f) = t.frame.as_ref() else { continue };
            if !faces.named_by(&f.glyphs) {
                continue;
            }
            if f.nav != t.state.nav {
                // a picture of a document the tab no longer shows is never drawn again
                t.frame = None;
            } else {
                return 0;
            }
        }
        if faces.is_empty() {
            return 0;
        }
        evict();
        FontSystem::reclaim_faces(&faces)
    }

    /// A page thread answered `ToPage::FontSync(round)` (also late, after its round ended).
    pub(crate) fn font_synced(&mut self, tab: u64, round: u64) {
        if let Some(r) = self.font_round.as_mut().filter(|r| r.round == round) {
            r.waiting.remove(&tab);
        }
        if let Some(t) = self.font_threads.get_mut(&tab) {
            if let Some((_, started, faces)) = t.owed.take_if(|o| o.0 == round) {
                t.safe = Some((started, faces));
            }
        }
    }
}
