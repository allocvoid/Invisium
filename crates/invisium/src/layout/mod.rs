//! Layout: turns the styled DOM into a tree of positioned boxes.
//!
//! Boxes live in one arena (`Vec<LBox>`, ~120 bytes each) with index links. Positions are stored
//! relative to the parent box, so moving a subtree (flex items, table cells, floats) is O(1).
//! Inline content is flattened into `Fragment`s per block, and all glyphs of the document share
//! one buffer.

mod build;
mod flex;
mod grid;
mod inline;
mod overflow;
pub mod relayout;
pub(crate) mod relayout_check;
pub mod reuse;
pub(crate) mod reuse_check;
mod table;
mod table_cols;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_overflow;

use crate::atom::a;
use crate::dom::{Document, NodeId};
use crate::style::{
    BoxSizing, Clear, ComputedStyle, Display, Float, Overflow, Position, StyleId, StyleStore, TextAlign,
};
use crate::css::values::Size;
use crate::text::{FontSystem, LGlyph};
use std::collections::HashMap;
use std::rc::Rc;

pub type BoxId = u32;
pub const NO_BOX: BoxId = u32::MAX;
/// `LayoutTree::glyph_src` of a glyph that shows no character of a text node.
pub const NO_SRC: u32 = u32::MAX;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum BoxKind {
    /// Block container: holds either block-level children or (with `F_IFC`) inline content.
    Block,
    /// Inline box (`<span>`); has no geometry of its own.
    Inline,
    Text,
    Break,
    /// Replaced or widget content: images, form controls, embedded frames.
    Replaced,
    Flex,
    Grid,
    Table,
    TableRowGroup,
    TableRow,
    TableCell,
    TableCaption,
    /// List-item marker.
    Marker,
}

pub const F_INLINE_LEVEL: u16 = 1;
pub const F_IFC: u16 = 2;
pub const F_ANON: u16 = 4;
pub const F_FIXED: u16 = 8;
pub const F_BEFORE: u16 = 16;
pub const F_AFTER: u16 = 32;
pub const F_OUT_OF_FLOW: u16 = 64;
pub const F_FLOAT: u16 = 128;
pub const F_BFC: u16 = 256;
pub const F_POSITIONED: u16 = 512;
pub const F_GEN_TEXT: u16 = 1024;
pub const F_CLIP: u16 = 2048;
/// The alt text of a picture that did not load: a text box (`F_GEN_TEXT`) whose element is the
/// `<img>` itself.
pub const F_ALT: u16 = 4096;

/// What the page puts in `LayoutInput::image_sizes` for an `<img>` that failed to load or has no
/// usable address: its box is then an inline-level block holding its `alt` text (or nothing),
/// not a replaced box. (Not a real size: no picture is negative.)
pub const BROKEN_IMAGE: (f32, f32) = (-1.0, -1.0);

#[derive(Clone, Debug)]
pub struct LBox {
    pub kind: BoxKind,
    pub flags: u16,
    pub node: NodeId,
    pub style: StyleId,
    pub parent: BoxId,
    pub first_child: BoxId,
    pub last_child: BoxId,
    pub next: BoxId,
    /// Border-box position relative to the parent box's border-box origin.
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Used margins: top, right, bottom, left.
    pub margin: [f32; 4],
    /// Used padding: top, right, bottom, left.
    pub pad: [f32; 4],
    /// Distance from the border-box top to the first baseline (NaN if none).
    pub baseline: f32,
    /// IFC root: fragment range. Otherwise unused.
    pub r0: u32,
    pub r1: u32,
    /// Text: index into `LayoutTree::gen_text` when `F_GEN_TEXT`, else the element whose style
    /// the text has; cells: colspan | rowspan << 16.
    pub aux: u32,
    iw_min: f32,
    iw_max: f32,
    key_w: f32,
    key_h: f32,
    key_fh: f32,
    key_mode: f32,
}

