//! The tooltip a page's `title` gets: drawn by the window itself (there is no system tooltip),
//! plain text only, one line cut to `MAX_TOOLTIP_CHARS` and to `MAX_W` pixels, and kept inside
//! the page area the window gives (`within`) so it never covers the window's own controls.

use super::*;
use crate::draw::Item;

pub const MAX_TOOLTIP_CHARS: usize = 200;
const MAX_W: f32 = 420.0;
const H: f32 = 26.0;
const PAD: f32 = 8.0;

#[derive(Default)]
pub(crate) struct Tooltip {
    pub text: String,
    pub rect: Rect,
}

impl Chrome {
    /// Show `text` near the pointer at window point (x, y), inside `within` (the page area)
    /// less the status line's band at its bottom. Nothing shows if it does not fit there, there
    /// is no text left, or one of the browser's own overlays is open (`tooltip_blocked`).
    /// True if it shows.
    pub fn show_tooltip(&mut self, text: &str, x: f32, y: f32, within: Rect, shaper: &mut dyn TextShaper) -> bool {
        let within = Rect::new(within.x, within.y, within.w, (within.h - super::panel::STATUS_H).max(0.0));
        let bidi = |c: char| matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
        let one: String = text.chars().map(|c| if c.is_whitespace() { ' ' } else { c }).filter(|&c| !c.is_control() && !bidi(c)).take(MAX_TOOLTIP_CHARS).collect();
        let clean = one.split(' ').filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
        self.tooltip = Tooltip::default();
        if clean.is_empty() || !x.is_finite() || !y.is_finite() || self.tooltip_blocked() {
            return false;
        }
        let f = self.fonts(shaper);
        let mut scratch = Vec::new();
        let tw = shaper.shape(f.ui, self.theme.text_size, &clean, &mut scratch);
        let w = (tw + 2.0 * PAD).min(MAX_W).min(within.w);
        if w < 3.0 * PAD || within.h < H {
            return false;
        }
        // below and right of the pointer; above it, or to the left, where that leaves the area
        let mut tx = x + 12.0;
        let mut ty = y + 20.0;
        if tx + w > within.right() {
            tx = within.right() - w;
        }
        if ty + H > within.bottom() {
            ty = y - 8.0 - H;
        }
        // (a pointer over the status line's band: the tooltip stays above it)
        ty = ty.min(within.bottom() - H);
        tx = tx.max(within.x);
        ty = ty.max(within.y);
        self.tooltip = Tooltip { text: clean, rect: Rect::new(tx, ty, w, H) };
        true
    }

    /// The browser's own overlays inside the page area are open: no tooltip may cover them.
    fn tooltip_blocked(&self) -> bool {
        self.panel_open || !self.suggest.items.is_empty() || self.find.open || self.menu.open
    }

    pub fn hide_tooltip(&mut self) {
        self.tooltip = Tooltip::default();
    }

    /// The tooltip shown, and where (none while an overlay is open).
    pub fn tooltip(&self) -> Option<(&str, Rect)> {
        (!self.tooltip.text.is_empty() && !self.tooltip_blocked()).then_some((self.tooltip.text.as_str(), self.tooltip.rect))
    }

    pub(crate) fn paint_tooltip(&self, t: &Theme, f: Fonts, shaper: &mut dyn TextShaper, list: &mut DrawList, glyphs: &mut Vec<Glyph>) {
        let Some((text, r)) = self.tooltip() else { return };
        // (an overlay opened since it was shown)
        if self.tooltip_blocked() {
            return;
        }
        let radii = [t.radius_xs; 4];
        list.push_clip(r, NO_RADII);
        list.push(Item::Shadow { rect: r, radii, dx: 0.0, dy: 4.0, blur: 12.0, spread: 0.0, color: t.blue_glow, inset: false });
        list.rounded_rect(r, t.bg_card, radii);
        list.stroke(r, 1.0, t.border, radii);
        let shown = elide(shaper, f.ui, t.text_size, text, (r.w - 2.0 * PAD).max(0.0));
        if !shown.is_empty() {
            let b = baseline_in(shaper, f.ui, t.text_size, &r);
            put(list, glyphs, shaper, f.ui, t.text_size, r.x + PAD, b, t.text_primary, &shown);
        }
        list.pop_clip();
    }
}

