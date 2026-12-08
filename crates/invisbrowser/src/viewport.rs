//! The page area inside the window and the viewport the page sees, with zoom and letterboxing.
//!
//! Letterboxing (a setting, on by default) rounds the page area DOWN to steps of 100 window
//! pixels (from 400 x 300 up), centred, so the size a page can observe is shared by many users.
//! The rounding is done in window pixels, not in the page's CSS pixels: at a zoom of 125 % or
//! 150 % a 100-CSS-pixel step would be 125 or 150 window pixels, and the bars round the page
//! would grow with the zoom (wincheck 11). The page sees the rounded area divided by the zoom.

/// (viewport width and height in CSS pixels, page area width and height in window pixels)
/// for a content area of `w` x `h` window pixels at `zoom`.
pub fn page_area(w: f32, h: f32, zoom: f32, letterbox: bool) -> (f32, f32, f32, f32) {
    let zoom = if zoom.is_finite() && zoom > 0.0 { zoom } else { 1.0 };
    let (mut pw, mut ph) = (w.max(1.0), h.max(1.0));
    if letterbox {
        if pw >= 400.0 {
            pw = (pw / 100.0).floor() * 100.0;
        }
        if ph >= 300.0 {
            ph = (ph / 100.0).floor() * 100.0;
        }
    }
    ((pw / zoom).max(1.0), (ph / zoom).max(1.0), pw, ph)
}

/// The page area's left offset inside a content area `w` wide, for a page area `pw` wide:
/// centred, never left of the content area (`pw` is at least 1 even where `w` is less).
pub fn page_left(w: f32, pw: f32) -> f32 {
    ((w - pw) / 2.0).floor().max(0.0)
}

#[cfg(test)]
mod tests {
    use super::page_area;

    #[test]
    fn the_bars_do_not_grow_with_the_zoom() {
        for zoom in [1.0f32, 1.1, 1.25, 1.5, 2.0, 0.5] {
            let (vw, vh, pw, ph) = page_area(1000.0, 620.0, zoom, true);
            assert_eq!((pw, ph), (1000.0, 600.0), "zoom {zoom}");
            assert!((vw * zoom - pw).abs() < 0.01 && (vh * zoom - ph).abs() < 0.01);
        }
        // the remainder below a step is the most a bar takes away
        let (_, _, pw, ph) = page_area(1099.0, 699.0, 1.5, true);
        assert_eq!((pw, ph), (1000.0, 600.0));
    }

    /// (wincheck 11) The new-tab page's cards sit in the middle of the column, not left of it.
    #[test]
    fn the_new_tab_cards_are_centred() {
        use invisium::page::{Page, PageConfig};
        let stats: Vec<(String, String)> = ["Trackers blocked", "Requests sent", "Open tabs"].iter().map(|l| (l.to_string(), "1".to_string())).collect();
        let html = invis_chrome::pages::new_tab("invis://search", false, &stats);
        let w = 1000.0;
        let mut page = Page::new("invis://newtab", &html, crate::loader::url_join(), (w, 700.0), PageConfig { dark: true, load_images: false, scripting: false });
        let fonts = std::rc::Rc::new(std::cell::RefCell::new(invisium::text::FontSystem::new()));
        page.set_fonts(fonts.clone());
        page.update(&mut fonts.borrow_mut());
        let mut left = |q: &str| {
            page.find_query(q, true);
            let r = page.find_current_rects();
            r.first().map(|r| r[0]).unwrap_or_else(|| panic!("{q} not laid out"))
        };
        let (a, b, c) = (left("Trackers blocked"), left("Requests sent"), left("Open tabs"));
        let step = b - a;
        assert!(step > 100.0 && ((c - b) - step).abs() < 1.0, "{a} {b} {c}");
        // each card is the step less the 16 px gap; its text starts 17 px in (border + padding):
        // the space left of the first card is the space right of the last
        let (card, inset) = (step - 16.0, 17.0);
        let (left_margin, right_margin) = (a - inset, w - (c - inset + card));
        assert!((left_margin - right_margin).abs() < 2.0, "margins {left_margin} / {right_margin}");
    }

    #[test]
    fn without_letterboxing_the_page_fills_the_area() {
        assert_eq!(page_area(1037.0, 611.0, 1.25, false), (1037.0 / 1.25, 611.0 / 1.25, 1037.0, 611.0));
        // small windows are not rounded; nonsense zoom is 1
        assert_eq!(page_area(350.0, 250.0, f32::NAN, true), (350.0, 250.0, 350.0, 250.0));
    }

    #[test]
    fn a_content_area_under_one_pixel_puts_the_page_at_its_left_edge() {
        use super::page_left;
        for w in [0.0, 0.4, 0.99] {
            let (_, _, pw, _) = page_area(w, 100.0, 1.0, true);
            assert_eq!(page_left(w, pw), 0.0, "{w}");
        }
        assert_eq!(page_left(1050.0, 1000.0), 25.0);
    }
}