impl LBox {
    pub fn is_inline_level(&self) -> bool {
        matches!(self.kind, BoxKind::Inline | BoxKind::Text | BoxKind::Break) || self.flags & F_INLINE_LEVEL != 0
    }
    pub fn is_out_of_flow(&self) -> bool {
        self.flags & F_OUT_OF_FLOW != 0
    }
    pub fn is_float(&self) -> bool {
        self.flags & F_FLOAT != 0
    }
    /// Neither block-level nor inline-level for the purpose of choosing a formatting context.
    pub fn is_neutral(&self) -> bool {
        self.flags & (F_OUT_OF_FLOW | F_FLOAT) != 0 || self.kind == BoxKind::Marker
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum FragKind {
    Text,
    /// Background/border of an inline box on one line.
    InlineBox,
    /// An inline-level box with its own geometry (inline-block, image, control).
    Atomic,
}

#[derive(Clone, Copy, Debug)]
pub struct Fragment {
    /// Relative to the IFC root's border-box origin.
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub baseline: f32,
    pub kind: FragKind,
    pub box_id: BoxId,
    pub g0: u32,
    pub g1: u32,
}

pub struct LayoutTree {
    pub boxes: Vec<LBox>,
    pub fragments: Vec<Fragment>,
    pub glyphs: Vec<LGlyph>,
    /// Number of glyphs produced by layout; anything after this was appended by the painter.
    pub glyph_base: u32,
    /// For each glyph layout made of a text node: the byte offset in the node's text of the
    /// character it shows (`NO_SRC` for generated text; shorter than `glyphs` at the end).
    pub glyph_src: Vec<u32>,
    pub gen_text: Vec<String>,
    pub root: BoxId,
    /// Extent of the laid-out document: the viewport's scrollable overflow (overflow.rs).
    pub width: f32,
    pub height: f32,
    /// `position: sticky` boxes with the position layout gave them, parents before children.
    pub sticky: Vec<StickyBox>,
    /// Scrollable overflow size of every clipping box, measured from its padding box.
    pub scroll_sizes: HashMap<BoxId, (f32, f32)>,
    /// Whether the user may scroll the viewport on each axis (`overflow` of the root, or of the
    /// body when the root's is `visible`, is not hidden or clip). Scripts may scroll it anyway.
    pub user_scroll: (bool, bool),
    /// Scroll containers other than the viewport that are scrolled or show a scrollbar (kept
    /// by the page, `page_scroll.rs`; painting shifts their content, sticky boxes stick in
    /// them): box -> (x, y, `INNER_BAR_X` | `INNER_BAR_Y` for the scrollbars shown).
    pub inner_scroll: HashMap<BoxId, (f32, f32, u8)>,
    /// Static position (where normal flow put it) of every out-of-flow box, in box order: the
    /// positioned pass reads it from the box, a partial layout gives it back (`relayout.rs`).
    pub statics: Vec<(BoxId, f32, f32)>,
}

pub const INNER_BAR_X: u8 = 1;
pub const INNER_BAR_Y: u8 = 2;

/// A `position: sticky` box and where it sits when nothing makes it stick.
#[derive(Clone, Copy, Debug)]
pub struct StickyBox {
    pub id: BoxId,
    pub base_x: f32,
    pub base_y: f32,
}

impl LayoutTree {
    pub fn empty() -> LayoutTree {
        LayoutTree { boxes: Vec::new(), fragments: Vec::new(), glyphs: Vec::new(), glyph_base: 0, glyph_src: Vec::new(), gen_text: Vec::new(), root: NO_BOX, width: 0.0, height: 0.0, sticky: Vec::new(), scroll_sizes: HashMap::new(), user_scroll: (true, true), inner_scroll: HashMap::new(), statics: Vec::new() }
    }

    pub fn children(&self, id: BoxId) -> BoxChildren<'_> {
        BoxChildren { tree: self, next: self.boxes[id as usize].first_child }
    }

    pub fn memory_bytes(&self) -> usize {
        self.boxes.capacity() * std::mem::size_of::<LBox>()
            + self.fragments.capacity() * std::mem::size_of::<Fragment>()
            + self.glyphs.capacity() * std::mem::size_of::<LGlyph>()
    }

    /// Absolute position (document coordinates) of a box's border-box origin.
    pub fn abs_pos(&self, id: BoxId) -> (f32, f32) {
        let (mut x, mut y) = (0.0, 0.0);
        let mut b = id;
        while b != NO_BOX {
            let bx = &self.boxes[b as usize];
            x += bx.x;
            y += bx.y;
            b = bx.parent;
        }
        (x, y)
    }

    /// A scroll container other than the viewport: a clipping box whose `overflow` on some
    /// axis is `hidden`, `scroll` or `auto` (`clip` cuts content off without making one; the
    /// root's, and the body's when it goes to the viewport, belong to the viewport and leave
    /// that box without `F_CLIP`; replaced elements keep their own content).
    pub fn is_scroller(&self, styles: &StyleStore, id: BoxId) -> bool {
        let Some(b) = self.boxes.get(id as usize) else { return false };
        if b.flags & F_CLIP == 0 || id == self.root || matches!(b.kind, BoxKind::Inline | BoxKind::Text | BoxKind::Break | BoxKind::Marker | BoxKind::Replaced) {
            return false;
        }
        let st = styles.style(b.style);
        let scroller = |o: Overflow| matches!(o, Overflow::Hidden | Overflow::Scroll | Overflow::Auto);
        scroller(st.overflow_x) || scroller(st.overflow_y)
    }

    /// Move every `position: sticky` box to where it belongs for this scroll position: against
    /// the viewport (`scroll`, `viewport`), or against the nearest scroll container around it
    /// at that container's scroll position (`inner_scroll`). Returns true if any box moved.
    pub fn place_sticky(&mut self, styles: &StyleStore, scroll: (f32, f32), viewport: (f32, f32)) -> bool {
        let mut moved = false;
        for i in 0..self.sticky.len() {
            let s = self.sticky[i];
            let Some(b) = self.boxes.get(s.id as usize) else { continue };
            let (w, h, margin, parent) = (b.w, b.h, b.margin, b.parent);
            let st = styles.style(b.style);
            let (mut dx, mut dy) = (0.0f32, 0.0f32);
            // the scroller: the nearest ancestor scroll container, else the document; inside a
            // viewport-fixed box nothing scrolls and it stays put
            // (`port`: the scrollport's left, top, width, height in layout coordinates)
            let mut port = Some((scroll.0, scroll.1, viewport.0, viewport.1));
            let mut a = parent;
            while a != NO_BOX {
                let ab = &self.boxes[a as usize];
                let ast = styles.style(ab.style);
                if ab.flags & F_FIXED != 0 {
                    port = None;
                    break;
                }
                if self.is_scroller(styles, a) {
                    let (ax, ay) = self.abs_pos(a);
                    let bw = ast.border_width;
                    let (ox, oy, _) = self.inner_scroll.get(&a).copied().unwrap_or_default();
                    let (cw, ch) = ((ab.w - bw[1] - bw[3]).max(0.0), (ab.h - bw[0] - bw[2]).max(0.0));
                    port = Some((ax + bw[3] + ox, ay + bw[0] + oy, cw, ch));
                    break;
                }
                a = ab.parent;
            }
            if let (Some((vx, vy, vw, vh)), true) = (port, parent != NO_BOX) {
                let (scroll, viewport) = ((vx, vy), (vw, vh));
                let pb = &self.boxes[parent as usize];
                let pst = styles.style(pb.style);
                let (px, py) = self.abs_pos(parent);
                let bw = pst.border_width;
                // content box of the containing block, in document coordinates
                let (c_top, mut c_bottom) = (py + bw[0] + pb.pad[0], py + pb.h - bw[2] - pb.pad[2]);
                let (c_left, mut c_right) = (px + bw[3] + pb.pad[3], px + pb.w - bw[1] - pb.pad[1]);
                // directly in a scroll container: it may travel over everything that scrolls
                if a == parent {
                    if let Some(&(sw, sh)) = self.scroll_sizes.get(&parent) {
                        c_bottom = c_bottom.max(py + bw[0] + sh - pb.pad[2]);
                        c_right = c_right.max(px + bw[3] + sw - pb.pad[1]);
                    }
                }
                let (nx, ny) = (px + s.base_x, py + s.base_y);
                if let Some(t) = st.inset[0].resolve(viewport.1) {
                    let room = (c_bottom - h - margin[2]) - ny;
                    dy = (scroll.1 + t - ny).clamp(0.0, room.max(0.0));
                } else if let Some(bo) = st.inset[2].resolve(viewport.1) {
                    let room = ny - margin[0] - c_top;
                    dy = -((ny + h) - (scroll.1 + viewport.1 - bo)).clamp(0.0, room.max(0.0));
                }
                if let Some(l) = st.inset[3].resolve(viewport.0) {
                    let room = (c_right - w - margin[1]) - nx;
                    dx = (scroll.0 + l - nx).clamp(0.0, room.max(0.0));
                } else if let Some(r) = st.inset[1].resolve(viewport.0) {
                    let room = nx - margin[3] - c_left;
                    dx = -((nx + w) - (scroll.0 + viewport.0 - r)).clamp(0.0, room.max(0.0));
                }
            }
            let b = &mut self.boxes[s.id as usize];
            let (x, y) = (s.base_x + dx, s.base_y + dy);
            if b.x != x || b.y != y {
                b.x = x;
                b.y = y;
                moved = true;
            }
        }
        moved
    }

    /// First box generated for a DOM node.
    /// The area an inline box (or a run of text) covers: the union of the line fragments of
    /// the box and of everything inside it, in document coordinates. `None` if it produced no
    /// fragment (an empty `<span>`).
    pub fn inline_rect(&self, id: BoxId) -> Option<(f32, f32, f32, f32)> {
        // the block container that lays this inline content out
        let mut root = self.boxes.get(id as usize)?.parent;
        while root != NO_BOX && self.boxes[root as usize].flags & F_IFC == 0 {
            root = self.boxes[root as usize].parent;
        }
        if root == NO_BOX {
            return None;
        }
        let rb = &self.boxes[root as usize];
        let inside = |mut b: BoxId| {
            while b != NO_BOX && b != root {
                if b == id {
                    return true;
                }
                b = self.boxes[b as usize].parent;
            }
            false
        };
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for f in self.fragments.get(rb.r0 as usize..rb.r1 as usize)? {
            if inside(f.box_id) {
                x0 = x0.min(f.x);
                y0 = y0.min(f.y);
                x1 = x1.max(f.x + f.w);
                y1 = y1.max(f.y + f.h);
            }
        }
        if x1 < x0 {
            return None;
        }
        let (ox, oy) = self.abs_pos(root);
        Some((ox + x0, oy + y0, x1 - x0, y1 - y0))
    }

    pub fn box_for_node(&self, node: NodeId) -> BoxId {
        self.boxes
            .iter()
            .position(|b| b.node == node && b.flags & (F_ANON | F_BEFORE | F_AFTER) == 0 && b.kind != BoxKind::Marker)
            .map_or(NO_BOX, |i| i as BoxId)
    }
}

pub struct BoxChildren<'a> {
    tree: &'a LayoutTree,
    next: BoxId,
}

impl Iterator for BoxChildren<'_> {
    type Item = BoxId;
    fn next(&mut self) -> Option<BoxId> {
        if self.next == NO_BOX {
            return None;
        }
        let c = self.next;
        self.next = self.tree.boxes[c as usize].next;
        Some(c)
    }
}

pub struct LayoutInput<'a> {
    pub doc: &'a Document,
    pub styles: &'a mut StyleStore,
    pub fonts: &'a mut FontSystem,
    pub viewport_w: f32,
    pub viewport_h: f32,
    /// Intrinsic sizes of loaded images, by element.
    pub image_sizes: &'a HashMap<NodeId, (f32, f32)>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum WidthMode {
    /// Fill the containing block (block-level box in normal flow).
    Stretch,
    /// Shrink-to-fit (floats, inline-blocks, absolutely positioned boxes).
    FitContent,
    /// Border-box width imposed by the parent (flex/grid items, table cells).
    Fixed(f32),
}

#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Edges {
    pub pad: [f32; 4],
    pub border: [f32; 4],
    pub margin: [f32; 4],
    pub auto_l: bool,
    pub auto_r: bool,
}

impl Edges {
    #[inline]
    pub fn pb_w(&self) -> f32 {
        self.pad[1] + self.pad[3] + self.border[1] + self.border[3]
    }
    #[inline]
    pub fn pb_h(&self) -> f32 {
        self.pad[0] + self.pad[2] + self.border[0] + self.border[2]
    }
    #[inline]
    pub fn m_w(&self) -> f32 {
        self.margin[1] + self.margin[3]
    }
    #[inline]
    pub fn m_h(&self) -> f32 {
        self.margin[0] + self.margin[2]
    }
}

// ───────────────────────────── floats ─────────────────────────────

#[derive(Clone, Copy, Debug)]
struct FRect {
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
}

/// Floats of one block formatting context, in that context's coordinate space.
#[derive(Default, Debug)]
pub(crate) struct FloatCtx {
    left: Vec<FRect>,
    right: Vec<FRect>,
    /// The highest y any question about floats asked at (`layout_box` resets it around a box:
    /// what a box laid out only below its top cannot be changed by floats that end above it).
    low: std::cell::Cell<f32>,
    /// The lowest bottom edge of the floats.
    deepest: f32,
}

