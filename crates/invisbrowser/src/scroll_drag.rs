//! The document's own scrollbars, drawn and worked by the window: drag the thumb (the point
//! grabbed stays under the pointer), click the track (a page towards the click, repeating
//! while the button is held), wider while the pointer is over them. Everything here is
//! decided from the page's last word (`PageState`) and moves the document the way the
//! scrolling keys do, so it works while the page is busy in a long script: the window paints
//! the new position at once and the page follows (`ToPage::ScrollTo`) when it can.
//!
//! Also the window's sideways glide of the document (Shift+wheel, horizontal wheel deltas,
//! Left / Right keys), next to the vertical one in window.rs.
//!
//! Scrollbars of scroll containers inside the page are the page's own (invisium
//! `page_scroll_bars.rs`): their drags go through the page thread.

use super::App;
use crate::msg::{Pointer, PageState, ToPage};
use invis_chrome::{CursorKind, Input};
use invisium::draw::{DrawList, Rect, Rgba};
use std::time::{Duration, Instant};

/// The bar's look (as the page's inner bars, invisium `paint_scroll.rs`), logical pixels.
const BAR_W: f32 = 6.0;
const BAR_THIN_W: f32 = 4.0;
const BAR_HOT_W: f32 = 10.0;
const BAR_INSET: f32 = 2.0;
const BAR_MIN: f32 = 24.0;
/// The strip along the page's edge that takes the pointer.
pub(crate) const HIT_W: f32 = 14.0;
const COLOR: Rgba = Rgba { r: 128, g: 136, b: 150, a: 150 };
const HOT_COLOR: Rgba = Rgba { r: 150, g: 158, b: 172, a: 210 };
/// A held press on the track: the first repeat, then one every so often.
const REPEAT_FIRST: Duration = Duration::from_millis(350);
const REPEAT_EVERY: Duration = Duration::from_millis(60);
/// How quickly a sideways glide closes in (as `SCROLL_EASE_MS` in window.rs).
const EASE_MS: f32 = 55.0;

/// `PageState::doc_bar`: the root element's `scrollbar-width`.
pub(crate) const DOC_BAR_THIN: u8 = 1;
pub(crate) const DOC_BAR_NONE: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Axis {
    X,
    Y,
}

/// One of the document's bars, in logical window pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Bar {
    pub axis: Axis,
    /// The strip that takes the pointer (always inside the page rectangle).
    pub hit: Rect,
    /// Where the track starts along the axis, and its length.
    pub track0: f32,
    pub track: f32,
    /// The thumb: its start (from `track0`) and length.
    pub thumb0: f32,
    pub thumb: f32,
    /// How far the document scrolls on this axis (page pixels).
    pub max: f32,
    pub thin: bool,
}

impl Bar {
    /// The pointer's coordinate along this bar's axis.
    pub(crate) fn along(&self, x: f32, y: f32) -> f32 {
        match self.axis {
            Axis::X => x,
            Axis::Y => y,
        }
    }

    /// The document position that puts the thumb's start at `p - grab`.
    pub(crate) fn scroll_for(&self, p: f32, grab: f32) -> f32 {
        let room = self.track - self.thumb;
        if room <= 0.0 || !p.is_finite() || !grab.is_finite() {
            return 0.0;
        }
        ((p - grab - self.track0) / room).clamp(0.0, 1.0) * self.max
    }

    /// Which way a press on the track at `p` pages (`None`: on the thumb).
    pub(crate) fn track_dir(&self, p: f32) -> Option<f32> {
        let start = self.track0 + self.thumb0;
        if p < start {
            Some(-1.0)
        } else if p > start + self.thumb {
            Some(1.0)
        } else {
            None
        }
    }
}

