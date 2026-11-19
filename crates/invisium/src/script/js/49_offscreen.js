// Path2D and OffscreenCanvas. Neither needs a document: a path and an offscreen canvas live in
// the script host (natives_path2d.rs, natives_offscreen.rs), and the script objects carry only
// their ids (`_path`, `_off`), giving them back when collected.

// ───────────── Path2D ─────────────

var pathRegistry = new FinalizationRegistry(function (id) { n.pathRelease(id); });

class Path2D {
  constructor(source) {
    var id;
    if (source instanceof Path2D) id = n.pathNew(1, source._path);
    else if (source === undefined) id = n.pathNew(0);
    else id = n.pathNew(2, String(source));
    defineProp(this, '_path', { value: id });
    pathRegistry.register(this, id);
  }
  addPath(path, transform) {
    if (!(path instanceof Path2D)) throw new TypeError("Failed to execute 'addPath' on 'Path2D': parameter 1 is not of type 'Path2D'.");
    var m = transform === undefined || transform === null ? [1, 0, 0, 1, 0, 0] : matrix2D(transform);
    n.pathAddPath(this._path, path._path, m[0], m[1], m[2], m[3], m[4], m[5]);
  }
}
(function () {
  var t = n.pathTable();
  for (var i = 0; i < t.length; i += 2) (function (op) {
    hide(Path2D.prototype, t[i], function () { return n.pathCall(this._path, op, arguments); });
  })(t[i + 1]);
})();

// ───────────── OffscreenCanvas ─────────────

var OffscreenCanvasRenderingContext2D = noNew('OffscreenCanvasRenderingContext2D');
Object.defineProperty(OffscreenCanvasRenderingContext2D, 'name', { value: 'OffscreenCanvasRenderingContext2D' });
Object.defineProperty(OffscreenCanvasRenderingContext2D.prototype, Symbol.toStringTag, { value: 'OffscreenCanvasRenderingContext2D', configurable: true });
Object.defineProperty(OffscreenCanvasRenderingContext2D.prototype, 'canvas', { get: function () { return this._c; }, enumerable: true, configurable: true });
var offscreenBuilt = false;

// the offscreen context has the 2D context's members (built from the same tables), not its class
function buildOffscreen2d() {
  if (!canvasBuilt[1]) { canvasBuilt[1] = true; build2d(); }
  var from = CanvasRenderingContext2D.prototype, to = OffscreenCanvasRenderingContext2D.prototype;
  Object.getOwnPropertyNames(from).forEach(function (k) {
    if (k === 'constructor' || k === 'canvas' || k === 'drawFocusIfNeeded') return;
    Object.defineProperty(to, k, Object.getOwnPropertyDescriptor(from, k));
  });
  offscreenBuilt = true;
}

var offscreenRegistry = new FinalizationRegistry(function (id) { n.offRelease(id); });

// [EnforceRange] unsigned long long
function offscreenSize(v, what) {
  var x = +v;
  if (!isFinite(x)) throw new TypeError("Failed to set '" + what + "' on 'OffscreenCanvas': Value is not a finite number.");
  x = Math.trunc(x);
  if (x < 0 || x > Number.MAX_SAFE_INTEGER) throw new TypeError("Failed to set '" + what + "' on 'OffscreenCanvas': Value is outside the 'unsigned long long' value range.");
  return x;
}

// A canvas transferred to another engine is detached here: its members throw.
function offscreenLive(c) {
  if (c._gone) throw new DOMException('The OffscreenCanvas is detached.', 'InvalidStateError');
}
// It went with a message (49_clone.js): its slot here is given back.
function offscreenDetach(c) {
  c._gone = true; c._w = 0; c._h = 0;
  n.offRelease(c._off);
  offscreenRegistry.unregister(c);
}

class OffscreenCanvas extends EventTarget {
  constructor(width, height) {
    super();
    if (arguments.length < 2) throw new TypeError("Failed to construct 'OffscreenCanvas': 2 arguments required, but only " + arguments.length + ' present.');
    var w = offscreenSize(width, 'width'), h = offscreenSize(height, 'height');
    var id = n.offNew(w, h);
    defineProp(this, '_off', { value: id });
    hide(this, '_w', w);
    hide(this, '_h', h);
    hide(this, '_ctx', null);
    hide(this, '_gone', false);
    hide(this, '_leaving', false);
    offscreenRegistry.register(this, id, this);
  }
  get width() { return this._w; }
  set width(v) { offscreenLive(this); this._w = offscreenSize(v, 'width'); n.offResize(this._off, this._w, this._h); }
  get height() { return this._h; }
  set height(v) { offscreenLive(this); this._h = offscreenSize(v, 'height'); n.offResize(this._off, this._w, this._h); }
  getContext(type) {
    if (arguments.length < 1) throw new TypeError("Failed to execute 'getContext' on 'OffscreenCanvas': 1 argument required, but only 0 present.");
    type = String(type);
    offscreenLive(this);
    if (this._ctx) return type === '2d' ? this._ctx : null;
    if (!n.offContext(this._off, type)) return null;
    if (!offscreenBuilt) buildOffscreen2d();
    var ctx = Object.create(OffscreenCanvasRenderingContext2D.prototype);
    hide(ctx, '_c', this);
    this._ctx = ctx;
    return ctx;
  }
  // PNG is the only type encoded (other types fall back to it, as for toBlob)
  convertToBlob(options) {
    var id = this._off, self = this;
    return new Promise(function (resolve) {
      offscreenLive(self);
      resolve(new Blob([n.offEncode(id)], { type: 'image/png' }));
    });
  }
  transferToImageBitmap() {
    offscreenLive(this);
    return bitmapOf(n.offTransfer(this._off));
  }
}