impl FloatCtx {
    pub fn is_empty(&self) -> bool {
        self.left.is_empty() && self.right.is_empty()
    }

    /// Note a question about floats at `y` (one not asked through the methods here).
    pub fn note(&self, y: f32) {
        self.low.set(self.low.get().min(y));
    }

    /// Horizontal range free of floats for the vertical span `[y, y + h)` within `[x0, x1]`.
    pub fn band(&self, y: f32, h: f32, x0: f32, x1: f32) -> (f32, f32) {
        self.note(y);
        let (mut l, mut r) = (x0, x1);
        let y2 = y + h.max(0.01);
        for f in &self.left {
            if f.y0 < y2 && f.y1 > y && f.x1 > l {
                l = f.x1;
            }
        }
        for f in &self.right {
            if f.y0 < y2 && f.y1 > y && f.x0 < r {
                r = f.x0;
            }
        }
        (l, r.max(l))
    }

    /// The next y below `y` at which some float ends (where more room may open up).
    pub fn next_edge(&self, y: f32) -> Option<f32> {
        self.note(y);
        self.left.iter().chain(self.right.iter()).map(|f| f.y1).filter(|&b| b > y + 0.01).fold(None, |acc, b| {
            Some(match acc {
                Some(a) if a <= b => a,
                _ => b,
            })
        })
    }

    /// Place a float with margin-box size `w` x `h` at or below `y`. Returns its margin-box origin.
    pub fn place(&mut self, left: bool, w: f32, h: f32, y: f32, x0: f32, x1: f32) -> (f32, f32) {
        self.note(y);
        let (x, y) = self.place_float(left, w, h, y, x0, x1);
        // (the float's rectangle ends at y + h)
        if self.left.len() + self.right.len() == 1 || y + h > self.deepest {
            self.deepest = y + h;
        }
        (x, y)
    }

    fn place_float(&mut self, left: bool, w: f32, h: f32, mut y: f32, x0: f32, x1: f32) -> (f32, f32) {
        // floats may not be placed above earlier floats
        for f in self.left.iter().chain(self.right.iter()) {
            if f.y0 > y {
                y = f.y0;
            }
        }
        let mut guard = 0;
        loop {
            let (l, r) = self.band(y, h, x0, x1);
            if r - l >= w - 0.01 || guard > 200 {
                let x = if left { l } else { (r - w).max(l) };
                let rect = FRect { x0: x, x1: x + w, y0: y, y1: y + h };
                if left {
                    self.left.push(rect);
                } else {
                    self.right.push(rect);
                }
                return (x, y);
            }
            match self.next_edge(y) {
                Some(ny) => y = ny,
                None => {
                    let rect = FRect { x0, x1: x0 + w, y0: y, y1: y + h };
                    if left {
                        self.left.push(rect);
                    } else {
                        self.right.push(rect);
                    }
                    return (x0, y);
                }
            }
            guard += 1;
        }
    }

    pub fn clear_y(&self, clear: Clear) -> f32 {
        let m = |v: &Vec<FRect>| v.iter().map(|f| f.y1).fold(f32::NEG_INFINITY, f32::max);
        match clear {
            Clear::Left => m(&self.left),
            Clear::Right => m(&self.right),
            Clear::Both => m(&self.left).max(m(&self.right)),
            Clear::None => f32::NEG_INFINITY,
        }
    }

    pub fn bottom(&self) -> f32 {
        self.clear_y(Clear::Both)
    }

    /// True if every float ends at or above `y` (none at all: true). A box at `y` that asks
    /// about floats only at or below its top is then laid out as if there were none.
    pub fn all_above(&self, y: f32) -> bool {
        self.is_empty() || self.deepest <= y
    }
}

// ───────────────────────────── layout driver ─────────────────────────────

pub(crate) struct Layout<'a> {
    pub doc: &'a Document,
    pub styles: &'a mut StyleStore,
    pub fonts: &'a mut FontSystem,
    pub vw: f32,
    pub vh: f32,
    pub image_sizes: &'a HashMap<NodeId, (f32, f32)>,
    pub tree: LayoutTree,
    pub ifc_items: HashMap<BoxId, Rc<inline::Items>>,
    pub anon_styles: HashMap<(StyleId, Display), StyleId>,
    /// Box nesting while the box tree is built (bounded by `MAX_BOX_DEPTH`; a table part
    /// counts for the anonymous wrappers it may get).
    pub depth: u32,
}

/// Elements nested deeper than this (in box levels: a table part counts three) get no boxes:
/// they are neither laid out nor painted nor hit. Every walk over the box tree (building,
/// layout, intrinsic sizing, the positioned pass, painting, the hit record) recurses once or a
/// few times per level, and running out of Rust stack ends the whole browser. A page thread
/// has 32 MB of stack, half of it reserved for scripts (`invisbrowser` `PAGE_STACK`,
/// `SCRIPT_STACK`), so layout must fit in 16 MB even when a deep script forces it: at this
/// limit the worst case measured (nested tables, test profile) needs under 4 MB and nested
/// blocks, flex, grid, floats and inline boxes under 4 MB. Real pages nest a few hundred
/// levels at most (another engine's HTML parser stops nesting at 512).
pub const MAX_BOX_DEPTH: u32 = 2048;

#[inline]
pub(crate) fn collapse_margins(a: f32, b: f32) -> f32 {
    if a >= 0.0 && b >= 0.0 {
        a.max(b)
    } else if a < 0.0 && b < 0.0 {
        a.min(b)
    } else {
        a + b
    }
}

impl<'a> Layout<'a> {
    #[inline]
    pub fn st(&self, id: BoxId) -> Rc<ComputedStyle> {
        self.styles.rc(self.tree.boxes[id as usize].style)
    }

    #[inline]
    pub fn bx(&self, id: BoxId) -> &LBox {
        &self.tree.boxes[id as usize]
    }

    #[inline]
    pub fn bxm(&mut self, id: BoxId) -> &mut LBox {
        &mut self.tree.boxes[id as usize]
    }

    pub fn child_ids(&self, id: BoxId) -> Vec<BoxId> {
        self.tree.children(id).collect()
    }

    pub fn edges(&self, st: &ComputedStyle, cb_w: f32) -> Edges {
        let mut e = Edges::default();
        for i in 0..4 {
            e.pad[i] = st.padding[i].px(cb_w).max(0.0);
            e.border[i] = st.border_width[i];
            e.margin[i] = st.margin[i].px(cb_w);
        }
        e.auto_l = st.margin[3].is_auto();
        e.auto_r = st.margin[1].is_auto();
        e
    }

    /// Convert a specified width/height to a content-box size.
    fn content_size(st: &ComputedStyle, v: f32, pb: f32) -> f32 {
        if st.box_sizing == BoxSizing::BorderBox {
            (v - pb).max(0.0)
        } else {
            v.max(0.0)
        }
    }

    pub fn clamp_width(&self, st: &ComputedStyle, content_w: f32, cb_w: f32, pb: f32) -> f32 {
        let mut w = content_w;
        if let Some(mx) = st.max_width.resolve(cb_w) {
            w = w.min(Self::content_size(st, mx, pb));
        }
        if let Some(mn) = st.min_width.resolve(cb_w) {
            w = w.max(Self::content_size(st, mn, pb));
        }
        w.max(0.0)
    }

    pub fn clamp_height(&self, st: &ComputedStyle, content_h: f32, cb_h: Option<f32>, pb: f32) -> f32 {
        let mut h = content_h;
        if let Some(mx) = st.max_height.resolve_opt(cb_h) {
            h = h.min(Self::content_size(st, mx, pb));
        }
        if let Some(mn) = st.min_height.resolve_opt(cb_h) {
            h = h.max(Self::content_size(st, mn, pb));
        }
        h.max(0.0)
    }

    /// The box's specified content-box height, if definite.
    pub fn definite_height(&self, st: &ComputedStyle, cb_h: Option<f32>, pb: f32) -> Option<f32> {
        st.height.resolve_opt(cb_h).map(|h| Self::content_size(st, h, pb))
    }

    fn collapses_top(&self, id: BoxId) -> bool {
        let b = self.bx(id);
        if b.kind != BoxKind::Block || b.flags & (F_IFC | F_BFC) != 0 {
            return false;
        }
        let st = self.styles.style(b.style);
        st.border_width[0] == 0.0 && matches!(st.padding[0], Size::Px(p) if p == 0.0)
    }