#[cfg(test)]
mod tests {
    use crate::draw::{FontId, FontMetrics, Glyph, Rect, TextShaper};
    use crate::*;

    struct MockShaper;
    impl TextShaper for MockShaper {
        fn font(&mut self, _family: &str, _weight: u16, _italic: bool) -> FontId {
            0
        }
        fn metrics(&mut self, _font: FontId, size: f32) -> FontMetrics {
            FontMetrics { ascent: size * 0.8, descent: size * 0.2, line_gap: 0.0, x_height: size * 0.5 }
        }
        fn shape(&mut self, _font: FontId, _size: f32, text: &str, out: &mut Vec<Glyph>) -> f32 {
            for c in text.chars() {
                out.push(Glyph { face: 0, id: (c as u32 as u16).max(1), adv: 7.0 });
            }
            text.chars().count() as f32 * 7.0
        }
    }

    #[test]
    fn a_tooltip_stays_inside_the_page_area_and_is_plain_bounded_text() {
        let mut c = Chrome::new(Theme::invis());
        let page = c.layout(800.0, 600.0);
        c.show_tooltip("hello\nworld", page.x + 10.0, page.y + 10.0, page, &mut MockShaper);
        let (text, r) = c.tooltip().expect("shown");
        assert_eq!(text, "hello world");
        assert!(r.x >= page.x && r.y >= page.y && r.right() <= page.right() && r.bottom() <= page.bottom());
        // at the bottom right corner it flips inside, never over the chrome above the page
        c.show_tooltip(&"x".repeat(5000), page.right() - 1.0, page.bottom() - 1.0, page, &mut MockShaper);
        let (text, r) = c.tooltip().expect("shown");
        assert!(text.chars().count() <= super::MAX_TOOLTIP_CHARS);
        assert!(r.w <= 420.0 && r.right() <= page.right() + 0.01 && r.bottom() <= page.bottom() && r.y >= page.y);
        c.show_tooltip(" \u{202E} ", 10.0, page.y + 10.0, page, &mut MockShaper);
        assert!(c.tooltip().is_none());
        c.show_tooltip("x", 10.0, 10.0, Rect::new(0.0, 0.0, 10.0, 10.0), &mut MockShaper);
        assert!(c.tooltip().is_none(), "no room");
    }

    #[test]
    fn a_tooltip_never_covers_the_browsers_own_overlays_or_the_status_line() {
        let mut c = Chrome::new(Theme::invis());
        let page = c.layout(800.0, 600.0);
        // the pointer in the status line's band: the tooltip stays above the band
        assert!(c.show_tooltip("tip", page.x + 10.0, page.bottom() - 4.0, page, &mut MockShaper));
        let (_, r) = c.tooltip().unwrap();
        assert!(r.bottom() <= page.bottom() - 24.0 + 0.01, "{r:?}");
        // the privacy panel, the find bar, a menu: none shows, and one shown before is not drawn
        c.panel_open = true;
        assert!(c.tooltip().is_none());
        assert!(!c.show_tooltip("tip", page.x + 10.0, page.y + 10.0, page, &mut MockShaper));
        c.panel_open = false;
        c.open_find();
        assert!(!c.show_tooltip("tip", page.x + 10.0, page.y + 10.0, page, &mut MockShaper));
        c.find.open = false;
        c.open_menu(10.0, 200.0, vec![MenuEntry::Item { id: 1, label: "x".into(), enabled: true }], false, &mut MockShaper);
        assert!(!c.show_tooltip("tip", page.x + 10.0, page.y + 10.0, page, &mut MockShaper));
        c.close_menu();
        c.suggest.items.push(Suggestion { title: "t".into(), url: "https://a.test/".into(), bookmark: false });
        assert!(!c.show_tooltip("tip", page.x + 10.0, page.y + 10.0, page, &mut MockShaper));
    }
}
