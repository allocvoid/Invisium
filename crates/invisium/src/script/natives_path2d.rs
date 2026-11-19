//! `Path2D`: paths a script builds without any canvas.
//!
//! The paths live in the script host (`HostState::canvas_extra`), not in a document or a
//! context, so a worker can have them too; the script object carries only an id (`_path`),
//! and gives the path back on collection (a `FinalizationRegistry`). A context method that
//! takes a path borrows it for the one call (`Canvas2d::call_with_path`).
//!
//! Bounds: one path holds at most [`MAX_PATH_SEGS`] segments, and all paths of one script host
//! hold at most [`PATH_BUDGET`] bytes (segment storage, plus [`PATH_OBJ_BYTES`] per path). A
//! call that could go past either throws `RangeError` and changes nothing, so a page building
//! paths in a loop gets an error instead of exhausting memory.

use super::super::natives::{arg, def, err, Cx, NRes, Native};
use invisium_canvas::{self as c2d, Path2d};
use invisium_js::{Runtime, Value};
use std::collections::HashMap;
use std::rc::Rc;

/// Most segments one path holds.
pub(crate) const MAX_PATH_SEGS: usize = 1_000_000;
/// Most bytes all paths of one script host hold.
pub(crate) const PATH_BUDGET: usize = 128 << 20;
/// Bytes counted for each path besides its segments.
pub(crate) const PATH_OBJ_BYTES: usize = 64;
/// Most segments one building call adds (`roundRect` adds the most, about 20).
const CALL_SEGS: usize = 64;
/// Most items read from a radii list (`roundRect` takes 1 to 4; more is a `RangeError`).
const MAX_LIST: u32 = 8;

#[derive(Default)]
pub(crate) struct Paths {
    map: HashMap<u32, Path2d>,
    next: u32,
    /// Bytes counted against `PATH_BUDGET`.
    bytes: usize,
}

impl Paths {
    /// The path `id`, taken out to be lent to a context (give it back with [`Paths::put_back`]).
    pub(crate) fn lend(&mut self, id: u32) -> Option<Path2d> {
        self.map.remove(&id)
    }
    pub(crate) fn put_back(&mut self, id: u32, p: Path2d) {
        self.map.insert(id, p);
    }
    /// Bytes counted (for tests).
    #[cfg(test)]
    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }
    /// Segments that path `id` can still grow to: its own cap and what the budget leaves.
    fn room_segs(&self, p: &Path2d) -> usize {
        let free = PATH_BUDGET.saturating_sub(self.bytes);
        (p.bytes() / Path2d::SEG_BYTES + free / Path2d::SEG_BYTES).min(MAX_PATH_SEGS)
    }
    fn add(&mut self, p: Path2d) -> u32 {
        self.bytes += p.bytes() + PATH_OBJ_BYTES;
        loop {
            self.next = self.next.wrapping_add(1).max(1);
            if !self.map.contains_key(&self.next) {
                break;
            }
        }
        self.map.insert(self.next, p);
        self.next
    }
}

fn too_big(rt: &mut Runtime) -> invisium_js::Thrown {
    err(rt, "RangeError", "Path2D: too many path segments")
}

fn path_id(rt: &mut Runtime, v: Value) -> Option<u32> {
    let n = rt.to_number(v);
    (n.fract() == 0.0 && n >= 1.0 && n <= u32::MAX as f64).then_some(n as u32)
}

/// `pathNew(kind, value)` → id: kind 0 an empty path, 1 a copy of path `value`, 2 a path from
/// the SVG path data `value`.
fn n_path_new(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let kind = rt.to_number(arg(args, 0)) as u8;
    let text = if kind == 2 { Some(rt.to_string_lossy(arg(args, 1))) } else { None };
    let src = if kind == 1 { path_id(rt, arg(args, 1)) } else { None };
    let mut st = cx.st.borrow_mut();
    let paths = &mut st.canvas_extra.paths;
    let free = PATH_BUDGET.saturating_sub(paths.bytes);
    if free < PATH_OBJ_BYTES {
        drop(st);
        return Err(too_big(rt));
    }
    let limit = ((free - PATH_OBJ_BYTES) / Path2d::SEG_BYTES).min(MAX_PATH_SEGS);
    let p = match (kind, src, text) {
        (1, Some(id), _) => match paths.map.get(&id) {
            Some(s) if s.len() > limit => {
                drop(st);
                return Err(too_big(rt));
            }
            Some(s) => s.clone(),
            None => Path2d::new(),
        },
        (2, _, Some(d)) => {
            let p = Path2d::from_svg(&d, limit);
            if p.len() >= limit {
                drop(st);
                return Err(too_big(rt));
            }
            p
        }
        _ => Path2d::new(),
    };
    let id = paths.add(p);
    Ok(Value::Number(id as f64))
}

/// One argument of a building method: a number (`undefined` stays undefined so optional
/// arguments keep their defaults), or a list of numbers (`roundRect` radii).
fn take_arg(rt: &mut Runtime, v: Value) -> PathArg {
    match v {
        Value::Undefined => PathArg::Undef,
        Value::Object(_) => {
            if let Ok(Value::Number(len)) = rt.get(v, "length") {
                let n = (len.max(0.0) as u32).min(MAX_LIST);
                let mut out = Vec::with_capacity(n as usize);
                for i in 0..n {
                    let item = rt.get_index(v, i).unwrap_or(Value::Undefined);
                    out.push(rt.to_number(item));
                }
                return PathArg::Nums(out);
            }
            PathArg::Num(rt.to_number(v))
        }
        _ => PathArg::Num(rt.to_number(v)),
    }
}