    fn collapses_bottom(&self, id: BoxId) -> bool {
        let b = self.bx(id);
        if b.kind != BoxKind::Block || b.flags & (F_IFC | F_BFC) != 0 {
            return false;
        }
        let st = self.styles.style(b.style);
        st.border_width[2] == 0.0
            && matches!(st.padding[2], Size::Px(p) if p == 0.0)
            && st.height.is_auto()
            && matches!(st.min_height, Size::Auto | Size::Px(_))
            && !matches!(st.min_height, Size::Px(p) if p > 0.0)
    }

    fn first_in_flow_block(&self, id: BoxId) -> BoxId {
        let mut c = self.bx(id).first_child;
        while c != NO_BOX {
            let b = self.bx(c);
            if !b.is_neutral() {
                return c;
            }
            c = b.next;
        }
        NO_BOX
    }

    fn last_in_flow_block(&self, id: BoxId) -> BoxId {
        let mut last = NO_BOX;
        let mut c = self.bx(id).first_child;
        while c != NO_BOX {
            let b = self.bx(c);
            if !b.is_neutral() {
                last = c;
            }
            c = b.next;
        }
        last
    }

    /// Top margin a block presents to its container after collapsing with its first child.
    fn presented_top(&self, id: BoxId, cb_w: f32) -> f32 {
        let mut m = self.styles.style(self.bx(id).style).margin[0].px(cb_w);
        let mut cur = id;
        let mut depth = 0;
        while self.collapses_top(cur) && depth < 64 {
            let c = self.first_in_flow_block(cur);
            if c == NO_BOX {
                break;
            }
            m = collapse_margins(m, self.styles.style(self.bx(c).style).margin[0].px(cb_w));
            cur = c;
            depth += 1;
        }
        m
    }

    fn presented_bottom(&self, id: BoxId, cb_w: f32) -> f32 {
        let mut m = self.styles.style(self.bx(id).style).margin[2].px(cb_w);
        let mut cur = id;
        let mut depth = 0;
        while self.collapses_bottom(cur) && depth < 64 {
            let c = self.last_in_flow_block(cur);
            if c == NO_BOX {
                break;
            }
            m = collapse_margins(m, self.styles.style(self.bx(c).style).margin[2].px(cb_w));
            cur = c;
            depth += 1;
        }
        m
    }

    // ───────────── intrinsic widths ─────────────

    /// Min-content and max-content widths of a box's contents (content-box).
    pub fn intrinsic_content(&mut self, id: BoxId) -> (f32, f32) {
        let b = self.bx(id);
        if !b.iw_min.is_nan() {
            return (b.iw_min, b.iw_max);
        }
        let kind = b.kind;
        let flags = b.flags;
        let r = match kind {
            BoxKind::Replaced => {
                let (w, _) = self.replaced_size(id, 0.0, None, true);
                (w, w)
            }
            BoxKind::Table => table::intrinsic(self, id),
            BoxKind::Flex => flex::intrinsic(self, id),
            BoxKind::Grid => grid::intrinsic(self, id),
            _ if flags & F_IFC != 0 => inline::measure(self, id),
            _ => {
                let (mut mn, mut mx) = (0.0f32, 0.0f32);
                for c in self.child_ids(id) {
                    if self.bx(c).is_out_of_flow() || self.bx(c).kind == BoxKind::Marker {
                        continue;
                    }
                    let (a, b2) = self.intrinsic_outer(c);
                    mn = mn.max(a);
                    mx = mx.max(b2);
                }
                (mn, mx)
            }
        };
        let b = self.bxm(id);
        b.iw_min = r.0;
        b.iw_max = r.1;
        r
    }

    /// Min/max-content contribution of a box including its padding, border and margins.
    pub fn intrinsic_outer(&mut self, id: BoxId) -> (f32, f32) {
        let st = self.st(id);
        let e = self.edges(&st, 0.0);
        let extra = e.pb_w() + e.m_w();
        if self.bx(id).kind != BoxKind::Replaced && self.bx(id).kind != BoxKind::Table {
            if let Size::Px(w) = st.width {
                let cw = self.clamp_width(&st, Self::content_size(&st, w, e.pb_w()), 0.0, e.pb_w());
                return (cw + extra, cw + extra);
            }
        }
        let (mut mn, mut mx) = self.intrinsic_content(id);
        if let Size::Px(m) = st.max_width {
            let m = Self::content_size(&st, m, e.pb_w());
            mn = mn.min(m);
            mx = mx.min(m);
        }
        // A picture whose width or max-width is a percentage can be squeezed to nothing: its
        // min-content contribution is zero (CSS Sizing 3, compressible replaced elements), but
        // still no less than its min-width (applied below). `Size::Calc` only exists for a
        // calc() that contains a percentage; one of plain lengths is folded to `Size::Px`.
        // Clipping (`overflow`) does not change a box's contribution, only the automatic minimum
        // size of a flex or grid item, which flex.rs and grid.rs apply themselves.
        if self.bx(id).kind == BoxKind::Replaced && (matches!(st.width, Size::Pct(_) | Size::Calc(_)) || matches!(st.max_width, Size::Pct(_) | Size::Calc(_))) {
            mn = 0.0;
        }
        if let Size::Px(m) = st.min_width {
            let m = Self::content_size(&st, m, e.pb_w());
            mn = mn.max(m);
            mx = mx.max(m);
        }
        (mn + extra, mx.max(mn) + extra)
    }

    // ───────────── replaced elements ─────────────

    fn replaced_intrinsic(&mut self, id: BoxId) -> (f32, f32) {
        let node = self.bx(id).node;
        let st = self.st(id);
        let tag = self.doc.tag(node);
        let lh = {
            let font = self.fonts.resolve(&st.font_family, st.font_weight, st.italic);
            let m = self.fonts.metrics(font, st.font_size);
            st.line_height_px(m.natural_line_height())
        };
        match tag {
            a::IMG => self.image_sizes.get(&node).copied().unwrap_or((0.0, 0.0)),
            a::INPUT => {
                let ty = self.doc.attr(node, a::TYPE).unwrap_or("text").to_ascii_lowercase();
                match ty.as_str() {
                    "checkbox" | "radio" => (13.0, 13.0),
                    "submit" | "button" | "reset" => {
                        let label = self.doc.attr(node, a::VALUE).map(|s| s.to_string()).unwrap_or_else(|| {
                            match ty.as_str() {
                                "submit" => "Submit".to_string(),
                                "reset" => "Reset".to_string(),
                                _ => String::new(),
                            }
                        });
                        let font = self.fonts.resolve(&st.font_family, st.font_weight, st.italic);
                        (self.fonts.measure(font, st.font_size, &label).ceil(), lh)
                    }
                    "image" => self.image_sizes.get(&node).copied().unwrap_or((0.0, 0.0)),
                    "range" => (129.0, 16.0),
                    "color" => (44.0, 23.0),
                    "file" => (st.font_size * 16.0, lh),
                    _ => (st.font_size * 11.0, lh),
                }
            }
            a::TEXTAREA => (st.font_size * 12.0, lh * 2.0),
            a::SELECT => {
                let font = self.fonts.resolve(&st.font_family, st.font_weight, st.italic);
                let mut w = 0.0f32;
                let opts: Vec<NodeId> = self.doc.descendants(node).filter(|&n| self.doc.tag(n) == a::OPTION).collect();
                for o in opts {
                    let text = self.doc.text_content(o);
                    w = w.max(self.fonts.measure(font, st.font_size, text.trim()));
                }
                // a list box shows its rows (`page_dropdown.rs`)
                let rows = crate::page::list_box_rows(self.doc, node);
                ((w + if rows > 0 { 4.0 } else { 0.0 }).ceil().max(st.font_size * 2.0), lh * rows.max(1) as f32)
            }
            a::SVG => {
                // viewBox gives the aspect ratio when no size is specified
                if let Some(vb) = self.doc.attr(node, a::VIEWBOX) {
                    let n: Vec<f32> = vb.split(|c: char| c == ',' || c.is_whitespace()).filter_map(|p| p.parse().ok()).collect();
                    if n.len() == 4 && n[2] > 0.0 && n[3] > 0.0 {
                        return (n[2], n[3]);
                    }
                }
                (300.0, 150.0)
            }
            a::AUDIO => {
                if self.doc.attr(node, crate::atom::Atom::new("controls")).is_some() {
                    (300.0, 54.0)
                } else {
                    (0.0, 0.0)
                }
            }
            a::CANVAS => {
                // the bitmap size from the attributes, as for the context scripts get
                let dim = |v: Option<&str>, d: f32| v.and_then(|s| s.trim().parse::<u32>().ok()).map_or(d, |n| n.min(32_767) as f32);
                (dim(self.doc.attr(node, a::WIDTH), 300.0), dim(self.doc.attr(node, a::HEIGHT), 150.0))
            }
            _ => (300.0, 150.0),
        }
    }

