//! Overlay scrollbars of scroll containers inside the page: a thin rounded thumb on each axis
//! that can scroll, drawn over the content inside the container's padding box, in the look
//! the window gives the viewport's own scrollbar. Which bars show (while the container
//! scrolls or the pointer is over it) the page decides (`page_scroll.rs`).

use super::*;
use crate::style::computed::SCROLL_BAR_THIN;

/// The viewport's bar in the window: 6 px wide, 2 px from the edge, at least 24 px long.
const BAR_W: f32 = 6.0;
const BAR_THIN_W: f32 = 4.0;
const BAR_INSET: f32 = 2.0;
const BAR_MIN: f32 = 24.0;
const BAR_COLOR: Rgba = Rgba { r: 128, g: 136, b: 150, a: 150 };

impl Painter<'_> {
    /// Draw the bars `bars` (`INNER_BAR_X` / `INNER_BAR_Y`) of box `id` (border box `rect`),
    /// scrolled to `pos`.
    pub(super) fn scrollbars(&mut self, id: BoxId, st: &ComputedStyle, rect: Rect, pos: (f32, f32), bars: u8) {
        let Some(&(sw, sh)) = self.tree.scroll_sizes.get(&id) else { return };
        let bw = &st.border_width;
        let (px, py) = (rect.x + bw[3], rect.y + bw[0]);
        let (cw, ch) = ((rect.w - bw[1] - bw[3]).max(0.0), (rect.h - bw[0] - bw[2]).max(0.0));
        let w = if st.scroll_bits & SCROLL_BAR_THIN != 0 { BAR_THIN_W } else { BAR_W };
        self.slot(INLINE);
        if bars & INNER_BAR_Y != 0 && sh > ch + 0.5 {
            let track = ch - 2.0 * BAR_INSET;
            if track > w {
                let thumb = (track * ch / sh).max(BAR_MIN).min(track);
                let at = (track - thumb) * (pos.1 / (sh - ch)).clamp(0.0, 1.0);
                self.list.rounded_rect(Rect::new(px + cw - w - BAR_INSET, py + BAR_INSET + at, w, thumb), BAR_COLOR, [w / 2.0; 4]);
            }
        }
        if bars & INNER_BAR_X != 0 && sw > cw + 0.5 {
            let track = cw - 2.0 * BAR_INSET;
            if track > w {
                let thumb = (track * cw / sw).max(BAR_MIN).min(track);
                let at = (track - thumb) * (pos.0 / (sw - cw)).clamp(0.0, 1.0);
                self.list.rounded_rect(Rect::new(px + BAR_INSET + at, py + ch - w - BAR_INSET, thumb, w), BAR_COLOR, [w / 2.0; 4]);
            }
        }
    }
}