fn fin(v: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

/// The bars the document shows inside page rectangle `page` (logical pixels) at `scroll`:
/// [horizontal, vertical]. From the page's word alone, sanitised: a page cannot put a bar or
/// its hit strip outside its own rectangle.
pub(crate) fn bars(state: &PageState, page: Rect, scroll: (f32, f32)) -> [Option<Bar>; 2] {
    if state.nav == 0 || state.doc_bar == DOC_BAR_NONE || !(page.w > 2.0 * HIT_W && page.h > 2.0 * HIT_W) {
        return [None, None];
    }
    let (cw, ch) = (fin(state.content.0).max(0.0), fin(state.content.1).max(0.0));
    let (vw, vh) = (fin(state.viewport.0).max(1.0), fin(state.viewport.1).max(1.0));
    let thin = state.doc_bar == DOC_BAR_THIN;
    let has_y = ch > vh + 1.0;
    let has_x = state.doc_x && cw > vw + 1.0;
    let geom = |axis: Axis, len: f32, port: f32, content: f32, pos: f32| {
        let track = (len - if has_x && has_y { HIT_W } else { 0.0 }).max(BAR_MIN);
        let thumb = (track * port / content).max(BAR_MIN).min(track);
        let max = content - port;
        let thumb0 = (track - thumb) * (fin(pos) / max).clamp(0.0, 1.0);
        let (track0, hit) = match axis {
            Axis::Y => (page.y, Rect::new(page.right() - HIT_W, page.y, HIT_W, track)),
            Axis::X => (page.x, Rect::new(page.x, page.bottom() - HIT_W, track, HIT_W)),
        };
        Bar { axis, hit, track0, track, thumb0, thumb, max, thin }
    };
    [
        has_x.then(|| geom(Axis::X, page.w, vw, cw, scroll.0)),
        has_y.then(|| geom(Axis::Y, page.h, vh, ch, scroll.1)),
    ]
}

/// The bar whose strip holds (x, y).
pub(crate) fn bar_at(bars: &[Option<Bar>; 2], x: f32, y: f32) -> Option<Bar> {
    bars.iter().flatten().find(|b| b.hit.contains(x, y)).copied()
}

/// Draw the bars (`scale`: device pixels per logical pixel); `hot`: the axis drawn wide.
pub(crate) fn paint(list: &mut DrawList, bars: &[Option<Bar>; 2], page: Rect, scale: f32, hot: Option<Axis>) {
    for b in bars.iter().flatten() {
        let wide = hot == Some(b.axis);
        let w = if wide { BAR_HOT_W } else if b.thin { BAR_THIN_W } else { BAR_W };
        let r = match b.axis {
            Axis::Y => Rect::new(page.right() - w - BAR_INSET, b.track0 + b.thumb0, w, b.thumb),
            Axis::X => Rect::new(b.track0 + b.thumb0, page.bottom() - w - BAR_INSET, b.thumb, w),
        };
        let r = Rect::new(r.x * scale, r.y * scale, r.w * scale, r.h * scale);
        let ws = w * scale;
        list.rounded_rect(r, if wide { HOT_COLOR } else { COLOR }, [ws / 2.0; 4]);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Drag {
    /// The thumb is held `grab` pixels from its start.
    Thumb { axis: Axis, grab: f32 },
    /// The track is held at `at` (along the axis): it pages that way until the thumb gets
    /// there. `idle`: the thumb holds the pointer, nothing is due until the pointer moves (no
    /// frames meanwhile).
    Track { axis: Axis, at: f32, next: Instant, idle: bool },
}

/// The window's state for the document's bars and its sideways glide.
#[derive(Default)]
pub(crate) struct DocBars {
    /// The bar under the pointer (drawn wide).
    hot: Option<Axis>,
    /// A press on a bar that is still held, and the page it went to (tab, navigation).
    drag: Option<(Drag, u64, u64)>,
    /// Where a sideways glide is heading: (tab, navigation, x in page pixels).
    pub(crate) goal_x: Option<(u64, u64, f32)>,
    /// The mouse buttons that went down in the window and have not come up (`button_bit`).
    held: u8,
}

impl DocBars {
    /// The window has to keep ticking: a glide sideways, or a held track click that still has
    /// a page to make (one whose thumb holds the pointer waits for the pointer to move).
    pub(crate) fn wants_frames(&self) -> bool {
        self.goal_x.is_some() || matches!(self.drag, Some((Drag::Track { idle: false, .. }, _, _)))
    }

    /// A press on one of the bars is going on.
    pub(crate) fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// The bar drawn wide.
    #[cfg(test)]
    pub(crate) fn hot(&self) -> Option<Axis> {
        self.hot
    }
}

/// A button's bit in `DocBars::held`.
fn button_bit(b: invis_chrome::MouseButton) -> u8 {
    match b {
        invis_chrome::MouseButton::Left => 1,
        invis_chrome::MouseButton::Middle => 2,
        invis_chrome::MouseButton::Right => 4,
    }
}

impl App {
    fn front(&self) -> Option<(u64, u64, &PageState)> {
        self.browser.tabs.get(self.browser.active).filter(|t| t.state.nav != 0).map(|t| (t.id, t.nav, &t.state))
    }

    /// The document's bars as they are drawn now (`heading`: where glides are going instead).
    fn doc_bars(&self, heading: bool) -> [Option<Bar>; 2] {
        let Some((id, nav, state)) = self.front() else { return [None, None] };
        let mut scroll = state.scroll;
        if heading {
            if let Some((_, _, y)) = self.scroll_goal.filter(|g| (g.0, g.1) == (id, nav)) {
                scroll.1 = y;
            }
            if let Some((_, _, x)) = self.doc_bars.goal_x.filter(|g| (g.0, g.1) == (id, nav)) {
                scroll.0 = x;
            }
        }
        bars(state, self.page_rect, scroll)
    }

    /// Put the document at (x, y) page pixels at once: drawn now, the page follows.
    fn doc_jump(&mut self, axis: Axis, v: f32) {
        let active = self.browser.active;
        let Some(tab) = self.browser.tabs.get_mut(active) else { return };
        match axis {
            Axis::X => {
                tab.state.scroll.0 = v;
                self.doc_bars.goal_x = None;
            }
            Axis::Y => {
                tab.state.scroll.1 = v;
                self.scroll_goal = None;
            }
        }
        let (x, y) = tab.state.scroll;
        self.to_active(ToPage::ScrollTo { x, y });
        self.redraw_soon();
    }

    /// One page towards the track click.
    fn doc_page(&mut self, axis: Axis, dir: f32) {
        let Some((_, _, state)) = self.front() else { return };
        let (vw, vh) = (fin(state.viewport.0), fin(state.viewport.1));
        match axis {
            Axis::X => {
                self.scroll_sideways(dir * vw * 0.9);
            }
            Axis::Y => {
                self.scroll_smoothly(dir * vh * 0.9);
            }
        }
    }

    /// The primary button went down at window point (x, y). Returns true if a document bar
    /// took it.
    pub(super) fn doc_bar_down(&mut self, x: f32, y: f32) -> bool {
        if self.page_press != 0 {
            return false;
        }
        let Some(bar) = bar_at(&self.doc_bars(false), x, y) else { return false };
        let Some((id, nav, _)) = self.front() else { return false };
        let p = bar.along(x, y);
        let drag = match bar.track_dir(p) {
            None => Drag::Thumb { axis: bar.axis, grab: p - bar.track0 - bar.thumb0 },
            Some(dir) => {
                self.doc_page(bar.axis, dir);
                Drag::Track { axis: bar.axis, at: p, next: Instant::now() + REPEAT_FIRST, idle: false }
            }
        };
        self.doc_bars.drag = Some((drag, id, nav));
        self.doc_bars.hot = Some(bar.axis);
        self.redraw_soon();
        true
    }

    /// The pointer moved to window point (x, y). Returns true if the document's bars took it
    /// (a drag, or the pointer is over a bar and no press on the page is going on).
    pub(super) fn doc_bar_move(&mut self, x: f32, y: f32) -> bool {
        if let Some((drag, id, nav)) = self.doc_bars.drag {
            if self.front().map(|f| (f.0, f.1)) != Some((id, nav)) {
                self.doc_bar_cancel();
                return false;
            }
            let bars = self.doc_bars(false);
            match drag {
                Drag::Thumb { axis, grab } => {
                    if let Some(bar) = bars.iter().flatten().find(|b| b.axis == axis).copied() {
                        let v = bar.scroll_for(bar.along(x, y), grab);
                        self.doc_jump(axis, v);
                    }
                }
                Drag::Track { axis, next, idle, .. } => {
                    let at = match axis {
                        Axis::X => x,
                        Axis::Y => y,
                    };
                    // a press that was waiting for the pointer pages on from here
                    let next = if idle { Instant::now() + REPEAT_EVERY } else { next };
                    self.doc_bars.drag = Some((Drag::Track { axis, at, next, idle: false }, id, nav));
                }
            }
            return true;
        }
        let hot = if self.page_press == 0 && self.page_point(x, y).is_some() { bar_at(&self.doc_bars(false), x, y).map(|b| b.axis) } else { None };
        if hot != self.doc_bars.hot {
            let was = std::mem::replace(&mut self.doc_bars.hot, hot);
            self.redraw_soon();
            if hot.is_some() && was.is_none() {
                // the page no longer has the pointer
                self.set_cursor(CursorKind::Default);
                self.to_active(ToPage::Pointer(Pointer::Leave));
            }
        }
        hot.is_some()
    }

    /// The primary button came up. Returns true if it ended a press on a document bar.
    pub(super) fn doc_bar_up(&mut self) -> bool {
        if self.doc_bars.drag.take().is_none() {
            return false;
        }
        let (x, y) = self.cursor;
        let hot = bar_at(&self.doc_bars(false), x, y).map(|b| b.axis);
        self.doc_bars.hot = hot;
        self.redraw_soon();
        true
    }

    /// A press on a bar ends without its release (the window lost the pointer).
    pub(super) fn doc_bar_cancel(&mut self) {
        if self.doc_bars.drag.take().is_some() {
            self.doc_bars.hot = None;
            self.redraw_soon();
        }
    }

    /// A held press on the track pages on until the thumb reaches the pointer.
    pub(super) fn doc_bar_tick(&mut self, now: Instant) {
        let Some((Drag::Track { axis, at, next, idle: false }, id, nav)) = self.doc_bars.drag else { return };
        if now < next {
            return;
        }
        if self.front().map(|f| (f.0, f.1)) != Some((id, nav)) {
            self.doc_bar_cancel();
            return;
        }
        let bar = self.doc_bars(true).iter().flatten().find(|b| b.axis == axis).copied();
        let dir = bar.and_then(|b| b.track_dir(at));
        if let Some(dir) = dir {
            self.doc_page(axis, dir);
        }
        // the thumb (where it is heading) holds the pointer: nothing more to do until the
        // pointer moves, and no frames for it meanwhile
        self.doc_bars.drag = Some((Drag::Track { axis, at, next: now + REPEAT_EVERY, idle: dir.is_none() }, id, nav));
    }

    /// A mouse button went down in the window (before anyone else hears of it). A press on
    /// a bar still on record then lost its release: it ends here, so the document does not
    /// follow the pointer while this press goes elsewhere.
    pub(super) fn doc_bar_pressed(&mut self, b: invis_chrome::MouseButton) {
        self.doc_bar_cancel();
        self.doc_bars.held |= button_bit(b);
    }

    /// A mouse button came up in the window.
    pub(super) fn doc_bar_released(&mut self, b: invis_chrome::MouseButton) {
        self.doc_bars.held &= !button_bit(b);
    }

    /// The pointer left the window: no bar is drawn wide any more, and a press on a bar ends
    /// unless a button is known to be down (the system keeps sending a held drag's moves and
    /// its release from outside the window).
    pub(super) fn doc_bar_left(&mut self) {
        if self.doc_bars.held == 0 {
            self.doc_bar_cancel();
        }
        if self.doc_bars.drag.is_none() && self.doc_bars.hot.take().is_some() {
            self.redraw_soon();
        }
    }

    /// The window lost the focus: no button is down for it any more, a press on a bar ends.
    pub(super) fn doc_bar_focus_lost(&mut self) {
        self.doc_bars.held = 0;
        self.doc_bar_cancel();
    }

    /// Browser UI over the page took the pointer: the bar under it is not drawn wide.
    pub(super) fn doc_bar_unhover(&mut self) {
        if self.doc_bars.drag.is_none() && self.doc_bars.hot.take().is_some() {
            self.redraw_soon();
        }
    }

    /// Draw the document's bars over the page (device pixels: `scale`).
    pub(super) fn paint_doc_bars(&mut self, scale: f32) {
        let bars = self.doc_bars(false);
        let hot = self.doc_bars.hot;
        paint(&mut self.over, &bars, self.page_rect, scale, hot);
    }

    /// The wheel turned by (dx, dy) window pixels (dx: sideways, a touchpad or Shift).
    pub(super) fn wheel_xy(&mut self, dx: f32, dy: f32) {
        if dx == 0.0 || !dx.is_finite() {
            return self.wheel(dy);
        }
        let (x, y) = self.cursor;
        if dy != 0.0 && self.chrome_input(Input::Wheel { x, y, dy }) {
            return;
        }
        let z = self.zoom();
        let (dx, dy) = (dx / z, if dy.is_finite() { dy / z } else { 0.0 });
        let Some((px, py)) = self.page_point(x, y) else {
            self.scroll_sideways(dx);
            self.scroll_smoothly(dy);
            return;
        };
        let free = self.front().is_some_and(|f| crate::scroll_plan::wheel_free(f.2));
        if free {
            // as `wheel`: the document moves at once, the page's listeners hear it afterwards
            self.scroll_sideways(dx);
            if dy != 0.0 {
                self.scroll_smoothly(dy);
            }
            self.to_active(ToPage::WheelXY { x: px, y: py, dx, dy, seen: true });
            return;
        }
        self.to_active(ToPage::WheelXY { x: px, y: py, dx, dy, seen: false });
    }

    /// Glide the document sideways by `dx` page pixels. Returns false if it cannot go that way.
    pub(super) fn scroll_sideways(&mut self, dx: f32) -> bool {
        let Some((id, nav, state)) = self.front() else { return false };
        if !state.doc_x || dx == 0.0 || !dx.is_finite() {
            return false;
        }
        let sx = fin(state.scroll.0);
        let max = (fin(state.content.0) - fin(state.viewport.0)).max(0.0);
        let from = match self.doc_bars.goal_x {
            Some((t, n, g)) if (t, n) == (id, nav) => g,
            _ => sx,
        };
        let goal = (from + dx).clamp(0.0, max);
        if (goal - sx).abs() < 0.5 {
            self.doc_bars.goal_x = None;
            return false;
        }
        self.doc_bars.goal_x = Some((id, nav, goal));
        self.redraw_soon();
        true
    }

    /// Move a sideways glide one frame along (`dt_ms` since the last frame). Returns true if
    /// one is under way.
    pub(super) fn step_scroll_x(&mut self, dt_ms: f32) -> bool {
        let Some((t, n, goal)) = self.doc_bars.goal_x else { return false };
        let active = self.browser.active;
        let Some(tab) = self.browser.tabs.get_mut(active).filter(|tab| (tab.id, tab.nav) == (t, n) && tab.state.nav != 0) else {
            self.doc_bars.goal_x = None;
            return false;
        };
        let (sx, sy) = tab.state.scroll;
        let left = goal - sx;
        let k = 1.0 - (-dt_ms.clamp(1.0, 100.0) / EASE_MS).exp();
        let mut step = left * k;
        if step.abs() < 1.0 {
            step = left.signum() * left.abs().min(1.0);
        }
        let done = (left - step).abs() < 0.5;
        let max = (fin(tab.state.content.0) - fin(tab.state.viewport.0)).max(0.0);
        let x = (if done { goal } else { sx + step }).clamp(0.0, max);
        let moved = (x - sx).abs() > 0.01;
        tab.state.scroll.0 = x;
        // (a vertical glide this frame sends the new x with its own `ScrollTo`)
        if self.scroll_goal.is_none() {
            self.to_active(ToPage::ScrollTo { x, y: sy });
        }
        if done || !moved {
            self.doc_bars.goal_x = None;
        }
        true
    }
}