    /// Used content-box size of a replaced element.
    pub fn replaced_size(&mut self, id: BoxId, cb_w: f32, cb_h: Option<f32>, intrinsic_only: bool) -> (f32, f32) {
        let st = self.st(id);
        let e = self.edges(&st, cb_w);
        let (iw, ih) = self.replaced_intrinsic(id);
        // only pictures have an intrinsic aspect ratio; a text field's height never follows its width
        let ratio = st.aspect_ratio.or(if self.has_intrinsic_ratio(id) && iw > 0.0 && ih > 0.0 { Some(iw / ih) } else { None });
        let w_spec = if intrinsic_only {
            match st.width {
                Size::Px(w) => Some(Self::content_size(&st, w, e.pb_w())),
                _ => None,
            }
        } else {
            st.width.resolve(cb_w).map(|w| Self::content_size(&st, w, e.pb_w()))
        };
        let h_spec = st.height.resolve_opt(cb_h).map(|h| Self::content_size(&st, h, e.pb_h()));
        let (mut w, mut h) = match (w_spec, h_spec) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, ratio.map_or(ih, |r| w / r)),
            (None, Some(h)) => (ratio.map_or(iw, |r| h * r), h),
            (None, None) => (iw, ih),
        };
        let max_w = if intrinsic_only {
            match st.max_width {
                Size::Px(m) => Some(m),
                _ => None,
            }
        } else {
            st.max_width.resolve(cb_w)
        };
        if let Some(mw) = max_w.map(|m| Self::content_size(&st, m, e.pb_w())) {
            if w > mw {
                if h_spec.is_none() {
                    if let Some(r) = ratio {
                        h = mw / r;
                    }
                }
                w = mw;
            }
        }
        if let Some(mw) = st.min_width.resolve(cb_w).map(|m| Self::content_size(&st, m, e.pb_w())) {
            if w < mw {
                if h_spec.is_none() {
                    if let Some(r) = ratio {
                        h = mw / r;
                    }
                }
                w = mw;
            }
        }
        if let Some(mh) = st.max_height.resolve_opt(cb_h).map(|m| Self::content_size(&st, m, e.pb_h())) {
            if h > mh {
                if w_spec.is_none() {
                    if let Some(r) = ratio {
                        w = mh * r;
                    }
                }
                h = mh;
            }
        }
        if let Some(mh) = st.min_height.resolve_opt(cb_h).map(|m| Self::content_size(&st, m, e.pb_h())) {
            if h < mh {
                h = mh;
            }
        }
        (w.max(0.0), h.max(0.0))
    }

    // ───────────── the main box layout routine ─────────────

    /// Lay out box `id`: computes its size, used margins/padding, and lays out its contents.
    /// `cb_x`/`top` give the containing block's content-left edge and this box's border-box top
    /// in the coordinate space of the enclosing block formatting context (for float avoidance).
    #[allow(clippy::too_many_arguments)]
    pub fn layout_box(
        &mut self,
        id: BoxId,
        cb_w: f32,
        cb_h: Option<f32>,
        mode: WidthMode,
        forced_h: Option<f32>,
        fc: Option<&mut FloatCtx>,
        cb_x: f32,
        top: f32,
    ) {
        let kind = self.bx(id).kind;
        let flags = self.bx(id).flags;
        let is_bfc = flags & F_BFC != 0 || !matches!(kind, BoxKind::Block);
        // (floats that all end above this box do not count: see `reach` below)
        let shares_floats = !is_bfc && fc.as_ref().map_or(false, |f| !f.all_above(top));

        // Re-layout with identical inputs is a no-op (flex/table measure-then-place passes).
        let mode_key = match mode {
            WidthMode::Stretch => -1.0,
            WidthMode::FitContent => -2.0,
            WidthMode::Fixed(w) => w,
        };
        let key = (cb_w, cb_h.unwrap_or(-1.0), forced_h.unwrap_or(-1.0), mode_key);
        if !shares_floats {
            let b = self.bx(id);
            if b.key_w == key.0 && b.key_h == key.1 && b.key_fh == key.2 && b.key_mode == key.3 {
                if let Some(f) = fc.as_ref().filter(|_| !is_bfc) {
                    // (a kept box asked about floats only at or below its top)
                    f.note(top);
                }
                return;
            }
        }

        let st = self.st(id);
        let mut e = self.edges(&st, cb_w);
        let parent = self.bx(id).parent;
        // laid out around floats of the enclosing context, or adding floats to it: the result
        // depends on more than `key`, so it is not kept for a later call (`relayout.rs`)
        let mut float_bound = shares_floats;

        match kind {
            BoxKind::Replaced => {
                let (mut w, mut h) = self.replaced_size(id, cb_w, cb_h, false);
                if let WidthMode::Fixed(fw) = mode {
                    let nw = (fw - e.pb_w()).max(0.0);
                    // an imposed width keeps the aspect ratio of pictures (not of form controls)
                    // unless the height is fixed too
                    if w > 0.0 && h > 0.0 && st.height.is_auto() && forced_h.is_none() && (nw - w).abs() > 0.01 && self.has_intrinsic_ratio(id) {
                        h = h * nw / w;
                    }
                    w = nw;
                }
                if let Some(fh) = forced_h {
                    h = (fh - e.pb_h()).max(0.0);
                }
                let b = self.bxm(id);
                b.w = w + e.pb_w();
                b.h = h + e.pb_h();
                b.baseline = f32::NAN;
            }
            BoxKind::Table => {
                table::layout_table(self, id, cb_w, cb_h, mode, &e);
            }
            _ => {
                // ── width ──
                let spec_w = st.width.resolve(cb_w).map(|w| Self::content_size(&st, w, e.pb_w()));
                let mut content_w = match mode {
                    WidthMode::Fixed(w) => (w - e.pb_w()).max(0.0),
                    _ => {
                        let w = match spec_w {
                            Some(w) => w,
                            None => {
                                let avail = (cb_w - e.m_w() - e.pb_w()).max(0.0);
                                let fit = mode == WidthMode::FitContent
                                    || matches!(st.width, Size::MinContent | Size::MaxContent | Size::FitContent);
                                if fit {
                                    let (mn, mx) = self.intrinsic_content(id);
                                    match st.width {
                                        Size::MinContent => mn,
                                        Size::MaxContent => mx,
                                        _ => mx.min(avail).max(mn),
                                    }
                                } else {
                                    avail
                                }
                            }
                        };
                        self.clamp_width(&st, w, cb_w, e.pb_w())
                    }
                };
                if !content_w.is_finite() {
                    content_w = 0.0;
                }
                let border_w = content_w + e.pb_w();

                // ── horizontal auto margins ──
                if mode == WidthMode::Stretch {
                    let free = cb_w - border_w - e.m_w();
                    if free > 0.0 {
                        let centered = parent != NO_BOX && self.styles.style(self.bx(parent).style).text_align == TextAlign::BlockCenter;
                        if e.auto_l && e.auto_r {
                            e.margin[3] = free / 2.0;
                            e.margin[1] = free / 2.0;
                        } else if e.auto_l {
                            e.margin[3] = free;
                        } else if e.auto_r {
                            e.margin[1] = free;
                        } else if centered {
                            e.margin[3] += free / 2.0;
                        }
                    }
                }

                // ── contents ──
                // In a table cell `height` is a minimum: content is never clipped by it.
                let cell_min_h = if kind == BoxKind::TableCell { self.definite_height(&st, cb_h, e.pb_h()) } else { None };
                let definite_h = match forced_h {
                    Some(fh) => Some((fh - e.pb_h()).max(0.0)),
                    None if kind == BoxKind::TableCell => None,
                    None => self.definite_height(&st, cb_h, e.pb_h()).map(|h| self.clamp_height(&st, h, cb_h, e.pb_h())),
                };
                {
                    let b = self.bxm(id);
                    b.w = border_w;
                    b.pad = e.pad;
                    b.margin = e.margin;
                    b.baseline = f32::NAN;
                }
                let mut own_fc = FloatCtx::default();
                let shared = fc.is_some() && !is_bfc;
                let (fcr, ox, oy): (&mut FloatCtx, f32, f32) = match fc {
                    Some(f) if !is_bfc => (f, cb_x + e.margin[3], top),
                    _ => (&mut own_fc, 0.0, 0.0),
                };
                let floats_before = fcr.left.len() + fcr.right.len();
                let low_before = fcr.low.replace(f32::INFINITY);
                if flags & F_IFC != 0 {
                    // inline content has no position of its own: what `shift_contents` moved
                    // after an earlier layout of this box starts from 0 again
                    let mut c = self.tree.boxes[id as usize].first_child;
                    while c != NO_BOX {
                        let b = &mut self.tree.boxes[c as usize];
                        if matches!(b.kind, BoxKind::Text | BoxKind::Inline | BoxKind::Break) {
                            b.y = 0.0;
                        }
                        c = b.next;
                    }
                }
                let mut content_h = match kind {
                    BoxKind::Flex => flex::layout_flex(self, id, content_w, definite_h, &e, cb_h),
                    BoxKind::Grid => grid::layout_grid(self, id, content_w, definite_h, &e),
                    _ if flags & F_IFC != 0 => inline::layout_inline(self, id, content_w, &e, fcr, ox, oy),
                    _ => self.layout_block_children(id, content_w, definite_h, &e, fcr, ox, oy),
                };
                float_bound |= shared && fcr.left.len() + fcr.right.len() != floats_before;
                // `reach`: the highest y this box's layout asked about floats at. Only a box that
                // asked nothing above its own top is kept: laid out again with floats that all end
                // above it, it asks the same questions and floats change none of the answers.
                let reach = fcr.low.get();
                fcr.low.set(low_before.min(reach));
                float_bound |= !is_bfc && reach < oy;
                if is_bfc && matches!(kind, BoxKind::Block | BoxKind::TableCell | BoxKind::TableCaption) {
                    // a BFC root grows to contain its floats
                    let fb = own_fc.bottom() - (e.border[0] + e.pad[0]);
                    if fb > content_h {
                        content_h = fb;
                    }
                }
                // ── height ──
                let h = match forced_h {
                    Some(fh) => (fh - e.pb_h()).max(0.0),
                    None => {
                        let h = match definite_h {
                            Some(h) => h,
                            None => match st.aspect_ratio {
                                Some(r) if st.height.is_auto() && r > 0.0 && spec_w.is_some() => (border_w / r - e.pb_h()).max(content_h),
                                _ => content_h,
                            },
                        };
                        self.clamp_height(&st, h.max(cell_min_h.unwrap_or(0.0)), cb_h, e.pb_h())
                    }
                };
                self.bxm(id).h = h + e.pb_h();
                // a <button> centres its content vertically whatever its display type
                if kind == BoxKind::Block && flags & F_ANON == 0 && h > content_h + 0.5 && self.doc.tag(self.bx(id).node) == a::BUTTON {
                    self.shift_contents(id, (h - content_h) / 2.0);
                }
                self.place_marker(id, &e);
            }
        }

        let b = self.bxm(id);
        if kind == BoxKind::Replaced || kind == BoxKind::Table {
            b.pad = e.pad;
            // auto margins for block-level replaced boxes and tables
            if mode == WidthMode::Stretch {
                let free = cb_w - b.w - e.m_w();
                if free > 0.0 {
                    if e.auto_l && e.auto_r {
                        e.margin[3] = free / 2.0;
                        e.margin[1] = free / 2.0;
                    } else if e.auto_l {
                        e.margin[3] = free;
                    }
                }
            }
            b.margin = e.margin;
        }
        b.key_w = if float_bound { f32::NAN } else { key.0 };
        b.key_h = key.1;
        b.key_fh = key.2;
        b.key_mode = key.3;
        if kind == BoxKind::Table && mode == WidthMode::Stretch && parent != NO_BOX {
            // <center> / align=center on the parent centres tables too
            let centered = self.styles.style(self.bx(parent).style).text_align == TextAlign::BlockCenter;
            let b = self.bxm(id);
            let free = cb_w - b.w - b.margin[1] - b.margin[3];
            if centered && free > 0.0 && !e.auto_l && !e.auto_r {
                b.margin[3] += free / 2.0;
            }
        }
    }

    /// Pictures scale proportionally; form controls and frames do not.
    fn has_intrinsic_ratio(&self, id: BoxId) -> bool {
        let node = self.bx(id).node;
        let tag = self.doc.tag(node);
        matches!(tag, a::IMG | a::SVG | a::VIDEO | a::CANVAS)
            || (tag == a::INPUT && self.doc.attr(node, a::TYPE).map_or(false, |t| t.eq_ignore_ascii_case("image")))
    }

    /// Move a box's in-flow contents down by `dy` (vertical alignment in table cells and buttons).
    pub(crate) fn shift_contents(&mut self, id: BoxId, dy: f32) {
        if dy.abs() < 0.01 {
            return;
        }
        for c in self.child_ids(id) {
            if !self.bx(c).is_out_of_flow() {
                self.bxm(c).y += dy;
            }
        }
        let (r0, r1, ifc) = {
            let b = self.bx(id);
            (b.r0 as usize, b.r1 as usize, b.flags & F_IFC != 0)
        };
        if ifc {
            for f in &mut self.tree.fragments[r0..r1] {
                f.y += dy;
                f.baseline += dy;
            }
        }
        let b = self.bxm(id);
        if !b.baseline.is_nan() {
            b.baseline += dy;
        }
    }

    /// Position the list marker of a list item (it hangs to the left of the first line).
    fn place_marker(&mut self, id: BoxId, e: &Edges) {
        let first = self.bx(id).first_child;
        if first == NO_BOX || self.bx(first).kind != BoxKind::Marker {
            return;
        }
        let st = self.st(first);
        let font = self.fonts.resolve(&st.font_family, st.font_weight, st.italic);
        let m = self.fonts.metrics(font, st.font_size);
        let base = self.bx(id).baseline;
        let (mw, _) = (self.bx(first).w, 0.0);
        let baseline_y = if base.is_nan() {
            e.border[0] + e.pad[0] + (st.line_height_px(m.natural_line_height()) - m.ascent - m.descent) / 2.0 + m.ascent
        } else {
            base
        };
        let b = self.bxm(first);
        b.x = e.border[3] + e.pad[3] - mw - st.font_size * 0.4;
        b.y = baseline_y - m.ascent;
        b.h = m.ascent + m.descent;
        b.baseline = m.ascent;
    }

    /// Lay out the block-level children of a block container. Returns the content height.
    #[allow(clippy::too_many_arguments)]
    fn layout_block_children(
        &mut self,
        id: BoxId,
        content_w: f32,
        content_h: Option<f32>,
        e: &Edges,
        fc: &mut FloatCtx,
        ox: f32,
        oy: f32,
    ) -> f32 {
        let cx = e.border[3] + e.pad[3];
        let cy = e.border[0] + e.pad[0];
        let collapse_top = self.collapses_top(id);
        let mut y = 0.0f32;
        let mut prev_mb = 0.0f32;
        let mut first = true;
        let mut c = self.bx(id).first_child;
        while c != NO_BOX {
            let (next, flags, kind) = {
                let b = self.bx(c);
                (b.next, b.flags, b.kind)
            };
            if kind == BoxKind::Marker {
                c = next;
                continue;
            }
            if flags & F_OUT_OF_FLOW != 0 {
                // remember the static position; sized and placed in the positioned pass
                let sy = cy + y + if first { 0.0 } else { prev_mb.max(0.0) };
                let b = self.bxm(c);
                b.x = cx;
                b.y = sy;
                c = next;
                continue;
            }
            let cst = self.st(c);
            if flags & F_FLOAT != 0 {
                self.layout_box(c, content_w, content_h, WidthMode::FitContent, None, None, 0.0, 0.0);
                let (bw, bh, m) = {
                    let b = self.bx(c);
                    (b.w, b.h, b.margin)
                };
                let fy = oy + cy + y + if first { 0.0 } else { prev_mb.max(0.0) };
                let (fx, fy2) = fc.place(cst.float == Float::Left, bw + m[1] + m[3], bh + m[0] + m[2], fy, ox + cx, ox + cx + content_w);
                let b = self.bxm(c);
                b.x = fx - ox + m[3];
                b.y = fy2 - oy + m[0];
                c = next;
                continue;
            }

            let mt = self.presented_top(c, content_w);
            let mb = self.presented_bottom(c, content_w);
            let mut top = if first {
                if collapse_top {
                    0.0
                } else {
                    mt
                }
            } else {
                y + collapse_margins(prev_mb, mt)
            };
            if cst.clear != Clear::None {
                fc.note(oy + cy + top);
                let clear_y = fc.clear_y(cst.clear) - (oy + cy);
                if clear_y > top {
                    top = clear_y;
                }
            }
            let child_bfc = flags & F_BFC != 0 || kind != BoxKind::Block;
            let (mut ax, mut aw) = (0.0f32, content_w);
            if child_bfc {
                fc.note(oy + cy + top);
            }
            if child_bfc && !fc.is_empty() {
                // a new formatting context sits beside floats instead of under them
                let mut ty = oy + cy + top;
                let mut guard = 0;
                loop {
                    let (l, r) = fc.band(ty, 1.0, ox + cx, ox + cx + content_w);
                    let need = if cst.width.is_auto() { 40.0f32.min(content_w) } else { cst.width.resolve(content_w).unwrap_or(0.0).min(content_w) };
                    if guard == 0 && l == ox + cx && r == ox + cx + content_w {
                        // no float beside it: the numbers it has with none (not rounded through
                        // the context's coordinates)
                        break;
                    }
                    if r - l >= need || guard > 50 {
                        ax = l - (ox + cx);
                        aw = r - l;
                        break;
                    }
                    match fc.next_edge(ty) {
                        Some(ny) => ty = ny,
                        None => break,
                    }
                    guard += 1;
                }
                if guard > 0 || aw != content_w || ax != 0.0 {
                    top = ty - (oy + cy);
                }
            }
            self.layout_box(c, aw, content_h, WidthMode::Stretch, None, Some(&mut *fc), ox + cx + ax, oy + cy + top);
            let (bh, base) = {
                let b = self.bxm(c);
                b.x = cx + ax + b.margin[3];
                b.y = cy + top;
                (b.h, b.baseline)
            };
            self.apply_relative(c, &cst, content_w, content_h);
            if !base.is_nan() && self.bx(id).baseline.is_nan() {
                self.bxm(id).baseline = cy + top + base;
            }
            y = top + bh;
            prev_mb = mb;
            first = false;
            c = next;
        }
        if first {
            return 0.0;
        }
        if self.collapses_bottom(id) {
            y.max(0.0)
        } else {
            (y + prev_mb).max(0.0)
        }
    }

    /// Apply `position: relative` offsets to an already placed box.
    pub fn apply_relative(&mut self, id: BoxId, st: &ComputedStyle, cb_w: f32, cb_h: Option<f32>) {
        if !matches!(st.position, Position::Relative) {
            return;
        }
        let dx = match (st.inset[3].resolve(cb_w), st.inset[1].resolve(cb_w)) {
            (Some(l), _) => l,
            (None, Some(r)) => -r,
            _ => 0.0,
        };
        let dy = match (st.inset[0].resolve_opt(cb_h), st.inset[2].resolve_opt(cb_h)) {
            (Some(t), _) => t,
            (None, Some(b)) => -b,
            _ => 0.0,
        };
        let b = self.bxm(id);
        b.x += dx;
        b.y += dy;
    }

    // ───────────── absolutely positioned boxes ─────────────

    /// Second pass: size and place `position: absolute/fixed` boxes now that every containing
    /// block has its final size.
    fn positioned_pass(&mut self, id: BoxId, cb: BoxId, off_x: f32, off_y: f32, abs_x: f32, abs_y: f32) {
        let mut c = self.bx(id).first_child;
        while c != NO_BOX {
            let (next, flags, kind) = {
                let b = self.bx(c);
                (b.next, b.flags, b.kind)
            };
            if flags & F_OUT_OF_FLOW != 0 {
                // its static position: normal flow (also inside an out-of-flow box) is laid out
                relayout::note_static(&mut self.tree, c);
                let st = self.st(c);
                let fixed = st.position == Position::Fixed;
                // containing block rectangle, relative to the cb box origin (or the viewport)
                let (cbx, cby, cbw, cbh) = if fixed {
                    (0.0, 0.0, self.vw, self.vh)
                } else if cb == self.tree.root && self.bx(cb).flags & F_POSITIONED == 0 {
                    // no positioned ancestor: the initial containing block, the viewport-sized
                    // rectangle at the document origin (not the root element's box)
                    let b = self.bx(cb);
                    (-b.x, -b.y, self.vw, self.vh)
                } else {
                    let b = self.bx(cb);
                    let bs = self.styles.style(b.style);
                    let (bl, bt, br, bb) = (bs.border_width[3], bs.border_width[0], bs.border_width[1], bs.border_width[2]);
                    (bl, bt, (b.w - bl - br).max(0.0), (b.h - bt - bb).max(0.0))
                };
                let (sx, sy) = {
                    let b = self.bx(c);
                    if fixed {
                        (abs_x + b.x, abs_y + b.y)
                    } else {
                        (off_x + b.x - cbx, off_y + b.y - cby)
                    }
                };
                let (px, py) = self.layout_abs(c, &st, cbw, cbh, sx, sy);
                let b = self.bxm(c);
                if fixed {
                    b.x = px - abs_x;
                    b.y = py - abs_y;
                    b.flags |= F_FIXED;
                } else {
                    b.x = px + cbx - off_x;
                    b.y = py + cby - off_y;
                }
                let (nx, ny) = (abs_x + self.bx(c).x, abs_y + self.bx(c).y);
                self.positioned_pass(c, c, 0.0, 0.0, nx, ny);
            } else {
                let (bx, by) = {
                    let b = self.bx(c);
                    (b.x, b.y)
                };
                let establishes = flags & F_POSITIONED != 0 && !matches!(kind, BoxKind::Inline | BoxKind::Text | BoxKind::Break);
                if establishes {
                    self.positioned_pass(c, c, 0.0, 0.0, abs_x + bx, abs_y + by);
                } else {
                    self.positioned_pass(c, cb, off_x + bx, off_y + by, abs_x + bx, abs_y + by);
                }
            }
            c = next;
        }
    }

    /// Size an absolutely positioned box and return its border-box origin in containing-block
    /// (padding box) coordinates.
    fn layout_abs(&mut self, id: BoxId, st: &ComputedStyle, cbw: f32, cbh: f32, static_x: f32, static_y: f32) -> (f32, f32) {
        let e = self.edges(st, cbw);
        let left = st.inset[3].resolve(cbw);
        let right = st.inset[1].resolve(cbw);
        let top = st.inset[0].resolve(cbh);
        let bottom = st.inset[2].resolve(cbh);
        let kind = self.bx(id).kind;

        let stretch_w = left.is_some() && right.is_some() && st.width.is_auto() && kind != BoxKind::Replaced && kind != BoxKind::Table;
        let mode = if stretch_w {
            WidthMode::Fixed((cbw - left.unwrap() - right.unwrap() - e.m_w()).max(0.0))
        } else {
            WidthMode::FitContent
        };
        let avail_w = match (left, right) {
            (Some(l), None) => (cbw - l).max(0.0),
            (None, Some(r)) => (cbw - r).max(0.0),
            (None, None) => (cbw - static_x.max(0.0)).max(0.0),
            _ => cbw,
        };
        let forced_h = if top.is_some() && bottom.is_some() && st.height.is_auto() && kind != BoxKind::Replaced {
            Some((cbh - top.unwrap() - bottom.unwrap() - e.m_h()).max(0.0))
        } else {
            None
        };
        // Percent widths resolve against the containing block; shrink-to-fit uses what is left.
        let cb_for_layout = if st.width.is_auto() && !stretch_w { avail_w } else { cbw };
        self.layout_box(id, cb_for_layout, Some(cbh), mode, forced_h, None, 0.0, 0.0);
        let (w, h) = (self.bx(id).w, self.bx(id).h);

        let x = match (left, right) {
            (Some(l), Some(r)) => {
                let free = cbw - l - r - w;
                if e.auto_l && e.auto_r {
                    l + (free / 2.0).max(0.0)
                } else if e.auto_l {
                    l + (free - e.margin[1]).max(0.0)
                } else {
                    l + e.margin[3]
                }
            }
            (Some(l), None) => l + e.margin[3],
            (None, Some(r)) => cbw - r - e.margin[1] - w,
            (None, None) => static_x + e.margin[3],
        };
        let y = match (top, bottom) {
            (Some(t), Some(b)) => {
                let free = cbh - t - b - h;
                let auto_t = st.margin[0].is_auto();
                let auto_b = st.margin[2].is_auto();
                if auto_t && auto_b {
                    t + (free / 2.0).max(0.0)
                } else if auto_t {
                    t + (free - e.margin[2]).max(0.0)
                } else {
                    t + e.margin[0]
                }
            }
            (Some(t), None) => t + e.margin[0],
            (None, Some(b)) => cbh - b - e.margin[2] - h,
            (None, None) => static_y + e.margin[0],
        };
        (x, y)
    }

    /// Drop fragments orphaned by re-layout so the final tree holds only live ones.
    fn compact_fragments(&mut self) {
        let mut out: Vec<Fragment> = Vec::with_capacity(self.tree.fragments.len() / 2 + 16);
        for b in self.tree.boxes.iter_mut() {
            if b.flags & F_IFC != 0 && b.r1 > b.r0 {
                let start = out.len() as u32;
                out.extend_from_slice(&self.tree.fragments[b.r0 as usize..b.r1 as usize]);
                b.r0 = start;
                b.r1 = out.len() as u32;
            } else if b.flags & F_IFC != 0 {
                // an empty range is numbered by where the box is, not by when it was laid out
                // (a partial layout lays boxes out in another order)
                b.r0 = out.len() as u32;
                b.r1 = b.r0;
            }
        }
        out.shrink_to_fit();
        self.tree.fragments = out;
    }
}

