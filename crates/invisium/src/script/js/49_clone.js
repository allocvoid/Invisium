// ───────────────────────────── messages between documents and workers ─────────────────────────────
// A message crosses as a structured clone the engine makes. Blobs, Files and compiled
// WebAssembly modules are script objects the engine cannot see into, so before a value is
// cloned they are swapped for stand-ins it carries (n.cloneItem); on the other side
// `cloneMake` builds them again. A value without any of them is cloned as it is.

var WASM_CLONE;   // set by the WebAssembly binding: { id(module) -> number or -1, make(number) }

function cloneSpecial(v) {
  return v instanceof Blob || (WASM_CLONE !== undefined && WASM_CLONE.id(v) >= 0);
}
function clonePlain(o) {
  var p = Object.getPrototypeOf(o);
  return p === Object.prototype || p === null;
}
// Does `v` hold a Blob or a module anywhere the clone looks?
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
// postMessage: `send(swapped value, transfer list, clone token, transferred bytes)` returns
// null or [exception name, text]. Every clone has a token of its own, so one started by a
// getter while this one is made keeps its stand-ins apart; it is closed on every exit.
function clonePost(value, transfer, send) {
  var list = transferList(transfer);
  var tok = n.cloneOpen(), err;
  try { err = send(cloneSwap(value, tok), list, tok, transferBytes(list)); }
  finally { n.cloneClose(tok); }
  if (err !== null) throw new DOMException(err[1], err[0]);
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
// From the engine, while a message is rebuilt: 1 = a Blob (bytes, type, name or null, last
// modified), 2 = a WebAssembly module (its number).
function cloneMake(kind, a, b, c, d) {
  if (kind === 1) {
    var blob = c === null ? new Blob([], { type: b }) : new File([], c, { type: b, lastModified: d });
    blob._buf = a;
    return blob;
  }
  if (kind === 2 && WASM_CLONE !== undefined) return WASM_CLONE.make(a);
  return null;
}
n.cloneHooks(cloneMake);
