//! Painting order (CSS 2.2 appendix E): stacking contexts, their layers, the phases of normal
//! flow, and the top layer. Everything painted is also recorded for hit testing, in the same
//! order.

use super::*;

impl<'a> Painter<'a> {
    // ───────────── clips and transforms ─────────────

    fn env_push(&mut self, e: Env) {
        let parent = self.env_ids.last().copied().unwrap_or(NO_ENV);
        self.env_ids.push(self.env_tree.len() as u32);
        self.env_tree.push((parent, e));
        self.clips.push(e);
        // inside a frame it reaches a phase list when that phase draws (`slot`)
        if self.frames.is_empty() {
            Self::write_push(&mut self.list.items, e);
        }
    }

    fn env_pop(&mut self) {
        let Some(id) = self.env_ids.pop() else { return };
        let Some(e) = self.clips.pop() else { return };
        let Some(f) = self.frames.last_mut() else {
            Self::write_pop(&mut self.list.items, e);
            return;
        };
        for k in 0..3 {
            if f.open[k].last() == Some(&id) {
                f.open[k].pop();
                let list = if k == f.cur { &mut self.list.items } else { &mut f.slots[k].0 };
                Self::write_pop(list, e);
            }
        }
    }

    fn write_push(list: &mut Vec<Item>, e: Env) {
        list.push(match e {
            Env::Clip(rect, radii) => Item::PushClip { rect, radii },
            Env::Xf(m) => Item::PushTransform { m },
        });
    }

    fn write_pop(list: &mut Vec<Item>, e: Env) {
        list.push(match e {
            Env::Clip(..) => Item::PopClip,
            Env::Xf(_) => Item::PopTransform,
        });
    }

    pub(super) fn push_clip(&mut self, rect: Rect, radii: Radii) {
        self.env_push(Env::Clip(rect, radii));
    }

    pub(super) fn pop_clip(&mut self) {
        self.env_pop();
    }

    fn cur_env(&self) -> u32 {
        self.env_ids.last().copied().unwrap_or(NO_ENV)
    }

    /// The clips and transforms of env node `node`, outermost first, with their node ids.
    fn env_chain(&self, node: u32) -> (Vec<Env>, Vec<u32>) {
        let mut ids = Vec::new();
        let mut n = node;
        while n != NO_ENV {
            ids.push(n);
            n = self.env_tree[n as usize].0;
        }
        ids.reverse();
        (ids.iter().map(|&i| self.env_tree[i as usize].1).collect(), ids)
    }

    fn replay(&mut self, env: &[Env]) {
        for e in env {
            match e {
                Env::Clip(r, rad) => self.list.push_clip(*r, *rad),
                Env::Xf(m) => self.list.push_transform(*m),
            }
        }
    }

    fn unwind(&mut self, env: &[Env]) {
        for e in env.iter().rev() {
            match e {
                Env::Clip(..) => self.list.pop_clip(),
                Env::Xf(_) => self.list.pop_transform(),
            }
        }
    }

    // ───────────── phases ─────────────

    /// Write to phase `k` of the open frame from now on, with the clips and transforms open
    /// now opened in it.
    pub(super) fn slot(&mut self, k: usize) {
        let Some(f) = self.frames.last_mut() else { return };
        if f.cur != k {
            let cur = f.cur;
            std::mem::swap(&mut self.list.items, &mut f.slots[cur].0);
            std::mem::swap(&mut self.hits, &mut f.slots[cur].1);
            std::mem::swap(&mut self.list.items, &mut f.slots[k].0);
            std::mem::swap(&mut self.hits, &mut f.slots[k].1);
            f.cur = k;
        }
        let have = f.base + f.open[k].len();
        for i in have..self.env_ids.len() {
            let id = self.env_ids[i];
            f.open[k].push(id);
            Self::write_push(&mut self.list.items, self.env_tree[id as usize].1);
        }
    }

    fn open_frame(&mut self) {
        let saved = (std::mem::take(&mut self.list.items), std::mem::take(&mut self.hits));
        self.frames.push(Frame { slots: Default::default(), cur: BG, base: self.env_ids.len(), open: Default::default(), saved });
    }

