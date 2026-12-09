//! ArrayBuffer, the element codec shared by typed arrays and DataView, and the embedding
//! helpers `array_buffer` / `buffer_bytes`. Buffers count toward the heap cap in full.

use super::arg;
use crate::ops::{to_int32, to_integer};
use crate::runtime::*;
use crate::value::*;

/// ToUint8Clamp: clamp to 0..=255, ties to even.
fn clamp_u8(n: f64) -> u8 {
    if n.is_nan() {
        return 0;
    }
    let c = n.clamp(0.0, 255.0);
    let f = c.floor();
    let up = c - f > 0.5 || (c - f == 0.5 && f % 2.0 == 1.0);
    (f + up as u8 as f64) as u8
}

/// Writes `n` as one element in little-endian order; returns the element size.
pub(crate) fn encode(kind: TypedKind, n: f64, out: &mut [u8; 8]) -> usize {
    match kind {
        TypedKind::Int8 | TypedKind::Uint8 => out[0] = to_int32(n) as u8,
        TypedKind::Uint8Clamped => out[0] = clamp_u8(n),
        TypedKind::Int16 | TypedKind::Uint16 => out[..2].copy_from_slice(&(to_int32(n) as u16).to_le_bytes()),
        TypedKind::Int32 | TypedKind::Uint32 => out[..4].copy_from_slice(&to_int32(n).to_le_bytes()),
        TypedKind::Float32 => out[..4].copy_from_slice(&(n as f32).to_le_bytes()),
        TypedKind::Float64 => out.copy_from_slice(&n.to_le_bytes()),
        // (BigInt elements are normally written as exact bits: see `typed_store`)
        TypedKind::BigInt64 | TypedKind::BigUint64 => out.copy_from_slice(&(n as i64).to_le_bytes()),
    }
    kind.size()
}

/// Reads one little-endian element (missing bytes read as zero).
#[inline]
pub(crate) fn decode(kind: TypedKind, bytes: &[u8]) -> f64 {
    if let Some(b) = bytes.get(..kind.size()) {
        return match kind {
            TypedKind::Int8 => b[0] as i8 as f64,
            TypedKind::Uint8 | TypedKind::Uint8Clamped => b[0] as f64,
            TypedKind::Int16 => i16::from_le_bytes([b[0], b[1]]) as f64,
            TypedKind::Uint16 => u16::from_le_bytes([b[0], b[1]]) as f64,
            TypedKind::Int32 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
            TypedKind::Uint32 => u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
            TypedKind::Float32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
            TypedKind::Float64 => f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
            TypedKind::BigInt64 => i64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]) as f64,
            TypedKind::BigUint64 => u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]) as f64,
        };
    }
    decode_short(kind, bytes)
}

fn decode_short(kind: TypedKind, bytes: &[u8]) -> f64 {
    let mut b = [0u8; 8];
    let n = bytes.len().min(8);
    b[..n].copy_from_slice(&bytes[..n]);
    match kind {
        TypedKind::Int8 => b[0] as i8 as f64,
        TypedKind::Uint8 | TypedKind::Uint8Clamped => b[0] as f64,
        TypedKind::Int16 => i16::from_le_bytes([b[0], b[1]]) as f64,
        TypedKind::Uint16 => u16::from_le_bytes([b[0], b[1]]) as f64,
        TypedKind::Int32 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
        TypedKind::Uint32 => u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
        TypedKind::Float32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
        TypedKind::Float64 => f64::from_le_bytes(b),
        TypedKind::BigInt64 => i64::from_le_bytes(b) as f64,
        TypedKind::BigUint64 => u64::from_le_bytes(b) as f64,
    }
}

impl Runtime {
    /// Makes sure `n` more buffer bytes fit under the heap cap. A request the cap can never
    /// hold is a RangeError; one that does not fit right now (after a collection) is the
    /// usual out-of-memory abort.
    pub(crate) fn reserve_bytes(&mut self, n: usize) -> JsResult<()> {
        if n > self.limits.max_heap_bytes {
            return Err(self.range_error("Array buffer allocation failed"));
        }
        if self.gc_due_or(self.total_heap().saturating_add(n) > self.limits.max_heap_bytes) {
            self.collect_garbage();
        }
        self.check_alloc(n).map_err(|t| self.thrown_to_exc(t))
    }

    pub(crate) fn new_buffer(&mut self, bytes: Vec<u8>, proto: Option<ObjId>) -> ObjId {
        self.alloc(Object::new(proto, ObjKind::ArrayBuffer(BufStore::Own(bytes))))
    }

    /// True for an ArrayBuffer (detached or not).
    pub(crate) fn is_buffer(&self, o: ObjId) -> bool {
        matches!(self.obj(o).kind, ObjKind::ArrayBuffer(_))
    }

