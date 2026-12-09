//! A list box (`<select multiple>` or `size` above 1) as rows of its options, from the first
//! shown row (`page_dropdown.rs` keeps it, and the row picking that matches these rows).

use super::*;

impl Painter<'_> {
    pub(super) fn list_box(&mut self, node: NodeId, st: &ComputedStyle, content: Rect, alpha: f32) {
        let rows = crate::page::list_box_rows(self.doc, node).max(1);
        let row_h = content.h / rows as f32;
        if row_h <= 0.0 {
            return;
        }
        let top: usize = self.form_values.get(&node).and_then(|v| v.parse().ok()).unwrap_or(0);
        let opts: Vec<NodeId> = self.doc.descendants(node).filter(|&n| self.doc.tag(n) == a::OPTION).skip(top).take(rows).collect();
        let font = self.fonts.resolve(&st.font_family, st.font_weight, st.italic);
        let m = self.fonts.metrics(font, st.font_size);
        self.list.push_clip(content, NO_RADII);
        for (r, o) in opts.into_iter().enumerate() {
            let row = Rect::new(content.x, content.y + r as f32 * row_h, content.w, row_h);
            let on = self.doc.attr(o, a::SELECTED).is_some();
            let off = self.doc.attr(o, a::DISABLED).is_some();
            if on {
                self.list.rect(row, rgba(Color::hex(0x2563eb), alpha));
            }
            let color = if on {
                rgba(Color::rgba(255, 255, 255, 255), alpha)
            } else if off {
                rgba(Color::rgba(128, 128, 128, 255), alpha)
            } else {
                rgba(st.color, alpha)
            };
            let label = self.doc.text_content(o);
            let baseline = row.y + (row.h - (m.ascent + m.descent)) / 2.0 + m.ascent;
            self.text(label.trim(), st, row.x + 2.0, baseline, color);
        }
        self.list.pop_clip();
    }
}