/// Lay out a styled document for the given viewport.
pub fn layout_document(input: LayoutInput) -> LayoutTree {
    let mut l = Layout {
        doc: input.doc,
        styles: input.styles,
        fonts: input.fonts,
        vw: input.viewport_w,
        vh: input.viewport_h,
        image_sizes: input.image_sizes,
        tree: LayoutTree::empty(),
        ifc_items: HashMap::new(),
        anon_styles: HashMap::new(),
        depth: 0,
    };
    build::build_tree(&mut l);
    let root = l.tree.root;
    if root == NO_BOX {
        l.tree.width = l.vw;
        l.tree.height = 0.0;
        return l.tree;
    }
    lay_out_built(&mut l);
    l.tree
}

/// Lay out a built box tree (with a root) and measure it; boxes that kept their geometry from
/// an earlier layout (`relayout.rs`) return at once where their inputs are the same.
pub(crate) fn lay_out_built(l: &mut Layout) {
    let root = l.tree.root;
    let (vw, vh) = (l.vw, l.vh);
    l.layout_box(root, vw, Some(vh), WidthMode::Stretch, None, None, 0.0, 0.0);
    {
        let st = l.st(root);
        let mt = st.margin[0].px(vw);
        let b = l.bxm(root);
        b.x = b.margin[3];
        b.y = mt;
    }
    let (rx, ry) = (l.bx(root).x, l.bx(root).y);
    l.tree.statics.clear();
    l.positioned_pass(root, root, 0.0, 0.0, rx, ry);
    relayout::note_statics(&mut l.tree);
    l.compact_fragments();
    relayout::compact_glyphs(&mut l.tree);
    overflow::compute(&mut l.tree, l.styles, l.doc, vw);
    l.tree.boxes.shrink_to_fit();
    l.tree.glyph_base = l.tree.glyphs.len() as u32;
    for (i, b) in l.tree.boxes.iter().enumerate() {
        if b.flags & F_POSITIONED != 0
            && !matches!(b.kind, BoxKind::Inline | BoxKind::Text | BoxKind::Break)
            && l.styles.style(b.style).position == Position::Sticky
        {
            l.tree.sticky.push(StickyBox { id: i as BoxId, base_x: b.x, base_y: b.y });
        }
    }
}

