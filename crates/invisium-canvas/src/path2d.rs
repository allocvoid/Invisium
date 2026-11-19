//! `Path2D` objects that belong to no context (API addition for scripts, which make paths
//! before, and independently of, any canvas), and the context entry point that uses one.
//!
//! A `Path2d` stores its points in its own (user) coordinates; the transform of the context it
//! is used with applies when it is filled, stroked, clipped or hit-tested.

use crate::ctx::build;
use crate::geom::M;
use crate::path::{Path, MAX_SEGS, SEG_BYTES};
use crate::tables::{ELLIPSE, PATH2D_OFFSET};
use crate::{svgpath, Arg, Canvas2d, Fonts, Kind, Ret};

/// A path made by script, held outside any context.
#[derive(Clone, Debug, Default)]
pub struct Path2d(Path);

/// The handle under which a `Path2d` is lent to a context for one call.
const LENT: u32 = u32::MAX;

impl Path2d {
    /// Bytes one stored segment counts for (see [`Path2d::bytes`]).
    pub const SEG_BYTES: usize = SEG_BYTES;
    /// An empty path.
    pub fn new() -> Path2d {
        Path2d(Path::new())
    }
    /// A path from SVG path data, keeping what parsed before the first error. At most `limit`
    /// segments are stored (and allocated).
    pub fn from_svg(d: &str, limit: usize) -> Path2d {
        let mut p = svgpath::parse(d, limit.min(MAX_SEGS));
        p.limit = MAX_SEGS;
        Path2d(p)
    }
    /// Segments stored.
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.len() == 0
    }
    /// Bytes the stored segments hold (allocated capacity).
    pub fn bytes(&self) -> usize {
        self.0.segs.capacity() * SEG_BYTES
    }
    /// One building method, `op` from [`crate::object_methods`]`(Kind::Path)` (`moveTo` ...
    /// `ellipse`; not the constructor nor `addPath`), with its arguments (without the path
    /// itself). Calls with a non-finite argument are ignored; the segment storage never grows
    /// past `limit` segments (further segments are dropped).
    pub fn call(&mut self, op: u16, args: &[Arg], limit: usize) -> Ret {
        if op <= PATH2D_OFFSET || op > PATH2D_OFFSET + ELLIPSE {
            return Ret::Undefined;
        }
        self.0.limit = limit.min(MAX_SEGS);
        let r = build(&mut self.0, &M::ID, Some(M::ID), op - PATH2D_OFFSET, args);
        self.0.limit = MAX_SEGS;
        r
    }
    /// `addPath(src, m)`: `src` mapped through `m` (`[a, b, c, d, e, f]`) appended; ignored
    /// when a number of `m` is not finite. Storage never grows past `limit` segments.
    pub fn add_path(&mut self, src: &Path2d, m: [f64; 6], limit: usize) {
        if !m.iter().all(|v| v.is_finite()) {
            return;
        }
        self.0.limit = limit.min(MAX_SEGS);
        self.0.add_path(&src.0, &M(m));
        self.0.limit = MAX_SEGS;
    }
}

impl Canvas2d {
    /// Run `op` (`fill`, `stroke`, `clip`, `isPointInPath`, `isPointInStroke`) whose path
    /// argument is `path`: in `args` that argument must be `Arg::Object(Kind::Path, u32::MAX)`.
    /// The path is lent to the context for this one call (nothing is copied or kept).
    pub fn call_with_path(&mut self, fonts: &mut dyn Fonts, op: u16, args: &[Arg], path: &mut Path2d) -> Ret {
        let lent = std::mem::take(&mut path.0);
        let before = self.objs.paths.insert(LENT, lent);
        let r = self.call(fonts, op, args);
        if let Some(p) = self.objs.paths.remove(&LENT) {
            path.0 = p;
        }
        if let Some(b) = before {
            self.objs.paths.insert(LENT, b);
        }
        r
    }
    /// The bitmap becomes transparent black; the drawing state is kept
    /// (`OffscreenCanvas.transferToImageBitmap`).
    pub fn clear_bitmap(&mut self) {
        self.bmp.px.iter_mut().for_each(|p| *p = 0);
        self.dirty = true;
    }
}

/// The `Arg` that stands for a lent [`Path2d`] in [`Canvas2d::call_with_path`].
pub const LENT_PATH: Arg<'static> = Arg::Object(Kind::Path, LENT);