enum PathArg {
    Undef,
    Num(f64),
    Nums(Vec<f64>),
}

/// `pathCall(id, op, args)`: one building method (`moveTo` ... `ellipse`).
fn n_path_call(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let Some(id) = path_id(rt, arg(args, 0)) else { return Ok(Value::Undefined) };
    let op = rt.to_number(arg(args, 1)) as u16;
    let list = arg(args, 2);
    let len_v = rt.get(list, "length").unwrap_or(Value::Undefined);
    let len = (rt.to_number(len_v).max(0.0) as u32).min(8);
    let mut owned = Vec::with_capacity(len as usize);
    for i in 0..len {
        let v = rt.get_index(list, i).unwrap_or(Value::Undefined);
        owned.push(take_arg(rt, v));
    }
    let c_args: Vec<c2d::Arg> = owned
        .iter()
        .map(|a| match a {
            PathArg::Undef => c2d::Arg::Undefined,
            PathArg::Num(n) => c2d::Arg::Num(*n),
            PathArg::Nums(v) => c2d::Arg::Nums(v),
        })
        .collect();
    let mut st = cx.st.borrow_mut();
    let paths = &mut st.canvas_extra.paths;
    let Some(mut p) = paths.map.remove(&id) else { return Ok(Value::Undefined) };
    let room = paths.room_segs(&p);
    if p.len() + CALL_SEGS > room {
        paths.map.insert(id, p);
        drop(st);
        return Err(too_big(rt));
    }
    let before = p.bytes();
    let r = p.call(op, &c_args, room);
    paths.bytes = (paths.bytes + p.bytes()).saturating_sub(before);
    paths.map.insert(id, p);
    drop(st);
    match r {
        c2d::Ret::Throw(name, msg) if name == "RangeError" || name == "TypeError" => Err(err(rt, name, &msg)),
        c2d::Ret::Throw(name, msg) => Err(super::dom_error(rt, cx, name, &msg)),
        _ => Ok(Value::Undefined),
    }
}

/// `pathAddPath(dst, src, a, b, c, d, e, f)`: `addPath` with the transform already checked
/// by the script side (a non-finite one adds nothing).
fn n_path_add_path(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let (Some(dst), Some(src)) = (path_id(rt, arg(args, 0)), path_id(rt, arg(args, 1))) else { return Ok(Value::Undefined) };
    let mut m = [0.0; 6];
    for (i, v) in m.iter_mut().enumerate() {
        *v = rt.to_number(arg(args, 2 + i));
    }
    let mut st = cx.st.borrow_mut();
    let paths = &mut st.canvas_extra.paths;
    let Some(other) = paths.map.get(&src).cloned() else { return Ok(Value::Undefined) };
    let Some(mut p) = paths.map.remove(&dst) else { return Ok(Value::Undefined) };
    let room = paths.room_segs(&p);
    if p.len() + other.len() > room {
        paths.map.insert(dst, p);
        drop(st);
        return Err(too_big(rt));
    }
    let before = p.bytes();
    p.add_path(&other, m, room);
    paths.bytes = (paths.bytes + p.bytes()).saturating_sub(before);
    paths.map.insert(dst, p);
    Ok(Value::Undefined)
}

/// `pathRelease(id)`: the path object was collected.
fn n_path_release(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    if let Some(id) = path_id(rt, arg(args, 0)) {
        let mut st = cx.st.borrow_mut();
        let paths = &mut st.canvas_extra.paths;
        if let Some(p) = paths.map.remove(&id) {
            paths.bytes = paths.bytes.saturating_sub(p.bytes() + PATH_OBJ_BYTES);
            if paths.map.capacity() > 64 && paths.map.len() * 4 < paths.map.capacity() {
                paths.map.shrink_to(paths.map.len() * 2);
            }
        }
    }
    Ok(Value::Undefined)
}

/// `pathTable()` → [name, op, ...] of the building methods.
fn n_path_table(rt: &mut Runtime, _cx: &Cx, _args: &[Value]) -> NRes {
    let mut vals = Vec::new();
    for (name, op) in c2d::object_methods(c2d::Kind::Path) {
        if *name == "Path2D" || *name == "addPath" {
            continue;
        }
        vals.push(rt.string(name));
        vals.push(Value::Number(*op as f64));
    }
    Ok(rt.array(&vals))
}

pub(super) fn install(rt: &mut Runtime, n: Value, cx: &Rc<Cx>) {
    let table: &[(&str, u32, Native)] = &[
        ("pathNew", 2, n_path_new),
        ("pathCall", 3, n_path_call),
        ("pathAddPath", 8, n_path_add_path),
        ("pathRelease", 1, n_path_release),
        ("pathTable", 0, n_path_table),
    ];
    for &(name, arity, f) in table {
        def(rt, n, cx, name, arity, f);
    }
}