pub(crate) fn new_box(kind: BoxKind, node: NodeId, style: StyleId, flags: u16) -> LBox {
    LBox {
        kind,
        flags,
        node,
        style,
        parent: NO_BOX,
        first_child: NO_BOX,
        last_child: NO_BOX,
        next: NO_BOX,
        x: 0.0,
        y: 0.0,
        w: 0.0,
        h: 0.0,
        margin: [0.0; 4],
        pad: [0.0; 4],
        baseline: f32::NAN,
        r0: 0,
        r1: 0,
        aux: 0,
        iw_min: f32::NAN,
        iw_max: f32::NAN,
        key_w: f32::NAN,
        key_h: f32::NAN,
        key_fh: f32::NAN,
        key_mode: f32::NAN,
    }
}

impl LayoutTree {
    /// Find the deepest box under a point (document coordinates). Returns the box and, for text,
    /// the fragment index.
    pub fn hit_test(&self, styles: &StyleStore, px: f32, py: f32, scroll_x: f32, scroll_y: f32) -> Option<BoxId> {
        if self.root == NO_BOX {
            return None;
        }
        let mut best: Option<(i32, u32, BoxId)> = None;
        let mut seq = 0u32;
        self.hit(styles, self.root, 0.0, 0.0, px, py, scroll_x, scroll_y, 0, &mut seq, &mut best, false);
        best.map(|b| b.2)
    }

