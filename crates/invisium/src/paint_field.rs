//! Painting a text field: its value (or placeholder) line by line as `page_edit.rs` lays it
//! out, the selection as a highlight under the text, and the caret as a thin rectangle.

use super::{rgba, Painter};
use crate::atom::a;
use crate::dom::NodeId;
use crate::draw::{Rect, Rgba, NO_RADII};
use crate::page::edit::cached_field_lines;
use crate::style::ComputedStyle;
use crate::text_geom;

/// Behind selected text in a field that has the keyboard.
const HIGHLIGHT: Rgba = Rgba { r: 0x33, g: 0x8f, b: 0xff, a: 0x66 };

impl Painter<'_> {
    pub(super) fn text_field(&mut self, node: NodeId, value: &str, st: &ComputedStyle, content: Rect, alpha: f32) {
        let multi = self.doc.tag(node) == a::TEXTAREA;
        let password = !multi && self.doc.attr(node, a::TYPE).is_some_and(|t| t.eq_ignore_ascii_case("password"));
        let color = rgba(st.color, alpha);
        let focused = self.focus == node;
        let field = self.fields.and_then(|m| m.get(&node));
        let (sx, sy) = field.map_or((0.0, 0.0), |f| f.scroll);
        let (ox, oy) = (content.x - sx, content.y - sy);
        let lines = cached_field_lines(field.map(|f| &f.lines), self.fonts, st, value, password, multi, (content.w, content.h));
        self.list.push_clip(content, NO_RADII);
        if value.is_empty() {
            if let (Some(ph), Some(l)) = (self.doc.attr(node, a::PLACEHOLDER), lines.first()) {
                let ph = ph.to_string();
                self.text(&ph, st, content.x, content.y + l.baseline, rgba(st.color, alpha * 0.5));
            }
        } else {
            if let Some(f) = field.filter(|f| focused && !f.collapsed()) {
                let (s, e) = f.sel();
                for r in text_geom::range_rects(&lines, s, e) {
                    self.list.rect(Rect::new(r.x + ox, r.y + oy, r.w, r.h), HIGHLIGHT);
                }
            }
            for l in lines.iter() {
                if l.bottom() + oy < content.y || l.top + oy > content.bottom() || l.start() == l.end() {
                    continue;
                }
                // only the characters that can be seen are shaped (a long value scrolled sideways)
                let last = l.xs.len() - 1;
                let k0 = l.xs.partition_point(|&x| x <= sx).saturating_sub(1).min(last);
                let k1 = l.xs.partition_point(|&x| x < sx + content.w).clamp(k0, last);
                let part = &value[l.offs[k0]..l.offs[k1]];
                let shown = if password { "\u{2022}".repeat(part.chars().count()) } else { part.to_string() };
                self.text(&shown, st, ox + l.xs[k0], oy + l.baseline, color);
            }
        }
        let caret_at = field.map_or(value.len(), |f| f.focus);
        let collapsed = field.is_none_or(|f| f.collapsed());
        if focused && self.caret_on && collapsed {
            if let Some(c) = text_geom::caret_rect(&lines, caret_at) {
                let x = (c.x + ox).min(content.right() - 1.0).max(content.x);
                self.list.rect(Rect::new(x, c.y + oy, 1.0, c.h), color);
            }
        }
        self.list.pop_clip();
    }
}