    /// Close the frame and return its phases joined in order.
    fn close_frame(&mut self) -> (Vec<Item>, Vec<HitEntry>) {
        let Some(mut f) = self.frames.pop() else { return (Vec::new(), Vec::new()) };
        let cur = f.cur;
        std::mem::swap(&mut self.list.items, &mut f.slots[cur].0);
        std::mem::swap(&mut self.hits, &mut f.slots[cur].1);
        self.list.items = f.saved.0;
        self.hits = f.saved.1;
        let [(mut items, mut hits), (fi, fh), (ii, ih)] = f.slots;
        items.extend(fi);
        items.extend(ii);
        hits.extend(fh);
        hits.extend(ih);
        (items, hits)
    }

    /// Note a painted box for hit testing. Past `MAX_HIT_ENTRIES` nothing more is noted, and a
    /// point over a box painted later hits the top-most box noted before it.
    pub(super) fn record_hit(&mut self, id: BoxId, rect: Rect) {
        if self.recorded >= MAX_HIT_ENTRIES {
            return;
        }
        self.recorded += 1;
        self.hits.push(HitEntry { id, rect, env: self.cur_env(), fixed: self.in_fixed });
    }

    // ───────────── stacking contexts ─────────────

    /// Paint one layered box with its normal flow and return the boxes it deferred (for a
    /// stacking context, without its negative layer, which is painted here) and where late
    /// negative contexts go. Precondition: no clip is open in the list.
    fn paint_item(&mut self, d: &Deferred, ctx: bool) -> (Vec<Deferred>, Option<NegMark>) {
        let start = self.list.items.len();
        if d.fixed {
            self.list.push(Item::PushFixed);
        }
        let (env, ids) = self.env_chain(d.env);
        self.replay(&env);
        self.clips = env;
        self.env_ids = ids;
        // (FIXES) an absolutely positioned descendant keeps its containing block's clips, as
        // they were where this box was deferred (a positioned box makes itself the containing
        // block in `paint_box_at`); not every clip this box sits in
        let saved_cb = std::mem::replace(&mut self.cb_clip_len, d.cb.min(self.clips.len()));
        let saved_fixed = std::mem::replace(&mut self.in_fixed, d.fixed);
        let saved_deferred = std::mem::take(&mut self.deferred);
        let saved_root = std::mem::replace(&mut self.item_root, d.id);
        let saved_ctx = std::mem::replace(&mut self.item_ctx, ctx);
        let saved_mark = self.root_mark.take();

        self.paint_box(d.id, d.ox, d.oy, d.alpha);

        let mut mark = std::mem::replace(&mut self.root_mark, saved_mark);
        self.item_root = saved_root;
        self.item_ctx = saved_ctx;
        let found = std::mem::replace(&mut self.deferred, saved_deferred);
        let env = std::mem::take(&mut self.clips);
        self.env_ids.clear();
        self.unwind(&env);
        if d.fixed {
            self.list.push(Item::PopFixed);
        }
        self.cb_clip_len = saved_cb;
        self.in_fixed = saved_fixed;
        // An invisible box (`opacity: 0`) draws nothing but still takes the pointer: its hit
        // entries stay, its items go.
        let own = self.styles.style(self.tree.boxes[d.id as usize].style).opacity;
        if d.alpha * own <= 0.003 {
            self.list.items.truncate(start);
            mark = None;
        }
        (found, mark)
    }

    /// Paint `d` as a stacking context: its background, the negative `z-index` contexts (most
    /// negative first), its normal flow (block backgrounds, floats, inline content), then the
    /// positioned layer (`z-index: auto`/`0` in tree order) and the positive `z-index` contexts
    /// (smallest first, tree order in a tie).
    pub(super) fn paint_context(&mut self, d: Deferred) {
        if self.depth > MAX_PAINT_DEPTH {
            return;
        }
        self.depth += 1;
        let (found, mark) = self.paint_item(&d, true);
        let (mut neg, mut pos) = (Vec::new(), Vec::new());
        self.paint_layer(found, &mut neg, &mut pos);
        pos.sort_by_key(|x| x.z);
        for c in pos {
            self.paint_context(c);
        }
        if !neg.is_empty() {
            // negative contexts inside `z-index: auto` boxes, found after the flow was painted:
            // painted on a side list and put in place with one splice
            neg.sort_by_key(|x| x.z);
            match mark {
                Some(mark) => {
                    let items = std::mem::take(&mut self.list.items);
                    let hits = std::mem::take(&mut self.hits);
                    self.negatives(neg, &mark.env, mark.fixed);
                    let side = std::mem::replace(&mut self.list.items, items);
                    let side_hits = std::mem::replace(&mut self.hits, hits);
                    let at = mark.at.min(self.list.items.len());
                    let hat = mark.hits_at.min(self.hits.len());
                    self.list.items.splice(at..at, side);
                    self.hits.splice(hat..hat, side_hits);
                }
                None => {
                    for c in neg {
                        self.paint_context(c);
                    }
                }
            }
        }
        self.depth -= 1;
    }

