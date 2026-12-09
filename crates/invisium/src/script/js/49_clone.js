// ───────────────────────────── messages between documents and workers ─────────────────────────────
// A message crosses as a structured clone the engine makes. Blobs, Files, compiled
// WebAssembly modules and MessagePorts are script objects it cannot see into, so before a
// value is cloned they are swapped for stand-ins it carries (n.cloneItem); on the other side
// `cloneMake` builds them again. An ImageData becomes [its mark, its pixels]: the engine
// clones (or transfers) the pixel array itself, and `cloneFinish` puts the ImageData back
// together. A value without any of them is cloned as it is.

var WASM_CLONE;   // set by the WebAssembly binding: { id(module) -> number or -1, make(number) }

function cloneIsImage(v) {
  return typeof ImageData === 'function' && v instanceof ImageData;
}
// ImageBitmap and OffscreenCanvas (49_canvas.js, 49_offscreen.js): the engine carries a
// bitmap's pixels (only a bitmap the page may read; a transferred one is closed here after
// the message left) and an offscreen canvas's size (transfer only, and only before it has a
// context; the object here is detached).
function cloneIsBitmap(v) { return typeof ImageBitmap === 'function' && v instanceof ImageBitmap; }
function cloneIsOffscreen(v) { return typeof OffscreenCanvas === 'function' && v instanceof OffscreenCanvas; }
function cloneSpecial(v) {
  return cloneIsBitmap(v) || cloneIsOffscreen(v) || v instanceof Blob || v instanceof MessagePort || cloneIsImage(v) || (WASM_CLONE !== undefined && WASM_CLONE.id(v) >= 0);
}
function clonePlain(o) {
  var p = Object.getPrototypeOf(o);
  return p === Object.prototype || p === null;
}
// Does `v` hold a Blob, a module, a port or an ImageData anywhere the clone looks?
function cloneNeedsSwap(v) {
  var seen = new Set(), todo = [v], k;
  while (todo.length) {
    var o = todo.pop();
    if (o === null || typeof o !== 'object' || seen.has(o)) continue;
    seen.add(o);
    if (cloneSpecial(o)) return true;
    if (Array.isArray(o)) { for (k = 0; k < o.length; k++) todo.push(o[k]); }
    else if (o instanceof Map) o.forEach(function (val, key) { todo.push(key, val); });
    else if (o instanceof Set) o.forEach(function (val) { todo.push(val); });
    else if (clonePlain(o)) { var keys = Object.keys(o); for (k = 0; k < keys.length; k++) todo.push(o[keys[k]]); }
  }
  return false;
}
function cloneSwapped(v, memo, tok) {
  if (v === null || typeof v !== 'object') return v;
  if (memo.has(v)) return memo.get(v);
  var out, k, keys;
  if (v instanceof Blob) {
    var file = v instanceof File;
    out = n.cloneItem(tok, 1, blobBuffer(v), v.type, file ? v.name : null, file ? v.lastModified : 0);
  } else if (v instanceof MessagePort) {
    if (!v._leaving) throw new DOMException('A MessagePort could not be cloned because it was not transferred.', 'DataCloneError');
    out = n.cloneItem(tok, 3, v._id);
  } else if (cloneIsImage(v)) {
    out = [n.cloneItem(tok, 4, v.width, v.height, v.colorSpace), v.data];
  } else if (cloneIsBitmap(v)) {
    if (!v._bmp) throw new DOMException('An ImageBitmap is detached and could not be cloned.', 'DataCloneError');
    out = n.cloneItem(tok, 5, v._bmp);
    if (out === false) throw new DOMException('An ImageBitmap that is not origin-clean could not be cloned.', 'DataCloneError');
  } else if (cloneIsOffscreen(v)) {
    if (!v._leaving) throw new DOMException('An OffscreenCanvas could not be cloned because it was not transferred.', 'DataCloneError');
    out = n.cloneItem(tok, 6, v._w, v._h);
  } else if (WASM_CLONE !== undefined && WASM_CLONE.id(v) >= 0) {
    out = n.cloneItem(tok, 2, WASM_CLONE.id(v));
  } else if (Array.isArray(v)) {
    out = new Array(v.length);
    memo.set(v, out);
    for (k = 0; k < v.length; k++) if (k in v) out[k] = cloneSwapped(v[k], memo, tok);
    return out;
  } else if (v instanceof Map) {
    out = new Map();
    memo.set(v, out);
    v.forEach(function (val, key) { out.set(cloneSwapped(key, memo, tok), cloneSwapped(val, memo, tok)); });
    return out;
  } else if (v instanceof Set) {
    out = new Set();
    memo.set(v, out);
    v.forEach(function (val) { out.add(cloneSwapped(val, memo, tok)); });
    return out;
  } else if (clonePlain(v)) {
    out = {};
    memo.set(v, out);
    keys = Object.keys(v);
    for (k = 0; k < keys.length; k++) defineProp(out, keys[k], { value: cloneSwapped(v[keys[k]], memo, tok), writable: true, enumerable: true, configurable: true });
    return out;
  } else {
    out = v;
  }
  memo.set(v, out);
  return out;
}
function cloneSwap(v, tok) {
  return cloneNeedsSwap(v) ? cloneSwapped(v, new Map(), tok) : v;
}
// Bytes the ArrayBuffers of a transfer list hold, read with the getter the page started
// with (script cannot make a buffer look smaller than it is).
var AB_LEN = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, 'byteLength').get;
var R_APPLY = Reflect.apply;
function transferBytes(list) {
  var total = 0, i;
  for (i = 0; i < list.length; i++) {
    try { total += R_APPLY(AB_LEN, list[i], []); } catch (e) { /* not an ArrayBuffer: the clone refuses it */ }
  }
  return total;
}
// A transfer list split into its MessagePorts (entangled now, marked as leaving) and the rest.
function transferPorts(list) {
  var ports = [], rest = [], i, p;
  for (i = 0; i < list.length; i++) {
    p = list[i];
    if (!(p instanceof MessagePort)) { rest.push(p); continue; }
    if (p._gone || p._leaving) {
      for (var j = 0; j < ports.length; j++) ports[j]._leaving = false;
      throw new DOMException(p._gone ? 'A MessagePort in the transfer list is detached.' : 'A MessagePort appears more than once in the transfer list.', 'DataCloneError');
    }
    p._leaving = true;
    ports.push(p);
  }
  try { for (i = 0; i < ports.length; i++) portEntangle(ports[i]); }
  catch (e) { for (i = 0; i < ports.length; i++) ports[i]._leaving = false; throw e; }
  return { ports: ports, rest: rest };
}
// The ports went with the message: their objects here are detached.
function transferDone(ports, sent) {
  for (var i = 0; i < ports.length; i++) {
    var p = ports[i];
    p._leaving = false;
    if (!sent) continue;
    p._gone = true; p._other = null;
    portDropQueue(p);
    portUnregister(p);
    PORT_LIVE.delete(p);
    if (portGet(p._id) === p) PORTS.delete(p._id);
  }
}
// One clone: the ports of `list` and the value go through `send(swapped value, buffers, clone
// token, transferred bytes)`, which returns null or [exception name, text] (or, for
// `cloneLocal`, [null, value]). Every clone has a token of its own, so one started by a
// getter while this one is made keeps its stand-ins apart; it is closed on every exit.
// The ImageBitmaps and OffscreenCanvases of a transfer list, checked, and the rest.
function transferCanvas(list) {
  var out = { bitmaps: [], canvases: [], rest: [] }, i, v, fail = null;
  for (i = 0; i < list.length && !fail; i++) {
    v = list[i];
    if (cloneIsBitmap(v)) {
      if (!v._bmp) fail = ['DataCloneError', 'An ImageBitmap in the transfer list is detached.'];
      else if (out.bitmaps.indexOf(v) >= 0) fail = ['DataCloneError', 'An ImageBitmap appears more than once in the transfer list.'];
      else if (!n.bitmapClean(v._bmp)) fail = ['DataCloneError', 'An ImageBitmap that is not origin-clean cannot be transferred.'];
      else out.bitmaps.push(v);
    } else if (cloneIsOffscreen(v)) {
      if (v._gone) fail = ['DataCloneError', 'An OffscreenCanvas in the transfer list is detached.'];
      else if (v._ctx) fail = ['InvalidStateError', 'An OffscreenCanvas with a rendering context cannot be transferred.'];
      else if (out.canvases.indexOf(v) >= 0) fail = ['DataCloneError', 'An OffscreenCanvas appears more than once in the transfer list.'];
      else out.canvases.push(v);
    } else out.rest.push(v);
  }
  if (fail) throw new DOMException(fail[1], fail[0]);
  for (i = 0; i < out.canvases.length; i++) out.canvases[i]._leaving = true;
  return out;
}
function transferCanvasDone(c, sent) {
  var i;
  for (i = 0; i < c.canvases.length; i++) { c.canvases[i]._leaving = false; if (sent) offscreenDetach(c.canvases[i]); }
  if (sent) for (i = 0; i < c.bitmaps.length; i++) c.bitmaps[i].close();
}
function cloneRun(value, list, send) {
  var canv = transferCanvas(list);
  list = canv.rest;
  var split;
  try { split = transferPorts(list); } catch (e) { transferCanvasDone(canv, false); throw e; }
  var tok = n.cloneOpen(), r = null;
  try {
    if (split.ports.length) r = n.clonePorts(tok, split.ports.map(function (p) { return p._id; }));
    if (r === null) r = send(cloneSwap(value, tok), split.rest, tok, transferBytes(split.rest));
  } catch (e) {
    transferDone(split.ports, false);
    transferCanvasDone(canv, false);
    throw e;
  } finally { n.cloneClose(tok); }
  var sent = r === null || r[0] === null;
  transferDone(split.ports, sent);
  transferCanvasDone(canv, sent);
  // (`false`: the receiver's side dropped it before anything was transferred)
  if (!sent && r !== false) throw new DOMException(r[1], r[0]);
  return r;
}
// postMessage: `send` as for cloneRun.
function clonePost(value, transfer, send) {
  cloneRun(value, transferList(transfer), send);
}
// The transfer argument of postMessage: a sequence, or `{ transfer: sequence }`.
function transferList(t) {
  if (t === undefined || t === null) return [];
  if (typeof t !== 'object') throw new TypeError("Failed to execute 'postMessage': the transfer list is not a sequence");
  if (typeof t[Symbol.iterator] !== 'function') {
    t = t.transfer;
    if (t === undefined || t === null) return [];
    if (typeof t !== 'object' || typeof t[Symbol.iterator] !== 'function') throw new TypeError("Failed to execute 'postMessage': the transfer list is not a sequence");
  }
  return Array.from(t);
}
// What an ImageData leaves where it was: its size and colour space.
function ImageMark(w, h, space) { this.w = w; this.h = h; this.space = space; }
var CLONE_FIX = false;
// From the engine, while a message is rebuilt: 1 = a Blob (bytes, type, name or null, last
// modified), 2 = a WebAssembly module (its number), 3 = a MessagePort (its id), 4 = the mark
// of an ImageData (width, height, colour space), 5 = an ImageBitmap (id, width, height),
// 6 = an OffscreenCanvas (width, height).
function cloneMake(kind, a, b, c, d) {
  if (kind === 1) {
    var blob = c === null ? new Blob([], { type: b }) : new File([], c, { type: b, lastModified: d });
    blob._buf = a;
    return blob;
  }
  if (kind === 2 && WASM_CLONE !== undefined) return WASM_CLONE.make(a);
  if (kind === 3) return portObject(a);
  if (kind === 4) { CLONE_FIX = true; return new ImageMark(a, b, c); }
  if (kind === 5) return bitmapOf([a, b, c]);
  if (kind === 6) return new OffscreenCanvas(a, b);
  return null;
}
n.cloneHooks(cloneMake);
// A rebuilt value with its ImageData put back together ([mark, pixels] -> ImageData).
function cloneFinish(v) {
  if (!CLONE_FIX) return v;
  CLONE_FIX = false;
  return cloneFixed(v, new Map());
}
function cloneFixed(v, memo) {
  if (v === null || typeof v !== 'object') return v;
  if (memo.has(v)) return memo.get(v);
  var k, keys, ents;
  if (Array.isArray(v)) {
    if (v.length === 2 && v[0] instanceof ImageMark) {
      var img = null;
      try { img = new ImageData(v[1], v[0].w, v[0].h); } catch (e) {}
      memo.set(v, img);
      return img;
    }
    memo.set(v, v);
    for (k = 0; k < v.length; k++) v[k] = cloneFixed(v[k], memo);
  } else if (v instanceof Map) {
    memo.set(v, v);
    ents = [];
    v.forEach(function (val, key) { ents.push([key, val]); });
    v.clear();
    for (k = 0; k < ents.length; k++) v.set(cloneFixed(ents[k][0], memo), cloneFixed(ents[k][1], memo));
  } else if (v instanceof Set) {
    memo.set(v, v);
    ents = [];
    v.forEach(function (val) { ents.push(val); });
    v.clear();
    for (k = 0; k < ents.length; k++) v.add(cloneFixed(ents[k], memo));
  } else if (clonePlain(v)) {
    memo.set(v, v);
    keys = Object.keys(v);
    for (k = 0; k < keys.length; k++) v[keys[k]] = cloneFixed(v[keys[k]], memo);
  } else {
    memo.set(v, v);
  }
  return v;
}
// structuredClone: the engine's own, unless the value holds what only this binding knows
// (Blobs, ImageData, MessagePorts, modules): then out and back in through the natives.
(function () {
  var engineClone = g.structuredClone;
  if (typeof engineClone !== 'function') return;
  hide(g, 'structuredClone', function structuredClone(value, options) {
    if (arguments.length === 0) return engineClone();
    var t = options === undefined || options === null ? undefined : options.transfer;
    var list = t === undefined || t === null ? [] : Array.from(t);
    if (!cloneListPorts(list).length && !cloneNeedsSwap(value) && !list.some(cloneSpecial)) return engineClone(value, options);
    var r = cloneRun(value, list, function (v, buffers, tok, bytes) { return n.cloneLocal(v, buffers, tok, bytes); });
    // (every port that landed gets its object, so it can be collected and released)
    r[2].map(portObject);
    return cloneFinish(r[1]);
  });
})();
