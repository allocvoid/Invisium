// <canvas>: getContext and the context classes.
//
// The contexts themselves live in native code (a 2D rasteriser, a WebGL state machine). Each
// has one generic entry point, so the classes here are built from tables the natives hand
// over: a method is "call op N with these arguments", a property is a pair of ops.

function ctxMethod(op) {
  return function () { return n.canvasCall(this._c, op, arguments); };
}
function objMethod(op) {
  return function () { return n.canvasObjCall(this, op, arguments); };
}
function noNew(name) {
  return function () { throw new TypeError("Failed to construct '" + name + "': Illegal constructor"); };
}

// Objects a WebGL context hands out. Scripts never construct them.
var GL_OBJECT_NAMES = ['WebGLBuffer', 'WebGLTexture', 'WebGLRenderbuffer', 'WebGLFramebuffer', 'WebGLShader', 'WebGLProgram',
  'WebGLUniformLocation', 'WebGLVertexArrayObject', 'WebGLSampler', 'WebGLQuery', 'WebGLSync', 'WebGLTransformFeedback'];
var glObjects = {};
GL_OBJECT_NAMES.forEach(function (name) {
  var C = noNew(name);
  Object.defineProperty(C, 'name', { value: name });
  Object.defineProperty(C.prototype, Symbol.toStringTag, { value: name, configurable: true });
  glObjects[name] = C;
});
var WebGLActiveInfo = noNew('WebGLActiveInfo');
var WebGLShaderPrecisionFormat = noNew('WebGLShaderPrecisionFormat');

var CanvasGradient = noNew('CanvasGradient');
var CanvasPattern = noNew('CanvasPattern');
Object.defineProperty(CanvasGradient.prototype, Symbol.toStringTag, { value: 'CanvasGradient', configurable: true });
Object.defineProperty(CanvasPattern.prototype, Symbol.toStringTag, { value: 'CanvasPattern', configurable: true });

// Pixels as ImageData has them (one class for pages and workers).
class ImageData {
  constructor(a, b, c, settings) {
    var data, width, height;
    if (arguments.length < 2) throw new TypeError("Failed to construct 'ImageData': 2 arguments required, but only " + arguments.length + ' present.');
    if (typeof a === 'number' || !(a instanceof Uint8ClampedArray)) {
      if (typeof a === 'object' && a !== null) throw new TypeError("Failed to construct 'ImageData': parameter 1 is not of type 'Uint8ClampedArray'");
      width = a >>> 0; height = b >>> 0;
      if (!width || !height) throw new DOMException('The source width or height is zero.', 'IndexSizeError');
      if (width * height * 4 > 0x7fffffff) throw new RangeError('The requested image size exceeds the supported range.');
      data = new Uint8ClampedArray(width * height * 4);
    } else {
      data = a; width = b >>> 0;
      if (!data.length) throw new DOMException('The input data has zero elements.', 'InvalidStateError');
      if (data.length % 4) throw new DOMException('The input data length is not a multiple of 4.', 'InvalidStateError');
      if (!width) throw new DOMException('The source width is zero or not a number.', 'IndexSizeError');
      if ((data.length / 4) % width) throw new DOMException('The input data length is not a multiple of (4 * width).', 'IndexSizeError');
      height = c === undefined ? data.length / 4 / width : c >>> 0;
      if (height * width * 4 !== data.length) throw new DOMException('The input data length is not equal to (4 * width * height).', 'IndexSizeError');
    }
    var space = settings && settings.colorSpace === 'display-p3' ? 'display-p3' : 'srgb';
    Object.defineProperty(this, 'data', { value: data, enumerable: true });
    Object.defineProperty(this, 'width', { value: width, enumerable: true });
    Object.defineProperty(this, 'height', { value: height, enumerable: true });
    Object.defineProperty(this, 'colorSpace', { value: space, enumerable: true });
  }
}

var CanvasRenderingContext2D = noNew('CanvasRenderingContext2D');
var WebGLRenderingContext = noNew('WebGLRenderingContext');
var WebGL2RenderingContext = noNew('WebGL2RenderingContext');
[[CanvasRenderingContext2D, 'CanvasRenderingContext2D'], [WebGLRenderingContext, 'WebGLRenderingContext'], [WebGL2RenderingContext, 'WebGL2RenderingContext']].forEach(function (p) {
  Object.defineProperty(p[0], 'name', { value: p[1] });
  Object.defineProperty(p[0].prototype, Symbol.toStringTag, { value: p[1], configurable: true });
  Object.defineProperty(p[0].prototype, 'canvas', { get: function () { return this._c; }, enumerable: true, configurable: true });
});