    /// Paint negative contexts where `env` (and `fixed`) is open in the list.
    fn negatives(&mut self, neg: Vec<Deferred>, env: &[Env], fixed: bool) {
        self.unwind(env);
        if fixed {
            self.list.push(Item::PopFixed);
        }
        let clips = std::mem::take(&mut self.clips);
        let ids = std::mem::take(&mut self.env_ids);
        let saved_fixed = self.in_fixed;
        for c in neg {
            self.paint_context(c);
        }
        self.clips = clips;
        self.env_ids = ids;
        self.in_fixed = saved_fixed;
        if fixed {
            self.list.push(Item::PushFixed);
        }
        self.replay(env);
    }

    /// The normal flow of the item root is done (in `flow`): for a stacking context, paint the
    /// negative contexts found so far first, then add the flow.
    fn root_done(&mut self, flow: (Vec<Item>, Vec<HitEntry>)) {
        if self.item_ctx {
            let found = std::mem::take(&mut self.deferred);
            let (mut neg, rest): (Vec<Deferred>, Vec<Deferred>) = found.into_iter().partition(|d| d.z < 0);
            self.deferred = rest;
            if !neg.is_empty() {
                neg.sort_by_key(|x| x.z);
                let env = self.clips.clone();
                self.negatives(neg, &env, self.in_fixed);
            }
            self.root_mark = Some(NegMark { at: self.list.items.len(), hits_at: self.hits.len(), env: self.clips.clone(), fixed: self.in_fixed });
        }
        self.list.items.extend(flow.0);
        self.hits.extend(flow.1);
    }

    /// The `z-index: auto`/`0` layer, in tree order. A positioned box that is not a stacking
    /// context is followed at once by its own positioned descendants (which are in tree order
    /// before its later siblings); negative and positive contexts are collected for the caller.
    fn paint_layer(&mut self, found: Vec<Deferred>, neg: &mut Vec<Deferred>, pos: &mut Vec<Deferred>) {
        for d in found {
            if d.z < 0 {
                neg.push(d);
            } else if d.z > 0 {
                pos.push(d);
            } else if d.sc {
                self.paint_context(d);
            } else if self.depth <= MAX_PAINT_DEPTH {
                self.depth += 1;
                let (inner, _) = self.paint_item(&d, false);
                self.paint_layer(inner, neg, pos);
                self.depth -= 1;
            }
        }
    }

    /// The layer a box is painted in, if it is not painted in normal flow order:
    /// `(z, creates a stacking context)`.
    fn layer_of(&self, child: BoxId) -> Option<(i32, bool)> {
        let b = &self.tree.boxes[child as usize];
        if matches!(b.kind, BoxKind::Inline | BoxKind::Text | BoxKind::Break | BoxKind::Marker) {
            return None;
        }
        let st = self.styles.style(b.style);
        let positioned = st.position != Position::Static;
        // `z-index` also applies to flex and grid items
        let item = b.parent != NO_BOX && matches!(self.tree.boxes[b.parent as usize].kind, BoxKind::Flex | BoxKind::Grid);
        if positioned || item {
            if let Some(z) = st.z_index {
                return Some((z, true));
            }
        }
        let sc = matches!(st.position, Position::Fixed | Position::Sticky) || st.opacity < 1.0 || st.has_transform() || st.stacking != 0;
        if sc {
            Some((0, true))
        } else if positioned || b.flags & F_POSITIONED != 0 {
            Some((0, false))
        } else {
            None
        }
    }