    /// True for a detached ArrayBuffer.
    pub(crate) fn buf_detached(&self, o: ObjId) -> bool {
        matches!(self.obj(o).kind, ObjKind::ArrayBuffer(BufStore::Detached))
    }

    /// The byteLength of a buffer (0 once detached; a shared buffer's fixed length, 0 while
    /// the embedder holds its bytes mutably borrowed); `None` for anything else.
    #[inline]
    pub(crate) fn buf_len(&self, o: ObjId) -> Option<usize> {
        match &self.obj(o).kind {
            ObjKind::ArrayBuffer(BufStore::Own(b)) => Some(b.len()),
            ObjKind::ArrayBuffer(BufStore::Shared { bytes, len }) => Some(if bytes.try_borrow().is_ok() { *len } else { 0 }),
            ObjKind::ArrayBuffer(BufStore::Detached) => Some(0),
            _ => None,
        }
    }

    /// Runs `f` on the bytes of a buffer that can be read now: an embedder-shared buffer
    /// shows at most its fixed length of what the embedder's Vec really holds.
    #[inline]
    pub(crate) fn with_buf<R>(&self, o: ObjId, f: impl FnOnce(&[u8]) -> R) -> Option<R> {
        match &self.obj(o).kind {
            ObjKind::ArrayBuffer(BufStore::Own(b)) => Some(f(b)),
            ObjKind::ArrayBuffer(BufStore::Shared { bytes, len }) => {
                let b = bytes.try_borrow().ok()?;
                Some(f(&b[..(*len).min(b.len())]))
            }
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn with_buf_mut<R>(&mut self, o: ObjId, f: impl FnOnce(&mut [u8]) -> R) -> Option<R> {
        match &mut self.obj_mut(o).kind {
            ObjKind::ArrayBuffer(BufStore::Own(b)) => Some(f(b)),
            ObjKind::ArrayBuffer(BufStore::Shared { bytes, len }) => {
                let mut b = bytes.try_borrow_mut().ok()?;
                let n = (*len).min(b.len());
                Some(f(&mut b[..n]))
            }
            _ => None,
        }
    }

    /// The window of a typed array; its length reads 0 should it ever not fit its buffer.
    #[inline]
    pub(crate) fn typed_view(&self, v: Value) -> Option<ViewData> {
        let Value::Object(o) = v else { return None };
        let ObjKind::TypedArray(mut vd) = self.obj(o).kind else { return None };
        let end = vd.offset.saturating_add(vd.length.saturating_mul(vd.kind.size()));
        if !self.buf_len(vd.buffer).is_some_and(|n| end <= n) {
            vd.length = 0;
        }
        Some(vd)
    }

    /// A copy of the bytes a typed array or DataView covers (what is really there of them).
    pub(crate) fn view_bytes(&self, vd: &ViewData, byte_len: usize) -> Vec<u8> {
        self.with_buf(vd.buffer, |b| {
            let start = vd.offset.min(b.len());
            b[start..vd.offset.saturating_add(byte_len).clamp(start, b.len())].to_vec()
        })
        .unwrap_or_default()
    }

    #[inline]
    pub(crate) fn typed_get(&self, o: ObjId, i: usize) -> Option<f64> {
        let ObjKind::TypedArray(vd) = self.obj(o).kind else { return None };
        self.view_elem_get(vd, i)
    }

    /// Element `i` of a typed array's window in one pass over the buffer: the answer
    /// `typed_view` + `with_buf` give (a window that no longer fits its buffer's recorded
    /// length reads as empty; an embedder-shared buffer shows at most what its Vec really
    /// holds, and nothing while the embedder holds it mutably borrowed).
    #[inline]
    pub(crate) fn view_elem_get(&self, vd: ViewData, i: usize) -> Option<f64> {
        if i >= vd.length {
            return None;
        }
        let sz = vd.kind.size();
        let end = vd.offset.saturating_add(vd.length.saturating_mul(sz));
        match &self.obj(vd.buffer).kind {
            ObjKind::ArrayBuffer(BufStore::Own(b)) => {
                if end > b.len() {
                    return None;
                }
                let at = vd.offset + i * sz;
                b.get(at..at + sz).map(|e| decode(vd.kind, e))
            }
            ObjKind::ArrayBuffer(BufStore::Shared { bytes, len }) => {
                let b = bytes.try_borrow().ok()?;
                if end > *len {
                    return None;
                }
                let at = vd.offset + i * sz;
                b[..(*len).min(b.len())].get(at..at + sz).map(|e| decode(vd.kind, e))
            }
            _ => None,
        }
    }

    /// Stores a Number element (non-BigInt kinds); false when `i` is outside the window.
    #[inline]
    pub(crate) fn view_elem_put(&mut self, vd: ViewData, i: usize, n: f64) -> bool {
        let mut tmp = [0u8; 8];
        let sz = encode(vd.kind, n, &mut tmp);
        self.typed_write(vd, i, &tmp[..sz])
    }

    /// The element as a value: a BigInt for the 64-bit integer kinds, else a Number.
    pub(crate) fn typed_value(&mut self, o: ObjId, i: usize) -> Option<Value> {
        let vd = self.typed_view(Value::Object(o))?;
        if !vd.kind.is_big() {
            return self.typed_get(o, i).map(Value::Number);
        }
        if i >= vd.length {
            return None;
        }
        let at = vd.offset + i * 8;
        let mut b = [0u8; 8];
        self.with_buf(vd.buffer, |buf| buf.get(at..at + 8).map(|e| b.copy_from_slice(e))).flatten()?;
        Some(self.big_from_bits(u64::from_le_bytes(b), vd.kind == TypedKind::BigInt64))
    }

    /// A BigInt from 64 raw bits, read as signed or unsigned.
    pub(crate) fn big_from_bits(&mut self, bits: u64, signed: bool) -> Value {
        use crate::bigint::BigInt;
        self.alloc_big(if signed { BigInt::from_i64(bits as i64) } else { BigInt::from_u64(bits) })
    }

    /// Stores an element; false when `i` is outside the array (the write is dropped).
    pub(crate) fn typed_put(&mut self, o: ObjId, i: usize, n: f64) -> bool {
        let ObjKind::TypedArray(vd) = self.obj(o).kind else { return false };
        self.view_elem_put(vd, i, n)
    }

    /// Stores the low 64 bits of a BigInt element.
    pub(crate) fn typed_put_bits(&mut self, o: ObjId, i: usize, bits: u64) -> bool {
        let ObjKind::TypedArray(vd) = self.obj(o).kind else { return false };
        self.typed_write(vd, i, &bits.to_le_bytes())
    }

    /// One element's bytes into the window, with the checks of `view_elem_get` (a shared
    /// buffer the embedder holds borrowed in any way drops the write).
    #[inline]
    fn typed_write(&mut self, vd: ViewData, i: usize, bytes: &[u8]) -> bool {
        if i >= vd.length {
            return false;
        }
        let sz = bytes.len();
        let end = vd.offset.saturating_add(vd.length.saturating_mul(sz));
        let at = vd.offset + i * sz;
        let dst = match &mut self.obj_mut(vd.buffer).kind {
            ObjKind::ArrayBuffer(BufStore::Own(b)) => {
                if end > b.len() {
                    return false;
                }
                match b.get_mut(at..at + sz) {
                    Some(d) => d,
                    None => return false,
                }
            }
            ObjKind::ArrayBuffer(BufStore::Shared { bytes: sb, len }) => {
                let Ok(mut b) = sb.try_borrow_mut() else { return false };
                if end > *len {
                    return false;
                }
                let real = (*len).min(b.len());
                return match b[..real].get_mut(at..at + sz) {
                    Some(d) => {
                        d.copy_from_slice(bytes);
                        true
                    }
                    None => false,
                };
            }
            _ => return false,
        };
        dst.copy_from_slice(bytes);
        true
    }

    /// `ta[i] = v`: ToNumber (or ToBigInt for the 64-bit integer kinds) first — it may run
    /// script — then the bounds-checked store.
    pub(crate) fn typed_store(&mut self, o: ObjId, i: usize, v: Value) -> JsResult<()> {
        let n = match v {
            Value::Number(n) if !matches!(self.obj(o).kind, ObjKind::TypedArray(vd) if vd.kind.is_big()) => n,
            other => {
                if matches!(self.obj(o).kind, ObjKind::TypedArray(vd) if vd.kind.is_big()) {
                    let bits = self.to_bigint(other)?.to_u64_wrapping();
                    self.typed_put_bits(o, i, bits);
                    return Ok(());
                }
                self.to_num(other)?
            }
        };
        self.typed_put(o, i, n);
        Ok(())
    }

    /// ToIndex: a non-negative integer, RangeError otherwise.
    pub(crate) fn to_index(&mut self, v: Value, what: &str) -> JsResult<usize> {
        if v == Value::Undefined {
            return Ok(0);
        }
        let n = to_integer(self.to_num(v)?);
        if !(0.0..=9007199254740991.0).contains(&n) {
            return Err(self.range_error(&format!("Invalid {}", what)));
        }
        Ok(n as usize)
    }

    /// A new ArrayBuffer holding a copy of `bytes` (embedding API).
    pub fn array_buffer(&mut self, bytes: &[u8]) -> Value {
        let p = self.intr.array_buffer_proto;
        Value::Object(self.new_buffer(bytes.to_vec(), p))
    }

    /// The bytes of an ArrayBuffer, or of the window a typed array / DataView covers; `None`
    /// for anything else (embedding API).
    pub fn buffer_bytes(&self, v: Value) -> Option<Vec<u8>> {
        let Value::Object(o) = v else { return None };
        match &self.obj(o).kind {
            ObjKind::ArrayBuffer(_) => Some(self.with_buf(o, |b| b.to_vec()).unwrap_or_default()),
            ObjKind::TypedArray(vd) => Some(self.view_bytes(vd, vd.length.saturating_mul(vd.kind.size()))),
            ObjKind::DataView(vd) => Some(self.view_bytes(vd, vd.length)),
            _ => None,
        }
    }

    /// How many bytes `buffer_bytes` would return, without copying them (at most that many:
    /// a view past its buffer's end gives less); `None` for anything else (embedding API).
    pub fn buffer_len(&self, v: Value) -> Option<usize> {
        let Value::Object(o) = v else { return None };
        match &self.obj(o).kind {
            ObjKind::ArrayBuffer(_) => Some(self.buf_len(o).unwrap_or(0)),
            ObjKind::TypedArray(vd) => Some(vd.length.saturating_mul(vd.kind.size())),
            ObjKind::DataView(vd) => Some(vd.length),
            _ => None,
        }
    }
}

fn this_buffer(rt: &mut Runtime, this: Value) -> JsResult<ObjId> {
    match this {
        Value::Object(o) if rt.is_buffer(o) => Ok(o),
        _ => Err(rt.type_error("this is not an ArrayBuffer")),
    }
}

fn buffer_ctor(rt: &mut Runtime, _: Value, a: &[Value]) -> JsResult<Value> {
    let nt = rt.native_new_target;
    if nt == Value::Undefined {
        return Err(rt.type_error("Constructor ArrayBuffer requires 'new'"));
    }
    let n = rt.to_index(arg(a, 0), "array buffer length")?;
    rt.reserve_bytes(n)?;
    let default = rt.intr.array_buffer_proto;
    let proto = rt.proto_from_ctor(nt, default)?;
    Ok(Value::Object(rt.new_buffer(vec![0; n], proto)))
}

fn byte_length(rt: &mut Runtime, this: Value, _: &[Value]) -> JsResult<Value> {
    let o = this_buffer(rt, this)?;
    Ok(Value::Number(rt.buf_len(o).unwrap_or(0) as f64))
}

fn detached(rt: &mut Runtime, this: Value, _: &[Value]) -> JsResult<Value> {
    let o = this_buffer(rt, this)?;
    Ok(Value::Bool(rt.buf_detached(o)))
}

fn slice(rt: &mut Runtime, this: Value, a: &[Value]) -> JsResult<Value> {
    let o = this_buffer(rt, this)?;
    if rt.buf_detached(o) {
        return Err(rt.type_error("Cannot perform ArrayBuffer.prototype.slice on a detached ArrayBuffer"));
    }
    let len = rt.buf_len(o).unwrap_or(0) as f64;
    let from = rt.rel_index(arg(a, 0), len, 0.0)? as usize;
    let to = rt.rel_index(arg(a, 1), len, len)? as usize;
    if rt.buf_detached(o) {
        // detached by an argument's valueOf
        return Err(rt.type_error("Cannot perform ArrayBuffer.prototype.slice on a detached ArrayBuffer"));
    }
    rt.reserve_bytes(to.saturating_sub(from))?;
    let mut part = rt.with_buf(o, |b| b[from.min(b.len())..to.max(from).min(b.len())].to_vec()).unwrap_or_default();
    // a shared buffer's Vec may be shorter than its byteLength: the rest reads as zeros
    part.resize(to.saturating_sub(from), 0);
    let proto = rt.intr.array_buffer_proto;
    Ok(Value::Object(rt.new_buffer(part, proto)))
}

fn is_view(rt: &mut Runtime, _: Value, a: &[Value]) -> JsResult<Value> {
    Ok(Value::Bool(matches!(arg(a, 0), Value::Object(o) if matches!(rt.obj(o).kind, ObjKind::TypedArray(_) | ObjKind::DataView(_)))))
}

pub(super) fn setup(rt: &mut Runtime) {
    let bp = rt.new_object(rt.intr.object_proto);
    rt.intr.array_buffer_proto = Some(bp);
    let c = rt.constructor("ArrayBuffer", 1, buffer_ctor, bp);
    rt.method(c, "isView", 1, is_view);
    rt.getter(bp, "byteLength", byte_length);
    rt.getter(bp, "detached", detached);
    rt.method(bp, "slice", 2, slice);
    let tag = rt.new_str("ArrayBuffer");
    rt.define_value(bp, PropKey::Sym(SYM_TO_STRING_TAG), tag, CONFIGURABLE);
}
