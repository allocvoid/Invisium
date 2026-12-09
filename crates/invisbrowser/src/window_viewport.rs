//! The page area (`impl App`): where pages are drawn and the viewport they see. Worked out for
//! every frame, and once before the first tab opens, so the first document of the window
//! starts with the real size (it saw the browser's 1200x700 placeholder before).

use super::App;
use invisium::draw::Rect;

impl App {
    /// Lay the chrome out for a window of `lw` x `lh` logical pixels (`scale` device pixels
    /// each) and give the pages the area it leaves.
    pub(super) fn fit_page_area(&mut self, lw: f32, lh: f32, scale: f32) {
        let content = self.chrome.layout(lw, lh);
        let zoom = self.zoom();
        // page viewport in CSS pixels; letterboxing rounds the page area in window pixels
        // (`viewport.rs`: the bars do not grow with the zoom)
        let (vw, vh, pw, ph) = crate::viewport::page_area(content.w, content.h, zoom, self.browser.settings.letterbox);
        self.page_rect = Rect::new(content.x + crate::viewport::page_left(content.w, pw), content.y, pw, ph);
        self.browser.viewport = (vw, vh);
        self.browser.raster_scale = scale * zoom;
    }
}
