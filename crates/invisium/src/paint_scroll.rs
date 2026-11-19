//! Overlay scrollbars of scroll containers inside the page: a thin rounded thumb on each axis
//! that can scroll, drawn over the content inside the container's padding box, in the look
//! the window gives the viewport's own scrollbar. Which bars show (while the container
//! scrolls or the pointer is over it) the page decides (`page_scroll.rs`), and so does which
//! one is drawn wide because the pointer is on it (`page_scroll_bars.rs`).

use super::*;
use crate::style::computed::SCROLL_BAR_THIN;

/// The viewport's bar in the window: 6 px wide, 2 px from the edge, at least 24 px long;
/// 10 px while the pointer is on it.
const BAR_W: f32 = 6.0;
const BAR_THIN_W: f32 = 4.0;
const BAR_WIDE_W: f32 = 10.0;
pub(crate) const BAR_INSET: f32 = 2.0;
const BAR_MIN: f32 = 24.0;
const BAR_COLOR: Rgba = Rgba { r: 128, g: 136, b: 150, a: 150 };
const BAR_WIDE_COLOR: Rgba = Rgba { r: 150, g: 158, b: 172, a: 210 };

/// `LayoutTree::inner_scroll` bits next to `INNER_BAR_X` / `INNER_BAR_Y`: that bar is drawn
/// wide (the pointer is on it, or drags it).
pub(crate) const INNER_BAR_WIDE_X: u8 = 4;
pub(crate) const INNER_BAR_WIDE_Y: u8 = 8;

/// A bar along a scrollport `port` long that scrolls `max` and is at `pos`: where its track
/// starts (from the port's start), the track's length, the thumb's start (from the track's
/// start) and the thumb's length. `None`: too short to show one.
pub(crate) fn thumb_geom(port: f32, max: f32, pos: f32) -> Option<(f32, f32, f32, f32)> {
    let track = port - 2.0 * BAR_INSET;
    if !(track > BAR_W) || !(max > 0.5) {
        return None;
    }
    let thumb = (track * port / (port + max)).max(BAR_MIN).min(track);
    let at = (track - thumb) * (pos / max).clamp(0.0, 1.0);
    Some((BAR_INSET, track, if at.is_finite() { at } else { 0.0 }, thumb))
}

impl Painter<'_> {
    /// Draw the bars `bars` (`INNER_BAR_X` / `INNER_BAR_Y`, `INNER_BAR_WIDE_*`) of box `id`
    /// (border box `rect`), scrolled to `pos`.
    pub(super) fn scrollbars(&mut self, id: BoxId, st: &ComputedStyle, rect: Rect, pos: (f32, f32), bars: u8) {
        let Some(&(sw, sh)) = self.tree.scroll_sizes.get(&id) else { return };
        let bw = &st.border_width;
        let (px, py) = (rect.x + bw[3], rect.y + bw[0]);
        let (cw, ch) = ((rect.w - bw[1] - bw[3]).max(0.0), (rect.h - bw[0] - bw[2]).max(0.0));
        let normal = if st.scroll_bits & SCROLL_BAR_THIN != 0 { BAR_THIN_W } else { BAR_W };
        let look = |wide: bool| if wide { (BAR_WIDE_W, BAR_WIDE_COLOR) } else { (normal, BAR_COLOR) };
        self.slot(INLINE);
        if bars & INNER_BAR_Y != 0 && sh > ch + 0.5 {
            if let Some((t0, _, at, thumb)) = thumb_geom(ch, sh - ch, pos.1) {
                let (w, color) = look(bars & INNER_BAR_WIDE_Y != 0);
                self.list.rounded_rect(Rect::new(px + cw - w - BAR_INSET, py + t0 + at, w, thumb), color, [w / 2.0; 4]);
            }
        }
        if bars & INNER_BAR_X != 0 && sw > cw + 0.5 {
            if let Some((t0, _, at, thumb)) = thumb_geom(cw, sw - cw, pos.0) {
                let (w, color) = look(bars & INNER_BAR_WIDE_X != 0);
                self.list.rounded_rect(Rect::new(px + t0 + at, py + ch - w - BAR_INSET, thumb, w), color, [w / 2.0; 4]);
            }
        }
    }
}