    /// Paint a child box now (in its phase), or queue it for a stacking context's layers.
    pub(super) fn paint_child(&mut self, child: BoxId, x: f32, y: f32, alpha: f32) {
        let b = &self.tree.boxes[child as usize];
        // a box in the top layer is painted after the whole document
        if !self.top_set.is_empty() && b.flags & (F_ANON | F_BEFORE | F_AFTER) == 0 && self.top_set.contains(&b.node) {
            return;
        }
        if let Some((z, sc)) = self.layer_of(child) {
            let fixed = b.flags & F_FIXED != 0 || self.in_fixed;
            let env = if b.flags & F_FIXED != 0 {
                NO_ENV
            } else if b.flags & F_OUT_OF_FLOW != 0 {
                let n = self.cb_clip_len.min(self.env_ids.len());
                if n == 0 {
                    NO_ENV
                } else {
                    self.env_ids[n - 1]
                }
            } else {
                self.cur_env()
            };
            // (FIXES) the containing block's clips as they are here
            let cb = if b.flags & F_FIXED != 0 { 0 } else { self.cb_clip_len };
            self.deferred.push(Deferred { id: child, ox: x, oy: y, alpha, z, env, fixed, sc, cb });
            return;
        }
        let atomic = !matches!(b.kind, BoxKind::Inline | BoxKind::Text | BoxKind::Break | BoxKind::Marker);
        if atomic && b.flags & F_FLOAT != 0 {
            self.paint_atomic(child, x, y, alpha, FLOATS);
        } else if atomic && b.flags & F_INLINE_LEVEL != 0 {
            self.paint_atomic(child, x, y, alpha, INLINE);
        } else {
            self.paint_box(child, x, y, alpha);
        }
    }

    /// A float or an inline-block: painted whole, as if it were a stacking context (its
    /// positioned descendants still belong to the enclosing one), in phase `phase`.
    fn paint_atomic(&mut self, child: BoxId, x: f32, y: f32, alpha: f32, phase: usize) {
        self.slot(phase);
        self.open_frame();
        self.paint_box(child, x, y, alpha);
        let (items, hits) = self.close_frame();
        self.list.items.extend(items);
        self.hits.extend(hits);
    }

    /// The top layer, over the whole document: each modal dialog in the order it was shown,
    /// each over its `::backdrop`, placed against the viewport whatever its ancestors are
    /// (their transforms, clips and opacity do not apply).
    pub(super) fn top_layer(&mut self, vw: f32, vh: f32) {
        let doc = self.doc;
        let tree = self.tree;
        for &node in &doc.top_layer {
            if !doc.is_valid(node) || doc.attr(node, a::OPEN).is_none() || !doc.is_connected(node) {
                continue;
            }
            let id = tree.box_for_node(node);
            if id == NO_BOX {
                continue;
            }
            let parent = tree.boxes[id as usize].parent;
            let (ox, oy) = if parent == NO_BOX { (0.0, 0.0) } else { tree.abs_pos(parent) };
            let mut fixed = false;
            let mut p = id;
            while p != NO_BOX {
                fixed |= tree.boxes[p as usize].flags & F_FIXED != 0;
                p = tree.boxes[p as usize].parent;
            }
            if !self.record_only {
                self.list.push(Item::PushFixed);
                self.backdrop(id, vw, vh);
                self.list.push(Item::PopFixed);
            }
            let start = self.hits.len();
            self.paint_context(Deferred { id, ox, oy, alpha: 1.0, z: 0, env: NO_ENV, fixed, sc: true, cb: 0 });
            self.modal = Some((start, self.hits.len(), id));
        }
    }

    pub(super) fn paint_box(&mut self, id: BoxId, ox: f32, oy: f32, alpha: f32) {
        if self.depth > MAX_PAINT_DEPTH {
            return;
        }
        self.depth += 1;
        self.paint_box_at(id, ox, oy, alpha);
        self.depth -= 1;
    }

