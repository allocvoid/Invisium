//! Embedding API for buffers the embedder also holds, direct byte access and detaching.

use crate::runtime::*;
use crate::value::*;

impl Runtime {
    /// The buffer and byte range (start, end) `v` covers: a whole ArrayBuffer, or a typed
    /// array's / DataView's own window. `None` for anything else or a detached buffer.
    fn byte_window(&self, v: Value) -> Option<(ObjId, usize, usize)> {
        let Value::Object(o) = v else { return None };
        let (buffer, start, len) = match &self.obj(o).kind {
            ObjKind::ArrayBuffer(_) => (o, 0, self.buf_len(o)?),
            ObjKind::TypedArray(_) => {
                let vd = self.typed_view(v)?;
                (vd.buffer, vd.offset, vd.length.saturating_mul(vd.kind.size()))
            }
            ObjKind::DataView(vd) => (vd.buffer, vd.offset, vd.length),
            _ => return None,
        };
        if self.buf_detached(buffer) {
            return None;
        }
        Some((buffer, start, start.saturating_add(len)))
    }

    /// An ArrayBuffer whose bytes ARE `bytes`, not a copy. `byteLength` is the Vec's length
    /// at this moment and never changes afterwards. Should the embedder later shorten the
    /// Vec, script reads past its real end as 0 / `undefined` and its writes there are
    /// dropped; while the embedder holds a mutable borrow, script sees the buffer as detached.
    /// The bytes do not count toward the heap limit.
    pub fn new_shared_array_buffer(&mut self, bytes: SharedBytes) -> Value {
        let len = bytes.try_borrow().map(|b| b.len()).unwrap_or(0);
        let p = self.intr.array_buffer_proto;
        Value::Object(self.alloc(Object::new(p, ObjKind::ArrayBuffer(BufStore::Shared { bytes, len }))))
    }

    /// Calls `f` with the bytes of an ArrayBuffer, typed array or DataView (a view's own
    /// window), without copying. `None`: not a buffer or view, or detached (or a shared
    /// buffer whose bytes the embedder has mutably borrowed). A window reaching past the end
    /// of a shortened shared Vec is cut at that end.
    pub fn with_bytes<R>(&self, v: Value, f: impl FnOnce(&[u8]) -> R) -> Option<R> {
        let (buffer, start, end) = self.byte_window(v)?;
        self.with_buf(buffer, |b| {
            let s = start.min(b.len());
            f(&b[s..end.clamp(s, b.len())])
        })
    }

    /// `with_bytes` with write access.
    pub fn with_bytes_mut<R>(&mut self, v: Value, f: impl FnOnce(&mut [u8]) -> R) -> Option<R> {
        let (buffer, start, end) = self.byte_window(v)?;
        self.with_buf_mut(buffer, |b| {
            let s = start.min(b.len());
            let e = end.clamp(s, b.len());
            f(&mut b[s..e])
        })
    }

    /// Detaches as a transfer does: the buffer and every view over it get length 0.
    /// An ordinary buffer gives its bytes back; a shared one gives `None` (the embedder
    /// still holds them). Detaching twice is not an error. `None` for anything but an
    /// ArrayBuffer (which is left alone).
    pub fn detach_array_buffer(&mut self, v: Value) -> Option<Vec<u8>> {
        let Value::Object(o) = v else { return None };
        match &mut self.obj_mut(o).kind {
            ObjKind::ArrayBuffer(store) => match std::mem::replace(store, BufStore::Detached) {
                BufStore::Own(bytes) => Some(bytes),
                _ => None,
            },
            _ => None,
        }
    }

    /// True for a detached ArrayBuffer and for a typed array or DataView over one.
    pub fn is_detached(&self, v: Value) -> bool {
        let Value::Object(o) = v else { return false };
        match &self.obj(o).kind {
            ObjKind::ArrayBuffer(_) => self.buf_detached(o),
            ObjKind::TypedArray(vd) | ObjKind::DataView(vd) => self.buf_detached(vd.buffer),
            _ => false,
        }
    }

    /// True for an ArrayBuffer whose bytes the embedder shares (`new_shared_array_buffer`).
    pub fn is_shared_array_buffer(&self, v: Value) -> bool {
        matches!(v, Value::Object(o) if matches!(self.obj(o).kind, ObjKind::ArrayBuffer(BufStore::Shared { .. })))
    }
}
