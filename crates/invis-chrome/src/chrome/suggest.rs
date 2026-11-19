//! The bookmark star in the address field, the address bar's suggestions (from bookmarks and
//! history: the browser answers `Action::Suggest` with `Chrome::set_suggestions`, from memory
//! only), and the keys for them: Ctrl+D, Ctrl+H, Ctrl+Shift+O, and Down / Up / Enter / Escape
//! while suggestions show.

use super::*;
use crate::draw::Item;
use crate::Suggestion;

/// Most suggestions shown.
pub const MAX_SUGGESTIONS: usize = 6;
const STAR_W: f32 = 28.0;
const ROW_H: f32 = 40.0;
const PAD: f32 = 4.0;
/// Longest address or title a suggestion keeps (characters).
const MAX_TEXT: usize = 2048;
const ICON_STAR: &str = "\u{E734}";
const ICON_STAR_FILLED: &str = "\u{E735}";
const ICON_HISTORY: &str = "\u{E81C}";

#[derive(Default)]
pub(crate) struct Suggest {
    pub items: Vec<Suggestion>,
    pub selected: Option<usize>,
    pub hover: Option<usize>,
    /// The text suggestions were last asked for (so moving the caret asks nothing).
    pub asked: String,
}

/// Where the star goes: in the address field, just left of the shield.
pub(crate) fn star_rect(shield: &Rect, text_x: f32, field_h: f32) -> Rect {
    let w = STAR_W.min((shield.x - text_x).max(0.0));
    Rect::new(shield.x - w, shield.y, w, field_h)
}

fn bounded(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(MAX_TEXT).collect()
}

impl Chrome {
    /// The browser's answer to `Action::Suggest(text)`. Ignored unless the address bar still
    /// has the keyboard and still holds `text` (a late answer is dropped).
    pub fn set_suggestions(&mut self, text: &str, items: Vec<Suggestion>) {
        if !self.focused || self.field.text != text {
            return;
        }
        self.suggest.items = items
            .into_iter()
            .filter(|s| !s.url.is_empty())
            .take(MAX_SUGGESTIONS)
            .map(|s| Suggestion { title: bounded(&s.title), url: bounded(&s.url), bookmark: s.bookmark })
            .collect();
        self.suggest.selected = None;
        self.suggest.hover = None;
    }

    /// The suggestions shown now.
    pub fn suggestions(&self) -> &[Suggestion] {
        &self.suggest.items
    }

    /// The suggestion picked with Down / Up, if any.
    pub fn selected_suggestion(&self) -> Option<usize> {
        self.suggest.selected
    }

    /// After an edit: the old suggestions go, and new ones are asked for the new text.
    pub(crate) fn ask_suggestions(&mut self, o: &mut Outcome) {
        if !self.focused || self.field.text == self.suggest.asked {
            return;
        }
        self.suggest.asked = self.field.text.clone();
        self.suggest.items.clear();
        self.suggest.selected = None;
        self.suggest.hover = None;
        if !self.field.text.trim().is_empty() {
            o.actions.push(Action::Suggest(self.field.text.clone()));
        }
    }

    fn showing(&self) -> bool {
        self.focused && !self.suggest.items.is_empty()
    }

    /// The popup under the address field and its rows.
    pub(crate) fn suggest_rects(&self) -> (Rect, Vec<Rect>) {
        let a = self.geo().address;
        let n = self.suggest.items.len();
        let popup = Rect::new(a.x, a.bottom() + 4.0, a.w, n as f32 * ROW_H + 2.0 * PAD);
        let rows = (0..n).map(|i| Rect::new(a.x + PAD, popup.y + PAD + i as f32 * ROW_H, (a.w - 2.0 * PAD).max(0.0), ROW_H)).collect();
        (popup, rows)
    }

    /// Go to suggestion `i`.
    fn take_suggestion(&mut self, i: usize, o: &mut Outcome) {
        let Some(s) = self.suggest.items.get(i) else { return };
        let url = s.url.clone();
        self.field.set_text(&url);
        o.actions.push(Action::Navigate(url));
        o.actions.push(Action::FocusPage);
        self.blur(false);
        o.consumed = true;
        o.redraw = true;
    }

    /// Ctrl+D, Ctrl+H, Ctrl+Shift+O, and the suggestions' keys. True if the key was taken.
    pub(crate) fn library_key(&mut self, key: &Key, mods: Mods, o: &mut Outcome) -> bool {
        let n = self.suggest.items.len();
        let action = match key {
            Key::Char(c) if mods.ctrl && !mods.alt => match (c.to_ascii_lowercase(), mods.shift) {
                ('d', false) => Action::ToggleBookmark,
                ('h', false) => Action::OpenInternal("history"),
                ('o', true) => Action::OpenInternal("bookmarks"),
                _ => return false,
            },
            Key::Down | Key::Up if self.showing() && !mods.alt && !mods.ctrl => {
                let down = *key == Key::Down;
                self.suggest.selected = match (self.suggest.selected, down) {
                    (None, true) => Some(0),
                    (None, false) => Some(n - 1),
                    (Some(i), true) => Some(i + 1).filter(|&j| j < n),
                    (Some(i), false) => i.checked_sub(1),
                };
                o.consumed = true;
                o.redraw = true;
                return true;
            }
            Key::Enter if self.showing() && self.suggest.selected.is_some() => {
                let i = self.suggest.selected.unwrap_or(0);
                self.take_suggestion(i, o);
                return true;
            }
            Key::Escape if self.showing() => {
                // the first Escape closes the list; the next one leaves the address bar
                self.suggest.items.clear();
                self.suggest.selected = None;
                o.consumed = true;
                o.redraw = true;
                return true;
            }
            _ => return false,
        };
        o.actions.push(action);
        o.consumed = true;
        true
    }

