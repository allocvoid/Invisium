//! The advisory title (`title` attribute) of what is under the pointer, for the browser's own
//! tooltip. The point is found by the same hit test as clicks and hovering; the innermost
//! frame's document answers. The text is the page's: one line, control and bidirectional
//! formatting characters dropped, at most `MAX_TOOLTIP` characters.

use super::Page;
use crate::atom::a;
use crate::dom::NO_NODE;

/// Most characters of a tooltip.
pub const MAX_TOOLTIP: usize = 200;

/// `title` as a tooltip shows it; `None` if nothing is left.
pub fn tooltip_text(title: &str) -> Option<String> {
    let bidi = |c: char| matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    let mut out = String::new();
    for w in title.split(|c: char| c.is_whitespace() || c.is_control()) {
        // (a word of formatting characters only is no word: no double or trailing space)
        let w: String = w.chars().filter(|&c| !bidi(c)).collect();
        if w.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&w);
        if out.chars().count() >= MAX_TOOLTIP {
            break;
        }
    }
    let out: String = out.chars().take(MAX_TOOLTIP).collect();
    let out = out.trim_end().to_string();
    (!out.is_empty()).then_some(out)
}

impl Page {
    /// The tooltip for viewport point (x, y): the `title` of the nearest element there or
    /// above it that has one (an empty `title` means none for its whole subtree).
    pub fn title_at(&self, x: f32, y: f32) -> Option<String> {
        if let Some((n, fx, fy)) = self.frame_at(x, y) {
            if let Some(f) = self.frames.get(&n) {
                return f.page.title_at(fx, fy);
            }
        }
        let mut node = self.node_at(x, y);
        // (bounded by the tree's depth)
        while node != NO_NODE && self.doc.is_valid(node) {
            if self.doc.is_element(node) {
                if let Some(t) = self.doc.attr(node, a::TITLE) {
                    return tooltip_text(t);
                }
            }
            node = self.doc.parent(node);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Page, PageConfig, UrlJoin};
    use super::{tooltip_text, MAX_TOOLTIP};
    use crate::text::FontSystem;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn page(body: &str) -> Page {
        let join: UrlJoin = Rc::new(|_: &str, r: &str| Some(r.to_string()));
        let style = "<style>body{margin:0} .at{position:absolute;display:block;margin:0;padding:0;border:0;width:100px;height:20px}</style>";
        let mut p = Page::new("https://example.test/", &format!("{style}{body}"), join, (800.0, 600.0), PageConfig::default());
        let fonts = Rc::new(RefCell::new(FontSystem::new()));
        p.set_fonts(fonts.clone());
        p.update(&mut fonts.borrow_mut());
        p
    }

    #[test]
    fn the_nearest_title_is_the_tooltip() {
        let p = page(
            "<div title='outer'><a class=at href='x' style='top:0' title='a link'>go</a><span class=at style='top:30px'>in</span>\
             <b class=at style='top:60px' title=''>none</b></div><p class=at style='top:100px'>no title</p>",
        );
        assert_eq!(p.title_at(5.0, 5.0).as_deref(), Some("a link"));
        assert_eq!(p.title_at(5.0, 35.0).as_deref(), Some("outer"));
        assert_eq!(p.title_at(5.0, 65.0), None, "an empty title hides the outer one");
        assert_eq!(p.title_at(5.0, 105.0), None);
    }

    #[test]
    fn tooltip_text_is_one_bounded_line_without_formatting_characters() {
        assert_eq!(tooltip_text("  two\n\tlines \u{202E}rev\u{2066} "), Some("two lines rev".to_string()));
        assert_eq!(tooltip_text(" \n\u{7} "), None);
        // cut at the limit: never a trailing space; formatting-only words leave no gap
        let long = tooltip_text(&"x ".repeat(1000)).unwrap();
        assert!(long.chars().count() <= MAX_TOOLTIP && !long.ends_with(' '));
        assert_eq!(tooltip_text("a \u{202E} b \u{2066}"), Some("a b".to_string()));
    }
}