    fn paint_box_at(&mut self, id: BoxId, ox: f32, oy: f32, alpha: f32) {
        let tree = self.tree;
        let b = &tree.boxes[id as usize];
        let st = self.styles.rc(b.style);
        // painted even when invisible (`opacity: 0` still takes the pointer); `paint_item`
        // drops the items of an invisible stacking context
        let alpha = alpha * st.opacity;
        let (mut x, mut y) = (ox + b.x, oy + b.y);
        let mut xf = false;
        if let Some(m) = st.transform_matrix(b.w, b.h) {
            if is_translation(&m) {
                x += m[4];
                y += m[5];
            } else if !matches!(b.kind, BoxKind::Marker | BoxKind::Inline | BoxKind::Text | BoxKind::Break) {
                if m[0] * m[3] - m[1] * m[2] == 0.0 {
                    return; // collapsed to nothing (`scale(0)`)
                }
                // the matrix is about the box's own corner; the list wants document coordinates
                let world = affine_mul(&affine_mul(&[1.0, 0.0, 0.0, 1.0, x, y], &m), &[1.0, 0.0, 0.0, 1.0, -x, -y]);
                self.env_push(Env::Xf(world));
                xf = true;
            }
        }
        let visible = st.visibility == Visibility::Visible;
        match b.kind {
            BoxKind::Marker => {
                self.slot(INLINE);
                self.record_hit(id, Rect::new(x, y, b.w, b.h));
                if visible && b.r1 > b.r0 && !self.record_only {
                    self.list.glyphs(x, y + b.baseline, b.w, st.font_size, rgba(st.color, alpha), (b.r0, b.r1));
                }
                return;
            }
            BoxKind::Inline | BoxKind::Text | BoxKind::Break => {
                let mut c = b.first_child;
                while c != NO_BOX {
                    self.paint_child(c, x, y, alpha);
                    c = tree.boxes[c as usize].next;
                }
                return;
            }
            _ => {}
        }
        let rect = Rect::new(x, y, b.w, b.h);
        self.slot(BG);
        self.record_hit(id, rect);
        if visible && !self.record_only {
            self.decorations(id, &st, rect, alpha);
            if b.kind == BoxKind::Replaced {
                self.slot(INLINE);
                self.replaced(id, &st, rect, alpha);
            }
        }
        // the item's own background is down; its normal flow is painted in phases
        let root = id == self.item_root;
        if root {
            self.open_frame();
        }
        let clip = b.flags & F_CLIP != 0;
        if clip {
            let bw = &st.border_width;
            let inner = Rect::new(x + bw[3], y + bw[0], (b.w - bw[1] - bw[3]).max(0.0), (b.h - bw[0] - bw[2]).max(0.0));
            let rr = inner_radii(radii_of(&st, b.w, b.h), bw);
            self.push_clip(inner, rr);
        }
        // a scrolled scroll container draws its content shifted inside its clip (the hit
        // record follows the same transform)
        let scrolled = if clip { tree.inner_scroll.get(&id).copied() } else { None };
        let shifted = matches!(scrolled, Some((sx, sy, _)) if sx != 0.0 || sy != 0.0);
        if let (true, Some((sx, sy, _))) = (shifted, scrolled) {
            self.env_push(Env::Xf([1.0, 0.0, 0.0, 1.0, -sx, -sy]));
        }
        let saved_cb = self.cb_clip_len;
        if b.flags & (F_POSITIONED | F_OUT_OF_FLOW) != 0 {
            self.cb_clip_len = self.clips.len();
        }
        if b.flags & F_IFC != 0 {
            self.fragments(id, x, y, alpha);
            self.out_of_flow_in_inline(id, x, y, alpha);
        } else {
            let mut c = b.first_child;
            while c != NO_BOX {
                self.paint_child(c, x, y, alpha);
                c = tree.boxes[c as usize].next;
            }
        }
        self.cb_clip_len = saved_cb;
        if shifted {
            self.env_pop();
        }
        if let Some((sx, sy, bars)) = scrolled.filter(|s| s.2 != 0 && !self.record_only) {
            self.scrollbars(id, &st, Rect::new(x, y, b.w, b.h), (sx, sy), bars);
        }
        if clip {
            self.pop_clip();
        }
        if root {
            let flow = self.close_frame();
            self.root_done(flow);
        }
        if xf {
            self.env_pop();
        }
    }
}

/// Build only the hit record of the current layout: the same traversal as `paint`, drawing
/// nothing (no text is shaped, no image or field is drawn).
pub fn record_hits(tree: &LayoutTree, input: PaintInput) -> HitList {
    if tree.root == NO_BOX {
        return HitList::default();
    }
    let (vw, vh) = (input.viewport_w, input.viewport_h);
    let mut p = Painter::new(tree, input, Vec::new(), NO_BOX, true);
    p.paint_context(Deferred { id: tree.root, ox: 0.0, oy: 0.0, alpha: 1.0, z: 0, env: NO_ENV, fixed: false, sc: true, cb: 0 });
    p.top_layer(vw, vh);
    let Painter { hits, env_tree, modal, .. } = p;
    HitList::new(hits, env_tree, modal)
}