    /// Pointer input over the open suggestions. True if it was taken.
    pub(crate) fn suggest_input(&mut self, input: &Input, o: &mut Outcome) -> bool {
        if !self.showing() {
            return false;
        }
        let (popup, rows) = self.suggest_rects();
        let row_at = |x: f32, y: f32| rows.iter().position(|r| r.contains(x, y));
        match input {
            Input::MouseMove { x, y } if popup.contains(*x, *y) => {
                let h = row_at(*x, *y);
                if h != self.suggest.hover {
                    self.suggest.hover = h;
                    o.redraw = true;
                }
                o.cursor = Some(if h.is_some() { CursorKind::Pointer } else { CursorKind::Default });
            }
            Input::MouseDown { x, y, button, .. } if popup.contains(*x, *y) => {
                if let (MouseButton::Left, Some(i)) = (button, row_at(*x, *y)) {
                    self.take_suggestion(i, o);
                }
            }
            Input::MouseUp { x, y, .. } | Input::Wheel { x, y, .. } if popup.contains(*x, *y) => {}
            Input::MouseMove { .. } if self.suggest.hover.is_some() => {
                self.suggest.hover = None;
                o.redraw = true;
                return false;
            }
            _ => return false,
        }
        o.consumed = true;
        true
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn paint_star(&self, state: &ChromeState, t: &Theme, f: Fonts, g: &Geo, shaper: &mut dyn TextShaper, list: &mut DrawList, glyphs: &mut Vec<Glyph>) {
        let Some(on) = state.bookmarked else { return };
        if g.star.w < 16.0 {
            return;
        }
        if self.hover == Hit::Star {
            list.rounded_rect(g.star.inflate(-3.0), t.hover_overlay, [t.radius_xs; 4]);
        }
        let (icon, color) = if on { (ICON_STAR_FILLED, t.blue_400) } else { (ICON_STAR, t.text_muted) };
        put_centered(list, glyphs, shaper, f.icons, t.icon_size, &g.star, color, icon);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn paint_suggestions(&self, t: &Theme, f: Fonts, _g: &Geo, shaper: &mut dyn TextShaper, list: &mut DrawList, glyphs: &mut Vec<Glyph>) {
        if !self.showing() {
            return;
        }
        let (popup, rows) = self.suggest_rects();
        if popup.w < 80.0 {
            return;
        }
        let radii = [t.radius_sm; 4];
        list.push(Item::Shadow { rect: popup, radii, dx: 0.0, dy: 8.0, blur: 24.0, spread: 0.0, color: t.blue_glow, inset: false });
        list.rounded_rect(popup, t.bg_card, radii);
        list.stroke(popup, 1.0, t.border, radii);
        for (i, (s, r)) in self.suggest.items.iter().zip(rows.iter()).enumerate() {
            if self.suggest.selected == Some(i) {
                list.rounded_rect(*r, t.blue_700, [t.radius_xs; 4]);
            } else if self.suggest.hover == Some(i) {
                list.rounded_rect(*r, t.hover_overlay, [t.radius_xs; 4]);
            }
            let icon = Rect::new(r.x + 4.0, r.y, 24.0, r.h);
            let (glyph, color) = if s.bookmark { (ICON_STAR_FILLED, t.blue_400) } else { (ICON_HISTORY, t.text_muted) };
            put_centered(list, glyphs, shaper, f.icons, t.icon_size, &icon, color, glyph);
            let x = r.x + 34.0;
            let max_w = (r.right() - 8.0 - x).max(0.0);
            let title = if s.title.trim().is_empty() { s.url.as_str() } else { s.title.as_str() };
            let top = Rect::new(r.x, r.y + 2.0, r.w, 20.0);
            let bot = Rect::new(r.x, r.y + 20.0, r.w, 18.0);
            let line = elide(shaper, f.ui, t.text_size, title, max_w);
            let b1 = baseline_in(shaper, f.ui, t.text_size, &top);
            put(list, glyphs, shaper, f.ui, t.text_size, x, b1, t.text_primary, &line);
            let line = elide(shaper, f.ui, t.small_size, &s.url, max_w);
            let b2 = baseline_in(shaper, f.ui, t.small_size, &bot);
            put(list, glyphs, shaper, f.ui, t.small_size, x, b2, t.text_muted, &line);
        }
    }
}