n.canvasSetup([Float32Array, Int32Array, Uint32Array, Uint8Array, Uint8ClampedArray, ImageData, DOMException].concat(
  GL_OBJECT_NAMES.map(function (name) { return glObjects[name].prototype; }),
  [CanvasGradient.prototype, CanvasPattern.prototype, null]));

var canvasBuilt = {};

// A DOMMatrix2DInit argument (a DOMMatrix, or {a..f} / {m11..m42}) as six numbers; members
// that disagree throw TypeError (49_geometry.js).
function matrixArgs(m) {
  return matrix2D(m);
}

function build2d() {
  var proto = CanvasRenderingContext2D.prototype;
  var t = n.canvasTables(1), i;
  var methods = t[0], props = t[1];
  for (i = 0; i < methods.length; i += 2) proto[methods[i]] = ctxMethod(methods[i + 1]);
  for (i = 0; i < props.length; i += 3) (function (name, get, set) {
    Object.defineProperty(proto, name, {
      get: function () { return n.canvasCall(this._c, get, []); },
      set: function (v) { n.canvasCall(this._c, set, [v]); },
      enumerable: true, configurable: true,
    });
  })(props[i], props[i + 1], props[i + 2]);
  for (i = 0; i < t[2].length; i += 2) CanvasGradient.prototype[t[2][i]] = objMethod(t[2][i + 1]);
  for (i = 0; i < t[3].length; i += 2) CanvasPattern.prototype[t[3][i]] = objMethod(t[3][i + 1]);
  // setTransform also takes a matrix object
  var setTransform = proto.setTransform;
  if (setTransform) proto.setTransform = function (a) {
    if (arguments.length === 1 && a && typeof a === 'object') return setTransform.apply(this, matrixArgs(a));
    return setTransform.apply(this, arguments);
  };
  // getTransform gives a DOMMatrix; a pattern's setTransform takes one
  var getTransform = proto.getTransform;
  if (getTransform) proto.getTransform = function () {
    var m = getTransform.apply(this, arguments);
    return new DOMMatrix([m.a, m.b, m.c, m.d, m.e, m.f]);
  };
  var patternTransform = CanvasPattern.prototype.setTransform;
  if (patternTransform) CanvasPattern.prototype.setTransform = function (a) {
    return patternTransform.apply(this, a === undefined ? [] : matrixArgs(a));
  };
}

function buildGl(Class, kind) {
  var proto = Class.prototype;
  var t = n.canvasTables(kind), i;
  var methods = t[0], consts = t[1];
  for (i = 0; i < methods.length; i += 2) proto[methods[i]] = ctxMethod(methods[i + 1]);
  for (i = 0; i < consts.length; i += 2) {
    var d = { value: consts[i + 1], enumerable: true };
    Object.defineProperty(proto, consts[i], d);
    Object.defineProperty(Class, consts[i], d);
  }
  // an extension is one object per context, built from the names the native side lists
  proto.getExtension = function (name) {
    var key = String(name).toLowerCase(), cache = this._ext;
    if (key in cache) return cache[key];
    var info = n.canvasExtension(this._c, String(name)), ext = null;
    if (info) {
      ext = {};
      var canvas = this._c, j;
      for (j = 0; j < info[1].length; j += 2) Object.defineProperty(ext, info[1][j], { value: info[1][j + 1], enumerable: true });
      for (j = 0; j < info[2].length; j += 2) (function (m, op) {
        ext[m] = function () { return n.canvasCall(canvas, op, arguments); };
      })(info[2][j], info[2][j + 1]);
    }
    cache[key] = ext;
    return ext;
  };
  Object.defineProperty(proto, 'drawingBufferWidth', { get: function () { return n.canvasBufferSize(this._c)[0]; }, enumerable: true, configurable: true });
  Object.defineProperty(proto, 'drawingBufferHeight', { get: function () { return n.canvasBufferSize(this._c)[1]; }, enumerable: true, configurable: true });
  Object.defineProperty(proto, 'drawingBufferColorSpace', { value: 'srgb', writable: true, enumerable: true, configurable: true });
  Object.defineProperty(proto, 'unpackColorSpace', { value: 'srgb', writable: true, enumerable: true, configurable: true });
  proto.makeXRCompatible = function () { return Promise.resolve(); };
}