    /// Hit-test only the subtree of `root` (a modal dialog, which sits in the top layer: its
    /// ancestors do not move or clip it). A point outside it lands on `root` itself (the backdrop).
    pub fn hit_test_within(&self, styles: &StyleStore, root: BoxId, px: f32, py: f32, scroll_x: f32, scroll_y: f32) -> BoxId {
        let Some(rb) = self.boxes.get(root as usize) else { return NO_BOX };
        let (mut ox, mut oy) = if rb.parent == NO_BOX { (0.0, 0.0) } else { self.abs_pos(rb.parent) };
        let mut anc_fixed = false;
        let mut a = rb.parent;
        while a != NO_BOX {
            anc_fixed |= self.boxes[a as usize].flags & F_FIXED != 0;
            a = self.boxes[a as usize].parent;
        }
        if anc_fixed {
            ox += scroll_x;
            oy += scroll_y;
        }
        let mut best: Option<(i32, u32, BoxId)> = None;
        let mut seq = 0u32;
        self.hit(styles, root, ox, oy, px, py, scroll_x, scroll_y, 0, &mut seq, &mut best, anc_fixed);
        best.map_or(root, |b| b.2)
    }

    #[allow(clippy::too_many_arguments)]
    fn hit(
        &self,
        styles: &StyleStore,
        id: BoxId,
        ox: f32,
        oy: f32,
        px: f32,
        py: f32,
        sx: f32,
        sy: f32,
        z: i32,
        seq: &mut u32,
        best: &mut Option<(i32, u32, BoxId)>,
        in_fixed: bool,
    ) {
        let b = &self.boxes[id as usize];
        let st = styles.style(b.style);
        let mut z = z;
        if b.flags & (F_POSITIONED | F_OUT_OF_FLOW) != 0 {
            z = z.max(st.z_index.unwrap_or(0)).max(if b.flags & F_OUT_OF_FLOW != 0 { 1 } else { 0 });
        }
        let fixed_now = b.flags & F_FIXED != 0 && !in_fixed;
        let (mut x, mut y) = (ox + b.x, oy + b.y);
        if fixed_now {
            x += sx;
            y += sy;
        }
        let has_geom = !matches!(b.kind, BoxKind::Inline | BoxKind::Text | BoxKind::Break);
        let (mut px, mut py) = (px, py);
        if let Some(m) = st.transform_matrix(b.w, b.h) {
            if crate::style::is_translation(&m) {
                x += m[4];
                y += m[5];
            } else if has_geom {
                // look at the point in the box's own, untransformed space
                use crate::draw::{affine_inverse, affine_mul, affine_point};
                let world = affine_mul(&affine_mul(&[1.0, 0.0, 0.0, 1.0, x, y], &m), &[1.0, 0.0, 0.0, 1.0, -x, -y]);
                match affine_inverse(&world) {
                    Some(inv) => (px, py) = affine_point(&inv, px, py),
                    None => return,
                }
            }
        }
        let inside = has_geom && px >= x && px < x + b.w && py >= y && py < y + b.h;
        if has_geom && b.flags & F_CLIP != 0 && !inside {
            return;
        }
        let visible = st.visibility == crate::style::Visibility::Visible && st.pointer_events;
        if inside && visible {
            *seq += 1;
            if best.map_or(true, |(bz, bs, _)| (z, *seq) >= (bz, bs)) {
                *best = Some((z, *seq, id));
            }
        }
        if b.flags & F_IFC != 0 {
            for f in &self.fragments[b.r0 as usize..b.r1 as usize] {
                if f.kind == FragKind::Atomic {
                    continue;
                }
                let (fx, fy) = (x + f.x, y + f.y);
                if px >= fx && px < fx + f.w && py >= fy && py < fy + f.h {
                    let fb = &self.boxes[f.box_id as usize];
                    let fst = styles.style(fb.style);
                    if fst.visibility == crate::style::Visibility::Visible && fst.pointer_events {
                        *seq += 1;
                        if best.map_or(true, |(bz, bs, _)| (z, *seq) >= (bz, bs)) {
                            *best = Some((z, *seq, f.box_id));
                        }
                    }
                }
            }
        }
        let mut c = b.first_child;
        while c != NO_BOX {
            self.hit(styles, c, x, y, px, py, sx, sy, z, seq, best, in_fixed || fixed_now);
            c = self.boxes[c as usize].next;
        }
    }
}
