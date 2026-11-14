//! Scrollable overflow (CSS Overflow 3): the area the viewport and every scroll container can
//! be scrolled over. It is the union of the container's padding box and the border boxes of the
//! descendants whose containing-block chain passes through it, at their final position
//! (relative offsets, transforms), extended only towards the end sides; the container's end
//! padding is added after content that overflows. A box inside a clipping descendant counts
//! for that descendant, not further out; `position: fixed` boxes do not extend the viewport.
//! One pass over the box tree with an explicit stack (any nesting depth).

use super::*;
use crate::draw::{affine_mul, Affine, IDENTITY};

/// Largest scrollable size reported (2^24 px); larger or non-finite results are cut to it / 0.
pub const MAX_SCROLL_SIZE: f32 = 16_777_216.0;

/// Where the boxes of a subtree send their area, and the frame they are measured in.
#[derive(Clone, Copy)]
struct Target {
    /// index into the extents, or `None` (a fixed box: extends nothing)
    idx: Option<usize>,
    /// maps document coordinates (as laid out) into the target's frame
    acc: Affine,
}

#[derive(Clone, Copy)]
struct Ctx {
    flow: Target,
    abs: Target,
    fixed: Target,
}

/// One scrolling area: the box, its padding box (left, top, right, bottom), its end padding
/// (right, bottom), and the furthest right and bottom its content reaches.
struct Ext {
    id: BoxId,
    pad_box: (f32, f32, f32, f32),
    end_pad: (f32, f32),
    reach: (f32, f32),
}

fn map(m: &Affine, x: f32, y: f32) -> (f32, f32) {
    (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
}

fn finite(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, MAX_SCROLL_SIZE)
    } else {
        0.0
    }
}

/// Compute the document's scrollable size (`tree.width` / `tree.height`), the scrollable size
/// of every clipping box (`tree.scroll_sizes`, measured from its padding box), and whether the
/// viewport can be scrolled by the user on each axis (the root's `overflow`, or the body's
/// when the root's is `visible`; build.rs then gives the body's box no clip).
pub(crate) fn compute(tree: &mut LayoutTree, styles: &StyleStore, doc: &Document, vw: f32) {
    let root = tree.root;
    let rst = styles.style(tree.boxes[root as usize].style);
    let mut vo = (rst.overflow_x, rst.overflow_y);
    if rst.overflow_x == Overflow::Visible && rst.overflow_y == Overflow::Visible {
        let mut c = tree.boxes[root as usize].first_child;
        while c != NO_BOX {
            if doc.tag(tree.boxes[c as usize].node) == a::BODY {
                let bst = styles.style(tree.boxes[c as usize].style);
                vo = (bst.overflow_x, bst.overflow_y);
                break;
            }
            c = tree.boxes[c as usize].next;
        }
    }
    let user = |o: Overflow| !matches!(o, Overflow::Hidden | Overflow::Clip);
    let viewport = Target { idx: Some(0), acc: IDENTITY };
    let mut ext = vec![Ext { id: root, pad_box: (0.0, 0.0, vw, 0.0), end_pad: (0.0, 0.0), reach: (vw, 0.0) }];

    // (box, parent's document position, what it inherits, whether its parent is flex/grid)
    let mut stack: Vec<(BoxId, f32, f32, Ctx, bool)> = vec![(root, 0.0, 0.0, Ctx { flow: viewport, abs: viewport, fixed: Target { idx: None, acc: IDENTITY } }, false)];
    while let Some((id, px, py, ctx, in_flex)) = stack.pop() {
        let b = &tree.boxes[id as usize];
        let (x, y) = (px + b.x, py + b.y);
        let st = styles.style(b.style);
        let boxlike = !matches!(b.kind, BoxKind::Inline | BoxKind::Text | BoxKind::Break);
        let own = match st.position {
            Position::Absolute if boxlike => ctx.abs,
            Position::Fixed if boxlike => ctx.fixed,
            _ => ctx.flow,
        };
        // this box's own transform, in document coordinates
        let local = if boxlike { st.transform_matrix(b.w, b.h) } else { None };
        let with_local = |acc: Affine| match &local {
            Some(m) => affine_mul(&acc, &affine_mul(&[1.0, 0.0, 0.0, 1.0, x, y], &affine_mul(m, &[1.0, 0.0, 0.0, 1.0, -x, -y]))),
            None => acc,
        };
        let acc = with_local(own.acc);
        if boxlike && st.display != Display::None && (b.w > 0.0 || b.h > 0.0) {
            if let Some(t) = own.idx {
                // an in-flow box's end margin counts in the document's own flow and for flex and
                // grid items, not inside an ordinary block scroll container
                let mb = if !st.is_out_of_flow() && (t == 0 || in_flex) { b.margin[2].max(0.0) } else { 0.0 };
                let (mut ex, mut ey) = (f32::MIN, f32::MIN);
                for (cx, cy) in [(x, y), (x + b.w, y), (x, y + b.h + mb), (x + b.w, y + b.h + mb)] {
                    let (u, v) = map(&acc, cx, cy);
                    ex = ex.max(u);
                    ey = ey.max(v);
                }
                let e = &mut ext[t];
                e.reach.0 = e.reach.0.max(ex);
                e.reach.1 = e.reach.1.max(ey);
            }
        }
        // what the children inherit
        let mut flow = Target { idx: own.idx, acc };
        if boxlike && b.flags & F_CLIP != 0 && id != root {
            let bw = st.border_width;
            let pad_box = (x + bw[3], y + bw[0], x + b.w - bw[1], y + b.h - bw[2]);
            ext.push(Ext { id, pad_box, end_pad: (b.pad[1], b.pad[2]), reach: (f32::MIN, f32::MIN) });
            flow = Target { idx: Some(ext.len() - 1), acc: IDENTITY };
        }
        let positioned = boxlike && b.flags & F_POSITIONED != 0;
        let abs = if positioned { flow } else { Target { idx: ctx.abs.idx, acc: with_local(ctx.abs.acc) } };
        let fixed = if boxlike && local.is_some() { flow } else { Target { idx: ctx.fixed.idx, acc: with_local(ctx.fixed.acc) } };
        let next = Ctx { flow, abs, fixed };
        let flexy = matches!(b.kind, BoxKind::Flex | BoxKind::Grid);
        let mut c = b.first_child;
        while c != NO_BOX {
            stack.push((c, x, y, next, flexy));
            c = tree.boxes[c as usize].next;
        }
    }

    // the viewport: what it reaches (no padding of its own); boxes: padding box, and content
    // that overflows it plus the end padding
    tree.width = finite(ext[0].reach.0);
    tree.height = finite(ext[0].reach.1);
    tree.scroll_sizes = ext[1..]
        .iter()
        .map(|e| {
            let (l, t, r, bt) = e.pad_box;
            let right = if e.reach.0 > f32::MIN { r.max(e.reach.0 + e.end_pad.0) } else { r };
            let bottom = if e.reach.1 > f32::MIN { bt.max(e.reach.1 + e.end_pad.1) } else { bt };
            (e.id, (finite(right - l), finite(bottom - t)))
        })
        .collect();
    tree.user_scroll = (user(vo.0), user(vo.1));
}