// (the element parts are skipped where there is no document, so a worker can share this file)
if (typeof HTMLCanvasElement === 'function') {
HTMLCanvasElement.prototype.getContext = function (type, attrs) {
  var a = attrs !== null && typeof attrs === 'object' ? attrs : {};
  var kind = n.canvasContext(this, String(type), a.alpha, a.depth, a.stencil, a.antialias, a.premultipliedAlpha, a.preserveDrawingBuffer);
  if (!kind) return null;
  var ctx = this._ctx;
  if (!ctx) {
    var Class = kind === 1 ? CanvasRenderingContext2D : kind === 2 ? WebGLRenderingContext : WebGL2RenderingContext;
    if (!canvasBuilt[kind]) {
      canvasBuilt[kind] = true;
      if (kind === 1) build2d(); else buildGl(Class, kind);
    }
    ctx = Object.create(Class.prototype);
    hide(ctx, '_c', this);
    if (kind !== 1) hide(ctx, '_ext', {});
    hide(this, '_ctx', ctx);
  }
  return ctx;
};

// Reading the bitmap back: PNG always (other types fall back to it, as the standard allows).
// A canvas tainted by another origin's picture throws SecurityError; one of zero size (or too
// large to encode) gives 'data:,' and a null blob.
HTMLCanvasElement.prototype.toDataURL = function () {
  var r = n.canvasEncode(this, false);
  return r === null ? 'data:,' : r;
};
HTMLCanvasElement.prototype.toBlob = function (callback) {
  if (typeof callback !== 'function') throw new TypeError("Failed to execute 'toBlob' on 'HTMLCanvasElement': parameter 1 is not of type 'BlobCallback'.");
  var bytes = n.canvasEncode(this, true);
  setTimeout(function () { callback(bytes === null ? null : new Blob([bytes], { type: 'image/png' })); }, 0);
};
}

// ImageBitmap: the engine holds the pixels under an id (`_bmp`); close() or collection gives
// them back.
class ImageBitmap {
  constructor() { throw new TypeError("Failed to construct 'ImageBitmap': Illegal constructor"); }
  get width() { return this._bmp ? this._w : 0; }
  get height() { return this._bmp ? this._h : 0; }
  close() {
    if (!this._bmp) return;
    n.bitmapClose(this._bmp);
    bitmapRegistry.unregister(this);
    this._bmp = 0;
  }
}
Object.defineProperty(ImageBitmap.prototype, Symbol.toStringTag, { value: 'ImageBitmap', configurable: true });
var bitmapRegistry = new FinalizationRegistry(function (id) { n.bitmapClose(id); });

function makeBitmap(source, crop, sx, sy, sw, sh) {
  return bitmapOf(n.bitmapCreate(source, crop, sx, sy, sw, sh));
}
// An ImageBitmap object for the engine's [id, width, height].
function bitmapOf(r) {
  var b = Object.create(ImageBitmap.prototype);
  Object.defineProperty(b, '_bmp', { value: r[0], writable: true });
  Object.defineProperty(b, '_w', { value: r[1] });
  Object.defineProperty(b, '_h', { value: r[2] });
  bitmapRegistry.register(b, r[0], b);
  return b;
}

function createImageBitmap(source, sx, sy, sw, sh) {
  var crop = arguments.length >= 5;
  if (arguments.length === 0) return Promise.reject(new TypeError("Failed to execute 'createImageBitmap': 1 argument required, but only 0 present."));
  if (arguments.length > 1 && arguments.length < 5 && !(arguments.length === 2 && (sx === undefined || typeof sx === 'object'))) {
    return Promise.reject(new TypeError("Failed to execute 'createImageBitmap': invalid number of arguments."));
  }
  if (source instanceof Blob && geoNoDocument()) {
    // no document to load a picture with (a worker): decoded here (PNG)
    return new Promise(function (resolve, reject) {
      setTimeout(function () {
        try {
          var r = n.bitmapDecode(blobBuffer(source), crop, sx, sy, sw, sh);
          resolve(bitmapOf(r));
        } catch (e) { reject(e); }
      }, 0);
    });
  }
  if (source instanceof Blob) {
    // a Blob is decoded like any picture: through an image of its own address
    return new Promise(function (resolve, reject) {
      var img = n.createElement('img'), url = URL.createObjectURL(source);
      var done = function (ok) {
        URL.revokeObjectURL(url);
        if (!ok) { reject(new DOMException('The source image could not be decoded.', 'InvalidStateError')); return; }
        try { resolve(makeBitmap(img, crop, sx, sy, sw, sh)); } catch (e) { reject(e); }
      };
      img.addEventListener('load', function () { done(true); });
      img.addEventListener('error', function () { done(false); });
      img.src = url;
    });
  }
  return new Promise(function (resolve) { resolve(makeBitmap(source, crop, sx, sy, sw, sh)); });
}

// Assigning the size clears the bitmap and resets the context, also to the same value.
if (typeof HTMLCanvasElement === 'function') ['width', 'height'].forEach(function (key) {
  var d = Object.getOwnPropertyDescriptor(HTMLCanvasElement.prototype, key);
  Object.defineProperty(HTMLCanvasElement.prototype, key, {
    get: d.get,
    set: function (v) { d.set.call(this, v); n.canvasResized(this); },
    enumerable: true, configurable: true,
  });
});
